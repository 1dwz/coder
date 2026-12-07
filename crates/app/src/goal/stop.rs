//! Qoder Goal 的循环驱动：**Stop hook**（`nRo`/`iRo`）与 **idle 续跑**（`continueGoalIfIdle`）。
//!
//! 逆向原文见 `docs/DESIGN-goal-qoder.md` §4。两个入口的判据不同，必须先分清：
//!
//! | 入口 | Qoder | 什么时候用 | 注入什么 |
//! | --- | --- | --- | --- |
//! | Stop 判定（本文件 [`stop_decision`]） | `goal-loop-stop` → `nRo` | **一次用户请求**要以 finish_task/正文收尾时 | 续跑提示（按 cadence 选模板）；动作 `deny` = 同一请求内继续 |
//! | idle 续跑（[`kickoff_now`] / [`kickoff_now_slash`] / [`kickoff_or_defer`] / [`take_pending_kickoff`] + [`start_pending_kickoff`]） | `continueGoalIfIdle` | 设置/恢复目标之后、收尾完成时（`onTurnSettled`） | kickoff 正文（`vwt` / `dud`）或 `/goal resume` 的 `Goal resumed.` 正文 |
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
pub use super::state::Kickoff;

/// Stop 判定的动作（Qoder `decision`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAction {
    /// 正常收尾（无目标 / 目标已停 / 轮次用尽被自动暂停 / 刚标完成）。
    Allow,
    /// 目标仍 active：不收尾，注入 `text` 继续。
    Deny,
}

/// 一次 Stop 判定的完整结果（落进 `goal_stop_decision` 遥测）。
///
/// 字段按 Qoder `nRo` 返回的两个东西拆开：`action` / `injection` 是 hook 契约（`decision` /
/// `modelInjection`），其余是同一个 hook 调 `zme` 留痕时的载荷（`status` / `reason` /
/// `continuationKind` / 三项计数）。两者不得互相顶替。
/// Stop hook 的 5 条 `reason` 原文（Qoder `nRo/…` 的返回值；`docs/goal-templates.json` 的 `stop_*` 键
/// 由 `stop判定文案逐字等于原文` 逐字校验）。`N turns` 在 [`REASON_AUTO_PAUSED`] 里是占位符。
pub const REASON_COMPLETE: &str = "Goal completed via update_goal tool";
pub const REASON_PAUSED: &str = "Goal paused by user";
pub const REASON_HALTED_PREFIX: &str = "Goal halted: ";
pub const REASON_AUTO_PAUSED: &str =
    "Goal auto-paused after reaching the hard turn limit (N turns). Use /goal resume to continue.";
pub const REASON_STILL_ACTIVE: &str =
    "Goal still active - model has not called update_goal(status=\"complete\")";
