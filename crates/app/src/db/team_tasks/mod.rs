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
    /// 队长已消费这条结论的时刻；`None` = 还没被任何一轮读到（v10 投递标记）。
    ///
    /// 「队长本轮结束时到达的成员结论永久丢失」的修法就落在这列上：投递路径是
    /// `request_input`（只对活跃 run 生效），队长不活跃时结论只落库、这列保持 `NULL`；
    /// 下一轮的 `team_wait_tasks` 与轮首注入都以「未投递」为判据，而不是靠
    /// 「相对调用时刻变了」——已完成的结论在快照里不算变化。
    /// （`team_wait_tasks` 已并入 `team_delegate_task` 的阻塞等待；这列的语义不变。）
    pub delivered_at: Option<String>,
    /// 成员最近一条进度摘要（`None` = 还没报过进度）。
    pub progress: Option<String>,
    /// `progress` 的写入时刻（前端据此显示「多久没动静」）。
    pub progress_at: Option<String>,
    /// 这条任务被**哪一个执行认领**的时刻（v12）。`None` = 还在队列里没人认领。
    ///
    /// 认领与 `queued → running` 在**同一个条件 UPDATE** 里完成（[`Db::claim_team_task`]）：
    /// 两个调度者同时拉起同一张排队任务时，只有一个能拿到 1 行受影响，另一个拿到 0 ——
    /// 而不是两边各建一个 run、各花一次 LLM 调用跑同一件事。
    pub claimed_at: Option<String>,
    /// 返工计数的作用域键（v12，`<队长会话>:<目标>`；`None` = 不计数）。
    ///
    /// 验收不通过的轮次记在这个键上：**一个目标一份预算**，不同目标互不资助、
    /// 已用轮次不因某次通过而回滚（见 `crate::db::Db::bump_acceptance_rounds`）。
    pub scope_id: Option<String>,
    /// 成员这次执行调用过的工具（v13，JSON 数组，元素见 [`ToolCallBrief`]）。
    ///
    /// 落库时刻是**成员 run 收尾**：再晚一步，`finish_run` 就把这批 `run_events`
    /// 收敛成一条摘要，谁也重建不出「它到底动了什么」。读取走 [`Db::team_task_tools`]。
    pub tools_json: Option<String>,
}

const TEAM_TASK_COLUMNS: &str = "id, team_session_id, member_id, member_session_id, task, status, \
                                  result, error, run_id, created_at, updated_at, \
                                  delivered_at, progress, progress_at, claimed_at, scope_id, tools_json";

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
        delivered_at: r.get(11)?,
        progress: r.get(12)?,
        progress_at: r.get(13)?,
        claimed_at: r.get(14)?,
        scope_id: r.get(15)?,
        tools_json: r.get(16)?,
    })
}

impl Db {
    /// 新建一条 `queued` 任务。满了返回 [`TeamTaskFull`]。
    ///
    /// 先淘汰最老的终态任务再判满：终态任务是历史，让位给新委派比拒绝新委派合理。
    ///
    /// `scope_id` 是返工预算的作用域键（`None` = 这张任务不进任何返工链、不计数）。
    /// 由调用方（`team::runtime::delegate`）给出：**它是「同一个交付物」的身份**，
    /// 服务端无法从任务正文里猜出来（每轮修复的正文都不一样），只能由队长声明。
    pub fn create_team_task(
        &self,
        team_session_id: &str,
        member_id: &str,
        member_session_id: Option<&str>,
        task: &str,
        scope_id: Option<&str>,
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
             created_at, updated_at, scope_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?8)",
            rusqlite::params![id, team_session_id, member_id, member_session_id, task.trim(), TEAM_TASK_QUEUED, ts, scope_id],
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
            delivered_at: None,
            progress: None,
            progress_at: None,
            claimed_at: None,
            scope_id: scope_id.map(str::to_string),
            tools_json: None,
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

