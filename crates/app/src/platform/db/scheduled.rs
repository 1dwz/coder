//! 定时任务的持久层（`scheduled_tasks` 表）。
//!
//! # 这一层只存「配置与到点记账」，不存任务状态
//!
//! 一次触发建出来的就是一条**普通 run**（`runs` 表）与一条普通会话，所以
//! 「这次跑成功了吗」的权威答案在 `runs` 里，不在本表。本表只记三类事实：
//!
//! 1. 配置（标题 / 路径 / 指令 / 排期 / 启用）；
//! 2. 排期推进（`next_run_at`）与最近一次的**触发**结果（成功触发了哪个 run、
//!    因为「上一次还在跑」而跳过、还是触发本身失败）；
//! 3. 该任务**最近一次触发新建的会话**的 id（每次触发都新建一条会话，旧会话保留为历史、
//!    不再被续写）。
//!
//! 把 run 的状态抄一份进来会造出第二个作者：run 失败后本表还写着「运行中」，
//! 而两边都不报错。列表查询因此用 `LEFT JOIN` 现取（[`Db::list_scheduled_tasks`]），
//! 不落库成字段。
//!
//! # 时间口径
//!
//! `next_run_at` / `last_run_at` / `last_skip_at` 都是**整数纪元秒**（与
//! [`crate::platform::clock::unix_secs`] 同口径），不是本仓其它表用的本地偏移 RFC3339。
//! 理由：cron 的「下一次」是整数运算的结果，用整数存取不存在时区解释歧义，
//! 也不靠字符串比较；而 `created_at` / `updated_at` 仍按全仓统一口径存 RFC3339。
//!
//! # 有界性
//!
//! 行数上限由 [`crate::engine::schedule::MAX_SCHEDULES`] 在插入语句里**同一条 SQL**内把关
//! （`INSERT … SELECT … WHERE COUNT(*) < N`），不给「先数后插」留竞态窗口；
//! `due_scheduled_tasks` 每次只取一页（`limit`），单轮触发数量因此有界。

use super::*;

/// 排期种类：5 字段 cron 表达式。
pub const KIND_CRON: &str = "cron";
/// 排期种类：固定间隔（`spec` 是秒数）。
pub const KIND_INTERVAL: &str = "interval";

/// `scheduled_tasks` 的列清单（`SELECT` 与 `row_to_scheduled` 的下标必须同步）。
const SCHEDULE_COLUMNS: &str = "id, title, cwd, prompt, kind, spec, enabled, next_run_at, \
     session_id, last_run_at, last_run_id, last_error, last_skip_at, last_skip_reason, \
     run_count, created_at, updated_at";

/// 一条定时任务（`scheduled_tasks` 一行 + 最近一次 run 的**现取**状态）。
///
/// `last_run_status` / `last_run_error` 不入库：它们是 `runs` 表的投影，
/// 由列表查询当场 JOIN 出来（见模块文档）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScheduledTask {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub prompt: String,
    /// [`KIND_CRON`] 或 [`KIND_INTERVAL`]
    pub kind: String,
    /// cron 表达式，或间隔秒数（字符串形式，便于前端原样回填）
    pub spec: String,
    pub enabled: bool,
    /// 下一次触发的 Unix 秒；`0` = 还没算过（只可能出现在历史行上）
    pub next_run_at: u64,
    /// 最近一次触发新建的会话（每次触发都会新建一条；指向它的会话被删后清为 NULL）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    /// 最近一次触发建出的 run（下一次触发据此判断「上一次还在跑」，不叠加）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    /// 最近一次**触发**失败的原因（会话建不出来 / 建 run 失败 / 排期无法解析）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_skip_at: Option<u64>,
    /// 最近一次被跳过的原因（典型：「上一次的同一任务还在跑」）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_skip_reason: Option<String>,
    pub run_count: i64,
    pub created_at: String,
    pub updated_at: String,
    /// 最近一次 run 的状态（`runs.status`，现取；没有或已被删则为 `None`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_error: Option<String>,
}

