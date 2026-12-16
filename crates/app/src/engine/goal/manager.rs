//! Qoder `GoalManager`（`aZe`）的逐条对应实现：状态机、计数、wall-clock、持久化。
//!
//! 逆向原文见 `docs/DESIGN-goal-qoder.md` §3 / §4。方法名与语义一比一对应 Qoder，
//! 唯一的**宿主差异**（不是语义削减）：
//!
//! - Qoder 的 `currentGoal` 是内存对象 + 每会话一个 JSON 文件；本仓的唯一事实是
//!   `session_goals` 表（AGENTS.md「服务器权威」）。`refresh()` = 读库；每个写操作
//!   都立刻落库。可观察行为一致：所有入口都先 `refresh()` 再判定。
//!
//! # wall-clock（`run_seconds`）
//!
//! Qoder 用 `wallClockLastAccountedAt` + `wallClockActiveGoalId`；本仓把「自上次结算以来
//! 走过的秒数」直接累进库列 `run_seconds`，对外读数 = `time_used_seconds + run_seconds`
//! （Qoder `getGoal()` 的 `stored + floor(now - goalStartTime)`）。
//! 累计必须经同一把锁做读-改-写，否则两段调用之间走过的秒数会被算两次。
//!
//! # 并发
//!
//! Qoder 的 `continuationLock` 在本仓是进程级 [`with_lock`]（按数据目录隔离：
//! 并行测试各用各的）。闭包是同步的，库连接不跨 await 持有。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::platform::db::{
    Db, SessionGoal, GOAL_STATUS_ACTIVE, GOAL_STATUS_BLOCKED, GOAL_STATUS_BUDGET_LIMITED,
    GOAL_STATUS_COMPLETE, GOAL_STATUS_PAUSED,
};

/// 变更来源（Qoder `triggerSource`）：落进遥测 `goal_state_changed.goal_trigger_source`。
pub const TRIGGER_GOAL_MANAGER: &str = "goal_manager";
pub const TRIGGER_CREATE_TOOL: &str = "create_goal_tool";
pub const TRIGGER_UPDATE_TOOL: &str = "update_goal_tool";
pub const TRIGGER_USER_INTERRUPT: &str = "user_interrupt";
pub const TRIGGER_SLASH_SET: &str = "slash_set";
pub const TRIGGER_SLASH_PAUSE: &str = "slash_pause";
pub const TRIGGER_SLASH_RESUME: &str = "slash_resume";
pub const TRIGGER_SLASH_CLEAR: &str = "slash_clear";
pub const TRIGGER_STOP_HOOK: &str = "stop_hook";
// Qoder 还有 `sdk_set` / `sdk_resume` / `sdk_clear` / `exit_plan_mode` 四个 triggerSource：
// 它们从 SDK / 计划批准入口进来。本仓没有 SDK 侧入口（工具与斜杠命令就是全部来源），
// 计划批准也没有「以目标模式执行」按钮——不设这四个常量（不存在的入口不该有名字）。

/// 一次迁移的来源与原因（Qoder `{triggerSource, reason}`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub trigger: &'static str,
    pub reason: &'static str,
}

impl Origin {
    pub const fn new(trigger: &'static str, reason: &'static str) -> Self {
        Self { trigger, reason }
    }
}

/// Qoder `setGoal` 的入参：`None` = 这一项不动。
#[derive(Debug, Clone, Default)]
pub struct SetGoalInput {
    pub objective: Option<String>,
    pub status: Option<String>,
    pub max_turns: Option<i64>,
    /// 外层 `None` = 不动；`Some(None)` = 清除。
    pub credits_budget: Option<Option<f64>>,
}

/// 一次目标变更的观察结果（Qoder `emitGoalUpdated` 的载荷 + 变更动作）。
#[derive(Debug, Clone)]
pub struct GoalChange {
    pub goal: Option<SessionGoal>,
    /// `create` / `replace` / `update` / `complete` / `pause` / `resume` / `block` / `clear`
    pub action: &'static str,
    pub previous_status: Option<String>,
    pub trigger: &'static str,
    pub reason: &'static str,
}

