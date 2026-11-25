//! 会话**持久目标**（`session_goals` 表）的持久层：一行一个会话，覆盖式语义。
//!
//! 实现的是 **Qoder Goal 协议**（逆向见 `docs/DESIGN-goal-qoder.md`）：
//! 状态机、运行中累计耗时、轮次预算、credits 预算都在这里落库；「什么时候迁移」
//! 住在 `crate::goal::manager`（Qoder `GoalManager` 的逐条对应实现）。
//!
//! # 状态机（Qoder `K2` 六个状态的同构实现）
//!
//! ```text
//! active → paused          （pauseForInterrupt / pauseForSafetyLimit）
//! active → blocked         （update_goal 工具）
//! active → complete        （update_goal 工具；下一轮 Stop 判定时删除目标）
//! paused|blocked → active  （activateAfterResume，grantFreshBudget 可续轮预算）
//! active → usage_limited   （宿主：上游 rate_limit）
//! active → budget_limited  （宿主：token/credits 预算触顶）
//! 任一 → （删除）           （clearGoal）
//! ```
//!
//! # 时间口径（与 Qoder `GoalManager` 一致）
//!
//! `time_used_seconds` 是**已结算**的累计；`run_seconds` 是**本次 active 会话段**
//! 已走过、尚未结算的秒数（Qoder 的 `wallClockLastAccountedAt`）。对外读数 =
//! `time_used_seconds + run_seconds`（`getGoal()` 的 `stored + floor(now - goalStartTime)`）。
//!
//! # 有界性
//!
//! 主键就是 `session_id`，规模上限 = 会话数；删会话经 [`super::schema::delete_session_rows`]
//! 级联删除。不存在只增不删的路径。

use super::*;

/// Qoder `UNLIMITED_GOAL_TURNS`：`max_turns = -1` 表示不限轮次。
///
/// 单独成常量而不是内联 `-1`：它在校验（只接受 `-1` 或正整数）、读数
/// （`unlimited`）、续轮预算（`grantFreshTurnBudget` 直接沿用 `-1`）三处出现，语义只有一份。
pub const UNLIMITED_GOAL_TURNS: i64 = -1;

/// Qoder `pEt`：`GoalManager` 构造时的默认轮次预算（新建目标、`setGoalMaxTurns(null)`）。
pub const DEFAULT_GOAL_MAX_TURNS: i64 = 20;

/// 目标状态：进行中。
pub const GOAL_STATUS_ACTIVE: &'static str = "active";
/// 目标状态：用户暂停（模型不能主动暂停）。
pub const GOAL_STATUS_PAUSED: &'static str = "paused";
/// 目标状态：同一阻塞条件连续三轮 / 宿主侧轮次出错。
pub const GOAL_STATUS_BLOCKED: &'static str = "blocked";
/// 目标状态：上游额度用尽。
pub const GOAL_STATUS_USAGE_LIMITED: &'static str = "usage_limited";
/// 目标状态：token 预算耗尽（优先于 paused / blocked）。
pub const GOAL_STATUS_BUDGET_LIMITED: &'static str = "budget_limited";
/// 目标状态：模型证明目标已达成。
pub const GOAL_STATUS_COMPLETE: &'static str = "complete";

/// 一个会话的当前目标。字段名与 `/api/sessions/:id/goal` 的线上形状同源。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionGoal {
    pub session_id: String,
    pub goal_id: String,
    pub objective: String,
    pub status: String,
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    /// 已结算的累计耗时（与 `run_seconds` 相加才是对外读数）。
    pub time_used_seconds: i64,
    /// 本轮 active 会话段已走过、尚未结算的秒数（Qoder `wallClockDeltaSeconds`）。
    pub run_seconds: i64,
    /// 轮次预算（`-1` = 不限）。
    pub max_turns: i64,
    pub turns_used: i64,
    pub credits_budget: Option<f64>,
    pub credits_used: f64,
    pub created_at: String,
    pub updated_at: String,
}

impl SessionGoal {
    /// 是否处于「会驱动自动续跑」的状态。
    pub fn is_active(&self) -> bool {
        self.status == GOAL_STATUS_ACTIVE
    }

