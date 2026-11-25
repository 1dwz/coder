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
}

fn turn_key(session_id: &str, seq: u64) -> String {
    format!("{session_id}#{seq}")
}
