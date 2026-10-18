//! 任务注册表（RunManager）：活跃 Run 的**内存广播**与**取消信号**。
//!
//! 关键解耦点：任务是服务端一等公民，SSE 连接只是消费者之一。
//! - `RunSink::emit` 是 agent 的唯一事件出口：**先写 run_events（持久化，拿 seq）→ 更新 runs.phase → 内存广播**。
//!   事件落库不依赖于任何连接存活；SSE 断开只影响订阅者，不影响任务。
//! - 订阅端（`/api/runs/:id/events`）：先重放 DB（无容量问题），再切广播实时增量；
//!   广播丢帧（Lagged）由回 DB 补齐兜底；无活跃 entry 时退化为 DB 轮询。
//! - 取消为协作式：`request_cancel` 发 watch 信号，agent 在循环边界检测后优雅停止。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, watch};

use crate::agent::ChatEvent;
use crate::db::{Db, Run, RunInput};
use crate::run_mode::RunMode;

/// 活跃任务的广播容量（条）。事件量小（无 delta 逐字，按 LLM chunk），512 足够承接秒级流量；
/// 即使溢出，订阅端有 DB 重放兜底，不会丢事件。
const BROADCAST_CAPACITY: usize = 512;

/// 广播载荷：事件 seq + 展平 JSON（ChatEvent + seq 字段），SSE 可直接透传。
pub type BcastItem = (i64, String);

/// 运行中补入的输入（内存副本；持久化副本在 `run_inputs` 表）。
///
/// 内存副本让 agent 能在**不查库**的前提下于轮边界快速排空输入；库里那份保证重启不丢。
#[derive(Debug, Clone)]
pub struct PendingInput {
    /// `run_inputs.id`（持久化行 id；内存态插入失败时为 0）
    pub id: i64,
    pub content: String,
    pub images: Option<String>,
    /// 落库时的 `messages.kind` 标记（`None` = 默认 `input`）。
    ///
    /// 为什么跟着输入一起传：补入的来源不只一种（用户中途纠偏 / 后台任务结束回注），
    /// 而它们的语义与前端渲染都不同。若在注入处写死 `input`，后台任务结果就会被
    /// 陈述成「用户中途插入」——界面说一件不实的事。
    pub kind: Option<String>,
}

/// 活跃任务的内存状态：出向广播 + 取消信号 + 入向输入队列。
struct RunEntry {
    session_id: String,
    bcast: broadcast::Sender<BcastItem>,
    cancel: watch::Sender<bool>,
    /// 入向：运行中补入的待消费输入。`Arc<Mutex<..>>` 使 `sink_for_session` 派生的旁路 sink
    /// 与主 sink 共享同一队列（否则旁路 sink 收到的输入永远进不了主循环）。
    inbox: Arc<Mutex<Vec<PendingInput>>>,
}

pub struct RunManager {
    db: Db,
    active: Arc<Mutex<HashMap<String, RunEntry>>>,
}

impl RunManager {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            active: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 当前活跃 entry 数（内存自省/健康端点用）。正常应 ≈ 正在执行的任务数，
    /// 长期运行下若持续上涨即为 entry 未释放的信号。
    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 创建任务并入库（pending）。同 session 已有活跃 run → Err。
    /// 注意：此处**不**注册内存 entry——由执行入口 run_chat/run_subagent 的
    /// `ensure_active` 注册，保证「已注册 = 正在执行」判定唯一且简单。
    pub fn create(&self, session_id: &str, user_content: &str) -> anyhow::Result<Run> {
        self.create_with_mode(session_id, user_content, None, None)
    }