fn action_for(previous: Option<&SessionGoal>, goal: &SessionGoal) -> &'static str {
    let Some(prev) = previous else {
        return "create";
    };
    if prev.goal_id != goal.goal_id {
        "replace"
    } else if prev.status != GOAL_STATUS_COMPLETE && goal.status == GOAL_STATUS_COMPLETE {
        "complete"
    } else if prev.status == GOAL_STATUS_ACTIVE && goal.status == GOAL_STATUS_PAUSED {
        "pause"
    } else if prev.status == GOAL_STATUS_PAUSED && goal.status == GOAL_STATUS_ACTIVE {
        "resume"
    } else {
        "update"
    }
}

// ---------------------------------------------------------------------------
// 进程级锁（Qoder continuationLock 的等价物）
// ---------------------------------------------------------------------------

struct GoalLocks {
    guards: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

fn goal_locks() -> &'static GoalLocks {
    static LOCKS: std::sync::OnceLock<GoalLocks> = std::sync::OnceLock::new();
    LOCKS.get_or_init(|| GoalLocks {
        guards: Mutex::new(HashMap::new()),
    })
}

/// 串行执行一段目标变更（Qoder `acquireContinuationLock`）。
///
/// 锁键是数据目录：并行测试各用各的库，互不阻塞（与 `Db` 读数按实例隔离同一取向）。
///
/// 用 RAII 守卫（[std::sync::MutexGuard]）而不是「设标志 → 跑 → 清标志」：闭包里任何一次
/// `? ` 提前返回或 panic 都必须放锁。Qoder 的 `try/finally{release()}` 是同一语义。
pub fn with_lock<T>(db: &Db, f: impl FnOnce() -> T) -> T {
    let entry = {
        let mut guards = goal_locks()
            .guards
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guards
            .entry(db.data_dir().to_string_lossy().to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _held = entry.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

// ---------------------------------------------------------------------------
// 读
// ---------------------------------------------------------------------------

/// `refresh()`：读库取最新行（本仓不缓存副本）。
pub fn refresh(db: &Db, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
    db.session_goal(session_id)
}

/// `getGoal()`：对外读视图（耗时含 `run_seconds`，见 `SessionGoal::time_used_display`）。
pub fn get_goal(db: &Db, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
    refresh(db, session_id)
}

/// Qoder `continuationTurnId = null` 的对应：目标换了或被清了，之前记的「某轮结束后续跑」
/// 就不再生效。不清会让一个过期的续跑意图在新目标上再开一轮。
pub fn clear_continuation(state: &crate::platform::state::SharedState, session_id: &str) {
    state.goal.clear_kickoff(session_id);
}

// ---------------------------------------------------------------------------
// setGoal（Qoder `setGoal`）
// ---------------------------------------------------------------------------

/// Qoder `setGoal(input, origin)`。
///
/// | 现状 | 入参 | 结果 |
/// | --- | --- | --- |
/// | 无目标 | 无 objective | 抛 `An objective is required when creating a new goal.` |
/// | 无目标 / 有目标（objective 变了） | 有 objective | 新建或**替换**（新 id、计数清零、status=active） |
/// | 有目标（objective 不变） | 只给 status/预算 | 只改传入的字段；进入非 active 时结算 wall-clock |
///
/// 与 Qoder 的两处**显式**对齐：
/// - 缺省轮次预算由调用方传（Qoder 的 `goalMaxTurns` 内存字段；本仓取设置键，见
///   `crate::engine::goal::default_max_turns`）。
/// - `status = active` 而 token/credits 预算已用完时落回 `budget_limited`（`resolve_status`）。
pub fn set_goal(
    db: &Db,
    session_id: &str,
    input: SetGoalInput,
    default_max_turns: i64,
    origin: Origin,
) -> anyhow::Result<GoalChange> {
    with_lock(db, || {
        let previous = refresh(db, session_id)?;
        let max_turns = match input.max_turns {
            Some(v) => crate::engine::goal::validate_max_turns(v).map_err(anyhow::Error::msg)?,
            None => default_max_turns,
        };
        if let Some(objective) = &input.objective {
            crate::engine::goal::validate_objective(objective).map_err(anyhow::Error::msg)?;
        }
        if let Some(Some(credits)) = input.credits_budget {
            crate::engine::goal::validate_credits_budget(credits).map_err(anyhow::Error::msg)?;
        }
        let goal = match (previous.as_ref(), input.objective.as_deref()) {
            (Some(existing), Some(objective)) if objective != existing.objective => db
                .replace_session_goal(
                    session_id,
                    objective,
                    existing.token_budget,
                    max_turns,
                    input.credits_budget.unwrap_or(existing.credits_budget),
                )?,
            (Some(existing), Some(_)) | (Some(existing), None) => {
                let settle = matches!(
                    input.status.as_deref(),
                    Some("paused")
                        | Some("blocked")
                        | Some("usage_limited")
                        | Some("budget_limited")
                        | Some("complete")
                );
                db.set_session_goal_fields(
                    session_id,
                    input.status.as_deref(),
                    input.max_turns,
                    input.credits_budget,
                    settle,
                )?
                .unwrap_or_else(|| existing.clone())
            }
            (None, Some(objective)) => db.replace_session_goal(
                session_id,
                objective,
                None,
                max_turns,
                input.credits_budget.flatten(),
            )?,
            (None, None) => {
                return Err(anyhow::anyhow!(
                    "An objective is required when creating a new goal."
                ));
            }
        };
        let action = action_for(previous.as_ref(), &goal);
        let reason = if action == "replace" && origin.trigger == TRIGGER_GOAL_MANAGER {
            "replacement"
        } else {
            origin.reason
        };
        Ok(GoalChange {
            goal: Some(goal),
            action,
            previous_status: previous.map(|g| g.status),
            trigger: origin.trigger,
            reason,
        })
    })
}

// ---------------------------------------------------------------------------
// 计数与计时（Qoder `recordTurn` / delta 系列）
// ---------------------------------------------------------------------------

/// `recordTurn()`：仅 active 目标 `turns_used += 1`，并记一次变更（Qoder 在此 emit）。
pub fn record_turn(db: &Db, session_id: &str) -> anyhow::Result<Option<GoalChange>> {
    with_lock(db, || {
        let previous = refresh(db, session_id)?;
        let Some(prev) = previous.clone() else {
            return Ok(None);
        };
        let goal = match db.record_session_goal_turn(session_id)? {
            Some(g) => g,
            None => return Ok(None),
        };
        if goal.turns_used == prev.turns_used {
            // 非 active：不记录、不 emit（Qoder `if (!currentGoal || status !== "active") return`）。
            return Ok(None);
        }
        Ok(Some(GoalChange {
            goal: Some(goal),
            action: "update",
            previous_status: Some(prev.status),
            trigger: TRIGGER_GOAL_MANAGER,
            reason: "turn",
        }))
    })
}

/// `wallClockDeltaSeconds()` + 记账：把自 `since` 起走过的秒数累进 `run_seconds`。
///
/// 返回累计后的 `run_seconds`；无 active 目标或走过了 0 秒时返回 0（Qoder
/// `if (e > 0) ...`，且会计掉不足 1 秒的零头——本仓的等价做法是「每次调用重置起点」，
/// 因此零头会在下一次调用里继续累积，不丢失）。
pub fn account_wall_clock(
    db: &Db,
    session_id: &str,
    since: std::time::Instant,
) -> anyhow::Result<i64> {
    let seconds = i64::try_from(since.elapsed().as_secs()).unwrap_or(i64::MAX);
    if seconds == 0 {
        return Ok(0);
    }
    with_lock(db, || db.add_session_goal_run_seconds(session_id, seconds))
}

// ---------------------------------------------------------------------------
// 状态迁移（Qoder markBlocked / pauseForInterrupt / pauseForSafetyLimit / activateAfterResume）
// ---------------------------------------------------------------------------

/// `markBlocked()`：仅 active 可迁；成功返回 `true`（Qoder 的返回值语义）。
pub fn mark_blocked(
    db: &Db,
    session_id: &str,
    origin: Origin,
) -> anyhow::Result<Option<GoalChange>> {
    with_lock(db, || {
        let Some(previous) = refresh(db, session_id)? else {
            return Ok(None);
        };
        if previous.status != GOAL_STATUS_ACTIVE {
            return Ok(None);
        }
        let goal = db
            .set_session_goal_fields(session_id, Some(GOAL_STATUS_BLOCKED), None, None, true)?
            .unwrap_or(previous.clone());
        Ok(Some(GoalChange {
            goal: Some(goal),
            action: "block",
            previous_status: Some(GOAL_STATUS_ACTIVE.to_string()),
            trigger: origin.trigger,
            reason: origin.reason,
        }))
    })
}

/// `pauseForInterrupt()` / `pauseForSafetyLimit()` 的共用体：active → paused（先结算耗时）。
///
/// 返回 `None` = 没有可暂停的目标（Qoder 返回 `false`）。
pub fn pause(db: &Db, session_id: &str, origin: Origin) -> anyhow::Result<Option<GoalChange>> {
    with_lock(db, || {
        let Some(previous) = refresh(db, session_id)? else {
            return Ok(None);
        };
        if previous.status != GOAL_STATUS_ACTIVE {
            return Ok(None);
        }
        let goal = db
            .set_session_goal_fields(session_id, Some(GOAL_STATUS_PAUSED), None, None, true)?
            .unwrap_or(previous.clone());
        Ok(Some(GoalChange {
            goal: Some(goal),
            action: "pause",
            previous_status: Some(GOAL_STATUS_ACTIVE.to_string()),
            trigger: origin.trigger,
            reason: origin.reason,
        }))
    })
}

/// `pauseForInterrupt({triggerSource:"user_interrupt"})`。
pub fn pause_for_interrupt(db: &Db, session_id: &str) -> anyhow::Result<Option<GoalChange>> {
    pause(
        db,
        session_id,
        Origin::new(TRIGGER_USER_INTERRUPT, "user_interrupt"),
    )
}

/// `pauseForSafetyLimit()`：Stop hook 的硬轮次上限。
pub fn pause_for_safety_limit(db: &Db, session_id: &str) -> anyhow::Result<Option<GoalChange>> {
    pause(
        db,
        session_id,
        Origin::new(TRIGGER_STOP_HOOK, "safety_limit"),
    )
}

/// `grantFreshTurnBudget()`：已经用满硬上限时，把 `max_turns = turns_used + goalMaxTurns`
/// （不限则保持不限）。返回是否真的续了预算（Qoder `turnBudgetExtended`）。
fn grant_fresh_turn_budget(
    db: &Db,
    goal: &SessionGoal,
    default_max_turns: i64,
) -> anyhow::Result<(SessionGoal, bool)> {
    if !goal.turns_exhausted() {
        return Ok((goal.clone(), false));
    }
    let next = if default_max_turns == crate::platform::db::UNLIMITED_GOAL_TURNS {
        crate::platform::db::UNLIMITED_GOAL_TURNS
    } else {
        goal.turns_used.saturating_add(default_max_turns)
    };
    let updated = db
        // Qoder `blocked = true && setGoal({status:"blocked"})` 走的是同一条「只改传入字段」的
        // 分支：`updateTimeUsed()` → `status="blocked"` → 清 wall-clock，**不碰 maxTurns**。
        .set_session_goal_fields(
            goal.session_id.as_str(),
            Some(GOAL_STATUS_BLOCKED),
            Some(next),
            None,
            true,
        )?
        .unwrap_or_else(|| goal.clone());
    Ok((updated, true))
}

/// `activateAfterResume({grantFreshBudget})`：只从 `paused` / `blocked` 迁回 `active`。
///
/// 与 Qoder 的两处对齐：`usage_limited` / `budget_limited` **不能**被恢复（Qoder 只认
/// `paused` / `blocked`，其它状态返回 `false`）；返回 `None` 时 `action` 不落遥测。
///
/// 返回 `None` = 没有可恢复的目标（Qoder 返回 `false`）；`GoalChange` 里的
/// `action` 为 `resume`，第二个返回值是遥测字段 `turnBudgetExtended`。
pub fn activate_after_resume(
    db: &Db,
    session_id: &str,
    grant_fresh_budget: bool,
    default_max_turns: i64,
    origin: Origin,
) -> anyhow::Result<Option<(GoalChange, bool)>> {
    with_lock(db, || {
        let Some(previous) = refresh(db, session_id)? else {
            return Ok(None);
        };
        if !matches!(previous.status.as_str(), "paused" | "blocked") {
            return Ok(None);
        }
        let (mut goal, extended) = if grant_fresh_budget {
            grant_fresh_turn_budget(db, &previous, default_max_turns)?
        } else {
            (previous.clone(), false)
        };
        goal = db
            .set_session_goal_fields(session_id, Some(GOAL_STATUS_ACTIVE), None, None, false)?
            .unwrap_or(goal);
        Ok(Some((
            GoalChange {
                goal: Some(goal),
                action: "resume",
                previous_status: Some(previous.status),
                trigger: origin.trigger,
                reason: origin.reason,
            },
            extended,
        )))
    })
}

// ---------------------------------------------------------------------------
// clearGoal（Qoder `clearGoal`）
// ---------------------------------------------------------------------------

/// `clearGoal({reason, triggerSource})`：结算耗时后删除。返回被删的行（无事可做 → `None`）。
pub fn clear_goal(db: &Db, session_id: &str, origin: Origin) -> anyhow::Result<Option<GoalChange>> {
    with_lock(db, || {
        let Some(previous) = refresh(db, session_id)? else {
            return Ok(None);
        };
        db.set_session_goal_fields(session_id, None, None, None, true)?;
        db.delete_session_goal(session_id)?;
        Ok(Some(GoalChange {
            goal: None,
            action: "clear",
            previous_status: Some(previous.status),
            trigger: origin.trigger,
            reason: origin.reason,
        }))
    })
}

// ---------------------------------------------------------------------------
// 预算与状态辅助
// ---------------------------------------------------------------------------

/// Qoder `setGoal` 之后立刻判一次预算（tool create 与 `/goal` 共用）。
pub fn active_after_set(db: &Db, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
    let Some(goal) = refresh(db, session_id)? else {
        return Ok(None);
    };
    if goal.status != GOAL_STATUS_ACTIVE {
        return Ok(Some(goal));
    }
    let exhausted = goal.token_budget.is_some_and(|b| goal.tokens_used >= b)
        || goal.credits_budget.is_some_and(|b| goal.credits_used >= b);
    if !exhausted {
        return Ok(Some(goal));
    }
    Ok(db
        .set_session_goal_fields(
            session_id,
            Some(GOAL_STATUS_BUDGET_LIMITED),
            None,
            None,
            true,
        )?
        .or(Some(goal)))
}

/// 剩余轮次读数（Qoder `OCA` 的显示用文本；`/goal resume` 回执里的 `Turns: X/Y` 用它）。
pub fn turns_progress_text(goal: &SessionGoal) -> String {
    if goal.is_unlimited_turns() {
        format!("{}/unlimited", goal.turns_used)
    } else {
        format!("{}/{}", goal.turns_used, goal.max_turns)
    }
}

/// 默认轮次预算的唯一入口（Qoder `this.goalMaxTurns`）。
pub fn default_turns(db: &Db) -> i64 {
    crate::engine::goal::default_max_turns(db)
}

/// 直接构造一个「新建目标」的输入（工具与命令共用的形状）。
pub fn new_goal_input(
    objective: String,
    max_turns: Option<i64>,
    credits_budget: Option<f64>,
) -> SetGoalInput {
    SetGoalInput {
        objective: Some(objective),
        status: None,
        max_turns,
        credits_budget: credits_budget.map(Some),
    }
}
