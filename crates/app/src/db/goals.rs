//! 会话**持久目标**（`session_goals` 表）的持久层：一行一个会话，覆盖式语义。
//!
//! 与 `session_todos` 同一取向：目标不是「历史里某条工具结果的回声」，而是**当前事实**。
//! 它会被三种来源改写——模型工具（`create_goal` / `update_goal`）、用户命令
//! （`/goal pause|resume|clear`）与宿主的自动判定（预算耗尽、轮次出错）。三条来源
//! 共用本文件这一份状态机，任何一条自己拼 UPDATE 都会让「谁改的」无从对账。
//!
//! # 状态机（与上线前的迁移口径一致）
//!
//! ```text
//! active ⇄ paused        （用户暂停 / 恢复）
//! active → complete      （模型证明目标已达成）
//! active → blocked       （同一阻塞条件连续三轮，或宿主侧轮次出错）
//! active → usage_limited （上游额度用尽）
//! active → budget_limited（token 预算耗尽；**优先于 paused / blocked**）
//! ```
//!
//! `budget_limited` 是**终态**：用户要恢复必须先提高/清除预算（`update_session_goal`
//! 带新预算时重新判定），这与「预算耗尽后不再继续烧 token」是同一件事。
//!
//! # 有界性
//!
//! 主键就是 `session_id`，规模上限 = 会话数；删会话经 [`super::schema::delete_session_rows`]
//! 级联删除。不存在只增不删的路径。

use super::*;

/// 目标状态：进行中。
pub const GOAL_STATUS_ACTIVE: &str = "active";
/// 目标状态：用户暂停（模型不能主动暂停）。
pub const GOAL_STATUS_PAUSED: &str = "paused";
/// 目标状态：同一阻塞条件连续三轮 / 宿主侧轮次出错。
pub const GOAL_STATUS_BLOCKED: &str = "blocked";
/// 目标状态：上游额度用尽。
pub const GOAL_STATUS_USAGE_LIMITED: &str = "usage_limited";
/// 目标状态：token 预算耗尽（优先于 paused / blocked）。
pub const GOAL_STATUS_BUDGET_LIMITED: &str = "budget_limited";
/// 目标状态：模型证明目标已达成。
pub const GOAL_STATUS_COMPLETE: &str = "complete";

/// 一个会话的当前目标。字段名与 `/api/sessions/:id/goal` 的线上形状同源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionGoal {
    pub session_id: String,
    pub goal_id: String,
    pub objective: String,
    pub status: String,
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    pub time_used_seconds: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl SessionGoal {
    /// 是否处于「会驱动自动续跑」的状态。
    pub fn is_active(&self) -> bool {
        self.status == GOAL_STATUS_ACTIVE
    }

    /// 剩余 token 预算；未设预算时为 `None`（不是 0——「无上限」与「已用光」必须可区分）。
    pub fn remaining_tokens(&self) -> Option<i64> {
        self.token_budget.map(|b| (b - self.tokens_used).max(0))
    }
}

/// 一次显式更新（用户命令 / 模型工具）。`None` = 这一项不动。
#[derive(Debug, Clone, Default)]
pub struct GoalUpdate {
    pub objective: Option<String>,
    pub status: Option<String>,
    /// 外层 `None` = 不动预算；`Some(None)` = 清除预算；`Some(Some(n))` = 设为 n。
    pub token_budget: Option<Option<i64>>,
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
    })
}

const GOAL_COLUMNS: &str =
    "session_id, goal_id, objective, status, token_budget, tokens_used, time_used_seconds, created_at, updated_at";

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

    /// 新建目标（`create_goal` 工具）：**已有未完成目标时返回 `None`**。
    ///
    /// 「未完成」= 状态不是 `complete`（含 paused / blocked / budget_limited）：
    /// 那些都是「还没做完、用户可以恢复」的目标，新建会把它静默顶掉。
    pub fn insert_session_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<i64>,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let conn = self.lock()?;
        if let Some(existing) = read_goal(&conn, session_id)? {
            if existing.status != GOAL_STATUS_COMPLETE {
                return Ok(None);
            }
        }
        write_goal(&conn, session_id, objective, token_budget)?;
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
    ) -> anyhow::Result<SessionGoal> {
        let conn = self.lock()?;
        write_goal(&conn, session_id, objective, token_budget)?;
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
        let status = resolve_status(
            &existing.status,
            update.status.unwrap_or_else(|| existing.status.clone()),
            existing.tokens_used,
            token_budget,
        );
        conn.execute(
            "UPDATE session_goals SET objective=?2, status=?3, token_budget=?4, updated_at=?5
             WHERE session_id=?1",
            rusqlite::params![
                session_id,
                objective,
                status,
                token_budget,
                crate::clock::now_rfc3339()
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
        expected_goal_id: Option<&str>,
    ) -> anyhow::Result<Option<SessionGoal>> {
        let time_delta_seconds = time_delta_seconds.max(0);
        let token_delta = token_delta.max(0);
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
        if time_delta_seconds == 0 && token_delta == 0 {
            return Ok(Some(existing));
        }
        let tokens_used = existing.tokens_used.saturating_add(token_delta);
        let mut status = existing.status.clone();
        if status == GOAL_STATUS_ACTIVE
            && existing
                .token_budget
                .is_some_and(|budget| tokens_used >= budget)
        {
            status = GOAL_STATUS_BUDGET_LIMITED.to_string();
        }
        conn.execute(
            "UPDATE session_goals
                SET tokens_used=?2, time_used_seconds=time_used_seconds+?3, status=?4, updated_at=?5
              WHERE session_id=?1",
            rusqlite::params![
                session_id,
                tokens_used,
                time_delta_seconds,
                status,
                crate::clock::now_rfc3339()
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
) -> anyhow::Result<()> {
    let now = crate::clock::now_rfc3339();
    conn.execute(
        "INSERT INTO session_goals
            (session_id, goal_id, objective, status, token_budget, tokens_used, time_used_seconds, created_at, updated_at)
         VALUES(?1,?2,?3,?4,?5,0,0,?6,?6)
         ON CONFLICT(session_id) DO UPDATE SET
            goal_id=excluded.goal_id,
            objective=excluded.objective,
            status=excluded.status,
            token_budget=excluded.token_budget,
            tokens_used=0,
            time_used_seconds=0,
            created_at=excluded.created_at,
            updated_at=excluded.updated_at",
        rusqlite::params![
            session_id,
            make_goal_id(),
            objective,
            GOAL_STATUS_ACTIVE,
            token_budget,
            now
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
