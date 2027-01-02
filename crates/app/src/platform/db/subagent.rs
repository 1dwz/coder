//! 子代理的持久层读数：子会话、并发计数、结论摘要、**交付认领**。
//!
//! # 为什么子代理需要独立的持久层方法
//!
//! 子代理不是新的一类实体：它就是**一个普通会话**（`sessions.parent_session_id` 回指派发者）
//! 加它自己的 run。所以这里没有任何新表，全部是在既有两张表上做**服务端侧**的投影——
//! 状态、并发数、结论都从库里算（`.coder/rules/服务器权威.md`：服务端持有事实，
//! 客户端只读可重拉覆盖的视图）。
//!
//!
//! # 交付认领（exactly-once）
//!
//! 子代理结束后的结论有两个出口（工具 `wait_teammate` 直接读 / 终态回注成一条消息），
//! 与后台任务同一形态，**只能交付一次**。裁定点住在库里而不是内存：
//! 本仓每次部署都会重启进程，内存标记一重启就清零，症状是同一份结果在历史里出现两遍。
//! 实现是 `settings` 表上的一次原子 `INSERT OR IGNORE`（主键冲突 = 已被别人认领），
//! 见 [`Db::claim_subagent_delivery`]。

use super::*;

/// 队友自动编号的键前缀（`settings` 表：`team_seq:<parent_session_id>:<role>`）。
///
/// 值是该父会话下该角色已发出的最大序号。按父会话 + 角色分开计数：`coder-0001`
/// 与 `reviewer-0001` 互不影响，删除队友后序号也不复用（旧上下文里的名字不会
/// 突然指向另一个队友）。
pub const TEAM_SEQ_KEY_PREFIX: &str = "team_seq:";

/// 单次读取队友过程读数的**硬**上行数（[`Db::run_transcript_rows`] 的夹取上限）。
///
/// 与工具侧的行数上限（`subagent::transcript::MAX_TRANSCRIPT_LINES`）同量级但刻意分开：
/// 工具侧是「模型要多少」，这里防的是「调用方传一个荒谬的数字把整段历史拉进内存」。
/// 多出来的一行是给「还有更早的」留的判据（调用方会传 `max_lines + 1`）。
pub const MAX_TRANSCRIPT_ROWS: usize = 256;

/// 「某一轮的消息窗口」判据（`cur` / `nxt` 两段 CTE）。
///
/// 唯一一份实现：三处读数（[`Db::run_transcript_rows`]、[`Db::last_tool_result`]、
/// [`Db::subagent_summary`]）共用，参数顺序固定为 `?1 = session_id`、`?2 = run_id`
/// （调用方其余参数从 `?3` 起接上）。窗口口径（起点 / 终点 / 可见性）见
/// [`Db::run_transcript_rows`] 的文档——抄成三份时改一处漏一处，症状是续接过的队友
/// 把上一轮的结论当成本轮的交付（跨轮串味）。
const RUN_WINDOW_CTES: &str = "WITH cur AS (\n                 SELECT user_message_id AS umid, created_at AS cat FROM runs WHERE id = ?2\n             ), nxt AS (\n                 SELECT user_message_id AS umid, created_at AS cat FROM runs\n                  WHERE session_id = ?1\n                    AND (created_at > (SELECT cat FROM cur)\n                         OR (created_at = (SELECT cat FROM cur) AND id > ?2))\n                  ORDER BY created_at ASC, id ASC LIMIT 1\n             )";

/// 同一窗口的 WHERE 条件（依赖 [`RUN_WINDOW_CTES`] 的 `cur` / `nxt`）。
const RUN_WINDOW_WHERE: &str = "m.session_id = ?1\n                AND m.superseded_by IS NULL\n                AND CASE WHEN (SELECT umid FROM cur) IS NOT NULL\n                         THEN m.id >= (SELECT umid FROM cur)\n                         ELSE m.created_at >= (SELECT cat FROM cur) END\n                AND CASE WHEN (SELECT umid FROM nxt) IS NOT NULL\n                         THEN m.id < (SELECT umid FROM nxt)\n                         WHEN (SELECT cat FROM nxt) IS NOT NULL\n                         THEN m.created_at < (SELECT cat FROM nxt)\n                         ELSE 1 END";

