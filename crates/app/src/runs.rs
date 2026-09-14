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
use crate::db::{Db, Run};

/// 活跃任务的广播容量（条）。事件量小（无 delta 逐字，按 LLM chunk），512 足够承接秒级流量；
/// 即使溢出，订阅端有 DB 重放兜底，不会丢事件。
const BROADCAST_CAPACITY: usize = 512;

/// 广播载荷：事件 seq + 展平 JSON（ChatEvent + seq 字段），SSE 可直接透传。
pub type BcastItem = (i64, String);

pub struct RunManager {
    db: Db,
    active: Arc<Mutex<HashMap<String, RunEntry>>>,
}

struct RunEntry {
    session_id: String,
    bcast: broadcast::Sender<BcastItem>,
    cancel: watch::Sender<bool>,
}

impl RunManager {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            active: Arc::new(Mutex::new(HashMap::new())),
        }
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
        map.insert(
            run_id.to_string(),
            RunEntry {
                session_id: session_id.to_string(),
                bcast: bcast.clone(),
                cancel: cancel_tx,
            },
        );
        Some(RunSink {
            run_id: run_id.to_string(),
            bcast,
            cancel: cancel_rx,
            db: self.db.clone(),
            last_error: Arc::new(Mutex::new(None)),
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
        })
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
}
