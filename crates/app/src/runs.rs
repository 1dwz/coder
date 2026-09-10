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
        Self { db, active: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// 创建任务并入库（pending）。同 session 已有活跃 run → Err。
    /// 注意：此处**不**注册内存 entry——由执行入口 run_chat/run_subagent 的
    /// `ensure_active` 注册，保证「已注册 = 正在执行」判定唯一且简单。
    pub fn create(&self, session_id: &str, user_content: &str) -> anyhow::Result<Run> {
        self.create_with_role(session_id, user_content, None)
    }

    /// 带角色创建任务：`role` 落 runs 表，恢复/续跑与子代理重试都沿用同一角色。
    pub fn create_with_role(
        &self,
        session_id: &str,
        user_content: &str,
        role: Option<&str>,
    ) -> anyhow::Result<Run> {
        if let Ok(Some(r)) = self.db.latest_run(session_id) {
            if r.status == "pending" || r.status == "running" {
                return Err(anyhow::anyhow!("该会话已有任务在运行中（{}），请等待完成或取消后再发送", r.id));
            }
        }
        self.db.create_run(session_id, user_content, role)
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
            RunEntry { session_id: session_id.to_string(), bcast: bcast.clone(), cancel: cancel_tx },
        );
        Some(RunSink { run_id: run_id.to_string(), bcast, cancel: cancel_rx, db: self.db.clone() })
    }

    /// 实时订阅（SSE 增量段）；无活跃 entry（未启动或已结束）→ None。
    pub fn subscribe(&self, run_id: &str) -> Option<broadcast::Receiver<BcastItem>> {
        let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        map.get(run_id).map(|e| e.bcast.subscribe())
    }

    pub fn is_active(&self, run_id: &str) -> bool {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).contains_key(run_id)
    }

    /// 协作式取消。活跃 entry 存在 → 发信号；否则（pending 未启动/已终态）直接落终态 cancelled（幂等，仅覆盖非终态）。
    pub fn request_cancel(&self, run_id: &str) -> bool {
        let signalled = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.get(run_id).map(|e| e.cancel.send(true).is_ok()).unwrap_or(false)
        };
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
        self.active.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id);
    }

    /// 删除会话级联：请求取消该会话所有活跃任务。DB 行删除由 db::delete_session 负责。
    pub fn cancel_session_runs(&self, session_id: &str) {
        let ids: Vec<String> = {
            let map = self.active.lock().unwrap_or_else(|e| e.into_inner());
            map.iter().filter(|(_, e)| e.session_id == session_id).map(|(k, _)| k.clone()).collect()
        };
        for id in ids {
            self.request_cancel(&id);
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
}

impl RunSink {
    /// 写事件日志 → 更新 phase → 广播。仅 DB 故障返回 false（触发任务终止）；否则恒成功。
    pub fn emit(&self, ev: &ChatEvent) -> bool {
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
}