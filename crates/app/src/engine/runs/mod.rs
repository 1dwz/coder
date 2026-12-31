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

use crate::contracts::event::ChatEvent;
use crate::platform::db::{Db, Run, RunInput};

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
    /// 「运行中插入」的唤醒序号（与 `inbox` 配套的信号源）。
    ///
    /// 为什么要有它：等待中的工具（`wait_teammate` / `background_wait` 这类长时 `.await`）
    /// 要能感知「用户新插入了一条消息」，而不是只能靠轮询 `inbox`。`inbox` 本身是
    /// `Mutex<Vec<_>>`，没有唤醒能力；这里用一个只增不减的 `u64` 让每个接收端都能
    /// 拿到「有没有新插入」的变化通知（值本身只是版本号，判据仍是 `inbox` 内容）。
    ///
    /// 发送端住在 entry 里：entry 被 `finish`/`prune_stale_entries` 释放时它随之 drop，
    /// 接收端据此知道「不会再有任何插入」（见 [`InsertWatch::wait_pending`]）。
    inserts: watch::Sender<u64>,
    /// 最近一条 Error 文案与最近一次重试的错误种类。
    ///
    /// 为什么住在 entry 而不是在 sink 构造处各 `Arc::new` 一份（2026-12 修的实测缺陷）：
    /// `sink_for_session` / `sink_for_run` 是**旁路** sink，panic 收尾
    /// （`spawn_run` → `finalize_panicked_run`）拿到的正是 `sink_for_run` 的结果。
    /// 各新建一份的结果是旁路 sink 永远读到 `None` —— 重试类别的 RMS 与「模型重试
    /// 类别 ≠ 上游真因」在 subagent / panic 路径上错报。
    /// 与 `inbox` 同一条口径：**同一个 run 的读数只有一个作者**。
    last_error: Arc<Mutex<Option<String>>>,
    last_retry_kind: Arc<Mutex<Option<String>>>,
    /// 本 run 的**轮次序号**（live 块 id 的序号来源）。
    ///
    /// 住在 entry 而不是 sink 构造处各新建一份：旁路 sink（`sink_for_session` /
    /// `sink_for_run`）必须与主 sink 共用同一个序号流——各一份会产出**相同的 id**，
    /// 前端于是把两条不同来源的正文合并进同一个块。
    round_seq: Arc<std::sync::atomic::AtomicU64>,
}

pub struct RunManager {
    db: Db,
    active: Arc<Mutex<HashMap<String, RunEntry>>>,
    /// 「替某个会话开一轮」的实现（依赖倒置，见 [`RunManager::set_spawn_hook`]）。
    ///
    /// 挂在实例上而不是进程级 `static`：测试会并发装配多个 `SharedState`，
    /// 进程级回调会被后开的那个覆盖（与 `Db` 完整性读数、`resident` 读数同一理由）。
    spawn: Arc<std::sync::OnceLock<Arc<SpawnHook>>>,
}

/// 启动一个 run 的回调形态：只给 run id，自己负责派发与 panic 兜底。
///
/// **签名里不出现 `SharedState`**，两层原因都不可省：
/// ① `runs` 一旦在类型上引用 `state`，`state ⇄ runs` 就成环（`AppState` 持有 `RunManager`）；
/// ② 回调若持有 `Arc<AppState>`，它会和 `AppState → RunManager → 回调` 构成**引用环**，
///    进程寿命内永不释放。所以登记方用 `Weak` 升级取状态，取不到就如实报错。
pub type SpawnHook = dyn Fn(&str) + Send + Sync;

impl RunManager {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            active: Arc::new(Mutex::new(HashMap::new())),
            spawn: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// 登记「怎么启动一个 run」。由装配层（`boot.rs::bootstrap`）在状态建好后调用一次。
    ///
    /// **为什么需要这层回调**：`background_inject` / `schedule` / `subagent` 都要经
    /// `agent::spawn_run`（带 panic 兜底）开轮，而 `runs` 不能反过来依赖 `agent`
    /// （装配层成环）。回调把方向倒过来——持有执行器的那一层登记实现，调用方只发请求。
    /// 与 `TaskManager::set_finish_hook` 同一模式。
    pub fn set_spawn_hook(&self, hook: Arc<SpawnHook>) {
        if self.spawn.set(hook).is_err() {
            tracing::warn!("run 启动回调重复登记，已忽略后一次");
        }
    }

