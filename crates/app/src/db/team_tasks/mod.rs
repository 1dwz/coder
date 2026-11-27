//! `team_tasks` 表：编排任务的持久化（Orchestrator 委派，v9）。
//!
//! 为什么独立成表而不是从工具结果里捞：任务状态会被**系统**改写（成员 run 结束 →
//! completed/failed、队长取消 → cancelled、启动恢复时把孤儿任务标 failed），那些改写没有
//! 对应的模型工具调用；从工具结果反推会把「宿主事实」说成「模型决定」。
//!
//! # 状态机
//!
//! ```text
//! queued ──→ running ──→ completed
//!   │           │
//!   │           ├──→ failed      （成员 run 以 error/cancelled 结束，或成员回报失败）
//!   └───────────┴──→ cancelled   （队长取消；queued 的直接取消，running 的取消成员 run）
//! ```
//!
//! 终态只有 `completed` / `failed` / `cancelled`。**只有拿到一条已发布的结果才能进入 completed**
//! ——这保证了「完成」在队长时间线上一定看得到东西（与上游同一约束）。
//!
//! # 有界性
//!
//! 一个队长会话的任务数上限 [`MAX_TASKS_PER_SESSION`]（7x24：表规模有界）。超限时**淘汰最老的
//! 终态任务**；全是活跃任务时拒绝新委派（返回 [`TeamTaskFull`]），不静默丢弃。

use super::*;

/// 一个队长会话最多保留多少条任务（含终态）。
///
/// 取 200：一支团队一次工作流通常派几到几十个任务；200 足够覆盖一次长会话的全部历史，
/// 又让表规模有上界（会话数 × 200）。
pub const MAX_TASKS_PER_SESSION: i64 = 200;

/// 任务状态字面量（`team_tasks.status`）。
pub const TEAM_TASK_QUEUED: &str = "queued";
pub const TEAM_TASK_RUNNING: &str = "running";
pub const TEAM_TASK_COMPLETED: &str = "completed";
pub const TEAM_TASK_FAILED: &str = "failed";
pub const TEAM_TASK_CANCELLED: &str = "cancelled";

/// 任务数达到上限时 `create_team_task` 返回的错误类型（调用方据此 409，不是 500）。
#[derive(Debug, thiserror::Error)]
#[error(
    "本会话的团队任务已达上限 {MAX_TASKS_PER_SESSION} 条，且全部仍在进行；请先等待或取消部分任务"
)]
pub struct TeamTaskFull;

/// 一条团队任务。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TeamTask {
    pub id: String,
    /// 队长会话 id（任务归属它；删队长会话时级联清任务）。
    pub team_session_id: String,
    /// 承接成员的角色 id（内置角色 id，或 `Agents/<id>.md` 的文件名）。
    pub member_id: String,
    /// 承接成员的子会话 id（委派时创建；为空表示还没建出来）。
    pub member_session_id: Option<String>,
    /// 任务正文（队长写的「有边界的目标」）。
    pub task: String,
    pub status: String,
    /// 成员发布的结论（completed 时才有）。
    pub result: Option<String>,
    /// 失败原因（failed 时才有）。
    pub error: Option<String>,
    /// 成员子会话里执行本任务的那个 run（用于取消 / 追溯）。
    pub run_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

const TEAM_TASK_COLUMNS: &str = "id, team_session_id, member_id, member_session_id, task, status, \
                                  result, error, run_id, created_at, updated_at";

