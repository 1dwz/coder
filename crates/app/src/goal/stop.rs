//! Qoder Goal 的循环驱动：**Stop hook**（`nRo`/`iRo`）与 **idle 续跑**（`continueGoalIfIdle`）。
//!
//! 逆向原文见 `docs/DESIGN-goal-qoder.md` §4。两个入口的判据不同，必须先分清：
//!
//! | 入口 | Qoder | 什么时候用 | 注入什么 |
//! | --- | --- | --- | --- |
//! | Stop 判定（本文件 [`stop_decision`]） | `goal-loop-stop` → `nRo` | **一次用户请求**要以 finish_task/正文收尾时 | 续跑提示（按 cadence 选模板）；动作 `deny` = 同一请求内继续 |
//! | idle 续跑（[`continue_if_idle`] / [`flush_pending_kickoff`]） | `continueGoalIfIdle` | SDK `set_goal` / `resume_goal` 之后、收尾完成时（`onTurnSettled`） | kickoff 正文（`vwt`）或 `/goal resume` 的 `Goal resumed.` 正文 |
//!
//! 本仓与 Qoder 的 turn 口径对应关系：Qoder 的 turn = 模型一次回答 + 工具调用，同一用户请求
//! 内可多次 `deny` 续跑；本仓同构 = `run_exec` 的一次循环迭代（一个请求 + 它的工具调用），
//! 一个 run 可经本文件 `deny` 复核多次后决定是否 `deny` 续跑（不调用 `finish_task`）。
//! 目标收尾的顶层：`deny` 之后**不退出 run**，继续下一轮；`allow` 才走收尾。
//!
//! # `deny` 的注入通道（宿主差异，语义不变）
//!
//! Qoder 把 `modelInjection` 作为**下一轮 continuation 消息**重新提交（`retryAsStopHook`）。
//! 本仓没有独立的 hook 队列，等价做法是在下一轮请求之前 push 一条 user 消息（`isMeta`
//! 语义由前缀 [`crate::goal::is_goal_prompt`] 承担）。因此这里的返回值是
//! 「给循环的下一条 user 文本」+「是否继续」+「留痕载荷」。

use crate::db::{SessionGoal, GOAL_STATUS_ACTIVE};
use crate::runs::RunSink;
use crate::state::SharedState;

use super::manager::{self, Origin};
use super::prompt::Cadence;

/// Stop 判定的动作（Qoder `decision`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAction {
    /// 正常收尾（无目标 / 目标已停 / 轮次用尽被自动暂停 / 刚标完成）。
    Allow,
    /// 目标仍 active：不收尾，注入 `text` 继续。
    Deny,
}

/// 一次 Stop 判定的完整结果（落进 `goal_stop_decision` 遥测）。
#[derive(Debug, Clone)]
pub struct StopDecision {
    pub action: StopAction,
    /// Qoder `reason`：`completed` / `paused` / `<halted status>` / `safety_limit` /
    /// `active_continue`（allow 分支填 Qoder 的文案）。
    pub reason: String,
    /// 给下一次请求的 user 文本（仅 `Deny`）。
    pub injection: Option<String>,
    /// `none` / `turn_limit` / `wrap_up` / `full` / `sparse`（Qoder `continuationKind`）。
    pub continuation_kind: &'static str,
    pub turns_used: i64,
    pub max_turns: i64,
    pub time_used_seconds: i64,
    pub turn_limit_reached: bool,
    pub goal_id: Option<String>,
}

/// 读一次目标并在 `Stop` 边界判定（Qoder `nRo` 的逐条对应）。
///
/// 调用方：`run_exec` 在**本请求以 finish_task / 正文收尾之前**调用；`Allow` 才真正收尾。
///
/// 每个分支的副作用与 Qoder 一致：
/// - 无目标 → `Allow`（`{decision:"allow"}`）；
/// - `complete` → **删除目标**（`clearGoal({reason:"completed"})`）后 `Allow`；
/// - `paused` / `blocked` / `usage_limited` / `budget_limited` → `Allow`（`Goal halted: <status>`）；
/// - `active` → `recordTurn()`，用满硬上限则 `pauseForSafetyLimit()` 后 `Allow`；
///   否则 `Deny` + 按 cadence 选的续跑提示。
///
/// `written_at`（Qoder `timeUsedSeconds`）：调用方传本轮已走过的时长，用于
/// 「本请求恰好在 hard limit 处收尾」时把最后一段记进 `time_used_seconds`（Qoder
/// `pauseForSafetyLimit` 里的 `wallClockDeltaSeconds()`）。
pub fn stop_decision(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    written_at: Option<std::time::Instant>,
) -> StopDecision {
    let decision = decide(state, session_id, sink, written_at);
    emit_stop_decision(sink, &decision);
    decision
}