#[derive(Debug, Clone)]
pub struct StopDecision {
    pub action: StopAction,
    /// Qoder hook 的 `reason`（原文，也是调用方/模型看到的文案；**不是**遥测的 `goal_stop_reason`）：
    /// `Goal completed via update_goal tool` / `Goal paused by user` / `Goal halted: <status>` /
    /// `Goal auto-paused after reaching the hard turn limit (N turns). Use /goal resume to continue.` /
    /// `Goal still active - model has not called update_goal(status="complete")`。
    ///
    /// 本仓没有第二处消费者（hook 返回值由 `action` / `injection` 表达），只做诊断留档。
    #[allow(dead_code)]
    pub reason: String,
    /// 遥测 `goal_stop_reason`（Qoder `zme` 的 `reason`）：`completed` / `paused` / `<halted status>` /
    /// `safety_limit` / `active_continue`——与 [`Self::reason`] 是两个字段，不得混用。
    pub reason_code: &'static str,
    /// 给下一次请求的 user 文本（仅 `Deny`）。
    pub injection: Option<String>,
    /// `none` / `turn_limit` / `wrap_up` / `full` / `sparse`（Qoder `continuationKind`）。
    pub continuation_kind: &'static str,
    pub turns_used: i64,
    pub max_turns: i64,
    pub time_used_seconds: i64,
    /// Qoder `zme.turnLimitReached`：`jne(turnsUsed, maxTurns)`——**allow 分支也照算**
    /// （`paused` 写在 `turnsUsed == maxTurns` 时该字段为 `true`）。
    pub turn_limit_reached: bool,
    /// Qoder `zme.status`：每个分支显式写死的状态字面量（不按既有目标现推——
    /// complete 分支此刻目标已被删除，现推会得到 `final`）。
    pub status: &'static str,
    pub goal_id: Option<String>,
    /// Qoder 只在**有目标**时调 `zme`：无目标分支不发遥测。
    pub emitted: bool,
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
    // 总开关关掉 = 整个目标能力关闭：**续跑也必须停**。
    //
    // 判据只有 `super::enabled` 一处（工具下发与用户命令都问它，见它的文档）。
    // 少了这一句，用户在设置里关掉目标功能之后，已 active 的那个目标仍会一轮接一轮
    // 被 deny 续跑——开关看起来完全没生效，而每一轮都在花钱（2026-12 审查发现）。
    //
    // 关掉后**不改库里的目标**：暂停与清除仍是用户的动作（`关闭功能后仍可暂停与清除`），
    // 这里只回答「这次收尾放不放行」。
    if !super::enabled(&state.db) {
        return allow(None);
    }
    let goal = match manager::refresh(&state.db, session_id) {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!(session = %session_id, "Stop 判定读取目标失败，按无目标处理: {e:#}");
            None
        }
    };
    let Some(goal) = goal else {
        // Qoder `nRo`：无目标时直接 `{decision:"allow"}`，**不发** `goal_stop_decision`。
        return allow(None);
    };
    // Qoder 在进入状态分支**之前**取一次 `hardTurnLimit()`，之后每个分支都用它。
    let hard_limit = goal.max_turns;
    let snapshot = |action: StopAction,
                    reason: String,
                    code: &'static str,
                    kind: &'static str,
                    status: &'static str| StopDecision {
        action,
        reason,
        reason_code: code,
        injection: None,
        continuation_kind: kind,
        turns_used: goal.turns_used,
        max_turns: hard_limit,
        time_used_seconds: goal.time_used_display(),
        turn_limit_reached: over_limit(goal.turns_used, hard_limit),
        status,
        goal_id: Some(goal.goal_id.clone()),
        emitted: true,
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
                REASON_COMPLETE.to_string(),
                "completed",
                "none",
                "complete",
            );
        }
        crate::db::GOAL_STATUS_PAUSED => {
            return snapshot(
                StopAction::Allow,
                REASON_PAUSED.to_string(),
                "paused",
                "none",
                "paused",
            )
        }
        // blocked / usage_limited / budget_limited：遥测 reason 就是状态名本身。
        other => {
            return snapshot(
                StopAction::Allow,
                format!("{REASON_HALTED_PREFIX}{other}"),
                halted_status(other),
                "none",
                halted_status(other),
            )
        }
    }
    // active：先计一轮（Qoder `i.recordTurn()`），再判硬上限。
    //
    // 记账失败必须留痕并**降级放行**，不能静默吞掉：`Err` 时库里 `turns_used` 冻结在旧值，
    // 而下一次 `refresh`（只读）完全可能成功——于是 `over_limit` 永远 `false`，deny 一轮接一轮
    // 地续下去（每轮都在花钱），事后连「为什么没触顶」都查不到。旧写法
    // `if let Ok(Some(..)) = manager::record_turn(..)` 正是这种双重失败：静默 + 反向行为。
    match manager::record_turn(&state.db, session_id) {
        Ok(Some(change)) => {
            if let Some(g) = &change.goal {
                super::emit_updated(sink, Some(g));
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(session = %session_id, "目标轮次记账失败，本轮按收尾放行: {e:#}");
            return allow(None);
        }
    }
    let goal = match manager::refresh(&state.db, session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return allow(None),
        Err(e) => {
            tracing::warn!(session = %session_id, "Stop 判定复读目标失败，按无目标处理: {e:#}");
            return allow(None);
        }
    };
    if over_limit(goal.turns_used, hard_limit) {
        // 本请求最后一段耗时先记上（Qoder `pauseForSafetyLimit` 的 wallClockDeltaSeconds）。
        if let Some(start) = written_at {
            if let Err(e) = manager::account_wall_clock(&state.db, session_id, start) {
                tracing::warn!(session = %session_id, "触顶时目标墙钟记账失败: {e:#}");
            }
        }
        // 暂停失败不能静默：目标是「已经触顶但没被暂停」的状态，下一轮 Stop 还会再 deny。
        match manager::pause_for_safety_limit(&state.db, session_id) {
            Ok(Some(change)) => super::emit_updated(sink, change.goal.as_ref()),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(session = %session_id, "触顶后自动暂停失败（目标仍 active）: {e:#}")
            }
        }
        // Qoder：`getGoal() ?? n`——读不到就用触顶前那份快照。
        let after = manager::refresh(&state.db, session_id)
            .ok()
            .flatten()
            .unwrap_or(goal);
        return StopDecision {
            action: StopAction::Allow,
            reason: REASON_AUTO_PAUSED.replace("N turns", &format!("{hard_limit} turns")),
            reason_code: "safety_limit",
            injection: None,
            continuation_kind: "none",
            turns_used: after.turns_used,
            max_turns: hard_limit,
            time_used_seconds: after.time_used_display(),
            turn_limit_reached: true,
            // 状态取**真实读数**（`'static str` 限定：只区分「真的暂停了」与「仍是 active」）：
            // 暂停可能失败（库写失败 / 两次读之间被改动），那时目标仍 active、下一轮还会 deny，
            // 而遥测写死 `paused` 会把排查引向反方向（“谁又把它恢复了”）。
            status: if after.status == crate::db::GOAL_STATUS_ACTIVE {
                "active"
            } else {
                "paused"
            },
            goal_id: Some(after.goal_id),
            emitted: true,
        };
    }
    let (kind, text) = super::turn_prompt(&goal);
    StopDecision {
        action: StopAction::Deny,
        reason: REASON_STILL_ACTIVE.to_string(),
        reason_code: "active_continue",
        injection: Some(text),
        continuation_kind: kind.as_str(),
        turns_used: goal.turns_used,
        max_turns: hard_limit,
        time_used_seconds: goal.time_used_display(),
        turn_limit_reached: over_limit(goal.turns_used, hard_limit),
        status: "active",
        goal_id: Some(goal.goal_id),
        emitted: true,
    }
}