    /// 对外耗时读数（Qoder `getGoal()` 的 `stored + floor(now - goalStartTime)`）。
    pub fn time_used_display(&self) -> i64 {
        self.time_used_seconds.saturating_add(self.run_seconds.max(0))
    }

    /// 剩余轮次：`max_turns = -1` 时视为无限（Qoder `Wct` 返回 `Infinity`）。
    pub fn remaining_turns(&self) -> i64 {
        if self.max_turns == UNLIMITED_GOAL_TURNS {
            i64::MAX
        } else {
            (self.max_turns - self.turns_used).max(0)
        }
    }

    pub fn is_unlimited_turns(&self) -> bool {
        self.max_turns == UNLIMITED_GOAL_TURNS
    }

    /// 是否已经用满轮次预算（Qoder `jne(turnsUsed, maxTurns)`：`turnsUsed >= max_turns`）。
    ///
    /// `-1`（不限）时恒为 `false`——`DE(e)` 分支的逐条对应。
    pub fn turns_exhausted(&self) -> bool {
        !self.is_unlimited_turns() && self.turns_used >= self.max_turns
    }
}

/// 一次显式更新（用户命令 / 模型工具）。`None` = 这一项不动。
#[derive(Debug, Clone, Default)]
pub struct GoalUpdate {
    pub objective: Option<String>,
    pub status: Option<String>,
    /// 外层 `None` = 不动预算；`Some(None)` = 清除预算；`Some(Some(n))` = 设为 n。
    pub token_budget: Option<Option<i64>>,
    /// 外层 `None` = 不动轮次预算；`Some(n)` = 设为 n（`-1` 不限）。
    pub max_turns: Option<i64>,
    /// 外层 `None` = 不动 credits 预算；`Some(None)` = 清除；`Some(Some(v))` = 设为 v。
    pub credits_budget: Option<Option<f64>>,
    /// 只更新这一代目标（防并发覆盖：A 看到旧目标、B 已替换成新目标时，A 的更新落空）。
    pub expected_goal_id: Option<String>,
}

/// 记账覆盖的状态：`active` 与 `budget_limited`。
///
/// codex 的 `GoalAccountingMode` 有四档，作用是「在改状态**之前**把最后一段消耗结掉」。
/// 本仓的记账点不同：tokens 每轮 LLM 调用后立即记（`goal::engine::account_round_usage`），
/// 耗时在 run 终态由 `after_run` 结（那时状态仍是 `active`）。两处都不存在「状态已改、
/// 消耗还没结」的窗口，因此只需要这一档；多出来的三档搬过来就是死分支。
fn accounting_statuses(status: &str) -> bool {
    matches!(status, GOAL_STATUS_ACTIVE | GOAL_STATUS_BUDGET_LIMITED)
}

/// 目标 id：时间戳 + 进程内单调序号（与 `make_run_id` 同一口径，不引入新依赖）。
fn make_goal_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "goal-{}-{:04x}",
        crate::clock::stamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    )
}