/// 新建一条定时任务时的入参（已由 [`crate::engine::schedule`] 校验并归一）。
#[derive(Debug, Clone)]
pub struct NewScheduledTask {
    pub title: String,
    pub cwd: String,
    pub prompt: String,
    pub kind: String,
    pub spec: String,
    pub enabled: bool,
    pub next_run_at: u64,
}

/// 部分更新（`None` = 该字段不动）。
///
/// 为什么不让路由层拼 SQL：改 `spec` / `kind` 必须同时重算 `next_run_at`，
/// 那条判据属于领域层；本结构只承载「已经算好的值」。
#[derive(Debug, Clone, Default)]
pub struct ScheduledTaskPatch {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub prompt: Option<String>,
    pub kind: Option<String>,
    pub spec: Option<String>,
    pub enabled: Option<bool>,
    pub next_run_at: Option<u64>,
}

/// 定时任务数量已达上限（HTTP 层映射成 409）。
#[derive(Debug, Clone, Copy)]
pub struct ScheduleFull {
    pub limit: i64,
}

impl std::fmt::Display for ScheduleFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "定时任务已达上限 {} 条，先删掉不再需要的再新建",
            self.limit
        )
    }
}

impl std::error::Error for ScheduleFull {}

/// 定时任务 id：时间戳 + 进程内单调序号（与 `make_run_id` 同形，前缀区分实体）。
fn make_schedule_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "sch-{}-{:04x}",
        crate::platform::clock::stamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    )
}