/// `blocked` / `usage_limited` / `budget_limited` 的遥测 `reason` 与 `status`：Qoder 两者都填状态名。
fn halted_status(status: &str) -> &'static str {
    match status {
        crate::db::GOAL_STATUS_BLOCKED => "blocked",
        crate::db::GOAL_STATUS_USAGE_LIMITED => "usage_limited",
        crate::db::GOAL_STATUS_BUDGET_LIMITED => "budget_limited",
        _ => "unknown",
    }
}

/// Qoder 无目标时的 `{decision:"allow"}`：不带任何目标字段，也不发 `goal_stop_decision`。
fn allow(goal_id: Option<String>) -> StopDecision {
    StopDecision {
        action: StopAction::Allow,
        reason: String::new(),
        reason_code: "",
        injection: None,
        continuation_kind: "none",
        turns_used: 0,
        max_turns: 0,
        time_used_seconds: 0,
        turn_limit_reached: false,
        status: "none",
        goal_id,
        emitted: false,
    }
}

/// 本次请求是否可能被 Stop 判定拦下（`run_exec` 在收尾前据此决定要不要问）。
///
/// 只看「有 active 目标」：目标在 `complete` / `paused` 等状态时也要问一次（complete 需要
/// 借这一次删除目标、其余状态需要落 `goal_stop_decision` 遥测）。
pub fn has_goal(state: &SharedState, session_id: &str) -> bool {
    matches!(manager::refresh(&state.db, session_id), Ok(Some(_)))
}

