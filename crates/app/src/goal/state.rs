//! 目标模块的进程内小状态（Qoder `ThreadSession` 上的两个字段的逐条对应）。
//!
//! | 本仓 | Qoder | 用途 |
//! | --- | --- | --- |
//! | `pending_kickoff[session]` | `pendingGoalKickoff` | `continueGoalIfIdle` 因「正在收尾 / 队列非空」延后时记下，`onTurnSettled`（本仓 [`super::stop::flush_pending_kickoff`]）再试 |
//! | `written_at[run]` | 参数 `writtenAt`（Stop hook 上下文） | 本轮开始时刻；Stop 判定据此把本轮耗时记到目标上，与库里的 `run_seconds` 记账互不影响（库那份是跨请求的累计） |
//!
//! 挂在 `AppState` 而不是进程 static：并行测试各装配一个 `SharedState`（与
//! `RunManager` / `Db` 读数同一理由）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::stop::Kickoff;

type TurnKey = (String, u64);

#[derive(Default)]
struct Inner {
    pending_kickoff: HashMap<String, Kickoff>,
    written_at: HashMap<String, Instant>,
    turn_seq: HashMap<String, u64>,
    active_turn: HashMap<String, TurnKey>,
    /// 最近一次 kickoff 建出的 run（`routes::goal` 读一次即清，见 [`super::stop::take_started_run`]）。
    started_run: HashMap<String, String>,
    /// 请求开头是否在目标模式下（Qoder hook 上下文的 `goalActive` / `goalId`），
    /// 每轮 `begin_turn` 覆盖一次。run 终态收尾与 `after_run` 用它——不能现读：
    /// `complete` 的 Stop 判定会把目标删掉，现读就会把「在目标下跑完」的 run 记成普通 run。
    goal_at_start: HashMap<String, super::stop::GoalAtStart>,
}

/// 目标槽（可克隆的句柄）。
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

    pub fn set_kickoff(&self, session_id: &str, kind: Kickoff) {
        self.lock()
            .pending_kickoff
            .insert(session_id.to_string(), kind);
    }

    pub fn take_kickoff(&self, session_id: &str) -> Option<Kickoff> {
        self.lock().pending_kickoff.remove(session_id)
    }

    pub fn clear_kickoff(&self, session_id: &str) {
        self.lock().pending_kickoff.remove(session_id);
    }

    /// 「一次请求」开始：`run_exec` 入口调用一次。
    ///
    /// 返回本轮编号与开始时刻。编号单调查询，**多轮**（同一 run 内被 Stop 判定 deny 之后
    /// 的续跑轮）各有各的编号与起点，与 Qoder 每次 `writtenAt` 新值一致。
    pub fn begin_turn(&self, session_id: &str) -> (u64, Instant) {
        let mut inner = self.lock();
        let seq = inner.turn_seq.entry(session_id.to_string()).or_insert(0);
        *seq += 1;
        let seq = *seq;
        let now = Instant::now();
        inner.written_at.insert(turn_key(session_id, seq), now);
        inner
            .active_turn
            .insert(session_id.to_string(), (session_id.to_string(), seq));
        (seq, now)
    }

    /// 记下本轮开头看到的目标（`run_exec` 取得 run 之后立刻调用，先于任何目标迁移）。
    pub fn note_goal_at_start(&self, session_id: &str, at_start: super::stop::GoalAtStart) {
        self.lock()
            .goal_at_start
            .insert(session_id.to_string(), at_start);
    }

    /// 取本轮开头看到的目标（没有记录 = 无目标）。
    pub fn goal_at_start(&self, session_id: &str) -> Option<super::stop::GoalAtStart> {
        self.lock().goal_at_start.get(session_id).cloned()
    }

    /// 收尾用毕即清：下一条请求重新取。
    pub fn clear_goal_at_start(&self, session_id: &str) {
        self.lock().goal_at_start.remove(session_id);
    }

    /// 请求结束（`run_exec` 任一路径 `return` 前）：清掉本轮的起点。
    ///
    /// 保留 `turn_seq`（单调查询不到 2^64 次，无需回收），只删不再需要的 `written_at`。
    pub fn end_turn(&self, session_id: &str) {
        let mut inner = self.lock();
        if let Some((sid, seq)) = inner.active_turn.remove(session_id) {
            inner.written_at.remove(&turn_key(&sid, seq));
        }
    }

    /// 本会话是否还有一轮在跑（`run_exec` 已进入且尚未返回）。
    //
    /// Qoder `isTurnRunning()` 的宿主对应（语义是「正在跑」，不是「没在跑」）：
    // 两个续跑入口的判据本来就不同，名字必须与判据一致。
    ///
    pub fn is_turn_running(&self, session_id: &str) -> bool {
        let g = self.lock();
        g.active_turn.contains_key(session_id)
    }

    /// 记下「这次 kickoff 真的建出了 run」。
    pub fn set_started_run(&self, session_id: &str, run_id: &str) {
        self.lock()
            .started_run
            .insert(session_id.to_string(), run_id.to_string());
    }

    /// 取走刚建出的 run id（一次性）。
    pub fn take_started_run(&self, session_id: &str) -> Option<super::stop::StartedRun> {
        self.lock()
            .started_run
            .remove(session_id)
            .map(|id| super::stop::StartedRun { id })
    }

    /// 当前请求（同一 run 内最近一次 `begin_turn`）的起点。
    pub fn current_turn_start(&self, session_id: &str) -> Option<Instant> {
        let inner = self.lock();
        let (sid, seq) = inner.active_turn.get(session_id)?;
        inner.written_at.get(&turn_key(sid, *seq)).copied()
    }
}

fn turn_key(session_id: &str, seq: u64) -> String {
    format!("{session_id}#{seq}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 请求开头的目标快照按会话覆盖，收尾取走后不再残留（Qoder hook 上下文每请求只取一次）。
    ///
    /// 反向对照：把 `clear_goal_at_start` 里的 `remove` 改成空操作 → 第二条断言红。
    #[test]
    fn 请求开头的目标快照可覆盖可清除() {
        let slot = GoalSlot::new();
        assert!(slot.goal_at_start("s1").is_none());
        slot.note_goal_at_start(
            "s1",
            super::super::stop::GoalAtStart {
                active: true,
                status: Some("active".into()),
                goal_id: Some("g1".into()),
            },
        );
        let got = slot.goal_at_start("s1").expect("刚记下");
        assert!(got.active);
        assert_eq!(got.status.as_deref(), Some("active"));

        // 下一次请求开头把它覆盖成「无目标」：读到的必须是新值，而不是旧的 active。
        slot.note_goal_at_start(
            "s1",
            super::super::stop::GoalAtStart {
                active: false,
                status: None,
                goal_id: None,
            },
        );
        assert!(!slot.goal_at_start("s1").unwrap().active);

        slot.clear_goal_at_start("s1");
        assert!(slot.goal_at_start("s1").is_none());
    }
}