/// 纪元秒 → `u64`（库里存的是 i64；负值按 0 处理，不 panic）。
fn secs_of(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// `Option<i64>` → `Option<u64>`（同上）。
fn opt_secs_of(v: Option<i64>) -> Option<u64> {
    v.map(secs_of)
}

/// 给列清单加表别名前缀（`list_scheduled_tasks` 的 JOIN 需要：`id` / `created_at`
/// 在两表里都有，不加前缀 SQLite 会报 ambiguous）。
fn prefixed_schedule_columns(alias: &str) -> String {
    SCHEDULE_COLUMNS
        .split(", ")
        .map(|c| format!("{alias}.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 一行 `scheduled_tasks`（不含 JOIN 出来的 run 状态）。
fn row_to_scheduled(r: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTask> {
    Ok(ScheduledTask {
        id: r.get(0)?,
        title: r.get(1)?,
        cwd: r.get(2)?,
        prompt: r.get(3)?,
        kind: r.get(4)?,
        spec: r.get(5)?,
        enabled: r.get::<_, i64>(6)? != 0,
        next_run_at: secs_of(r.get(7)?),
        session_id: r.get(8)?,
        last_run_at: opt_secs_of(r.get(9)?),
        last_run_id: r.get(10)?,
        last_error: r.get(11)?,
        last_skip_at: opt_secs_of(r.get(12)?),
        last_skip_reason: r.get(13)?,
        run_count: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
        // 由 `list_scheduled_tasks` 的 JOIN 补（单行读取时恒为 None）
        last_run_status: None,
        last_run_error: None,
    })
}

impl Db {
    /// 全部定时任务（按创建时间升序），带最近一次 run 的现取状态。
    ///
    /// 用一条 `LEFT JOIN` 而不是逐条 `get_run`：后者是 N+1，而这条查询每次打开
    /// 设置页都会跑一次，行数上限是 [`crate::engine::schedule::MAX_SCHEDULES`]。
    pub fn list_scheduled_tasks(&self) -> anyhow::Result<Vec<ScheduledTask>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {cols}, r.status, r.error
             FROM scheduled_tasks t
             LEFT JOIN runs r ON r.id = t.last_run_id
             ORDER BY t.created_at ASC, t.id ASC",
            cols = prefixed_schedule_columns("t")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            let mut task = row_to_scheduled(r)?;
            task.last_run_status = r.get(17)?;
            task.last_run_error = r.get(18)?;
            Ok(task)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 单条定时任务（不带 run 状态投影；调用方需要状态时读 `runs`）。
    pub fn get_scheduled_task(&self, id: &str) -> anyhow::Result<Option<ScheduledTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM scheduled_tasks WHERE id=?1"
        ))?;
        let mut rows = stmt.query_map([id], row_to_scheduled)?;
        Ok(rows.next().transpose()?)
    }

    /// 定时任务条数。
    ///
    /// **仅测试使用**：生产路径不需要这个数——上限判据住在
    /// [`Db::insert_scheduled_task`] 的那一条 SQL 里（`WHERE COUNT(*) < N`），
    /// 「先数后插」既多一次往返又留竞态窗口。
    #[cfg(test)]
    pub fn count_scheduled_tasks(&self) -> anyhow::Result<i64> {
        Ok(self
            .lock()?
            .query_row("SELECT COUNT(*) FROM scheduled_tasks", [], |r| r.get(0))?)
    }

    /// 插入一条定时任务。超过 `limit` 条时返回 [`ScheduleFull`]。
    ///
    /// 上限判据住在**这一条 SQL** 里（`WHERE (SELECT COUNT(*) …) < ?`）：先数后插
    /// 中间有窗口，而成对的 `INSERT … SELECT` 让「满了就不插」成为原子事实。
    pub fn insert_scheduled_task(
        &self,
        new: &NewScheduledTask,
        limit: i64,
    ) -> anyhow::Result<ScheduledTask> {
        let id = make_schedule_id();
        let ts = crate::platform::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "INSERT INTO scheduled_tasks(id, title, cwd, prompt, kind, spec, enabled,
                                         next_run_at, run_count, created_at, updated_at)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?9
             WHERE (SELECT COUNT(*) FROM scheduled_tasks) < ?10",
            rusqlite::params![
                id,
                new.title,
                new.cwd,
                new.prompt,
                new.kind,
                new.spec,
                new.enabled as i64,
                i64::try_from(new.next_run_at).unwrap_or(i64::MAX),
                ts,
                limit,
            ],
        )?;
        if n == 0 {
            return Err(ScheduleFull { limit }.into());
        }
        Ok(ScheduledTask {
            id,
            title: new.title.clone(),
            cwd: new.cwd.clone(),
            prompt: new.prompt.clone(),
            kind: new.kind.clone(),
            spec: new.spec.clone(),
            enabled: new.enabled,
            next_run_at: new.next_run_at,
            session_id: None,
            last_run_at: None,
            last_run_id: None,
            last_error: None,
            last_skip_at: None,
            last_skip_reason: None,
            run_count: 0,
            created_at: ts.clone(),
            updated_at: ts,
            last_run_status: None,
            last_run_error: None,
        })
    }

    /// 部分更新一条定时任务；返回更新后的行（不存在 → `None`）。
    ///
    /// 用「只拼非空字段」的 `UPDATE`：整行回写会把并发写入的另一半覆盖掉
    /// （例如用户在界面上改标题的同时，后台刚推进了 `next_run_at`）。
    pub fn update_scheduled_task(
        &self,
        id: &str,
        patch: &ScheduledTaskPatch,
    ) -> anyhow::Result<Option<ScheduledTask>> {
        let mut sets: Vec<&str> = Vec::new();
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(v) = patch.title.as_ref() {
            sets.push("title=?");
            params.push(Box::new(v.clone()));
        }
        if let Some(v) = patch.cwd.as_ref() {
            sets.push("cwd=?");
            params.push(Box::new(v.clone()));
        }
        if let Some(v) = patch.prompt.as_ref() {
            sets.push("prompt=?");
            params.push(Box::new(v.clone()));
        }
        if let Some(v) = patch.kind.as_ref() {
            sets.push("kind=?");
            params.push(Box::new(v.clone()));
        }
        if let Some(v) = patch.spec.as_ref() {
            sets.push("spec=?");
            params.push(Box::new(v.clone()));
        }
        if let Some(v) = patch.enabled {
            sets.push("enabled=?");
            params.push(Box::new(v as i64));
        }
        if let Some(v) = patch.next_run_at {
            sets.push("next_run_at=?");
            params.push(Box::new(i64::try_from(v).unwrap_or(i64::MAX)));
        }
        if sets.is_empty() {
            // 没有任何字段要改：这**不是**错误（前端可能只发了一个空补丁），
            // 但也不能悄悄当成成功——调用方拿到的行会原样返回，界面上看不出没改。
            return self.get_scheduled_task(id);
        }
        sets.push("updated_at=?");
        params.push(Box::new(crate::platform::clock::now_rfc3339()));
        let sql = format!("UPDATE scheduled_tasks SET {} WHERE id=?", sets.join(", "));
        let n = {
            let conn = self.lock()?;
            let mut stmt = conn.prepare(&sql)?;
            let mut slot = 0usize;
            for p in params.iter() {
                slot += 1;
                stmt.raw_bind_parameter(slot, p.as_ref())?;
            }
            // 最后一个占位符是 id
            slot += 1;
            stmt.raw_bind_parameter(slot, id)?;
            stmt.raw_execute()?
        };
        if n == 0 {
            return Ok(None);
        }
        self.get_scheduled_task(id)
    }

    /// 删除一条定时任务；返回是否真的删掉了一行。
    ///
    /// **不删它跑出来的会话与 run**：那些是用户已经读过的历史，删配置不该带走历史
    /// （与「删会话」是两件事，各自有入口）。
    pub fn delete_scheduled_task(&self, id: &str) -> anyhow::Result<bool> {
        let n = self
            .lock()?
            .execute("DELETE FROM scheduled_tasks WHERE id=?1", [id])?;
        Ok(n > 0)
    }

    /// 到点该触发的任务（`enabled=1` 且 `next_run_at <= now`），按到点先后排序。
    ///
    /// `limit` 是单轮触发上限：进程停机一整天后 restart 会有很多条同时到点，
    /// 一次全触发等于给自己造一波惊群。剩下的下一轮（`TICK_SECS` 后）继续。
    ///
    /// **`next_run_at = 0` 的畸形行也要捞出来**（不排除它）：正常创建路径一定有排期值，
    /// 所以 0 只能意味着「旧版本/手工改库留下来的损坏行」。而本句以前带 `next_run_at>0`，
    /// 于是那种行**永不触发、永不重算、永不报错**——用户看到的是「这条定时任务一直不跑」，
    /// 而界面一切正常（2026-12 审查 P3）。把 0 当成「立即到期」后，触发一次就会重算并推进排期，
    /// 损坏行自己就修好了。
    pub fn due_scheduled_tasks(&self, now: u64, limit: i64) -> anyhow::Result<Vec<ScheduledTask>> {
        let limit = limit.clamp(1, 200);
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM scheduled_tasks
             WHERE enabled=1 AND next_run_at<=?1
             ORDER BY next_run_at ASC, id ASC
             LIMIT {limit}"
        ))?;
        let rows = stmt.query_map([i64::try_from(now).unwrap_or(i64::MAX)], row_to_scheduled)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 记一次**成功触发**：推进排期、记下 run、记下**本次新建的会话**、累计次数。
    ///
    /// `session_id` 每次触发都被本次新建的会话覆盖（它只表示「最近一次触发的会话」，
    /// 不参与会话选择——每次触发都会另建一条新会话）。
    /// `last_run_id` 是下一次触发判断「上一次还在跑」（不叠加）的判据。
    ///
    /// `last_skip_*` 一并清空：跳过是「上一次没跑成」的说明，这一次真跑起来了，
    /// 留着旧说明会让界面同时说「在跑」和「跳过了」。
    pub fn record_schedule_fired(
        &self,
        id: &str,
        now: u64,
        next_run_at: u64,
        session_id: &str,
        run_id: &str,
    ) -> anyhow::Result<()> {
        let n = self.lock()?.execute(
            "UPDATE scheduled_tasks
                SET next_run_at=?2, last_run_at=?3, last_run_id=?4, session_id=?5,
                    last_error=NULL, last_skip_at=NULL, last_skip_reason=NULL,
                    run_count=run_count+1, updated_at=?6
              WHERE id=?1",
            rusqlite::params![
                id,
                i64::try_from(next_run_at).unwrap_or(i64::MAX),
                i64::try_from(now).unwrap_or(i64::MAX),
                run_id,
                session_id,
                crate::platform::clock::now_rfc3339(),
            ],
        )?;
        anyhow::ensure!(n > 0, "定时任务 {id} 已不存在，本次触发结果未记账");
        Ok(())
    }

    /// 记一次**跳过**（到点了但上一次还在跑）：只推进排期，不建 run。
    pub fn record_schedule_skip(
        &self,
        id: &str,
        now: u64,
        next_run_at: u64,
        reason: &str,
    ) -> anyhow::Result<()> {
        let n = self.lock()?.execute(
            "UPDATE scheduled_tasks
                SET next_run_at=?2, last_skip_at=?3, last_skip_reason=?4, updated_at=?5
              WHERE id=?1",
            rusqlite::params![
                id,
                i64::try_from(next_run_at).unwrap_or(i64::MAX),
                i64::try_from(now).unwrap_or(i64::MAX),
                reason,
                crate::platform::clock::now_rfc3339(),
            ],
        )?;
        anyhow::ensure!(n > 0, "定时任务 {id} 已不存在，本次跳过结果未记账");
        Ok(())
    }

    /// 记一次**触发失败**：推进排期（否则同一行会被每一轮重复捡起，每 20 秒撞一次）
    /// 并把原因留给界面。
    pub fn record_schedule_failure(
        &self,
        id: &str,
        next_run_at: u64,
        error: &str,
    ) -> anyhow::Result<()> {
        let n = self.lock()?.execute(
            "UPDATE scheduled_tasks
                SET next_run_at=?2, last_error=?3, updated_at=?4
              WHERE id=?1",
            rusqlite::params![
                id,
                i64::try_from(next_run_at).unwrap_or(i64::MAX),
                error,
                crate::platform::clock::now_rfc3339(),
            ],
        )?;
        anyhow::ensure!(n > 0, "定时任务 {id} 已不存在，本次失败原因未记账");
        Ok(())
    }

    /// 停用一条任务并留痕（排期无法解析时用：继续按旧排期转圈只会每轮失败一次）。
    pub fn disable_scheduled_task(&self, id: &str, reason: &str) -> anyhow::Result<()> {
        let n = self.lock()?.execute(
            "UPDATE scheduled_tasks SET enabled=0, last_error=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, reason, crate::platform::clock::now_rfc3339()],
        )?;
        anyhow::ensure!(n > 0, "定时任务 {id} 已不存在，未能停用");
        Ok(())
    }

    /// 给定时任务**绑定**会话（**仅测试**：生产路径的会话记录只发生在
    /// [`Db::record_schedule_fired`] 里，与 run id 一起写——两次写会让「绑定成功了
    /// 但记账失败」留下一条指向不存在 run 的行；生产触发已不再按 `session_id` 复用会话）。
    #[cfg(test)]
    pub fn bind_scheduled_session(&self, id: &str, session_id: &str) -> anyhow::Result<()> {
        let n = self.lock()?.execute(
            "UPDATE scheduled_tasks SET session_id=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, session_id, crate::platform::clock::now_rfc3339()],
        )?;
        anyhow::ensure!(n > 0, "定时任务 {id} 已不存在，未能绑定会话");
        Ok(())
    }

    /// 给定时任务**新建一条会话**（每次触发各建一条；标题由调用方给，与 `create_session` 的
    /// 「标题 = 目录名」不同：这一条要一眼看出它是哪个定时任务跑出来的）。
    pub fn create_scheduled_session(&self, cwd: &str, title: &str) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title = title.trim();
        let title = if title.is_empty() {
            format!("定时 · {}", crate::platform::paths::cwd_basename(cwd))
        } else {
            title.to_string()
        };
        let ts = crate::platform::clock::now_rfc3339();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at) VALUES(?1,?2,?3,?4,?4)",
            rusqlite::params![id, cwd, title, ts],
        )?;
        Ok(Session {
            id,
            cwd: cwd.into(),
            title,
            created_at: ts.clone(),
            updated_at: ts,
            parent_session_id: None,
        })
    }
}