fn row_to_goal(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGoal> {
    Ok(SessionGoal {
        session_id: r.get(0)?,
        goal_id: r.get(1)?,
        objective: r.get(2)?,
        status: r.get(3)?,
        token_budget: r.get(4)?,
        tokens_used: r.get(5)?,
        time_used_seconds: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        max_turns: r.get(9)?,
        turns_used: r.get(10)?,
        credits_budget: r.get(11)?,
        credits_used: r.get(12)?,
        run_seconds: r.get(13)?,
    })
}

const GOAL_COLUMNS: &str =
    "session_id, goal_id, objective, status, token_budget, tokens_used, time_used_seconds, \
     created_at, updated_at, max_turns, turns_used, credits_budget, credits_used, run_seconds";

impl Db {
    /// 读某会话的当前目标。`None` 是事实（还没设过目标），读失败才是 `Err`。
    pub fn session_goal(&self, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                &format!("SELECT {GOAL_COLUMNS} FROM session_goals WHERE session_id=?1"),
                [session_id],
                row_to_goal,
            )
            .optional()?;
        Ok(row)
    }

    /// 测试用的「工具式」新建：**已有未完成目标时返回 `None`**。
    ///
    /// 生产路径走 `goal::manager::set_goal`（它与 Qoder 的 `setGoal` 同构：同一个分支既
    /// 改字段也替换）；这里保留只读同一张表的写入口，供持久层用例直接造前置状态。
    ///
    /// 「未完成」= 状态不是 `complete`（含 paused / blocked / budget_limited）：
    /// 那些都是「还没做完、用户可以恢复」的目标，新建会把它静默顶掉。
    #[allow(dead_code)]
    pub fn insert_session_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<i64>,
        max_turns: i64,
        credits_budget: Option<f64>,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        if let Some(existing) = read_goal(&conn, session_id)? {
            if existing.status != GOAL_STATUS_COMPLETE {
                return Ok(None);
            }
        }
        write_goal(
            &conn,
            session_id,
            objective,
            token_budget,
            max_turns,
            credits_budget,
        )?;
        read_goal(&conn, session_id)
    }

    /// 覆盖式写入（用户 `/goal <objective>`）：任何旧目标都被替换，计数器归零。
    ///
    /// 与 [`Self::insert_session_goal`] 的差别是**权力来源**：工具只能在没有未完成目标时
    /// 新建；用户显式发的 `/goal` 是「我说了算」，可以替换任何目标。
    pub fn replace_session_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<i64>,
        max_turns: i64,
        credits_budget: Option<f64>,
    ) -> anyhow::Result<SessionGoal> {
        let conn = self.lock()?;
        write_goal(
            &conn,
            session_id,
            objective,
            token_budget,
            max_turns,
            credits_budget,
        )?;
        read_goal(&conn, session_id)?
            .ok_or_else(|| anyhow::anyhow!("写入目标后读不回来（不变量被破坏）"))
    }

    /// 显式更新（用户命令 / 模型工具）。
    ///
    /// 返回 `None` = 目标不存在或 `expected_goal_id` 已过期（不是故障，是并发下的正常落空）。
    ///
    /// 两条与 codex 同口径的优先级：
    /// 1. `budget_limited` **不被** `paused` / `blocked` 覆盖（预算耗尽优先）；
    /// 2. 把状态改成 `active` 时，若新预算（或现有预算）已被消耗完，仍落成 `budget_limited`。
    pub fn update_session_goal(
        &self,
        session_id: &str,
        update: GoalUpdate,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        let Some(existing) = read_goal(&conn, session_id)? else {
            return Ok(None);
        };
        if update
            .expected_goal_id
            .as_deref()
            .is_some_and(|expected| existing.goal_id != expected)
        {
            return Ok(None);
        }
        let objective = update.objective.unwrap_or(existing.objective);
        let token_budget = match update.token_budget {
            Some(b) => b,
            None => existing.token_budget,
        };
        let max_turns = update.max_turns.unwrap_or(existing.max_turns);
        let credits_budget = match update.credits_budget {
            Some(b) => b,
            None => existing.credits_budget,
        };
        let status = resolve_status(
            &existing.status,
            update.status.unwrap_or_else(|| existing.status.clone()),
            existing.tokens_used,
            token_budget,
        );
        conn.execute(
            "UPDATE session_goals SET objective=?2, status=?3, token_budget=?4, updated_at=?5,
                    max_turns=?6, credits_budget=?7
             WHERE session_id=?1",
            rusqlite::params![
                session_id,
                objective,
                status,
                token_budget,
                crate::clock::now_rfc3339(),
                max_turns,
                credits_budget
            ],
        )?;
        read_goal(&conn, session_id)
    }

    /// 删除目标（用户 `/goal clear`）。返回被删的那一行（`None` = 本来就没有）。
    pub fn delete_session_goal(&self, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        let existing = read_goal(&conn, session_id)?;
        conn.execute(
            "DELETE FROM session_goals WHERE session_id=?1",
            [session_id],
        )?;
        Ok(existing)
    }

    /// 记账：把一段消耗（tokens / 秒）累加到目标上，并按预算判定是否翻成 `budget_limited`。
    ///
    /// 返回 `None` = 这一笔不计（目标已停下，或 `expected_goal_id` 已过期）；
    /// `Some(goal)` 是记账后的**最新一行**（状态可能刚变成预算耗尽）。
    pub fn account_session_goal(
        &self,
        session_id: &str,
        time_delta_seconds: i64,
        token_delta: i64,
        credits_delta: f64,
        expected_goal_id: Option<&str>,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let time_delta_seconds = time_delta_seconds.max(0);
        let token_delta = token_delta.max(0);
        let credits_delta = if credits_delta.is_finite() && credits_delta > 0.0 {
            credits_delta
        } else {
            0.0
        };
        let conn = self.lock()?;
        let Some(existing) = read_goal(&conn, session_id)? else {
            return Ok(None);
        };
        if expected_goal_id.is_some_and(|expected| existing.goal_id != expected) {
            return Ok(None);
        }
        if !accounting_statuses(&existing.status) {
            return Ok(None);
        }
        if time_delta_seconds == 0 && token_delta == 0 && credits_delta == 0.0 {
            return Ok(Some(existing));
        }
        let tokens_used = existing.tokens_used.saturating_add(token_delta);
        let credits_used = existing.credits_used + credits_delta;
        let mut status = existing.status.clone();
        let over_tokens = existing
            .token_budget
            .is_some_and(|budget| tokens_used >= budget);
        let over_credits = existing
            .credits_budget
            .is_some_and(|budget| credits_used >= budget);
        if status == GOAL_STATUS_ACTIVE && (over_tokens || over_credits) {
            status = GOAL_STATUS_BUDGET_LIMITED.to_string();
        }
        conn.execute(
            "UPDATE session_goals
                SET tokens_used=?2, time_used_seconds=time_used_seconds+?3, status=?4, updated_at=?5,
                    credits_used=?6
              WHERE session_id=?1",
            rusqlite::params![
                session_id,
                tokens_used,
                time_delta_seconds,
                status,
                crate::clock::now_rfc3339(),
                credits_used
            ],
        )?;
        read_goal(&conn, session_id)
    }

    /// 全部 `active` 目标（启动恢复用）。按更新时间升序，先停久的先续。
    pub fn list_active_session_goals(&self) -> anyhow::Result<Vec<SessionGoal>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_COLUMNS} FROM session_goals WHERE status=?1 ORDER BY updated_at ASC"
        ))?;
        let rows = stmt.query_map([GOAL_STATUS_ACTIVE], row_to_goal)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Qoder `GoalManager::setGoal` 的「状态/计数更新」分支：**不动计数器与 created_at**。
    ///
    /// - `status`：`Some(s)` 时改写；`None` 不动。
    /// - `max_turns` / `credits_budget`：`Some(_)` 时改写；`None` 不动。
    /// - `settled`：进入非 active 状态前把本段运行时长结进 `time_used_seconds`
    ///   （Qoder `updateTimeUsed()`），并清零 `run_seconds`。
    /// - 目标处于 active 时保持 `run_seconds` 不动（Qoder 保留 `goalStartTime`）。
    ///
    /// 返回更新后的行（目标不存在时 `None`）。
    pub fn set_session_goal_fields(
        &self,
        session_id: &str,
        status: Option<&str>,
        max_turns: Option<i64>,
        credits_budget: Option<Option<f64>>,
        settle_running: bool,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        let Some(existing) = read_goal(&conn, session_id)? else {
            return Ok(None);
        };
        let status = status.unwrap_or(&existing.status).to_string();
        let max_turns = max_turns.unwrap_or(existing.max_turns);
        let credits_budget = credits_budget.unwrap_or(existing.credits_budget);
        let (time_used, run_seconds) = if settle_running {
            (
                existing.time_used_seconds + existing.run_seconds.max(0),
                0,
            )
        } else {
            (existing.time_used_seconds, existing.run_seconds)
        };
        conn.execute(
            "UPDATE session_goals
                SET status=?2, max_turns=?3, credits_budget=?4, time_used_seconds=?5,
                    run_seconds=?6, updated_at=?7
              WHERE session_id=?1",
            rusqlite::params![
                session_id,
                status,
                max_turns,
                credits_budget,
                time_used,
                run_seconds,
                crate::clock::now_rfc3339()
            ],
        )?;
        read_goal(&conn, session_id)
    }

    /// Qoder `recordTurn()`：仅 active 目标 +1 轮。返回更新后的行（未记录时为原值）。
    pub fn record_session_goal_turn(&self, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        let Some(existing) = read_goal(&conn, session_id)? else {
            return Ok(None);
        };
        if existing.status != GOAL_STATUS_ACTIVE {
            return Ok(Some(existing));
        }
        conn.execute(
            "UPDATE session_goals
                SET turns_used=turns_used+1, updated_at=?2
              WHERE session_id=?1 AND status=?3",
            rusqlite::params![
                session_id,
                crate::clock::now_rfc3339(),
                GOAL_STATUS_ACTIVE
            ],
        )?;
        read_goal(&conn, session_id)
    }

    /// Qoder `GoalManager` 的 wall-clock：把自 `mark` 以来走过的秒数记进 `run_seconds`。
    ///
    /// `run_seconds` 是「本段 active 会话已走过、尚未结算」的秒数；停下/恢复时会结进
    /// `time_used_seconds` 或清掉。`active` 以外的状态不累计（Qoder 里 `goalStartTime`
    /// 已为 null）。
    ///
    /// 返回累加后的 `run_seconds`（目标不存在或非 active 时为 0）。
    pub fn add_session_goal_run_seconds(
        &self,
        session_id: &str,
        seconds: i64,
    ) -> anyhow::Result<i64> {
        let seconds = seconds.max(0);
        let conn = self.lock()?;
        let Some(existing) = read_goal(&conn, session_id)? else {
            return Ok(0);
        };
        if existing.status != GOAL_STATUS_ACTIVE {
            return Ok(0);
        }
        if seconds == 0 {
            return Ok(existing.run_seconds);
        }
        conn.execute(
            "UPDATE session_goals
                SET run_seconds=run_seconds+?2, updated_at=?3
              WHERE session_id=?1 AND status=?4",
            rusqlite::params![
                session_id,
                seconds,
                crate::clock::now_rfc3339(),
                GOAL_STATUS_ACTIVE
            ],
        )?;
        Ok(existing.run_seconds.saturating_add(seconds))
    }
}