impl Db {
    /// 建一个**子代理会话**：`parent_session_id` 回指派发者。
    ///
    /// `cwd` 由调用方从父会话取（子代理与父代理在**同一个工作区**里干活——允许模型
    /// 指定别的目录等于给它一个越出授权的写入面）。
    pub fn create_subagent_session(
        &self,
        parent_id: &str,
        cwd: &str,
        title: &str,
    ) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title = if title.trim().is_empty() {
            crate::platform::paths::cwd_basename(cwd).to_string()
        } else {
            title.trim().to_string()
        };
        let ts = crate::platform::clock::now_rfc3339();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at, parent_session_id)
             VALUES(?1,?2,?3,?4,?4,?5)",
            rusqlite::params![id, cwd, title, ts, parent_id],
        )?;
        Ok(Session {
            id,
            cwd: cwd.into(),
            title,
            created_at: ts.clone(),
            updated_at: ts,
            parent_session_id: Some(parent_id.to_string()),
        })
    }

    /// 某会话派出的子代理（按创建时间升序），带各自**最新一条 run** 的摘要。
    ///
    /// 排序取升序：子代理是「派发顺序」的时间线，用户读的是「第一个派出去的现在怎样」，
    /// 与侧栏会话列表的「最近有人说话在上」是两种语义。
    pub fn subagent_children(
        &self,
        parent_id: &str,
    ) -> anyhow::Result<Vec<(Session, Option<RunBrief>)>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {cols},
                    r.id, r.status, r.phase
             FROM sessions s
             LEFT JOIN runs r ON r.id = (
                 SELECT id FROM runs WHERE session_id = s.id
                 ORDER BY created_at DESC, id DESC LIMIT 1
             )
             WHERE s.parent_session_id = ?1
             ORDER BY s.created_at ASC, s.id ASC",
            cols = prefixed_session_columns("s")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([parent_id], |r| {
            let s = row_to_session(r)?;
            let brief = match r.get::<_, Option<String>>(SESSION_ARITY)? {
                Some(id) => Some(RunBrief {
                    id,
                    status: r.get(SESSION_ARITY + 1)?,
                    phase: r.get(SESSION_ARITY + 2)?,
                    // 与侧栏列表同一口径：挂起中的提问由路由层按进程内注册表补齐。
                    pending_ask: false,
                    pending_ask_text: None,
                }),
                None => None,
            };
            Ok((s, brief))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某会话名下**此刻还在跑**的子代理 run 数（并发闸门的唯一判据）。
    ///
    /// 用 JOIN 而不是先拉子会话再逐个查 run：后者是 N+1，而这个判据在每次派发前都要跑一次。
    pub fn count_active_children(&self, parent_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sessions s
               JOIN runs r ON r.session_id = s.id
             WHERE s.parent_session_id = ?1 AND r.status IN ('pending','running')",
            [parent_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 认领一个子代理 run 的交付权：返回 `true` 表示**本次**调用赢得交付。
    ///
    /// 实现是 `settings` 上的一次 `INSERT OR IGNORE`（主键 `key` 即判据）：
    /// 并发/跨进程的两条交付路径里只有一条能把行插进去，另一条必然返回 `false`。
    /// 不用「先查再写」——那中间有窗口，而窗口内的重复交付在界面上是**两条一模一样的
    /// 结果消息**，用户无从判断哪条是真的。
    ///
    /// `by` 只用于排查（`tool` = `wait_teammate` 已交付，`inject` = 已回注成消息）。
    pub fn claim_subagent_delivery(&self, child_run_id: &str, by: &str) -> anyhow::Result<bool> {
        let key = format!("{SUBAGENT_DELIVERY_KEY_PREFIX}{child_run_id}");
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO settings(key, value) VALUES(?1, ?2)",
            rusqlite::params![key, by],
        )?;
        Ok(conn.changes() == 1)
    }

    /// 撤销一次交付认领（**只在投递确实失败时**用）。
    ///
    /// 为何必须显式撤销：自愈轮的判据是 `NOT EXISTS(settings 键)`——认领键留在库里就等于
    /// 告诉自愈轮「这条已交付」，那条结论就**永久丢失**了，而日志与读数全是成功。
    /// 撤销后下一轮维护会再试一次。
    pub fn release_subagent_delivery(&self, child_run_id: &str) -> anyhow::Result<()> {
        let key = format!("{SUBAGENT_DELIVERY_KEY_PREFIX}{child_run_id}");
        let conn = self.lock()?;
        conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// 子代理某次工具调用的结果原文（按 `tool_name` 取**该 run 窗口内最后一条**），没有则 `None`。
    ///
    /// 为什么不在这里写死工具名：`db` 是基础层，**不得依赖领域层**（成环红线；
    /// 原 `archEdges.test.mjs` 已删，当前无机械门禁）。工具名是业务契约，由调用方
    /// （`crate::engine::subagent`）传入——它才认识
    /// `crate::engine::finish::TOOL_NAME`。
    ///
    /// 为什么必须单独读结论卡（2026-12 真实任务实测）：子代理常常**只调 `finish_task` 交付**、
    /// 不写 assistant 正文，于是父代理通过 [`Db::subagent_summary`] 拿到的结论是空的——
    /// 那份真实交付物（结论卡里的 `blocks`）明明在库里，却没人搬过去，父代理只能自己再
    /// 核对一遍产物（实测它就那么做了，并如实写进了 `note` 块）。
    ///
    /// 只取 `run_id` 那一轮窗口内（同一份窗口判据，见 [`RUN_WINDOW_CTES`]）的最后一条：
    /// 同一会话可被续接（`assign_task`），只看整段会话会把第 1 轮的结论卡当成本轮的交付。
    pub fn last_tool_result(
        &self,
        session_id: &str,
        run_id: &str,
        tool_name: &str,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let sql = format!(
            "{RUN_WINDOW_CTES}
             SELECT m.tool_result FROM messages m
              WHERE {RUN_WINDOW_WHERE}
                AND m.role = 'tool' AND m.tool_name = ?3
                AND m.tool_result IS NOT NULL
              ORDER BY m.id DESC LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map(rusqlite::params![session_id, run_id, tool_name], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.next().transpose()?)
    }

    /// 子代理的**结论正文**：它在该 `run_id` 那一轮里最后一次落库的 assistant 正文
    /// （不看被压缩取代的行，也不取别的轮次）。
    ///
    /// 为什么取「最后一条 assistant 正文」而不是拼全部：交付要回答的是「这个子代理做完
    /// 之后说了什么」，而模型通常把结论写在这一条里。取整段历史会把中间过程一并塞进
    /// 父会话的上下文，实测一次 20 轮子任务能带出三万字符。
    ///
    /// 为什么必须带 `run_id` 窗口：续接的第 2 轮若无产出，按整段会话取最后一条会把
    /// 第 1 轮的结论当成本轮的交付（结论卡优先于正文，配 [`Db::last_tool_result`] 一起）。
    ///
    /// 结论卡（`finish_task` 的 tool_result）不在这里读：它由调用方经
    /// [`Db::last_tool_result`] 单独取。
    pub fn subagent_summary(
        &self,
        child_session_id: &str,
        run_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let sql = format!(
            "{RUN_WINDOW_CTES}
             SELECT m.content FROM messages m
              WHERE {RUN_WINDOW_WHERE}
                AND m.role = 'assistant'
                AND m.content IS NOT NULL AND trim(m.content) <> ''
              ORDER BY m.id DESC LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map(rusqlite::params![child_session_id, run_id], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.next().transpose()?)
    }

    /// 队友**某一轮**的消息窗口（工具 `get_teammate_transcript` 的唯一数据源）。
    ///
    /// # 窗口的定义（三条，缺一就串味）
    ///
    /// - **起点**：该 run 的 `runs.user_message_id`（它自己那条指令）；为空时退回
    ///   `messages.created_at >= runs.created_at`。两段都要有：字段为空是**真实形态**
    ///   （`run_exec` 落库前一瞬、以及测试直接建 run 时），只靠字段会让窗口整段消失。
    /// - **终点**：同会话**下一个** run 的 `user_message_id`（`created_at` / `id` 双键排序）；
    ///   它为空时退回 `messages.created_at < nxt.created_at`；连下一个 run 都没有则不设上限。
    ///   三档缺一不可：`user_message_id` 为 NULL 是**持久形态**（回填失败只 `warn`），
    ///   只靠字段作上界会让判据变成「无上界」——下一轮的消息整段落进上一轮的读数里。
    ///   两侧口径必须对称：起点有 `created_at` 兜底，终点也必须有。
    /// - **可见性**：只取 `superseded_by IS NULL`。压缩掉的行不是模型当时看到的东西，
    ///   把它们拼进来会让「它卡在哪一步」读错。
    ///
    /// # 为什么要单独一个查询，而不是 `load_history` 再切片
    ///
    /// 后者会把**整段**历史（含被取代行、含前几轮）拉进内存再丢，而 `messages` 是库里
    /// 最长的表；队友会话可以被反复续接，行数没有上限。这里 `LIMIT` 直接压到库上
    /// （多取一行由调用方判断是否还有更早的），单次代价与 `limit` 成正比。
    ///
    /// 返回序为**倒序**（最新一条在前）：调用方取的是「尾部 max_lines 条」，
    /// 倒序 + LIMIT 恰好就是尾部，取完再反转即是时间序。
    pub fn run_transcript_rows(
        &self,
        session_id: &str,
        run_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<Message>> {
        let limit = limit.clamp(1, MAX_TRANSCRIPT_ROWS) as i64;
        let conn = self.lock()?;
        // `cur` 为空（run 已不存在）时所有比较都是 NULL ⇒ 零行，不报错：
        // 「任务没了」由调用方按 `get_run` 判，这里只负责取数。
        let sql = format!(
            "{RUN_WINDOW_CTES}
             SELECT {cols}
               FROM messages m
              WHERE {RUN_WINDOW_WHERE}
              ORDER BY m.id DESC
              LIMIT ?3",
            cols = MESSAGE_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params![session_id, run_id, limit], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 已终态、却**没有任何交付认领**的子代理 run（周期维护自愈的输入）。
    ///
    /// 存在的理由：`on_child_finished` 只在 `agent::finalize_run` 里被调用，而写终态的路径
    /// 不止一条——panic 兜底、首轮 user 消息落库失败、重启恢复的 `cancelled`/`interrupted`、
    /// 「无活跃 entry 时取消 pending」。那些路径上子代理的结论**永远不会**回到派发者，
    /// 也没有任何日志点名（用户只看到「子代理跑完了但没回话」）。
    ///
    /// 所以判据放在库里、由维护轮补齐，而不是在每条路径上各接一次：判据只此一处，
    /// 将来再加一条终态路径也不会漏（`.coder/rules/服务器权威.md`：事实住库）。
    ///
    /// **`keep_secs` 必须与 [`prune_subagent_delivery_on`] 的窗口同值**：自愈窗口比标记的
    /// 保留窗口更宽时，标记被回收之后自愈会把同一条结论**再交付一遍**（历史里两条一模一样的
    /// 结果）。两者都由调用方传 `boot::MAINTENANCE_KEEP_SECS`。
    ///
    /// `limit` 有界：一轮只补固定条数，剩下的下一轮继续（7x24「单轮工作量有界」）。
    pub fn undelivered_subagent_runs(
        &self,
        keep_secs: i64,
        limit: usize,
    ) -> anyhow::Result<Vec<UndeliveredChild>> {
        // 截止时刻与 `runs.finished_at` 必须**同格式同精度**再比较：落库值全是 `clock`
        // 的本地偏移 RFC3339，这里也走同一个模块生成（理由同 `prune_subagent_delivery_on`）。
        let cutoff_text = crate::platform::clock::now_rfc3339_before_secs(keep_secs.max(0) as u64);
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT s.id, r.id, r.status, r.error
               FROM runs r
               JOIN sessions s ON s.id = r.session_id
              WHERE s.parent_session_id IS NOT NULL
                AND r.status IN ('done','error','cancelled','interrupted')
                AND r.finished_at IS NOT NULL AND r.finished_at >= ?2
                AND NOT EXISTS (
                    SELECT 1 FROM settings st WHERE st.key = ?1 || r.id
                )
              ORDER BY r.finished_at ASC
              LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![SUBAGENT_DELIVERY_KEY_PREFIX, cutoff_text, limit as i64],
            |r| {
                Ok(UndeliveredChild {
                    child_session: r.get(0)?,
                    run_id: r.get(1)?,
                    status: r.get(2)?,
                    error: r.get(3)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 子代理交付标记的回收（**只给测试**的自带锁入口）。
    ///
    /// 生产维护轮必须用 [`prune_subagent_delivery_on`]：`Db::maintain_storage` 已持有连接，
    /// 而 `Db` 的锁是 `std::sync::Mutex`（不可重入）——在里面再 `self.lock()` 会死锁。
    #[cfg(test)]
    pub fn prune_subagent_delivery(&self, keep_secs: i64) -> anyhow::Result<usize> {
        let conn = self.lock()?;
        prune_subagent_delivery_on(&conn, keep_secs)
    }

    /// 该父会话派出的队友总数（名册上限的唯一判据）。
    pub fn count_children(&self, parent_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE parent_session_id=?1",
            [parent_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 原子递增并返回下一个队友序号（`settings` 里按父会话 + 角色分开计数）。
    ///
    /// 为什么不是「查现有最大 kid + 1」：删除队友后编号会被复用，而父会话的上下文里
    /// 可能还留着旧 `coder-0001` 的结论；复用会让一个名字在历史上指向两个不同的队友。
    /// 事务里的 `UPDATE ... + 1` 同时解决并发申请拿到同一个号的问题。
    pub fn next_team_seq(&self, parent_id: &str, role: &str) -> anyhow::Result<i64> {
        let key = format!("{TEAM_SEQ_KEY_PREFIX}{parent_id}:{role}");
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO settings(key, value) VALUES(?1, '0')",
            [&key],
        )?;
        tx.execute(
            "UPDATE settings SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT) WHERE key=?1",
            [&key],
        )?;
        let raw: String = tx.query_row("SELECT value FROM settings WHERE key=?1", [&key], |r| {
            r.get(0)
        })?;
        tx.commit()?;
        raw.trim()
            .parse::<i64>()
            .map_err(|e| anyhow::anyhow!("队友序号损坏（{key}={raw:?}）: {e}"))
    }

    /// 父会话被删时清掉它的队友序号键（否则每个删掉的父会话都会留下几行 settings）。
    pub(in crate::platform::db) fn prune_team_seq_on(
        conn: &Connection,
        parent_id: &str,
    ) -> anyhow::Result<usize> {
        let like = format!("{TEAM_SEQ_KEY_PREFIX}{parent_id}:%");
        Ok(conn.execute("DELETE FROM settings WHERE key LIKE ?1", [like])?)
    }
}

/// 一条「终态但未交付」的子代理 run（[`Db::undelivered_subagent_runs`] 的行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndeliveredChild {
    pub child_session: String,
    pub run_id: String,
    pub status: String,
    pub error: Option<String>,
}

/// 子代理交付标记的回收：`settings` 不得随运行时间无界增长。
///
/// `_on` 变体：**维护轮已经持有连接**（`Db::maintain_storage` 的锁是 `std::sync::Mutex`，
/// 不可重入），在里面再调 `Db::prune_subagent_delivery` 会**死锁**——不是报错，是整个
/// 进程的每一次 DB 访问永久卡住。这一族的每个 prune 都有 `_on` 版本，理由相同。
///
/// 判据（两段，缺一即漏）：
/// ① 标记指向的 run **已不存在** → 删（会话/任务被删干净了，没人会再交付）；
/// ② run 已终态且 `finished_at` 早于 `keep_secs` → 删。
///
/// 为什么留着不立即删：交付标记是**唯一**的 exactly-once 判据，删早了第二次交付
/// 就会成功（同一条结论在历史里出现两遍）。保留窗口只需覆盖「最后一次可能的重放」，
/// 而重放只发生在进程重启后的恢复路径上，24h（`MAINTENANCE_KEEP_SECS`）足够宽。
pub(crate) fn prune_subagent_delivery_on(
    conn: &Connection,
    keep_secs: i64,
) -> anyhow::Result<usize> {
    let prefix = SUBAGENT_DELIVERY_KEY_PREFIX;
    // 保留窗口的截止时刻必须与 `runs.finished_at` **同格式同精度**再比较：
    // 落库值全是 `clock` 的本地偏移 RFC3339，所以这里也走同一个模块生成，
    // 而不是自己拼一份（格式一旦分叉，字符串比较即时间比较的前提就失效——
    // 症状是「清理要么永不动手，要么一次清空」）。
    let cutoff_text = crate::platform::clock::now_rfc3339_before_secs(keep_secs.max(0) as u64);
    let n = conn.execute(
        "DELETE FROM settings
          WHERE substr(key, 1, length(?1)) = ?1
            AND NOT EXISTS (
                SELECT 1 FROM runs r
                 WHERE r.id = substr(key, length(?1) + 1)
                   AND (r.finished_at IS NULL OR r.finished_at >= ?2)
            )",
        rusqlite::params![prefix, cutoff_text],
    )?;
    Ok(n)
}
