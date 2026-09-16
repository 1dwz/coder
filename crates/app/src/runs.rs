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
    /// 插入锚点：插入当下「本轮用户消息」的 messages.id。
    /// agent 据此把插入消息落在回合输出**之前**（不再因为 id 自增漂到下方）。
    pub anchor_message_id: Option<i64>,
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

    /// 带模式创建任务：`mode` 落 runs 表（当前恒为 None，保留参数位以兼容既有调用）。
    /// `images` 为本次 user 消息附带图片的 JSON 数组（无图传 None）。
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
        self.db
            .create_run_if_idle(session_id, user_content, mode, images)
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
    /// `anchor_message_id` 为插入锚点（插入当下「本轮用户消息」的 messages.id）；
    /// 为 None 时退回「本会话最后一条真实用户消息」（重试/刷新后重建时使用）。锚点
    /// 仅影响**呈现位置**，不影响注入时机。
    ///
    /// 多条待生效输入按提交顺序排队，并在轮边界按 FIFO 顺序注入。
    /// 调用方若需要幂等重试，应使用请求层的请求标识避免重复提交。
    pub fn request_input(
        &self,
        run_id: &str,
        session_id: &str,
        content: &str,
        images: Option<&str>,
        anchor_message_id: Option<i64>,
    ) -> anyhow::Result<Option<RunInput>> {
        // 先确认活跃，再落库：反过来会留下无主输入（任务已结束时没人消费）
        let inbox = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(run_id) {
                Some(e) => e.inbox.clone(),
                None => return Ok(None),
            }
        };
        // 锚点：调用方未给就定位到本会话最后一条真实用户消息（排除已插入的 input 行，
        // 使连续插入始终挂靠同一条原始提问，而不是叠在上一条插入下面）
        let anchor = match anchor_message_id {
            Some(a) => Some(a),
            None => self.db.last_user_message_id(session_id)?,
        };
        let mut q = inbox.lock().unwrap_or_else(|e| e.into_inner());
        let input = self.db.push_run_input(run_id, content, images)?;
        q.push(PendingInput {
            id: input.id,
            content: content.to_string(),
            images: images.map(String::from),
            anchor_message_id: anchor,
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
        if let Ok(Some(run)) = self.db.get_run(run_id) {
            if run.status == "pending" || run.status == "running" {
                let _ = self.db.finish_run(run_id, "cancelled", None);
            }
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
            let _ = self.db.finish_run(&id, "cancelled", Some("主任务已取消"));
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
            if let Ok(mut g) = self.last_error.lock() {
                *g = Some(message.clone());
            }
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
            _ => return,
        };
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    /// `RunSink::last_error` 必须在 emit(Error) 后保留文案，供终态落库；
    /// 非错误事件不得覆盖它，且初始为 None。
    #[test]
    fn sink_记录最近错误文案() {
        let dir = std::env::temp_dir().join(format!("coder-runs-sink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let run = db.create_run(&s.id, "hi", None, None).unwrap();

        let rm = RunManager::new(db.clone());
        let sink = rm
            .ensure_active(&run.id, &s.id)
            .expect("应能注册活跃 entry");

        assert_eq!(sink.last_error(), None, "初始无错误");

        // 非错误事件不污染
        sink.emit(&ChatEvent::delta("hello"));
        assert_eq!(sink.last_error(), None, "普通事件不应写入错误文案");

        // 错误事件被记录
        sink.emit(&ChatEvent::error("达到最大迭代次数（200）"));
        assert_eq!(
            sink.last_error().as_deref(),
            Some("达到最大迭代次数（200）")
        );

        // 后续错误覆盖为最新一条（终态落库取最近原因）
        sink.emit(&ChatEvent::error("第二次错误"));
        assert_eq!(sink.last_error().as_deref(), Some("第二次错误"));

        // 事件确实落库（Error 事件在 run_events 中可重放）
        let events = db.list_run_events(&run.id, 0).unwrap();
        assert!(
            events.iter().any(|e| e.payload.contains("第二次错误")),
            "错误事件应写日志"
        );

        rm.finish(&run.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `sink_for_session` 返回的 sink 必须携带**真实**取消接收端：主任务被取消后其
    /// `cancelled()` 应为 true，且挂起的 `cancelled_changed()` 被唤醒。
    /// （回归护栏：旧实现新建恒为 false 的死通道，接口看起来能用却永不响应取消。）
    #[tokio::test]
    async fn sink_for_session_反映真实取消信号() {
        let dir = std::env::temp_dir().join(format!("coder-runs-sfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let run = db.create_run(&s.id, "hi", None, None).unwrap();

        let rm = RunManager::new(db.clone());
        let _primary = rm.ensure_active(&run.id, &s.id).expect("注册活跃 entry");
        let sink = rm.sink_for_session(&s.id).expect("应取到 session 的 sink");
        assert_eq!(sink.run_id(), run.id, "应指向该会话的活跃 run");
        assert!(!sink.cancelled(), "未取消前应为 false");

        // 挂起等待 + 触发真实取消
        let waiter = {
            let s2 = sink.clone();
            tokio::spawn(async move { s2.cancelled_changed().await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(rm.request_cancel(&run.id), "活跃 entry 应可发信号");
        assert!(
            sink.cancelled(),
            "主任务取消后，旁路 sink 的 cancelled() 必须为 true（旧实现恒 false）"
        );
        assert!(
            waiter.await.unwrap(),
            "旁路 sink 的挂起 cancelled_changed() 应被唤醒（旧实现会永久挂起）"
        );

        rm.finish(&run.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 取消信号链路：request_cancel → sink.cancelled() 同步检测为 true，
    /// 且挂起的 cancelled_changed() 会被唤醒。守护协作式取消的基础机制。
    #[tokio::test]
    async fn 取消信号到达sink() {
        let dir = std::env::temp_dir().join(format!("coder-runs-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let run = db.create_run(&s.id, "hi", None, None).unwrap();

        let rm = RunManager::new(db.clone());
        let sink = rm
            .ensure_active(&run.id, &s.id)
            .expect("应能注册活跃 entry");
        assert!(!sink.cancelled(), "初始未取消");

        // 挂起一个 cancelled_changed() 等待，模拟「工具执行期间用户点停止」
        let sink2 = sink.clone();
        let waiter = tokio::spawn(async move { sink2.cancelled_changed().await });

        // 稍等挂起生效后发送取消
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let signalled = rm.request_cancel(&run.id);
        assert!(signalled, "活跃 entry 存在时 request_cancel 应返回 true");

        assert!(sink.cancelled(), "取消后同步检测必须为 true");
        assert!(
            waiter.await.unwrap(),
            "挂起的 cancelled_changed() 应被唤醒且返回 true"
        );

        // 已终态/无 entry 的幂等路径：finish 后 request_cancel 不再发信号（回退 DB 落库）
        rm.finish(&run.id);
        let again = rm.request_cancel(&run.id);
        assert!(
            !again,
            "entry 移除后 request_cancel 应回退（不再有活跃信号）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 运行中补入输入：`request_input` 先落库再进内存队列，`take_inputs` 排空后不重复。
    /// 无活跃 entry（任务未启动/已结束）时必须返回 Ok(None) 且**不入库**——
    /// 否则会留下永远无人消费的孤儿输入。
    #[test]
    fn 补入输入落库与内存队列一致() {
        let dir = std::env::temp_dir().join(format!("coder-runs-input-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let run = db.create_run(&s.id, "hi", None, None).unwrap();

        let rm = RunManager::new(db.clone());
        let sink = rm
            .ensure_active(&run.id, &s.id)
            .expect("应能注册活跃 entry");

        // 入队两条 → 内存与库各有两条（库是权威，重启可恢复）
        let a = rm
            .request_input(&run.id, &s.id, "第一条纠偏", None, None)
            .unwrap()
            .unwrap();
        let b = rm
            .request_input(
                &run.id,
                &s.id,
                "第二条补充",
                Some(r#"[{"mime":"image/png","data":"AA=="}]"#),
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(a.run_id, run.id);
        assert!(a.images.is_none());
        assert!(b.images.is_some(), "图片应一并落库");

        let rows = db.list_run_inputs(&run.id).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| !r.consumed));

        // 排空：内存取到 2 条（FIFO），再取为空（不重复消费）
        let taken = sink.take_inputs();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].content, "第一条纠偏");
        assert_eq!(taken[1].content, "第二条补充");
        assert!(sink.take_inputs().is_empty(), "排空后不得再取到");

        // 无活跃 entry → 拒绝且不入库
        rm.finish(&run.id);
        assert!(
            rm.request_input(&run.id, &s.id, "任务已结束", None, None)
                .unwrap()
                .is_none(),
            "无活跃 entry 必须返回 None"
        );
        assert_eq!(
            db.list_run_inputs(&run.id).unwrap().len(),
            2,
            "拒绝路径不得写库"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 重启恢复语义：已标记消费但未回填 message_id 的输入，`take_pending_run_inputs` 会再次取出
    /// （崩溃窗口不丢输入）；已回填的则不再取出（不重复注入）。
    #[test]
    fn 未回填的补入输入在重启后重取() {
        let dir =
            std::env::temp_dir().join(format!("coder-runs-input-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let run = db.create_run(&s.id, "hi", None, None).unwrap();

        let rm = RunManager::new(db.clone());
        let sink = rm.ensure_active(&run.id, &s.id).expect("注册 entry");
        rm.request_input(&run.id, &s.id, "崩溃前插入", None, None)
            .unwrap()
            .unwrap();
        let _ = sink.take_inputs();
        rm.finish(&run.id);

        // 模拟「取了但没插消息」：标记消费但 message_id 仍为 NULL → 重取
        let recovered = db.take_pending_run_inputs(&run.id).unwrap();
        assert_eq!(recovered.len(), 1, "未回填的输入必须在重启后重取");
        assert_eq!(recovered[0].content, "崩溃前插入");

        // 回填 message_id 后再取 → 空（不重复注入）
        let m = db
            .insert_message(&s.id, crate::db::NewMessage::user("崩溃前插入"))
            .unwrap();
        db.mark_run_input_consumed(recovered[0].id, m.id).unwrap();
        assert!(
            db.take_pending_run_inputs(&run.id).unwrap().is_empty(),
            "已回填的输入不得重取"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 队列 FIFO 与「取出即出队」：单事务删除保证同一条不会被提交两次。
    #[test]
    fn 任务队列先进先出且取出即删除() {
        let dir = std::env::temp_dir().join(format!("coder-runs-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();

        db.enqueue_run(&s.id, "任务A", None).unwrap();
        db.enqueue_run(&s.id, "任务B", None).unwrap();
        db.enqueue_run(&s.id, "任务C", None).unwrap();
        assert_eq!(db.list_queued_runs(&s.id).unwrap().len(), 3);
        assert_eq!(db.queued_counts().unwrap().get(&s.id).copied(), Some(3));

        assert_eq!(db.dequeue_run(&s.id).unwrap().unwrap().content, "任务A");
        assert_eq!(db.dequeue_run(&s.id).unwrap().unwrap().content, "任务B");
        assert_eq!(
            db.list_queued_runs(&s.id).unwrap().len(),
            1,
            "取出的已被删除"
        );

        // 撤销一条
        let c = db.dequeue_run(&s.id).unwrap().unwrap();
        assert_eq!(c.content, "任务C");
        db.enqueue_run(&s.id, "任务D", None).unwrap();
        let d = db.list_queued_runs(&s.id).unwrap();
        assert!(db.remove_queued_run(d[0].id).unwrap());
        assert!(db.list_queued_runs(&s.id).unwrap().is_empty());
        assert!(db.dequeue_run(&s.id).unwrap().is_none());

        // 删会话级联清空队列
        db.enqueue_run(&s.id, "任务E", None).unwrap();
        db.delete_session(&s.id).unwrap();
        assert_eq!(db.list_queued_runs(&s.id).unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 任务交接**不得出现可观测空窗**：一个 run 终态后、队列下一条被提升前，
    /// 「无活跃 run 且队列为空」这个状态会让侧栏标记熄灭（用户看到「任务完成后标记还亮着/
    /// 闪一下」的反面：交接瞬间灭掉）。
    ///
    /// 这里在 **DB 层**钉住让「提前推进队列」成立的前提（见 `agent::finalize_run` 的注释）：
    /// `finish_run` 把旧 run 置为终态后，**同一个会话立刻就能插入新 run**（不受
    /// `idx_runs_one_active` 唯一活跃约束阻挡）。若这个前提被破坏（例如把 finish_run
    /// 改成延后、或约束改成「每会话仅一条 run」），提前推进就会失败、空窗回来。
    #[test]
    fn 终态后可立即创建同会话新run_交接无空窗() {
        let dir = std::env::temp_dir().join(format!("coder-runs-handoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();

        // 旧 run：创建 → 置 running（模拟执行中）
        let a = db.create_run_if_idle(&s.id, "旧任务", None, None).unwrap();
        db.update_run_status(&a.id, "running").unwrap();
        // 同会话再创建应被唯一活跃约束拒绝（前提校验：约束确实生效）
        assert!(
            db.create_run_if_idle(&s.id, "越位任务", None, None)
                .is_err(),
            "前提：活跃 run 未终态时不得插入同会话新 run"
        );

        // 队列里排好下一条
        db.enqueue_run(&s.id, "下一条", None).unwrap();

        // 关键路径：finish_run（等价 finalize 中对 DB 的那一步）
        db.finish_run(&a.id, "done", None).unwrap();

        // 此刻必须能立刻创建新 run —— 否则「先推进队列、后释放内存 entry」就会失败
        let b = db
            .create_run_if_idle(&s.id, "下一条", None, None)
            .expect("旧 run 终态后应能立即创建同会话新 run（交接不空窗的前提）");
        assert_ne!(a.id, b.id, "应是新的一条 run");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