/// 取一次「请求开头是否在目标模式下」（Qoder `qEo` 的 `goal_active` / `goal_id`）。
///
/// 与 [`has_goal`] 分开：`complete` 的判定会把目标删掉，收尾后再读就不存在了；
/// 收尾记录（`done` / `interrupted` 等）要写的是「这次请求跑的时候有没有目标」。
pub fn goal_at_start(state: &SharedState, session_id: &str) -> super::state::GoalAtStart {
    match manager::refresh(&state.db, session_id) {
        Ok(Some(goal)) => super::state::GoalAtStart {
            active: goal.is_active(),
            status: Some(goal.status),
            goal_id: Some(goal.goal_id),
        },
        _ => super::state::GoalAtStart {
            active: false,
            status: None,
            goal_id: None,
        },
    }
}

/// 留痕：`goal_stop_decision` 遥测（Qoder `zme` 的字段逐条对应）。
///
/// 无目标分支 Qoder 不发这个事件（`nRo` 直接返回 `{decision:"allow"}`），这里同样不发。
fn emit_stop_decision(sink: &RunSink, d: &StopDecision) {
    if !d.emitted {
        return;
    }
    let decision = match d.action {
        StopAction::Allow => "allow",
        StopAction::Deny => "deny",
    };
    tracing::info!(
        goal_id = ?d.goal_id,
        goal_status = d.status,
        goal_stop_decision = decision,
        goal_stop_reason = d.reason_code,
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

/// Qoder `continueGoalIfIdle`（原文分支顺序，见 `docs/DESIGN-goal-qoder.md` §4.2）：
///
/// ```text
/// terminated            → pendingGoalKickoff=false; return
/// goal.status ≠ active  → pendingGoalKickoff=false; return
/// isTurnFinishing()     → pendingGoalKickoff=true; return   // 本轮已出 result、正在收尾
/// isTurnRunning()       → （不动 pendingGoalKickoff）return // 本轮结束时 Stop 判定接管
/// queuedUuids().length>0→ pendingGoalKickoff=true; return   // 队列优先
/// pendingGoalKickoff=false; startGoalKickoff(goal)
/// ```
///
/// 两条让位分支的差别是本函数的**全部内容**：收尾窗口（run 仍活跃）把续跑意图挂起，
/// 由 `onTurnSettled`（`agent::settle_after_run` → [`take_pending_kickoff`] +
/// [`start_pending_kickoff`]）放行；本轮正跑则**不**碰挂起位。
/// 若把前者改成“不挂起”，收尾段就再也看不到续跑意图（目标永不启动）；若让收尾段
/// 无条件续跑，每个正常结束都会凭空开一轮（mock 会话实测 350+ 轮自激）。
///
/// `pendingGoalKickoff` 只挂起「要续跑」这件事、不带正文版本：放行时一律按
/// [`Kickoff::Goal`] + `vwt` 重试（Qoder `startGoalKickoff` 的唯一版本）。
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
    if finishing && !running {
        super::state::set_kickoff(&state.goal, session_id, kickoff);
        return false;
    }
    if running {
        return false;
    }
    if queued_uuids(state, session_id) > 0 {
        super::state::set_kickoff(&state.goal, session_id, kickoff);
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

/// Qoder `queuedUuids().length`：该会话还有排队中的任务 → 续跑让位（用户显式排队的
/// 任务优先，队列由 `promote_queued_run` 在上一轮收尾时推进）。
///
/// 读失败按「没有排队」继续——把数据库故障当成有队列会让目标永久停在挂起位。
fn queued_uuids(state: &SharedState, session_id: &str) -> usize {
    match state.db.list_queued_runs(session_id) {
        Ok(rows) => rows.len(),
        Err(e) => {
            tracing::warn!(session = %session_id, "续跑判定读取队列失败，按无排队继续: {e:#}");
            0
        }
    }
}

/// `startGoalKickoff(goal)`：构造下一轮正文并建 run。
///
/// 正文三版（Qoder 同名三处）：`Goal`+`vwt` → 设置后的第一轮；`Goal`+`dud` → `/goal` 命令
/// 的第一轮（少 `credits budget:` 段）；`Resume` → `Goal resumed. …`（恢复后）。都以 `isMeta`
/// 语义（前缀）注入。
fn start_kickoff(state: &SharedState, session_id: &str, goal: &SessionGoal, text: &str) -> bool {
    // 与 DB 的唯一部分索引同一判据：出向广播按会话取 entry，两条并存会把事件送错 run。
    if state.runs.active_run_for_session(session_id).is_some() {
        tracing::info!(session = %session_id, "会话已有活跃 run，本轮 kickoff 让位");
        return false;
    }
    let run = match state.runs.create_with_images(session_id, text, None) {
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
    super::state::set_started_run(&state.goal, session_id, &run.id);
    tracing::info!(session = %session_id, run = %run.id, goal = %goal.goal_id, "目标续跑已开始");
    true
}

/// 最近一次成功建出的 kickoff run id（`routes::goal` 据此回 202 并让前端切到新 run）。
///
/// 记在 [`super::state::GoalSlot`] 而不是「事后查会话的活跃 run」：忙碌时命令同样有活跃 run，
/// 事后查会把「没有建 run」误报成「建了 run」（HTTP 202 + 前端跳转），而那条 run 是用户的。
pub use super::state::StartedRun;

/// 取走并清空「刚刚建出的 kickoff run」（一次性，只属于这条命令的回执）。
pub fn take_started_run(state: &SharedState, session_id: &str) -> Option<StartedRun> {
    super::state::take_started_run(&state.goal, session_id)
}

/// 取走挂起位（`pendingGoalKickoff = false`）——不看、不冻结目标状态。
pub fn take_pending_kickoff(state: &SharedState, session_id: &str) -> Option<Kickoff> {
    super::state::take_kickoff(&state.goal, session_id)
}

/// 放行一次挂起的续跑（`continueGoalIfIdle` 走到最后一行 `startGoalKickoff(goal)`）。
///
/// 与让位判定分开：本函数据此**不**再判 `isTurnFinishing` / `isTurnRunning` / 队列——收尾段
/// 调它之前已确认（队列为空、目标仍 active、确有挂起）。目标在挂起期间被暂停/清除时这里
/// 返回 `false`（`pendingGoalKickoff=false` 已经在取走时完成）。
pub fn start_pending_kickoff(state: &SharedState, session_id: &str, kickoff: Kickoff) -> bool {
    let Ok(Some(goal)) = manager::refresh(&state.db, session_id) else {
        return false;
    };
    if !goal.is_active() {
        return false;
    }
    let now = crate::clock::now_rfc3339();
    let text = match kickoff {
        Kickoff::Resume => super::prompt::resumed(&goal, &now),
        Kickoff::Goal => super::prompt::kickoff(&goal, &now),
    };
    start_kickoff(state, session_id, &goal, &text)
}

/// 设置/恢复目标**之后**立刻判定（Qoder `setGoal` / `resumeGoal` 末尾的 `continueGoalIfIdle()`）。
pub fn kickoff_now(state: &SharedState, session_id: &str, kickoff: Kickoff) -> bool {
    continue_if_idle_with(state, session_id, kickoff, false)
}

/// `/goal <objective>` 的首轮：正文用 `dud` 版本（无 `credits budget:` 段），其余与
/// [`kickoff_now`] 同（本轮在跑时由 Stop 判定接管；收尾窗口里由
/// [`continue_if_idle_with`] 挂起）。
pub fn kickoff_now_slash(state: &SharedState, session_id: &str) -> bool {
    continue_if_idle_with(state, session_id, Kickoff::Goal, true)
}

/// `isTurnFinishing()` 之外的全部让位情形都交给 [`continue_if_idle_with`]；收尾窗口里
/// 它自己登记挂起。返回值沿用 Qoder 的语义：是否真的建出了 run。
pub fn kickoff_or_defer(state: &SharedState, session_id: &str, kickoff: Kickoff) -> bool {
    continue_if_idle_with(state, session_id, kickoff, false)
}

/// 启动恢复：Qoder 没有重启后自动续跑（见 `docs/DESIGN-goal-qoder.md` §4.5），
/// 本仓保留同样的结论——只能由 Stop 判定或显式 `/goal resume` 驱动。
pub fn resume_active_goals(_state: &SharedState) {}

/// 目标轮次是否用尽（Qoder `jne(turnsUsed, maxTurns)`：`maxTurns = -1` 视为无限）。
fn over_limit(turns_used: i64, max_turns: i64) -> bool {
    max_turns >= 0 && turns_used >= max_turns
}