fn decide(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    written_at: Option<std::time::Instant>,
) -> StopDecision {
    let goal = match manager::refresh(&state.db, session_id) {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!(session = %session_id, "Stop 判定读取目标失败，按无目标处理: {e:#}");
            None
        }
    };
    let Some(goal) = goal else {
        return allow("no_goal", None);
    };
    let snapshot = |action: StopAction, reason: String, kind: &'static str| StopDecision {
        action,
        reason,
        injection: None,
        continuation_kind: kind,
        turns_used: goal.turns_used,
        max_turns: goal.max_turns,
        time_used_seconds: goal.time_used_display(),
        turn_limit_reached: goal.turns_exhausted(),
        goal_id: Some(goal.goal_id.clone()),
    };
    match goal.status.as_str() {
        GOAL_STATUS_ACTIVE => {}
        crate::db::GOAL_STATUS_COMPLETE => {
            if let Err(e) = manager::clear_goal(
                &state.db,
                session_id,
                Origin::new(manager::TRIGGER_STOP_HOOK, "completed"),
            ) {
                tracing::warn!(session = %session_id, "目标完成后删除失败: {e:#}");
            }
            super::emit_updated(sink, None);
            return snapshot(
                StopAction::Allow,
                "Goal completed via update_goal tool".to_string(),
                "none",
            );
        }
        crate::db::GOAL_STATUS_PAUSED => {
            return snapshot(StopAction::Allow, "Goal paused by user".to_string(), "none")
        }
        other => return snapshot(StopAction::Allow, format!("Goal halted: {other}"), "none"),
    }
    // active：先计一轮（Qoder `i.recordTurn()`），再判硬上限。
    if let Ok(Some(change)) = manager::record_turn(&state.db, session_id) {
        if let Some(g) = &change.goal {
            super::emit_updated(sink, Some(g));
        }
    }
    let goal = match manager::refresh(&state.db, session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return allow("no_goal", None),
        Err(e) => {
            tracing::warn!(session = %session_id, "Stop 判定复读目标失败，按无目标处理: {e:#}");
            return allow("no_goal", None);
        }
    };
    if goal.turns_exhausted() {
        // 本请求最后一段耗时先记上（Qoder `pauseForSafetyLimit` 的 wallClockDeltaSeconds）。
        if let Some(start) = written_at {
            let _ = manager::account_wall_clock(&state.db, session_id, start);
        }
        if let Ok(Some(change)) = manager::pause_for_safety_limit(&state.db, session_id) {
            super::emit_updated(sink, change.goal.as_ref());
        }
        let paused = manager::refresh(&state.db, session_id)
            .ok()
            .flatten()
            .unwrap_or(goal);
        return StopDecision {
            action: StopAction::Allow,
            reason: format!(
                "Goal auto-paused after reaching the hard turn limit ({} turns). Use /goal resume to continue.",
                paused.max_turns
            ),
            injection: None,
            continuation_kind: "none",
            turns_used: paused.turns_used,
            max_turns: paused.max_turns,
            time_used_seconds: paused.time_used_display(),
            turn_limit_reached: true,
            goal_id: Some(paused.goal_id),
        };
    }
    let (kind, text) = super::turn_prompt(&goal);
    StopDecision {
        action: StopAction::Deny,
        reason: String::from("Goal still active - model has not called update_goal(status=\"complete\")")
            .to_string(),
        injection: Some(text),
        continuation_kind: kind.as_str(),
        turns_used: goal.turns_used,
        max_turns: goal.max_turns,
        time_used_seconds: goal.time_used_display(),
        turn_limit_reached: goal.turns_exhausted(),
        goal_id: Some(goal.goal_id),
    }
}

fn allow(reason: &str, goal_id: Option<String>) -> StopDecision {
    StopDecision {
        action: StopAction::Allow,
        reason: reason.to_string(),
        injection: None,
        continuation_kind: "none",
        turns_used: 0,
        max_turns: 0,
        time_used_seconds: 0,
        turn_limit_reached: false,
        goal_id,
    }
}

/// 本次请求是否可能被 Stop 判定拦下（`run_exec` 在收尾前据此决定要不要问）。
///
/// 只看「有 active 目标」：目标在 `complete` / `paused` 等状态时也要问一次（complete 需要
/// 借这一次删除目标、其余状态需要落 `goal_stop_decision` 遥测）。
pub fn has_goal(state: &SharedState, session_id: &str) -> bool {
    matches!(manager::refresh(&state.db, session_id), Ok(Some(_)))
}