    /// 带模式创建任务：`mode` 落 `runs.mode`（`None` = 默认全能力，`Some("plan")` = 只读）。
    /// 入队出队、子代理继承与重启恢复都以这一列为准，因此**必须在创建时写对**——
    /// 事后补写会让「只读任务」在恢复后悄悄变成全能力。
    /// `images` 为本次 user 消息附带图片的 JSON 数组（无图传 None）。
    ///
    /// **工作区目录不存在 ⇒ 强制只读**（判据唯一实现见 [`RunMode::effective`]）：目录被删后
    /// 相对路径的基准与命令的起始目录同时失效，而 `write_file` 会把目录骨架静默重建出来。
    /// 判定必须落在**创建**这一刻，因为此后没有任何一处会再回头看工作区还在不在：
    /// 队列条目、恢复的旧 run、子代理继承、界面标记读的都是 `runs.mode` 这一列。
    /// 读不到会话（并发删除 / DB 故障）不改既有行为——按调用方给的模式落库，
    /// 执行期还有一道同判据的闸（`agent::run_exec`）。
    ///
    /// 「检查活跃 run + 插入」在 DB 层**单事务**内完成（[`Db::create_run_if_idle`]），
    /// 消除并发 `/api/chat` 双双通过检查、为同一会话建两个活跃 run 的竞态；
    /// 另有部分唯一索引 `idx_runs_one_active` 兜底。
    pub fn create_with_mode(
        &self,
        session_id: &str,
        user_content: &str,
        mode: Option<&str>,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let mode = match self.db.get_session(session_id) {
            Ok(Some(s)) => {
                let effective = RunMode::parse_stored(&s.cwd, mode).effective(&s.cwd);
                effective.as_db().map(str::to_string)
            }
            _ => mode.map(str::to_string),
        };
        self.db
            .create_run_if_idle(session_id, user_content, mode.as_deref(), images)
    }

    /// 执行入口注册活跃 entry（幂等）：entry 已存在（另一执行者在跑，如重复恢复）→ None。
    /// 成功则返回事件出口 RunSink。
    pub fn ensure_active(&self, run_id: &str, session_id: &str) -> Option<RunSink> {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(run_id) {
            return None;
        }
        let (bcast, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let inbox = Arc::new(Mutex::new(Vec::new()));
        map.insert(
            run_id.to_string(),
            RunEntry {
                session_id: session_id.to_string(),
                bcast: bcast.clone(),
                cancel: cancel_tx,
                inbox: inbox.clone(),
            },
        );
        Some(RunSink {
            run_id: run_id.to_string(),
            bcast,
            cancel: cancel_rx,
            db: self.db.clone(),
            last_error: Arc::new(Mutex::new(None)),
            inbox,
        })
    }

    /// 实时订阅（SSE 增量段）；无活跃 entry（未启动或已结束）→ None。
    pub fn subscribe(&self, run_id: &str) -> Option<broadcast::Receiver<BcastItem>> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        map.get(run_id).map(|e| e.bcast.subscribe())
    }

