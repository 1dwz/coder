//! 会话小槽：一次请求/一轮的进程内小状态（Qoder ThreadSession 上几个字段的宿主形态）。
//!
//! | 本仓 | Qoder | 用途 |
//! | --- | --- | --- |
//! | `pending_kickoff[session]` | `pendingGoalKickoff`（布尔） | `continueGoalIfIdle` 因「正在收尾 / 队列非空」延后时记下，`onTurnSettled` 再试；载荷是不透明值，由 `goal` 侧解释 |
//! | `active_turn[session]` | `isTurnRunning()` | 本会话是否有一轮正在跑（收尾挂起/续跑让位用它） |
//! | `goal_at_start[session]` | hook 上下文的 `goalActive` / `goalId` | 请求开头是否在目标模式下；收尾与记账只能读这一份快照 |
//! | `started_run[session]` | `startGoalKickoff` 的返回值 | 最近一次 kickoff 建出的 run（命令回执据此回 202） |
//!
//! 挂在 `AppState` 而不是进程 static：并行测试各装配一个 `SharedState`（与
//! `RunManager` / `Db` 读数同一理由）。
//!
//! **本文件是通用小槽，不认识 `goal` 的任何业务类型**（载荷都是 `Arc<dyn Any>`，语义由
//! `goal` 侧在 `goal/state.rs` 里解释）：`state` 是进程装配层，`goal` 要往这里存东西，
//! 若小槽住在 `goal` 里，`state -> goal`（装配引用）与 `goal -> state` 就会连成环（`archAcyclic` 门禁）。
//! 因此它住在仓库根的独立模块里，**两个方向都不依赖**：`state -> session_slot <- goal`，
//! `state` 与 `goal` 之间只剩 `goal -> state` 这一条合法方向。

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// 不透明载荷：写入方与读取方约定好真实类型（由 `goal` 侧转换）。
pub type Payload = Arc<dyn Any + Send + Sync>;

#[derive(Default)]
struct Inner {
    pending_kickoff: HashMap<String, Payload>,
    active_turn: HashSet<String>,
    started_run: HashMap<String, String>,
    goal_at_start: HashMap<String, Payload>,
}

/// 会话小槽（可克隆的句柄）。
#[derive(Clone, Default)]
pub struct GoalSlot {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for GoalSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("GoalSlot")
            .field("pending_kickoff", &inner.pending_kickoff.len())
            .field("active_turn", &inner.active_turn.len())
            .finish()
    }
}

impl GoalSlot {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 记下「下一次空闲时要补跑一轮」（载荷不透明，见 `goal/state.rs`）。
    pub fn set_kickoff(&self, session_id: &str, payload: Payload) -> bool {
        self.lock()
            .pending_kickoff
            .insert(session_id.to_string(), payload)
            .is_none()
    }

    /// 取走挂起的续跑（一次性）。
    ///
    /// 一次性的**断言**住在 `goal::state::tests::类型表往返`（走生产封装，判据一样且在真实路径上）；
    /// 端到端在场者是 `goal::tests::收尾窗口内的续跑被挂起后再放行`（收尾段登记、放行时取走）。
    pub fn take_kickoff(&self, session_id: &str) -> Option<Payload> {
        self.lock().pending_kickoff.remove(session_id)
    }

    pub fn clear_kickoff(&self, session_id: &str) {
        self.lock().pending_kickoff.remove(session_id);
    }

    /// 「一次请求」开始：`run_exec` 入口调用一次，标记本会话有一轮在跑。
    pub fn begin_turn(&self, session_id: &str) {
        self.lock().active_turn.insert(session_id.to_string());
    }

    /// 记下请求开头看到的目标（`spawn_run` 注册活跃位时调用，先于任何目标迁移）。
    pub fn note_goal_at_start(&self, session_id: &str, snapshot: Payload) {
        self.lock()
            .goal_at_start
            .insert(session_id.to_string(), snapshot);
    }

    /// 取请求开头看到的目标（没有记录 = 无目标）。
    pub fn goal_at_start(&self, session_id: &str) -> Option<Payload> {
        self.lock().goal_at_start.get(session_id).cloned()
    }

    /// 收尾用毕即清：下一条请求重新取。
    ///
    /// 覆盖语义由 `goal::state::tests::类型表往返` 隔着生产封装覆盖。
    pub fn clear_goal_at_start(&self, session_id: &str) {
        self.lock().goal_at_start.remove(session_id);
    }

    /// 请求结束（`run_exec` 任一路径 `return` 前）：清掉「本轮在跑」标记。
    pub fn end_turn(&self, session_id: &str) {
        self.lock().active_turn.remove(session_id);
    }

    /// 本会话是否还有一轮在跑（`run_exec` 已进入且尚未返回）。
    ///
    /// Qoder `isTurnRunning()` 的宿主对应（语义是「正在跑」，不是「没在跑」）。
    pub fn is_turn_running(&self, session_id: &str) -> bool {
        self.lock().active_turn.contains(session_id)
    }

    /// 记下「这次 kickoff 真的建出了 run」。
    pub fn set_started_run(&self, session_id: &str, run_id: &str) {
        self.lock()
            .started_run
            .insert(session_id.to_string(), run_id.to_string());
    }

    /// 取走刚建出的 run id（一次性：命令回执只该回 202 一次）。
    ///
    /// 「只能取走一次」的断言住在 `goal::state::tests::类型表往返`（走生产这层薄封装，
    /// 判据一样且在真实路径上），本文件不再重复一份。
    pub fn take_started_run(&self, session_id: &str) -> Option<String> {
        self.lock().started_run.remove(session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一次请求结束时清「本轮在跑」标记；会话之间互不影响。
    ///
    /// 反向对照：`end_turn` 不清 `active_turn` → 第二条断言红；把 `is_turn_running` 换成
    /// 不按会话过滤的判据（恒返回 `!active_turn.is_empty()`）→ 最后一条红。
    #[test]
    fn 请求结束清本轮起点且跨会话隔离() {
        let slot = GoalSlot::new();
        slot.begin_turn("s1");
        assert!(slot.is_turn_running("s1"));
        slot.end_turn("s1");
        assert!(!slot.is_turn_running("s1"));
        slot.begin_turn("s1");
        assert!(slot.is_turn_running("s1"));
        assert!(!slot.is_turn_running("s2"));
    }
}