fn read_goal(conn: &Connection, session_id: &str) -> anyhow::Result<Option<SessionGoal>> {
    Ok(conn
        .query_row(
            &format!("SELECT {GOAL_COLUMNS} FROM session_goals WHERE session_id=?1"),
            [session_id],
            row_to_goal,
        )
        .optional()?)
}

fn write_goal(
    conn: &Connection,
    session_id: &str,
    objective: &str,
    token_budget: Option<i64>,
    max_turns: i64,
    credits_budget: Option<f64>,
) -> anyhow::Result<()> {
    let now = crate::clock::now_rfc3339();
    conn.execute(
        "INSERT INTO session_goals
            (session_id, goal_id, objective, status, token_budget, tokens_used, time_used_seconds,
             created_at, updated_at, max_turns, turns_used, credits_budget, credits_used, run_seconds)
         VALUES(?1,?2,?3,?4,?5,0,0,?6,?6,?7,0,?8,0,0)
         ON CONFLICT(session_id) DO UPDATE SET
            goal_id=excluded.goal_id,
            objective=excluded.objective,
            status=excluded.status,
            token_budget=excluded.token_budget,
            tokens_used=0,
            time_used_seconds=0,
            created_at=excluded.created_at,
            updated_at=excluded.updated_at,
            max_turns=excluded.max_turns,
            turns_used=0,
            credits_budget=excluded.credits_budget,
            credits_used=0,
            run_seconds=0",
        rusqlite::params![
            session_id,
            make_goal_id(),
            objective,
            GOAL_STATUS_ACTIVE,
            token_budget,
            now,
            max_turns,
            credits_budget
        ],
    )?;
    Ok(())
}

/// 状态迁移的唯一判据（`update_session_goal` 两个分支共用）。
fn resolve_status(
    current: &str,
    requested: String,
    tokens_used: i64,
    token_budget: Option<i64>,
) -> String {
    // 预算耗尽优先于暂停/阻塞：已经烧完预算的目标，不能被「暂停」洗掉那个事实。
    if current == GOAL_STATUS_BUDGET_LIMITED
        && matches!(requested.as_str(), GOAL_STATUS_PAUSED | GOAL_STATUS_BLOCKED)
    {
        return GOAL_STATUS_BUDGET_LIMITED.to_string();
    }
    if requested == GOAL_STATUS_ACTIVE && token_budget.is_some_and(|budget| tokens_used >= budget) {
        return GOAL_STATUS_BUDGET_LIMITED.to_string();
    }
    requested
}