    /// 取某会话当前活跃 run 的事件出口（**不注册/不新建**，仅复用已存在 entry 的广播通道）。
    /// 用于在主任务执行期间旁路发送附加事件（如会话标题生成完成）；无活跃 run → None。
    ///
    /// 注意：返回的 sink 携带该 run **真实的取消接收端**（`cancel.subscribe()`），
    /// 因此其 `cancelled()`/`cancelled_changed()` 能如实反映主任务的取消状态。
    /// （早期实现新建一个恒为 false 的死 `watch` 通道，会让任何基于该 sink 的取消检测永不触发。）
    pub fn sink_for_session(&self, session_id: &str) -> Option<RunSink> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let (run_id, entry) = map.iter().find(|(_, e)| e.session_id == session_id)?;
        Some(RunSink {
            run_id: run_id.clone(),
            bcast: entry.bcast.clone(),
            cancel: entry.cancel.subscribe(),
            db: self.db.clone(),
            last_error: Arc::new(Mutex::new(None)),
            inbox: entry.inbox.clone(),
        })
    }

    /// 取指定 run 的事件出口（**不注册/不新建**，仅复用已存在 entry 的广播通道）。
    /// 与 [`Self::sink_for_session`] 的区别：按 run_id 精确取，无活跃 entry → None。
    ///
    /// 用于任务已被 `ensure_active` 注册后的**异常收尾**（如 [`crate::agent::spawn_run`]
    /// 捕获到 panic 后仍要往该 run 的事件流里写一条 Error），此时不应新建 entry——
    /// 否则收尾本身会给一个即将消失的 run 重新注册活跃位。
    pub fn sink_for_run(&self, run_id: &str) -> Option<RunSink> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(run_id)?;
        Some(RunSink {
            run_id: run_id.to_string(),
            bcast: entry.bcast.clone(),
            cancel: entry.cancel.subscribe(),
            db: self.db.clone(),
            last_error: Arc::new(Mutex::new(None)),
            inbox: entry.inbox.clone(),
        })
    }

    /// 取某会话当前活跃 run 的 id（无活跃 run → None）。
    /// 用于「运行中插入输入」时定位目标任务。
    pub fn active_run_for_session(&self, session_id: &str) -> Option<String> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .find(|(_, e)| e.session_id == session_id)
            .map(|(id, _)| id.clone())
    }

    /// 运行中补入一条输入：**先落库**（重启不丢）再进内存队列。
    ///
    /// 返回 `Ok(None)` 表示该 run 当前没有活跃 entry（未启动或已结束）——调用方据此
    /// 决定拒绝（任务已结束，应改用普通提交）或走别的路径；此时不入库，避免留下永远
    /// 无法被消费的孤儿输入。
    ///
    /// 呈现位置不在这里决定：消息在轮边界作为普通消息追加落库（`surface_seq` 为空、
    /// 按 id 排序），因此它自然落在「上一轮全部输出之后、下一轮之前」的真实时间线位置。
    ///
    /// 多条待生效输入按提交顺序排队，并在轮边界按 FIFO 顺序注入。
    /// 调用方若需要幂等重试，应使用请求层的请求标识避免重复提交。
    ///
    /// `kind` 是消息落库时的 `messages.kind` 标记：`None`（普通用户的纠偏）= `input`；
    /// 后台任务回注传 `background_task`。**不能写死 `input`**：两者语义不同，
    /// 写死会让前台把后台任务结果陈述成「用户中途插入」。
    pub fn request_input(
        &self,
        run_id: &str,
        content: &str,
        images: Option<&str>,
        kind: Option<&str>,
    ) -> anyhow::Result<Option<RunInput>> {
        // 先确认活跃，再落库：反过来会留下无主输入（任务已结束时没人消费）
        let inbox = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(run_id) {
                Some(e) => e.inbox.clone(),
                None => return Ok(None),
            }
        };
        let mut q = inbox.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() as i64 >= crate::db::Db::MAX_INPUTS_PER_RUN {
            return Err(crate::db::InputFull {
                limit: crate::db::Db::MAX_INPUTS_PER_RUN,
            }
            .into());
        }
        let input = self.db.push_run_input(run_id, content, images, kind)?;
        q.push(PendingInput {
            id: input.id,
            content: content.to_string(),
            images: images.map(String::from),
            kind: kind.map(String::from),
        });
        Ok(Some(input))
    }

    /// 协作式取消。活跃 entry 存在 → 发信号；否则（pending 未启动/已终态）直接落终态 cancelled（幂等，仅覆盖非终态）。
    pub fn request_cancel(&self, run_id: &str) -> bool {
        let signalled = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.get(run_id)
                .map(|e| e.cancel.send(true).is_ok())
                .unwrap_or(false)
        };
        tracing::debug!(run = %run_id, signalled, "request_cancel 信号已投递");
        if signalled {
            return true;
        }
        // 无活跃 entry：pending（未启动）直接终态化；running 但 entry 消失（异常）同样落库
        match self.db.get_run(run_id) {
            Ok(Some(run)) if run.status == "pending" || run.status == "running" => {
                self.db.finish_run_or_log(run_id, "cancelled", None);
            }
            Ok(_) => {}
            Err(e) => tracing::error!(run = %run_id, "取消时查询任务失败: {e:#}"),
        }
        false
    }

    /// 任务结束：移除活跃 entry（drop 广播发送端 → 订阅者收到 Closed，SSE 正常收尾）。
    /// DB 终态由调用方（agent 的 finalize）负责。
    pub fn finish(&self, run_id: &str) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(run_id);
    }

    /// 孤儿 entry 兕底回收（周期维护调用）：移除「内存注册了、但 DB 已非 pending/running」
    /// 的活跃 entry。
    ///
    /// 正常路径由 `finalize_run` 精确释放；本方法是 7x24 要求的兑底：某个执行路径若在
    /// `ensure_active` 之后、`finish` 之前异常退出且未被 panic 兑底覆盖，entry 会永久残留，
    /// `idx_runs_one_active` 锁死该会话且 `active_count()` 单调上升。以 DB 状态为事实源：
    /// run 已不在 pending/running 却仍有 entry = 兕底异常，移除。
    /// 返回移除的 entry 数（0 = 健康），供周期任务记日志。
    pub fn prune_stale_entries(&self) -> usize {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let stale: Vec<String> = map
            .keys()
            .filter(|id| {
                matches!(
                    self.db.get_run(id).map(|r| r.map(|r| r.status)),
                    Ok(Some(status)) if status != "pending" && status != "running"
                )
            })
            .cloned()
            .collect();
        let n = stale.len();
        for id in stale {
            map.remove(&id);
            tracing::warn!(run = %id, "回收孤儿活跃 entry（DB 已非 pending/running）");
        }
        n
    }

    /// 删除会话级联：请求取消该会话所有活跃任务。DB 行删除由 db::delete_session 负责。
    pub fn cancel_session_runs(&self, session_id: &str) {
        let ids: Vec<String> = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(_, e)| e.session_id == session_id)
                .map(|(k, _)| k.clone())
                .collect()
        };
        for id in ids {
            self.request_cancel(&id);
        }
    }

    /// 取消并立即收拢指定会话的活跃任务。用于父任务停止后丢弃子 agent future 的场景，
    /// 避免子任务的活跃 entry 残留并继续被前端当作运行中任务。
    pub fn cancel_and_finish_session_runs(&self, session_id: &str) {
        let ids: Vec<String> = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(_, e)| e.session_id == session_id)
                .map(|(k, _)| k.clone())
                .collect()
        };
        for id in ids {
            self.request_cancel(&id);
            self.finish(&id);
            self.db
                .finish_run_or_log(&id, "cancelled", Some("主任务已取消"));
        }
    }
}

