//! 会话小槽：目标运行时的进程内服务句柄（一个不透明槽位）。
//!
//! # 为什么住这里而不在 `engine::goal`
//!
//! `AppState`（`platform::state`）要持有这个槽，`engine::goal` 又要读 `SharedState`。
//! 若槽的类型直接来自 `engine::goal`，装配边 `state → goal` 与使用边 `goal → state`
//! 会连成环（成环红线）。因此本模块**不依赖任何业务类型**：槽里只放
//! `Arc<dyn Any + Send + Sync>`，真实类型（`GoalService`）由 `engine::goal::service`
//! 惰性创建并解释。依赖方向只有 `state → session_slot ← goal → state`。
//!
//! 挂在 `AppState` 而不是进程 static：并行测试各装配一个 `SharedState`（与 `RunManager`
//! / `Db` 读数同一理由），每个实例有自己的一份服务实例，互不串台。

use std::any::Any;
use std::sync::{Arc, OnceLock};

/// 不透明载荷：写入方与读取方约定好真实类型（由 `engine::goal::service` 解释）。
pub type Payload = Arc<dyn Any + Send + Sync>;

/// 会话小槽（可克隆的句柄）。
///
/// 只有一个 `OnceLock` 槽：目标运行时是「每装配一份 `AppState` 一个共享实例」，
/// 首次 `engine::goal::service` 调用时惰性创建，此后所有调用共享同一个 `Arc`。
/// 旧 Qoder 版的四张表（pending_kickoff / active_turn / started_run / goal_at_start）
/// 已随旧实现删除——新运行时的状态住在 `GoalService` 自己的 per-session 表里。
#[derive(Default)]
pub struct GoalSlot {
    service: OnceLock<Payload>,
}

impl std::fmt::Debug for GoalSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalSlot")
            .field("initialized", &self.service.get().is_some())
            .finish()
    }
}

impl GoalSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// 服务槽：`engine::goal::service` 经 `get_or_init` 惰性创建并读回同一个实例。
    pub fn service_slot(&self) -> &OnceLock<Payload> {
        &self.service
    }
}

/// 活跃待办提醒槽（一个不透明槽位）。
///
/// 与 [`GoalSlot`] 同一理由：`AppState`（`platform::state`）要持有它，真实类型
/// （`engine::todo::ActiveTodoStore`）住在 `engine` 里。槽里只放
/// `Arc<dyn Any + Send + Sync>`，由 `engine::todo` 惰性创建并解释，依赖方向保持
/// `state → session_slot ← engine::todo → state`（不成环）。
#[derive(Default)]
pub struct TodoSlot {
    store: OnceLock<Payload>,
}

impl std::fmt::Debug for TodoSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TodoSlot")
            .field("initialized", &self.store.get().is_some())
            .finish()
    }
}

impl TodoSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// 存储槽：`engine::todo::active_todo_store` 经 `get_or_init` 惰性创建并读回同一个实例。
    pub fn store_slot(&self) -> &OnceLock<Payload> {
        &self.store
    }
}