/// 目标仍会驱动续跑吗（通知静音等旁路判据；Qoder `isGoalActive` 且轮次未用尽）。
pub fn will_continue(db: &crate::db::Db, session_id: &str) -> bool {
    match manager::refresh(db, session_id) {
        Ok(Some(goal)) => goal.is_active() && !goal.turns_exhausted(),
        _ => false,
    }
}

/// 留痕：`goal_stop_decision` 遥测（Qoder `zme` 的字段逐条对应）。
fn emit_stop_decision(sink: &RunSink, d: &StopDecision) {
    let decision = match d.action {
        StopAction::Allow => "allow",
        StopAction::Deny => "deny",
    };
    tracing::info!(
        goal_id = ?d.goal_id,
        goal_status = ?d.goal_id.as_ref().map(|_| if d.action == StopAction::Deny { "active" } else { "final" }),
        goal_stop_decision = decision,
        goal_stop_reason = %d.reason,
        goal_continuation_kind = d.continuation_kind,
        goal_turns_used = d.turns_used,
        goal_max_turns = d.max_turns,
        goal_time_used_seconds = d.time_used_seconds,
        goal_turn_limit_reached = d.turn_limit_reached,
        "goal_stop_decision"
    );
    let _ = sink;
}

/// 目标变更留痕：`goal_state_changed` 遥测（Qoder `lie` 的字段逐条对应）。
pub fn emit_state_changed(change: &manager::GoalChange, turn_budget_extended: bool) {
    let status = change
        .goal
        .as_ref()
        .map(|g| g.status.clone())
        .unwrap_or_else(|| "cleared".to_string());
    let goal_id = change.goal.as_ref().map(|g| g.goal_id.clone());
    tracing::info!(
        goal_id = ?goal_id,
        goal_action = change.action,
        goal_previous_status = ?change.previous_status,
        goal_status = %status,
        goal_trigger_source = change.trigger,
        goal_reason = change.reason,
        goal_turns_used = change.goal.as_ref().map(|g| g.turns_used).unwrap_or_default(),
        goal_max_turns = change.goal.as_ref().map(|g| g.max_turns).unwrap_or_default(),
        goal_time_used_seconds = change
            .goal
            .as_ref()
            .map(SessionGoal::time_used_display)
            .unwrap_or_default(),
        goal_turn_budget_extended = turn_budget_extended,
        "goal_state_changed"
    );
}

// ---------------------------------------------------------------------------
// idle 续跑（Qoder `continueGoalIfIdle` / `flushPendingGoalKickoff` / `startGoalKickoff`）
// ---------------------------------------------------------------------------

/// 挂起原因（Qoder `pendingGoalKickoff`）：本轮正在收尾或队列有用户任务，延后到下一次 flush。
///
/// 挂在 `SharedState` 的目标槽上（按会话），进程内唯一。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kickoff {
    /// 目标设置/替换后立刻开跑：正文 = `/goal <objective>`（Qoder `startGoalAsTurn` 的 prompt）。
    Goal,
    /// 恢复后立刻开跑：正文 = `Goal resumed.`（Qoder `pud` 提交的正文）。
    Resume,
}


/// Qoder `pendingGoalKickoff` 只挂起、不带正文版本：flush 时按 `Goal` + `vwt` 重试
/// （Qoder `startGoalKickoff` 的唯一版本）。
fn continue_if_idle_with(
    state: &SharedState,
    session_id: &str,
    kickoff: Kickoff,
    slash_body: bool,
) -> bool {
    let Ok(goal) = manager::refresh(&state.db, session_id) else {
        tracing::warn!(session = %session_id, "续跑判定前读取目标失败，跳过");
        return false;
    };
    let Some(goal) = goal else {
        state.goal.clear_kickoff(session_id);
        return false;
    };
    if !goal.is_active() {
        state.goal.clear_kickoff(session_id);
        return false;
    }
    let running = state.goal.is_turn_running(session_id);
    let finishing = state.runs.active_run_for_session(session_id).is_some();
    if running || finishing {
        // Qoder：`isTurnRunning()` → return（本轮结束时 Stop hook 接管）；
        //        `isTurnFinishing()` → 挂起，延后到 `onTurnSettled` 再试。
        if !running {
            state.goal.set_kickoff(session_id, kickoff);
        }
        return false;
    }
    state.goal.clear_kickoff(session_id);
    let now = crate::clock::now_rfc3339();
    let text = match (kickoff, slash_body) {
        (Kickoff::Resume, _) => super::prompt::resumed(&goal, &now),
        (Kickoff::Goal, true) => super::prompt::slash_set(&goal, &now),
        (Kickoff::Goal, false) => super::prompt::kickoff(&goal, &now),
    };
    start_kickoff(state, session_id, &goal, &text)
}