    /// 替 `run_id` 启动一轮；回调未登记时返回 `false`（调用方据此如实降级）。
    pub fn spawn_run(&self, run_id: &str) -> bool {
        match self.spawn.get() {
            Some(h) => {
                h(run_id);
                true
            }
            None => {
                tracing::error!(run = %run_id, "run 启动回调未登记（装配不完整）");
                false
            }
        }
    }

    /// 当前活跃 entry 数（内存自省/健康端点用）。正常应 ≈ 正在执行的任务数，
    /// 长期运行下若持续上涨即为 entry 未释放的信号。
    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 创建任务并入库（pending），可附带图片。同 session 已有活跃 run → Err。
    ///
    /// 注意：此处**不**注册内存 entry——由执行入口 run_chat 的
    /// `ensure_active` 注册，保证「已注册 = 正在执行」判定唯一且简单。
    ///
    /// `images` 为本次 user 消息附带图片的 JSON 数组（无图传 None）。
    ///
    /// **工作区目录不存在 ⇒ 只读**不再落库：执行期 `agent::run_exec` 与工具门禁
    /// （[`crate::tools::pipeline::Pipeline`]）每轮按真实 `dir_exists` 判定，
    /// 因此队列与恢复都读到同一份实时事实，不存在「创建时冻结的能力快照」。
    ///
    /// 「检查活跃 run + 插入」在 DB 层**单事务**内完成（[`Db::create_run_if_idle`]），
    /// 消除并发 `/api/chat` 双双通过检查、为同一会话建两个活跃 run 的竞态；
    /// 另有部分唯一索引 `idx_runs_one_active` 兜底。
    pub fn create_with_images(
        &self,
        session_id: &str,
        user_content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        self.db.create_run_if_idle(session_id, user_content, images)
    }