    /// 全库范围内**排在车队里**的成员：所有仍有 `queued` 任务的 `(队长会话, 成员 id)`。
    ///
    /// # 为什么需要它（这是「孤儿 queued 任务」自愈的输入）
    ///
    /// 任务的推进有三个触发点：委派尾部、成员 run 收尾、取消。三者都只在**事件发生的
    /// 那一刻**推开车道。于是存在一条没有任何人会去补的路径：建行成功但启动没有发生
    /// （进程恰在两步之间被杀、`spawn_run` 回调返回 false、或启动路径上任何一次 `return`），
    /// 该任务就永远停在 `queued`——用户看到的是「派了任务没反应」，直到下一次任意事件
    /// 或重启才偶然被推进（2026-11-28 实机抓到：18:28 建行，18:40 另一条任务被取消才触发）。
    ///
    /// 周期维护要的正是「现在还有谁在排队」这一条读，而不是逐会话全量扫描任务表：
    /// 返回去重后的成员集合，调用方对每个成员调一次 `start_next_for_member`（幂等，
    /// 车道忙时它自己让位）。判据只认 `status='queued'`：终态与 `running` 不在射程内，
    /// 于是有界——排队的成员数最多等于名册规模。
    pub fn queued_team_members(&self) -> anyhow::Result<Vec<(String, String)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT team_session_id, member_id FROM team_tasks WHERE status='queued' \
             ORDER BY team_session_id, member_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某成员子会话**当前正在执行**的任务（`running` 优先）。
    ///
    /// # 为什么不能只写 `ORDER BY created_at DESC`
    ///
    /// 车道忙时新委派的任务只能停在 `queued`（`start_next_for_member` 让位），而 `queued`
    /// 一定比 `running` 那条**创建得更晚**——按创建时间倒序取第一条，拿到的永远是**
    /// 排队的那条**，而不是刚跑完的那条。名册条据此把正在执行的成员显示成「排队中」，
    /// 更严重的是 `on_member_run_finished` 曾用它定位要收尾的任务（2026-11-28 实测缺陷，
    /// 见该函数文档）。判据因此改成「`running` 在前，其次按创建顺序」。
    ///
    /// 收尾路径**不该**再用本函数定位任务（它按 `run_id` 查，见
    /// [`Db::team_task_of_run`]）；本函数只服务「这个成员现在在跑什么」这类展示与调度判断。
    pub fn active_team_task_for_member(
        &self,
        member_session_id: &str,
    ) -> anyhow::Result<Option<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks \
             WHERE member_session_id=?1 AND status IN ('queued','running') \
             ORDER BY (status='running') DESC, created_at ASC LIMIT 1"
        ))?;
        let mut rows = stmt.query_map([member_session_id], row_to_team_task)?;
        Ok(rows.next().transpose()?)
    }

    /// 某次执行（`runs.id`）承接的任务。**收尾路径的唯一判据**。
    ///
    /// 一次成员 run 只对应一条任务，而「这个成员当前活跃任务」可能有多条（running + 排队的），
    /// 用后者反推收尾对象会在存在排队任务时认错对象：把排队的那条判 failed，真正跑完的
    /// 那条永远停在 `running`，于是该成员的车道被「有 running 任务」永久拦住。
    /// 判据只有一个：这条 run 当初登记在哪个任务上（`team_tasks.run_id`）。
    pub fn team_task_of_run(&self, run_id: &str) -> anyhow::Result<Option<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks WHERE run_id=?1 \
             AND status IN ('queued','running') ORDER BY created_at DESC LIMIT 1"
        ))?;
        let mut rows = stmt.query_map([run_id], row_to_team_task)?;
        Ok(rows.next().transpose()?)
    }

    /// 某次执行（`runs.id`）承接的任务，**不限状态**。
    ///
    /// 收尾快照（`runtime::capture_member_tool_calls`）专用：成员正常回报时任务已经是
    /// `completed`，而 [`Db::team_task_of_run`] 只看活跃任务——用它会让最常见的成功路径
    /// 拿不到工具流水。其余判据（收尾归属）仍然只认活跃态的版本。
    pub fn team_task_of_run_any(&self, run_id: &str) -> anyhow::Result<Option<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks WHERE run_id=?1 \
             ORDER BY created_at DESC LIMIT 1"
        ))?;
        let mut rows = stmt.query_map([run_id], row_to_team_task)?;
        Ok(rows.next().transpose()?)
    }

    /// 记一条成员进度（一句话），供名册条与任务面板显示「在干什么、多久没动静」。
    ///
    /// 只对活跃任务生效：终态任务上再写进度会让界面显示「已完成但还在跑 cargo test」。
    /// 进度是**可覆盖的当前值**，不追加历史（追加历史等于给表引入无界增长的第二条维度）。
    pub fn set_team_task_progress(&self, id: &str, progress: &str) -> anyhow::Result<bool> {
        let progress = progress.trim();
        if progress.is_empty() {
            return Ok(false);
        }
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET progress=?2, progress_at=?3, updated_at=?3 \
             WHERE id=?1 AND status IN ('queued','running')",
            rusqlite::params![id, progress, ts],
        )?;
        Ok(n > 0)
    }

    /// 落一份「成员这次执行调用过哪些工具」的快照（成员 run 收尾、清事件之前）。
    ///
    /// # 为什么**不限任务状态**
    ///
    /// 快照只有一次写入机会：紧接着 `finish_run` 就把该 run 的重型事件收敛成一条摘要。
    /// 而最常见的成功路径是「成员用 `team_report` 回报 → 任务变 `completed` → run 结束 →
    /// 收尾快照」——那时任务**已经是终态**。旧写法按「只写活跃任务」过滤，于是成功路径一次
    /// 都写不进去，卡片上的工具流水只能靠「事件还没被回收」这个时间窗碰运气（2026-11-28 真机
    /// 冒烟实测：同一个 batch 里 worker 的流水为空、task-acceptance 有 12 条，纯粹是轮询时序差异）。
    ///
    /// 重复写入是幂等的（同一次执行的同一份投影），所以不必再判一次状态。
    pub fn set_team_task_tools(&self, id: &str, tools_json: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET tools_json=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, tools_json, ts],
        )?;
        Ok(n > 0)
    }

    /// 某条任务的工具流水（`tools_json` 优先，其次读该 run 的事件日志）。
    ///
    /// 两条来源是**同一个投影**的两个时刻：
    /// - 任务还在跑 → `run_events` 里有工具块事件，读时投影最即时；
    /// - 任务已收尾 → 那批事件已被 `finish_run` 收敛，只剩收尾时落的 `tools_json`。
    ///
    /// 调用方不需要知道当下是哪种（面板与委派结果都只关心「它调了什么」），
    /// 判据只在这一处。
    pub fn team_task_tools(
        &self,
        task: &TeamTask,
    ) -> anyhow::Result<Vec<super::runs::ToolCallBrief>> {
        if let Some(raw) = task.tools_json.as_deref().filter(|s| !s.trim().is_empty()) {
            // 坏形状按空处理并告警：一份读不懂的快照不该让整块面板读不出来。
            match serde_json::from_str::<Vec<super::runs::ToolCallBrief>>(raw) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    tracing::warn!(task = %task.id, "读取任务工具流水失败（按空处理）: {e:#}")
                }
            }
        }
        match task.run_id.as_deref() {
            Some(rid) => self.recent_tool_calls(rid),
            None => Ok(Vec::new()),
        }
    }

    /// 该队长会话里**还没被读过**的终态结论（`delivered_at IS NULL`），按创建顺序。
    ///
    /// 这就是「队长本轮结束时到达的成员结论」的拉取入口。旧实现只有推（`request_input`
    /// 到活跃 run），队长那一刻不在活跃 run 里结论就再也不会被任何人读到：下一次委派只带
    /// 它自己那一批任务，很早以前完成的那条没有任何一处会再提到它。
    pub fn undelivered_team_reports(&self, team_session_id: &str) -> anyhow::Result<Vec<TeamTask>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TEAM_TASK_COLUMNS} FROM team_tasks \
             WHERE team_session_id=?1 AND delivered_at IS NULL \
               AND status IN ('completed','failed','cancelled') \
             ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([team_session_id], row_to_team_task)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 同上，但只收「成功完成」的那类（`completed`）。
    ///
    /// 轮首注入只该搬**结论**：失败/取消的原因已经由 `deliver_report` 在发生时推给队长了
    /// （或留在大盘里可见），把它们在下一轮再重复一遍会占上下文又不带新信息。
    pub fn undelivered_completed_reports(
        &self,
        team_session_id: &str,
    ) -> anyhow::Result<Vec<TeamTask>> {
        Ok(self
            .undelivered_team_reports(team_session_id)?
            .into_iter()
            .filter(|t| t.status == TEAM_TASK_COMPLETED)
            .collect())
    }

    /// 标记这些结论已被队长消费（幂等；已标记的保持原时刻）。
    pub fn mark_team_reports_delivered(&self, ids: &[String]) -> anyhow::Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let ts = crate::clock::now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let mut n = 0usize;
        for id in ids {
            n += tx.execute(
                "UPDATE team_tasks SET delivered_at=?2 WHERE id=?1 AND delivered_at IS NULL",
                rusqlite::params![id, ts],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// **认领**：把一条排队任务绑定到一次执行上，返回是否认领成功。
    ///
    /// 认领 = `queued → running` **加上** `claimed_at` / `run_id` 的写入，三者在一个条件
    /// `UPDATE` 里完成。判据是「行是否真的变了」：
    /// - 1 行 → 这次执行拿到了这张任务；
    /// - 0 行 → 别人先认领了（或任务已被取消）。**调用方据此放弃自己刚建出的 run**，
    ///   而不是让两个 run 跑同一件事。
    ///
    /// 为什么不能先 `SELECT … WHERE status='queued'` 再 `UPDATE`：两个调度者可以同时读到
    /// `queued`，各建一个成员 run、各花一次 LLM 调用，症状是「同一个任务做了两遍、两份
    /// 结论重复投递」，而库里看不出冲突——两次 UPDATE 都成功。
    ///
    /// `claimed_at IS NULL` 也进判据：字段已写而状态没跟上的历史残行不得被再次认领。
    pub fn claim_team_task(&self, id: &str, run_id: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET status=?2, run_id=?3, claimed_at=?4, updated_at=?4 \
             WHERE id=?1 AND status=?5 AND claimed_at IS NULL",
            rusqlite::params![id, TEAM_TASK_RUNNING, run_id, ts, TEAM_TASK_QUEUED],
        )?;
        Ok(n > 0)
    }

    /// 完成：**必须带一条非空结论**。没有结论的「完成」不接受（见模块文档）。
    ///
    /// 只接受 `queued` / `running` 的任务：终态任务不能再被改写（一次迟到的回报不该覆盖
    /// 已完成或已取消的结论）。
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

    /// 任务以失败收尾。
    ///
    /// **返工预算在这里消耗**，而不是在各调用点各自记一次：任务变成 `failed` 就是
    /// 「这一轮产出不可用」这个事实本身，无论它来自成员的 `status=failed`、成员 run
    /// 出错、还是重启时起不动。把计数挂在「谁调用了我」上，会漏掉最常见的一种
    /// （成员直接崩掉、没来得及回报）——那时预算永远不消耗，返工可以无限循环。
    ///
    /// 取消（`cancelled`）**不**消耗轮次：那是队长的决定，不是一次失败的尝试。
    ///
    /// 三件事在**同一个临界区**里完成（读 scope → 改状态 → 累加轮次）：
    /// 分两次锁会在这把非重入锁上死锁，分两个事务则会留下「任务已失败但预算没扣」的窗口。
    pub fn fail_team_task(&self, id: &str, error: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        let conn = self.lock()?;
        let scope: Option<(Option<String>, String)> = conn
            .query_row(
                "SELECT scope_id, team_session_id FROM team_tasks WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let n = conn.execute(
            "UPDATE team_tasks SET status=?2, error=?3, updated_at=?4 \
             WHERE id=?1 AND status IN ('queued','running')",
            rusqlite::params![id, TEAM_TASK_FAILED, error, ts],
        )?;
        if n == 0 {
            return Ok(false);
        }
        if let Some((Some(scope), team_session_id)) = scope {
            // 轮次写失败只告警：任务已经是终态，这里判错会让调用方以为收尾失败、
            // 进而重复处理同一条任务。少记一轮的代价是「多允许一次重派」。
            if let Err(e) =
                super::acceptance_rounds::bump_rounds_on(&conn, &scope, &team_session_id, &ts)
            {
                tracing::warn!(task = %id, scope = %scope, "记录返工轮次失败（预算未消耗）: {e:#}");
            }
        }
        Ok(true)
    }

    /// 把一条仍在 `running` 的任务换绑到新的执行（宿主重启后就地续跑）。
    ///
    /// 为什么必须换绑：`team_task_of_run` 是收尾的唯一判据，续跑起的是**新 run id**，
    /// 不换绑的话新 run 收尾时按 run 查不到任务，那条任务会永远停在 `running`——
    /// 而它占着成员车道，该成员后面所有 `queued` 任务都不再启动。
    ///
    /// 只对 `running` 生效：终态任务不得被一次续跑复活。
    pub fn rebind_team_task_run(&self, id: &str, run_id: &str) -> anyhow::Result<bool> {
        let ts = crate::clock::now_rfc3339();
        // `claimed_at` 一起换：它是「这条任务现在归哪个执行」的唯一可见读数，
        // 只换 `run_id` 会让面板显示「已认领」却指不出是谁在跑（续跑起的是新 run）。
        let n = self.lock()?.execute(
            "UPDATE team_tasks SET run_id=?2, claimed_at=?3, updated_at=?3 WHERE id=?1 AND status=?4",
            rusqlite::params![id, run_id, ts, TEAM_TASK_RUNNING],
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