/// `startGoalKickoff(goal)`：构造下一轮正文并建 run。
///
/// 正文三版（Qoder 同名三处）：`Goal`+`vwt` → 设置后的第一轮；`Goal`+`dud` → `/goal` 命令
/// 的第一轮（少 `credits budget:` 段）；`Resume` → `Goal resumed. …`（恢复后）。都以 `isMeta`
/// 语义（前缀）注入。
fn start_kickoff(
    state: &SharedState,
    session_id: &str,
    goal: &SessionGoal,
    text: &str,
) -> bool {
    // 与 DB 的唯一部分索引同一判据：出向广播按会话取 entry，两条并存会把事件送错 run。
    if state.runs.active_run_for_session(session_id).is_some() {
        tracing::info!(session = %session_id, "会话已有活跃 run，本轮 kickoff 让位");
        return false;
    }
    let run = match state.runs.create_with_images(session_id, &text, None) {
        Ok(run) => run,
        Err(e) => {
            tracing::info!(session = %session_id, "续跑建 run 失败（并发抢活跃位等正常竞态）: {e}");
            return false;
        }
    };
    if !state.runs.spawn_run(&run.id) {
        state.db.finish_run_or_log(
            &run.id,
            "error",
            Some("目标续跑的启动回调未登记（宿主装配不完整），本轮未执行"),
        );
        state.runs.finish(&run.id);
        return false;
    }
    state.goal.set_started_run(session_id, &run.id);
    tracing::info!(session = %session_id, run = %run.id, goal = %goal.goal_id, "目标续跑已开始");
    true
}

/// 最近一次成功建出的 kickoff run id（`routes::goal` 据此回 202 并让前端切到新 run）。
///
/// 记在 [`super::state::GoalSlot`] 而不是「事后查会话的活跃 run」：忙碌时命令同样有活跃 run，
/// 事后查会把「没有建 run」误报成「建了 run」（HTTP 202 + 前端跳转），而那条 run 是用户的。
#[derive(Debug, Clone)]
pub struct StartedRun {
    pub id: String,
}

/// 取走并清空「刚刚建出的 kickoff run」（一次性，只属于这条命令的回执）。
pub fn take_started_run(state: &SharedState, session_id: &str) -> Option<StartedRun> {
    state.goal.take_started_run(session_id)
}

/// `flushPendingGoalKickoff`（`onTurnSettled` 时调用）：仅当确实挂起过才重试。
pub fn flush_pending_kickoff(state: &SharedState, session_id: &str) {
    let Some(kickoff) = state.goal.take_kickoff(session_id) else {
        return;
    };
    continue_if_idle_with(state, session_id, kickoff, false);
}

/// 设置/恢复目标**之后**立刻判定（Qoder `setGoal` / `resumeGoal` 末尾的 `continueGoalIfIdle()`）。
pub fn kickoff_now(state: &SharedState, session_id: &str, kickoff: Kickoff) -> bool {
    continue_if_idle_with(state, session_id, kickoff, false)
}

/// `/goal <objective>` 的首轮：正文用 `dud` 版本（无 `credits budget:` 段），其余与
/// [`kickoff_now`] 同（空闲才建 run；本轮在跑时由 Stop 判定接管）。
pub fn kickoff_now_slash(
    state: &SharedState,
    session_id: &str,
    goal: &SessionGoal,
    slash_body: bool,
) -> bool {
    if state.goal.is_turn_running(session_id)
        || state.runs.active_run_for_session(session_id).is_some()
    {
        return false;
    }
    let now = crate::clock::now_rfc3339();
    let text = if slash_body {
        super::prompt::slash_set(goal, &now)
    } else {
        super::prompt::kickoff(goal, &now)
    };
    start_kickoff(state, session_id, goal, &text)
}

/// Qoder `isTurnFinishing()` 的宿主入口：本轮已结束但 run 仍活跃（`finalize_run` 窗口）
/// 时记挂起，由 [`flush_pending_kickoff`] 放行；其它情况按 [`kickoff_now`] 处理。
pub fn kickoff_or_defer(state: &SharedState, session_id: &str, kickoff: Kickoff) {
    if !state.goal.is_turn_running(session_id)
        && state.runs.active_run_for_session(session_id).is_some()
    {
        state.goal.set_kickoff(session_id, kickoff);
        return;
    }
    continue_if_idle_with(state, session_id, kickoff, false);
}

/// 启动恢复：Qoder 没有重启后自动续跑（见 `docs/DESIGN-goal-qoder.md` §4.5），
/// 本仓保留同样的结论——只能由 Stop 判定或显式 `/goal resume` 驱动。
pub fn resume_active_goals(_state: &SharedState) {}