    /// 执行入口注册活跃 entry（幂等）：entry 已存在（另一执行者在跑，如重复恢复）→ None。
    ///
    /// ⚠️ `active` 按 run id 建键，**不做**会话唯一性检查：同一会话登记两条 entry 时，
    /// `sink_for_session` / `active_run_for_session`（按会话取第一条）可能指向另一条 run，
    /// 事件与取消就会送错任务。新增调用点之前先确认「会话此时没有别的活跃 run」。
    /// 成功则返回事件出口 RunSink。
    pub fn ensure_active(&self, run_id: &str, session_id: &str) -> Option<RunSink> {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(run_id) {
            return None;
        }
        let (bcast, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (inserts_tx, inserts_rx) = watch::channel(0u64);
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let last_error = Arc::new(Mutex::new(None));
        let last_retry_kind = Arc::new(Mutex::new(None));
        // 初值取 entry 创建时刻的纳秒，**不是 0**：块 id 的唯一性要求是「同一 run 内不重复」，
        // 而 run id 在进程重启后是被复用的（`runner::recover_runs` 用同一个 run id 重新
        // `spawn_run`）。计数器若从 0 起，恢复后的第一轮又会领到 1——与重启前那一轮撞 id，
        // 前端的 `block_start` 判据是「已有同 id 就复用块」，于是新正文被追加进那个
        // **已落库、已被 `pendingLive` 摘掉**的旧块：整轮正文一个字都不显示，直到本轮
        // 再次落库才整段蹦出来（正是 `round_block_ids` 那处修复要消灭的症状）。
        // 纳秒时间戳让每个 entry 落在互不相交的区间上，且同一 entry 内仍然严格 +1。
        let round_seq = Arc::new(std::sync::atomic::AtomicU64::new(entry_epoch()));
        map.insert(
            run_id.to_string(),
            RunEntry {
                session_id: session_id.to_string(),
                bcast: bcast.clone(),
                cancel: cancel_tx.clone(),
                inbox: inbox.clone(),
                inserts: inserts_tx.clone(),
                last_error: last_error.clone(),
                last_retry_kind: last_retry_kind.clone(),
                round_seq: round_seq.clone(),
            },
        );
        Some(RunSink {
            run_id: run_id.to_string(),
            bcast,
            cancel: cancel_rx,
            cancel_keepalive: cancel_tx,
            db: self.db.clone(),
            last_error,
            last_retry_kind,
            inbox,
            inserts: inserts_rx,
            round_seq,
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
            cancel_keepalive: entry.cancel.clone(),
            db: self.db.clone(),
            last_error: entry.last_error.clone(),
            last_retry_kind: entry.last_retry_kind.clone(),
            inbox: entry.inbox.clone(),
            inserts: entry.inserts.subscribe(),
            round_seq: entry.round_seq.clone(),
        })
    }

    /// 取指定 run 的事件出口（**不注册/不新建**，仅复用已存在 entry 的广播通道）。
    /// 与 [`Self::sink_for_session`] 的区别：按 run_id 精确取，无活跃 entry → None。
    ///
    /// 用于任务已被 `ensure_active` 注册后的**异常收尾**（如 [`crate::engine::agent::spawn_run`]
    /// 捕获到 panic 后仍要往该 run 的事件流里写一条 Error），此时不应新建 entry——
    /// 否则收尾本身会给一个即将消失的 run 重新注册活跃位。
    pub fn sink_for_run(&self, run_id: &str) -> Option<RunSink> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(run_id)?;
        Some(RunSink {
            run_id: run_id.to_string(),
            bcast: entry.bcast.clone(),
            cancel: entry.cancel.subscribe(),
            cancel_keepalive: entry.cancel.clone(),
            db: self.db.clone(),
            last_error: entry.last_error.clone(),
            last_retry_kind: entry.last_retry_kind.clone(),
            inbox: entry.inbox.clone(),
            inserts: entry.inserts.subscribe(),
            round_seq: entry.round_seq.clone(),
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
        let (inbox, inserts) = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(run_id) {
                Some(e) => (e.inbox.clone(), e.inserts.clone()),
                None => return Ok(None),
            }
        };
        // **先落库，再短暂持锁 push**：`push_run_input` 是同步 DB 写（会取 DB 连接锁，
        // `busy_timeout` 下最长可等几秒）。若它是持着 `inbox` 锁做的，agent 主循环的
        // 轮边界排空（`take_inputs`）与收尾判据（`has_pending_inputs`）会被同一把锁挡住
        // 等同样久——界面表现为「任务顿住不动」，而本文件另一处注释已把「持锁查库」
        // 列为必须避免的形态。顺序不影响语义：真正决定「会不会被消费」的是库里的活跃判据。
        let before = {
            let q = inbox.lock().unwrap_or_else(|e| e.into_inner());
            if q.len() as i64 >= crate::platform::db::Db::MAX_INPUTS_PER_RUN {
                return Err(crate::platform::db::InputFull {
                    limit: crate::platform::db::Db::MAX_INPUTS_PER_RUN,
                }
                .into());
            }
            q.len()
        };
        // 落库自带「run 仍活跃」判据：`None` = 检查与插入之间任务已经收尾。
        // 这时**不能**往内存队列里推——entry 已移除，那条输入永远没人读，而界面上
        // 已经显示「已插入」（用户以为模型读到了）。如实回 `Ok(None)`，让端点说「任务已结束」。
        let Some(input) = self.db.push_run_input(run_id, content, images, kind)? else {
            return Ok(None);
        };
        let mut q = inbox.lock().unwrap_or_else(|e| e.into_inner());
        // 名额复核：上面那次读数是锁外拿的，期间可能已有别的插入（或本 run 已被一次
        // `take_inputs` 排空）。这里**不重报 InputFull**——输入已经落库了，报错只是骗人；
        // 真正该做的是把本次已落库的条目交出去，让主目录下一轮就消费它。
        if q.len() > before {
            tracing::debug!(run = %run_id, "补入输入短暂超额（已落库，随下轮注入消费）");
        }
        q.push(PendingInput {
            id: input.id,
            content: input.content.clone(),
            images: images.map(String::from),
            kind: kind.map(String::from),
        });
        drop(q);
        // **只有用户插入（`kind == None`）才 bump 唤醒序号**：`Some(..)` 是后台任务 /
        // 队友结论这类系统回注，它们只在轮边界进上下文，不是「用户转向」的信号；
        // 若也唤醒，等待中的工具会为用户没做的事提前结束等待。
        if kind.is_none() {
            inserts.send_modify(|v| *v += 1);
        }
        Ok(Some(input))
    }

    /// 协作式取消。活跃 entry 存在 → 发信号；否则（pending 未启动/已终态）直接落终态 cancelled（幂等，仅覆盖非终态）。
    ///
    /// **先持久化停止请求再发信号**：进程可能在 `finalize_run` 之前被杀，而重启恢复
    /// 必须尊重用户已经做出的停止决定。键在 `finish_run` 的终态事务里删除；异常残留
    /// （并发窗口）由 `prune_run_control_keys` 周期清扫。
    pub fn request_cancel(&self, run_id: &str) -> bool {
        // 只在**内存里仍有 entry** 时先写标记：终态 run 没有 entry，写进去没人清理。
        let cancel_tx = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.get(run_id).map(|e| e.cancel.clone())
        };
        let signalled = match cancel_tx {
            Some(tx) => {
                if let Err(e) = self.db.set_setting(
                    &format!(
                        "{}{run_id}",
                        crate::platform::db::CANCEL_REQUESTED_KEY_PREFIX
                    ),
                    "1",
                ) {
                    tracing::error!(
                        run = %run_id,
                        "持久化停止请求失败（若进程重启，该停止可能丢失）: {e:#}"
                    );
                }
                tx.send(true).is_ok()
            }
            None => false,
        };
        tracing::debug!(run = %run_id, signalled, "request_cancel 信号已投递");
        if signalled {
            return true;
        }
        // 无活跃 entry：pending（未启动）直接终态化；running 但 entry 消失（异常）同样落库。
        // 先写停止标记：若终态落库失败，重启恢复仍会按「用户要求停止」收尾，而不是续跑。
        match self.db.get_run(run_id) {
            Ok(Some(run)) if run.status == "pending" || run.status == "running" => {
                if let Err(e) = self.db.set_setting(
                    &format!(
                        "{}{run_id}",
                        crate::platform::db::CANCEL_REQUESTED_KEY_PREFIX
                    ),
                    "1",
                ) {
                    tracing::error!(run = %run_id, "持久化停止请求失败: {e:#}");
                }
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
    ///
    /// **两阶段**：先只取键名就放锁，查库在锁外，再短暂加锁删。
    /// 为什么不能一边持锁一边查库：`self.db.get_run()` 是**同步** DB 调用（`busy_timeout`
    /// 5 s，其它写者持锁时真会等上几秒），而 `active` 是热路径上的全局锁——`ensure_active` /
    /// `finish` / `subscribe` / `active_run_for_session` 全部靠它。持锁查库就等于「维护轮把
    /// SSE 订阅与任务推进一并冻住数秒」，且用户侧只能看到「消息卡住不动」而无任何读数。
    /// 代价是「判定与删除之间可能新增 entry」，所以第二段要再确认一次（只删刚拿到的那批键）。
    pub fn prune_stale_entries(&self) -> usize {
        let ids: Vec<String> = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.keys().cloned().collect()
        };
        if ids.is_empty() {
            return 0;
        }
        let stale: Vec<String> = ids
            .into_iter()
            .filter(|id| match self.db.get_run(id) {
                // **run 行已经不在了**（删会话级联删 runs 是最常见的一条）：entry 已无对应任务，
                // 必须回收——否则它永久占着「每会话至多一个活显 run」的位，用户再也提交不了任务，
                // 而 `/api/health` 的 `active_entries` 一直显示有个任务在跑（2026-12 审查 P3）。
                Ok(None) => true,
                Ok(Some(r)) => r.status != "pending" && r.status != "running",
                // 读库失败**不能**当成「已终态」：瞬时故障时误删正在跑的 entry 会把那次任务的
                // 取消信号与事件订阅一起断掉。留给下一轮。
                Err(_) => false,
            })
            .collect();
        if stale.is_empty() {
            return 0;
        }
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        for id in stale {
            // 锁外那一轮之后 entry 可能已被 `finish` 释放（正常路径），那就不算本方法回收的。
            if map.remove(&id).is_some() {
                n += 1;
                tracing::warn!(run = %id, "回收孤儿活跃 entry（DB 已非 pending/running）");
            }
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
}

/// 「运行中插入」的带外唤醒源（`Clone`：可同时交给多个等待者）。
///
/// 两件东西合起来才构成完整的判据：`inbox` 是事实（有没有待消费的用户插入），
/// `seq` 只是「`inbox` 可能变了」的通知。与 `RunSink::has_pending_inputs` /
/// `take_inputs` 共用同一份 `inbox`，不存在第二份状态。
///
/// **只认 `kind.is_none()` 的用户插入**：`kind` 为 `Some` 的后台任务回注 / 队友结论回注
/// 不算「用户插话」，不应当把等待中的工具叫醒（它们由轮边界照常注入）。
#[derive(Clone, Debug)]
pub struct InsertWatch {
    inbox: Arc<Mutex<Vec<PendingInput>>>,
    seq: watch::Receiver<u64>,
}

impl InsertWatch {
    /// 队列里是否存在**尚未被轮边界消费**的用户插入（`kind.is_none()` 的条目）。
    pub fn pending(&self) -> bool {
        self.inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|p| p.kind.is_none())
    }

    /// 等到出现一条待消费的用户插入才返回（`pending()` 已为真则立即返回）。
    ///
    /// **无丢失唤醒**：先查 `pending()`；`borrow_and_update()` 把当前序号标成已读后
    /// **再查一次** `pending()`（堵住「第一次查完到标记之间刚好插入」的窗口）；
    /// 两次都没有才 `changed().await`。发送端消失（entry 已被释放）时**永久挂起**——
    /// 丢弃 entry 不等于「有插入到达」，与 `cancelled_changed` 的 `cancel_keepalive` 同一口径。
    pub async fn wait_pending(&self) {
        let mut seq = self.seq.clone();
        loop {
            if self.pending() {
                return;
            }
            seq.borrow_and_update();
            if self.pending() {
                return;
            }
            if seq.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// agent 的事件出口（Clone：每个 run 各持一份）。
#[derive(Clone)]
pub struct RunSink {
    run_id: String,
    bcast: broadcast::Sender<BcastItem>,
    cancel: watch::Receiver<bool>,
    /// 取消通道的**保活端**。
    ///
    /// `RunEntry` 可能先于 agent 被移除（`prune_stale_entries`、终态落库与 entry 释放的
    /// 极小窗口、异常收尾）。没有这一端时 watch 通道会关闭，`cancelled_changed()` 的
    /// `changed()` 立刻返回 `Err`——而所有调用点都把「这个分支完成」当成取消，
    /// 于是 agent 在**没人点停止**的情况下自行退出，终态再落成 `error`（甚至无原因）。
    /// 持有发送端使通道保持打开：只有真的 `send(true)` 才会唤醒等待者。
    #[allow(dead_code)]
    cancel_keepalive: watch::Sender<bool>,
    db: Db,
    /// 最近一条 Error 事件的文案（共享）：agent 以 None 结束（错误/超限）时，
    /// finalize 把它落进 `runs.error`，使失败原因在重启/会话列表里仍可查——
    /// 否则原因只存在于 run_events 流中，run 记录本身看不出为何失败。
    last_error: Arc<Mutex<Option<String>>>,
    /// 最近一次重试的错误种类（`LlmError::kind` 的取值）。
    ///
    /// 目标系统用它区分「额度/限流耗尽」（`usage_limited`）与其它失败（`blocked`）；
    /// 从文案里猜「quota」「额度」会随上游措辞漂移，事件里已经有结构化的 kind。
    last_retry_kind: Arc<Mutex<Option<String>>>,
    /// 入向输入队列（与 `RunEntry.inbox` 共享同一份）
    inbox: Arc<Mutex<Vec<PendingInput>>>,
    /// 「运行中插入」的唤醒序号接收端（与 `RunEntry.inserts` 配对）。
    inserts: watch::Receiver<u64>,
    /// 本 run 的**轮次序号**（live 块 id 的序号来源，与 entry 共享）。
    ///
    /// 为何不能用「消息条数」当序号：压缩会把 `messages` 变短，而块 id 的唯一性要求是
    /// 「同一 run 内不重复」。长度被压缩拉低后必然重新爬回某个旧值，那一轮拿到旧 id，
    /// 前端判据是「已有同 id 就复用块」——新正文被追加进上一轮那个**已落库、已不在
    /// 渲染集合里**的块，表现为「这一轮正文一个字都不显示」（内容最终对，只是不流式）。
    /// 序号只增不减，与数组长度彻底解耦。
    round_seq: Arc<std::sync::atomic::AtomicU64>,
}

impl RunSink {
    /// 写事件日志 → 更新 phase → 广播。仅 DB 故障返回 false（触发任务终止）；否则恒成功。
    pub fn emit(&self, ev: &ChatEvent) -> bool {
        // 记录最近一条错误文案（供终态落库），先于序列化——即便后续写库失败也保留原因
        if let ChatEvent::Error { message } = ev {
            self.set_last_error(message.clone());
        }
        if let ChatEvent::Retry { kind, .. } = ev {
            if let Ok(mut g) = self.last_retry_kind.lock() {
                *g = Some(kind.clone());
            }
        }
        // 上游恢复信号（与前端 `RETRY_CLEARING` 同集）：重试成功后还留着旧的 `rate_limit`
        // 会让下一次失败的重试类别读数失真（旧类别不代表这一次失败）。
        if matches!(
            ev,
            ChatEvent::BlockStart { .. }
                | ChatEvent::BlockDelta { .. }
                | ChatEvent::BlockDone { .. }
                | ChatEvent::Usage { .. }
        ) {
            self.clear_retry_kind();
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
        // seq **只在广播元组与 SSE 的 `id:` 行上**，不写回 payload。
        //
        // 旧实现在这里把 seq 注入 JSON 再 `UPDATE run_events SET payload`。它有三重代价，
        // 而收益为零：
        //
        // ① **每条事件多一次热路径写**。流式期 `stream_round` 每个 `Delta` 都 emit 一次，
        //    长回答下就是每秒几十次 UPDATE，全部同步抢同一把进程级 `Mutex<Connection>`。
        // ② **没有消费者**。前端 `frontend/src/api/sse.ts` 只从 SSE 的 `id:` 行取 seq；
        //    `list_run_events` 返回结构化的 `RunEvent { id, payload }`，id 单独给出；
        //    `routes/runs.rs` 发 SSE 时用 `SseEvent::id(seq.to_string())` 单独携带。
        //    全前端搜 `.seq` 零命中。
        // ③ **它自己造出了一个失败面**。INSERT 是原子的，而 UPDATE 与进程被强杀之间没有
        //    保证——半截 payload 会让该 run 此后每次追加事件都失败（`emit` 把 append 失败
        //    当 DB 故障并终止任务）。为此 `cap_active_run_events` 被迫走容错的
        //    `payload_json`、`finish_run` 被迫放弃 `json_extract`（见 `db/storage.rs` 与
        //    `db/runs.rs` 的注释，以及护栏 `畸形事件不得让流式帧裁剪失败`）。
        //
        // 删掉这一步之后，库里的 payload 恒为一次 INSERT 的产物：那个失败面不复存在。
        // 两处 defensive 代码保留（历史库里可能已有畸形行，且它们本身也更省），
        // 但它们不再是「每次写都要担心」的东西。
        let _ = self.bcast.send((seq, json));
        true
    }

    fn update_phase(&self, ev: &ChatEvent) {
        let phase = match ev {
            // 相位改由 typed 块事件驱动（2026-10-29：legacy 的 `delta` / `tool_start`
            // 已随双发一起删除）。判据从「每个增量」改成「块开启」：同一个相位不再
            // 每个 token 重写一次 DB（旧实现每收一个 delta 就 UPDATE 一行 runs）。
            // 思考块与正文块开启都算 thinking（纯 reasoning 无正文块）。
            ChatEvent::BlockStart { block_type, .. }
                if block_type == "reasoning" || block_type == "text" =>
            {
                "thinking"
            }
            ChatEvent::BlockStart { block_type, .. } if block_type == "tool" => "tool",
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

    /// 领下一个**块 id 序号**（live 块 id 的序号部分）。
    ///
    /// 一轮必须**只领一次**：同一轮内的重试（建立失败后的恢复）要复用同一个 id，
    /// 否则前半段的增量与后半段的增量会落在两个不同的块上（前端各开一个）。
    /// 因此调用点在 `stream_round` 的 `loop` **外面**。
    ///
    /// 它**不是**「第几轮」：首轮拿到的不是 1，而是一个与 entry 创建时刻绑定的大数（见
    /// `ensure_active` 里的初值）。语义只有一条——同一 run 内严格递增、跨 entry 重建
    /// （含进程重启后恢复同一个 run）不重叠。
    pub fn begin_round(&self) -> u64 {
        self.round_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1
    }

    /// 取取消信号的**独立接收端**（供工具层在 `select!` 中等待）。
    ///
    /// 使用 `watch::Receiver::clone` 而非共享 `&self.cancel`：多次 `clone` 各自独立跟踪
    /// 版本号，不会互相「已读」把对方的唤醒吃掉——工具层与循环边界可同时等待同一信号。
    pub fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel.clone()
    }

    /// 等待取消信号。使用独立 receiver，避免与同步状态检查争用 watch receiver。
    ///
    /// **只有真的 `send(true)` 才会让本 future 完成**：`cancel_keepalive` 保证
    /// `RunEntry` 被提前移除时 watch 通道不会关闭（否则 `changed()` 立刻返回 `Err`，
    /// 所有 `select!` 调用点都会把它当成「已取消」）。丢弃 entry 不等于用户点了停止。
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
    /// 为什么要这个判据：模型在一轮里声明收尾（`finish_task`）时，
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

    /// 取本 run 的「运行中插入」唤醒源（交给工具层做带外等待）。
    ///
    /// 与 `inbox` 共享同一份 `Arc<Mutex<..>>`：工具层看到的就是轮边界 `take_inputs`
    /// 要消费的那一条队列，不存在两份状态。
    pub fn insert_watch(&self) -> InsertWatch {
        InsertWatch {
            inbox: self.inbox.clone(),
            seq: self.inserts.clone(),
        }
    }

    /// 排空内存待注入输入（轮边界调用）。返回按入队顺序的条目。
    ///
    /// 排空是「真删除」：调用方负责把它们插入消息并落库，因此不会重复消费。
    /// 若调用方在插入前崩溃，内存队列只是副本——重启后由 `run_dispatch` 用
    /// [`Db::take_pending_run_inputs`] 从库里重建。
    ///
    /// **重放的判据是 `message_id IS NULL`，不是 `consumed=0`**：`consumed` 在取件时就置位，
    /// 真正表示「这条输入已经变成一条消息」的是回填的 `message_id`。两者原先由两步分别写，
    /// 崩溃窗口里会留下 `consumed=1 且 message_id IS NULL` 的行，而那一刻的清理逻辑把它当
    /// 「已消费」删掉了——用户插的话静默消失。现在回填只在
    /// [`Db::insert_message_confirming_input`] 的同一事务里发生，这条形态只剩「还没插入」。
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

    /// 最近一次重试的错误种类（`rate_limit` / `server` / …；没有重试则 None）。
    ///
    /// 目标运行时不再消费它（旧 Qoder 版的 usage_limited/blocked 分流已删）；保留读数
    /// 供 `engine::runs::tests` 钉住「重试成功/Usage 会清掉旧类别」这条不变量。
    #[allow(dead_code)]
    pub fn last_retry_kind(&self) -> Option<String> {
        self.last_retry_kind.lock().ok().and_then(|g| g.clone())
    }

    /// 清掉「最近一次重试的错误种类」：上游恢复后它不再是本次失败的原因。
    pub fn clear_retry_kind(&self) {
        match self.last_retry_kind.lock() {
            Ok(mut g) => *g = None,
            Err(_) => tracing::warn!(run = %self.run_id, "清空重试类别失败（锁中毒）"),
        }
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

/// entry 创建时刻的纳秒数——块 id 序号的初值。
///
/// 为什么需要它：`round_seq` 不能从 0 起。run id 在进程重启后会被复用（`recover_runs`
/// 用同一个 run id 重新 `spawn_run`），而前端在事件流重放里**仍然记得**重启前那些块 id
/// （`block_persisted` 的声明跟着消息一起持久）。计数器从 0 重来 → 恢复后的第一轮又领到 1
/// → 撞上旧 id → 前端复用那个已被摘掉的旧块 → 整轮正文不流式直到落库。
///
/// 取纳秒而不是「从库里读已用序号」：`ensure_active` 持着 `active` 这把全局锁，在里面查库
/// 会把全部 run 的注册/订阅冻住一个 `busy_timeout`（5 s），而这里只需要一个「与上一次
/// 落在不同区间」的值。纳秒时间戳满足这一点、零 IO、零 schema 变更。
///
/// 时钟早于 epoch（不可能，但别 panic）或超出 u64 时退回 0：那只是退化成重启即撞车的
/// 旧行为，而不是让 run 起不来。
fn entry_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