/// agent 的事件出口（Clone：子代理并发执行各持一份）。
#[derive(Clone)]
pub struct RunSink {
    run_id: String,
    bcast: broadcast::Sender<BcastItem>,
    cancel: watch::Receiver<bool>,
    db: Db,
    /// 最近一条 Error 事件的文案（共享）：agent 以 None 结束（错误/超限）时，
    /// finalize 把它落进 `runs.error`，使失败原因在重启/会话列表里仍可查——
    /// 否则原因只存在于 run_events 流中，run 记录本身看不出为何失败。
    last_error: Arc<Mutex<Option<String>>>,
    /// 入向输入队列（与 `RunEntry.inbox` 共享同一份）
    inbox: Arc<Mutex<Vec<PendingInput>>>,
}

impl RunSink {
    /// 写事件日志 → 更新 phase → 广播。仅 DB 故障返回 false（触发任务终止）；否则恒成功。
    pub fn emit(&self, ev: &ChatEvent) -> bool {
        // 记录最近一条错误文案（供终态落库），先于序列化——即便后续写库失败也保留原因
        if let ChatEvent::Error { message } = ev {
            self.set_last_error(message.clone());
        }
        let json = match serde_json::to_string(ev) {
            Ok(j) => j,
            Err(e) => {
                tracing::error!(run = %self.run_id, "事件序列化失败: {e}");
                return true; // 单条事件序列化失败不终止任务
            }
        };
        let seq = match self.db.append_run_event(&self.run_id, &json) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(run = %self.run_id, "事件日志写入失败（DB 故障？）: {e:#}");
                // **必须同时写 last_error**：`emit` 返回 false 会让 agent 立即
                // `return None`/`return false` 终止任务，而这条路径不是 `ChatEvent::Error`
                // ——调用方也不会再补发 error 事件。若不在此处记原因，`finalize_run`
                // 取 `sink.last_error()` 会得到 None，最终落库 `status=error` + `error=NULL`，
                // 用户看到的就是「任务莫名中断、没有任何原因」。
                //
                // 覆盖范围：所有 `emit` 失败导致的终止路径（工具轮广播、persist_tool_results、
                // stream_round 的各类 UI 事件）都经由此函数，因此这一处即可让全部路径带上原因。
                self.set_last_error(format!("事件日志写入失败（数据库故障），任务已中止：{e}"));
                return false;
            }
        };
        self.update_phase(ev);
        // 展平注入 seq，SSE 直发 {seq, type, ...}；回写 DB 保证重放/Last-Event-ID 断点续传可用
        let full = match serde_json::from_str::<serde_json::Value>(&json) {
            Ok(mut v) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("seq".into(), serde_json::json!(seq));
                }
                v.to_string()
            }
            Err(_) => json,
        };
        if let Err(e) = self.db.update_run_event_payload(&self.run_id, seq, &full) {
            tracing::warn!(run = %self.run_id, seq, "回写事件 payload 失败: {e:#}");
        }
        let _ = self.bcast.send((seq, full));
        true
    }

    fn update_phase(&self, ev: &ChatEvent) {
        let phase = match ev {
            ChatEvent::Delta { .. } => "thinking",
            // 思考块开启即视为 thinking 阶段（纯 reasoning 无 Delta 事件）
            ChatEvent::BlockStart { block_type, .. } if block_type == "reasoning" => "thinking",
            ChatEvent::ToolStart { .. } => "tool",
            ChatEvent::SubagentStart { .. } => "subagent",
            // 重试等待是一个**阶段**而不是一条日志：侧栏与阶段条靠 `runs.phase` 读它，
            // 不写的话刷新/切会话后那个会话看起来又回到「思考中」。
            ChatEvent::Retry { .. } => "retrying",
            _ => return,
        };
        self.set_phase(phase);
    }

    /// 直接把相位写成 `phase`。
    ///
    /// 给「没有对应事件」的时机用：一次调用重试成功之后，在首包到达之前没有任何事件，
    /// 相位会一直停在 `retrying`——上游已经恢复了，界面却还在说「等待重试」。
    /// 不另写一份 SQL：相位字段的写入点必须唯一（与 [`Self::update_phase`] 共用）。
    pub fn set_phase(&self, phase: &str) {
        if let Err(e) = self.db.update_run_phase(&self.run_id, phase) {
            tracing::warn!(run = %self.run_id, "更新 run phase 失败: {e:#}");
        }
    }

    pub fn cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    /// 取取消信号的**独立接收端**（供工具层在 `select!` 中等待）。
    ///
    /// 使用 `watch::Receiver::clone` 而非共享 `&self.cancel`：多次 `clone` 各自独立跟踪
    /// 版本号，不会互相「已读」把对方的唤醒吃掉——工具层与循环边界可同时等待同一信号。
    pub fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel.clone()
    }

    /// 等待取消信号。使用独立 receiver，避免与同步状态检查争用 watch receiver。
    pub async fn cancelled_changed(&self) -> bool {
        let mut cancel = self.cancel.clone();
        if *cancel.borrow() {
            return true;
        }
        let _ = cancel.changed().await;
        let cancelled = *cancel.borrow();
        cancelled
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// 队列里是否有**尚未注入**的补入输入（收尾边界判据）。
    ///
    /// 为什么要这个判据：模型在一轮里声明收尾（`finish_task` / `finish_goal`）时，
    /// 用户可能恰好在那一轮请求在飞期间补入了输入。旧实现在此直接 `return`，那批输入
    /// 既没进过模型上下文、也不再有任何轮边界可注入——用户界面上却已按「已插入」呈现，
    /// 属于静默失效。判据与 [`Self::take_inputs`] 共用同一 `inbox`，不存在第二份状态。
    pub fn has_pending_inputs(&self) -> bool {
        !self
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// 排空内存待注入输入（轮边界调用）。返回按入队顺序的条目。
    ///
    /// 排空是「真删除」：调用方负责把它们插入消息并落库，因此不会重复消费；
    /// 若调用方在插入前崩溃，库中那些条目仍是 `consumed=0`（内存队列只是副本），
    /// 重启后由内存队列重建兜底（见 `run_dispatch`）。
    pub fn take_inputs(&self) -> Vec<PendingInput> {
        std::mem::take(&mut *self.inbox.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// 把重启前未消费的输入放回内存队列（`run_dispatch` 在启动时调用）。
    ///
    /// 去重按 `run_inputs.id`：同一 id 已在队列里（例如本进程内 `request_input` 后重启恢复
    /// 走了同一批）不会重复插入。id 为 0 的内存态条目按内容去重。
    pub fn restore_inputs(&self, items: Vec<PendingInput>) {
        let mut q = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        for it in items {
            let dup = q
                .iter()
                .any(|x| (it.id != 0 && x.id == it.id) || (it.id == 0 && x.content == it.content));
            if !dup {
                q.push(it);
            }
        }
    }

    /// 最近一条 Error 事件文案（无则 None）。供 finalize 落进 `runs.error`。
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// 写入「最近一条错误原因」（供 `finalize_run` 落进 `runs.error`）。
    ///
    /// 两处调用：① 收到 `ChatEvent::Error` 时如实记录模型/上游报的错；
    /// ② `emit` 写事件日志失败（DB 故障）时补一条宿主侧原因——该路径不会产生
    /// `ChatEvent::Error`，若不留痕则终态 `runs.error` 为 NULL（用户看到「无原因中断」）。
    ///
    /// 锁中毒时不 panic（与 `take_inputs` 等同口径）：原因丢失的后果远小于级联 panic。
    fn set_last_error(&self, message: String) {
        match self.last_error.lock() {
            Ok(mut g) => *g = Some(message),
            Err(_) => tracing::warn!(run = %self.run_id, "记录错误原因失败（锁中毒）"),
        }
    }
}

#[cfg(test)]
mod tests;