fn row_to_team_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<TeamTask> {
    Ok(TeamTask {
        id: r.get(0)?,
        team_session_id: r.get(1)?,
        member_id: r.get(2)?,
        member_session_id: r.get(3)?,
        task: r.get(4)?,
        status: r.get(5)?,
        result: r.get(6)?,
        error: r.get(7)?,
        run_id: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

impl Db {
    /// 新建一条 `queued` 任务。满了返回 [`TeamTaskFull`]。
    ///
    /// 先淘汰最老的终态任务再判满：终态任务是历史，让位给新委派比拒绝新委派合理。
    pub fn create_team_task(
        &self,
        team_session_id: &str,
        member_id: &str,
        member_session_id: Option<&str>,
        task: &str,
    ) -> anyhow::Result<TeamTask> {
        if task.trim().is_empty() {
            anyhow::bail!("任务正文不能为空");
        }
        let id = make_team_task_id();
        let ts = crate::clock::now_rfc3339();
        let conn = self.lock()?;
        let active: i64 = conn.query_row(
            "SELECT COUNT(*) FROM team_tasks WHERE team_session_id=?1 AND status IN ('queued','running')",
            [team_session_id],
            |r| r.get(0),
        )?;
        if active >= MAX_TASKS_PER_SESSION {
            return Err(TeamTaskFull.into());
        }
        conn.execute(
            "INSERT INTO team_tasks(id, team_session_id, member_id, member_session_id, task, status, \
             created_at, updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",
            rusqlite::params![id, team_session_id, member_id, member_session_id, task.trim(), TEAM_TASK_QUEUED, ts],
        )?;
        self.evict_finished_team_tasks_on(&conn, team_session_id)?;
        Ok(TeamTask {
            id,
            team_session_id: team_session_id.into(),
            member_id: member_id.into(),
            member_session_id: member_session_id.map(str::to_string),
            task: task.trim().into(),
            status: TEAM_TASK_QUEUED.into(),
            result: None,
            error: None,
            run_id: None,
            created_at: ts.clone(),
            updated_at: ts,
        })
    }

    /// 总数超 [`MAX_TASKS_PER_SESSION`] 时，把**最老的终态任务**删到上限内。
    /// 全是活跃任务时什么都不删（活跃任务由上面的 `active >= MAX` 拦住）。
    fn evict_finished_team_tasks_on(
        &self,
        conn: &Connection,
        team_session_id: &str,
    ) -> anyhow::Result<()> {
        conn.execute(
            "DELETE FROM team_tasks WHERE id IN (
                 SELECT id FROM team_tasks
                 WHERE team_session_id=?1 AND status IN ('completed','failed','cancelled')
                 ORDER BY created_at ASC
                 LIMIT MAX(1, (SELECT COUNT(*) FROM team_tasks WHERE team_session_id=?1) - ?2)
             )",
            rusqlite::params![team_session_id, MAX_TASKS_PER_SESSION],
        )?;
        Ok(())
    }

    pub fn get_team_task(&self, id: &str) -> anyhow::Result<Option<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks WHERE id=?1"
        ))?;
        let mut rows = stmt.query_map([id], row_to_team_task)?;
        Ok(rows.next().transpose()?)
    }

    /// 某队长会话的全部任务，按创建顺序。
    pub fn list_team_tasks(&self, team_session_id: &str) -> anyhow::Result<Vec<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks WHERE team_session_id=?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([team_session_id], row_to_team_task)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某成员子会话**当前活跃**的任务（queued/running）。一个成员一条车道，至多一条。
    pub fn active_team_task_for_member(
        &self,
        member_session_id: &str,
    ) -> anyhow::Result<Option<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks \
             WHERE member_session_id=?1 AND status IN ('queued','running') \
             ORDER BY created_at DESC LIMIT 1"
        ))?;
        let mut rows = stmt.query_map([member_session_id], row_to_team_task)?;
        Ok(rows.next().transpose()?)
    }

    /// 标记进入执行（已建出成员 run）。只对 `queued` 生效——已取消的任务不得复活。
    pub fn start_team_task(&self, id: &str, run_id: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET status=?2, run_id=?3, updated_at=?4 WHERE id=?1 AND status=?5",
            rusqlite::params![id, TEAM_TASK_RUNNING, run_id, ts, TEAM_TASK_QUEUED],
        )?;
        Ok(n > 0)
    }

    /// 完成：**必须带一条非空结论**。没有结论的「完成」不接受（见模块文档）。
    pub fn complete_team_task(&self, id: &str, result: &str) -> anyhow::Result<bool> {
        let result = result.trim();
        if result.is_empty() {
            anyhow::bail!("任务完成必须带一条非空结论");
        }
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET status=?2, result=?3, error=NULL, updated_at=?4 \
             WHERE id=?1 AND status IN ('queued','running')",
            rusqlite::params![id, TEAM_TASK_COMPLETED, result, ts],
        )?;
        Ok(n > 0)
    }

    pub fn fail_team_task(&self, id: &str, error: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET status=?2, error=?3, updated_at=?4 \
             WHERE id=?1 AND status IN ('queued','running')",
            rusqlite::params![id, TEAM_TASK_FAILED, error, ts],
        )?;
        Ok(n > 0)
    }

    /// 取消（队长）。只对活跃任务生效；返回它关联的 run id 供调用方取消成员 run。
    ///
    /// 三种返回必须分开（混同会让「已终态」与「不存在」不可区分）：
    /// - `Ok(Some(run_id))`：已取消；`run_id` 为 `None` = 还没建出 run（queued）；
    /// - `Ok(None)`：任务存在但已终态，什么都不做；
    /// - `Err`：任务不存在 / 库故障。
    pub fn cancel_team_task(&self, id: &str) -> anyhow::Result<Option<Option<String>>> {
        let ts = crate::clock::now_rfc3339();
        let conn = self.lock()?;
        // 一次查两列：status 用来判活跃，run_id 允许为 NULL（queued 时还没 run）。
        // 不能只查 run_id 再用 `.optional()` 判「有没有」——queued 任务的 run_id 本来就是 NULL。
        let row: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT status, run_id FROM team_tasks WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((status, run_id)) = row else {
            anyhow::bail!("任务 {id} 不存在");
        };
        if status != TEAM_TASK_QUEUED && status != TEAM_TASK_RUNNING {
            return Ok(None);
        }
        conn.execute(
            "UPDATE team_tasks SET status=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, TEAM_TASK_CANCELLED, ts],
        )?;
        Ok(Some(run_id))
    }
}

/// 启动恢复：进程重启后，所有还停在 `running` 的任务其成员 run 已不在内存——
/// 如实标成 failed（原因写明「宿主重启」），由队长决定要不要重派。
///
/// `queued` 的任务不动：它们还没有 run，由 `team::runtime::resume_queued` 重新拉起。
pub fn fail_orphan_running_team_tasks(conn: &Connection) -> anyhow::Result<usize> {
    let ts = crate::clock::now_rfc3339();
    let n = conn.execute(
        "UPDATE team_tasks SET status=?1, error=?2, updated_at=?3 WHERE status=?4",
        rusqlite::params![
            TEAM_TASK_FAILED,
            "宿主重启，执行被中断；可重新委派",
            ts,
            TEAM_TASK_RUNNING
        ],
    )?;
    Ok(n)
}

/// 任务 id：`tt-<毫秒时间戳>-<随机后缀>`。可读、可排序、不撞车。
fn make_team_task_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = crate::clock::stamp_millis();
    format!("tt-{ms}-{n:04}")
}

#[cfg(test)]
mod tests;
