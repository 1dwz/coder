//! 运行中插入输入（`run_inputs`）与任务队列（`run_queue`）
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;
impl Db {
    /// 追加一条待注入输入（运行中的任务）。返回落库后的记录。
    ///
    /// 只入队不直接插消息：agent 在轮边界从队列取出并作为 user 消息插入，
    /// 保证注入点总落在「一次 assistant 请求完成之后」，不会插进工具调用与结果之间。
    /// 超过 [`Db::MAX_INPUTS_PER_RUN`] 时返回 [`InputFull`]。
    ///
    /// # 为何 INSERT 必须自带「run 仍活跃」的判据
    ///
    /// 调用方（[`crate::engine::runs::RunManager::request_input`]）的流程是「先看内存 entry 在不在
    /// → 再落库」。这两步之间模型可能刚好收尾，而 [`Db::finish_run`] 会在终态事务里
    /// **整批删掉**本 run 的 `run_inputs`。插入若发生在那个事务**之后**，这一行就是
    /// **永久幽灵**：run 已终态，`take_pending_run_inputs` 再也不会为它跑，也没有任何一轮
    /// 维护会回收它（孤儿行回收只管 `messages` / `run_events`）；而界面上已经显示「已插入」，
    /// 用户以为模型读到了。
    ///
    /// 判据写进 INSERT 自己（`INSERT … SELECT … WHERE EXISTS`），让「活跃」与「插入」在
    /// SQLite 的同一条语句里原子发生：终态之后提交的插入影响 0 行，调用方据此回
    /// 「任务已结束」，而不是留一条永远没人读的输入。
    ///
    /// 返回 `Ok(None)` = 该 run 已不在 `pending` / `running`。
    pub fn push_run_input(
        &self,
        run_id: &str,
        content: &str,
        images: Option<&str>,
        kind: Option<&str>,
    ) -> anyhow::Result<Option<RunInput>> {
        let ts = crate::platform::clock::now_rfc3339();
        // 与 `messages` 同一口径：`run_inputs` 也会被 `pending_inputs` 回显/重启恢复/
        // 终态转写进长期表，真实 token 不得落进去（用户会把真实值贴进纠偏框）。
        let content = crate::security::tokens::real_to_virtual(content);
        let conn = self.lock()?;
        // 只数**还没落成消息**的那些：`MAX_INPUTS_PER_RUN` 约束的是「待注入队列的深度」，
        // 而旧实现数的是「本 run 累计插入」。两者在长任务里必然分叉：每条输入落成消息后
        // `message_id` 被回填、`consumed=1`，但行要到 `finish_run` 才删（`db/runs.rs`）——
        // 于是累计到第 100 条时，**内存队列早已空着、模型也早就消费完了**，插入却仍被拒
        // （429 + `InputFull`），用户没有任何办法清空那个计数（2026-12 审查 P3）。
        //
        // 表规模仍是有界的：待注入行受本条上限，已消费行靠 run 结束时整批删
        // （`finish_run` 的同一事务），而它们的累积速率受人工输入限制。
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_inputs WHERE run_id=?1 AND message_id IS NULL",
            [run_id],
            |r| r.get(0),
        )?;
        if pending >= Self::MAX_INPUTS_PER_RUN {
            return Err(InputFull {
                limit: Self::MAX_INPUTS_PER_RUN,
            }
            .into());
        }
        let inserted = conn.execute(
            "INSERT INTO run_inputs(run_id, content, images, kind, consumed, message_id, created_at)
             SELECT ?1,?2,?3,?4,0,NULL,?5
             WHERE EXISTS(SELECT 1 FROM runs WHERE id=?1 AND status IN ('pending','running'))",
            rusqlite::params![run_id, content, images, kind, ts],
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        Ok(Some(RunInput {
            id: conn.last_insert_rowid(),
            run_id: run_id.into(),
            content,
            images: images.map(String::from),
            consumed: false,
            message_id: None,
            created_at: ts,
            kind: kind.map(String::from),
        }))
    }

    /// 取出并**标记消费**某 run 的全部待注入输入（单事务，按入队顺序）。
    ///
    /// 调用方随后负责把它们插入消息并调 [`Db::mark_run_input_consumed`] 回填 message_id。
    /// 未回填的条目（`message_id IS NULL`）会在下次启动时被重新取出，避免崩溃窗口丢输入。
    pub fn take_pending_run_inputs(&self, run_id: &str) -> anyhow::Result<Vec<RunInput>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let rows: Vec<RunInput> = {
            let mut stmt = tx.prepare(
                "SELECT id, run_id, content, images, consumed, message_id, created_at, kind
                 FROM run_inputs WHERE run_id=?1 AND (consumed=0 OR message_id IS NULL) ORDER BY id",
            )?;
            let it = stmt.query_map([run_id], row_to_run_input)?;
            it.collect::<Result<_, _>>()?
        };
        for r in &rows {
            tx.execute("UPDATE run_inputs SET consumed=1 WHERE id=?1", [r.id])?;
        }
        tx.commit()?;
        Ok(rows)
    }

    /// 回填「插入的 user 消息 id」，把输入与真实消息关联起来。
    ///
    /// **生产路径不再直接用它**（2026-12）：唯一的生产调用点已并入
    /// [`Db::insert_message_confirming_input`] 的同一事务——分两步回填会让崩溃窗口留下
    /// `consumed=1 且 message_id IS NULL` 的行，而那正是「重启删掉用户输入」那条数据
    /// 丢失路径的起点。只留给测试模拟「已回填」的存量状态。
    #[cfg(test)]
    pub fn mark_run_input_consumed(&self, input_id: i64, message_id: i64) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE run_inputs SET consumed=1, message_id=?2 WHERE id=?1",
            rusqlite::params![input_id, message_id],
        )?;
        Ok(())
    }

    /// 某会话下**尚未落成消息**的补入输入（`consumed` 为假或 `message_id` 为空）。
    ///
    /// 为什么需要它：`POST /api/runs/:id/input` 只把输入写进 `run_inputs`，真正的
    /// `messages` 行要等到 agent 循环走到**轮边界**才插入（那是保证消息序列安全的唯一时机）。
    /// 于是这段窗口里前端一旦 F5 / 切换会话，历史重建拿不到任何痕迹 —— 用户刚敲进去的纠偏
    /// 内容凭空消失，且无从判断「是没提交成功，还是还没生效」。
    ///
    /// 本方法让历史重建路径能把它们以 `pending` 形态一并返回，前端据此显示为「待生效」气泡。
    /// 按会话过滤：`run_inputs` 只带 run_id，会话归属要靠 `runs` 关联。
    pub fn list_pending_run_inputs_for_session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Vec<RunInput>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT i.id, i.run_id, i.content, i.images, i.consumed, i.message_id, i.created_at, i.kind
             FROM run_inputs i JOIN runs r ON r.id = i.run_id
             WHERE r.session_id=?1 AND (i.consumed=0 OR i.message_id IS NULL)
             ORDER BY i.id",
        )?;
        let rows = stmt.query_map([session_id], row_to_run_input)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// 某 run 的全部输入（按入队顺序）。**仅测试使用**：生产路径按会话查询
    /// （[`Db::list_pending_run_inputs_for_session`]，历史重建要的是「某会话下尚未落成消息的输入」）。
    #[cfg(test)]
    pub fn list_run_inputs(&self, run_id: &str) -> anyhow::Result<Vec<RunInput>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, run_id, content, images, consumed, message_id, created_at, kind
                 FROM run_inputs WHERE run_id=?1 ORDER BY id",
            )?;
            let it = stmt.query_map([run_id], row_to_run_input)?;
            Ok(it.collect::<Result<_, _>>()?)
        })
    }

    /// 入队一条「完成当前任务后自动执行」的输入。
    /// 单个会话的**待执行队列上限**。
    ///
    /// 为何必须有：`enqueue_run` 只 INSERT、由 agent FIFO 消费，两侧**都没有上限**。
    /// 队列是 LAN 可达的无鉴权端点（`POST /api/sessions/:id/queue`），客户端一次性灌入
    /// 海量条目即可让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
    /// 上限取 100：远超正常交互式排队的深度（人手敲不了这么多），又能挡住滥用。
    pub const MAX_QUEUE_PER_SESSION: i64 = 100;

    /// 入队（FIFO）。超过 [`Db::MAX_QUEUE_PER_SESSION`] 时返回 [`QueueFull`] 错误，
    /// 让调用方（HTTP 层）能映射成 429 + 可读原因，而不是 500 或静默丢弃。
    ///
    /// **会话不存在时不写行，返回 [`SessionGone`]**（2026-12 审查 P2）。
    /// 旧实现直接 `INSERT INTO run_queue`，而路由层是先查会话再入队（两步不在同一事务）：
    /// 中间被 `DELETE /api/sessions/:id` 删掉时会插出一条**孤儿队列行**，而没有任何回收器
    /// 覆盖 `run_queue`（`prune_orphan_rows_on` 只管 events / messages）。后果不是一条冗余行：
    /// `boot.rs` 的队列兜底每轮把它捞进 `promote_queued_run` → `create_with_images` 回
    /// `SessionGone` → 无条件重新入队 → 下一轮再来，于是**永久打转**：每轮一条假 `warn!`、
    /// 常驻占用 `STALLED_QUEUE_SWEEP_LIMIT` 一个名额、`queued_total` 把它当真计数。
    /// 同族三处（`runs` 插入、待办清单、`create_run_if_idle`）都有这类自保，只有这里漏了。
    pub fn enqueue_run(
        &self,
        session_id: &str,
        content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<QueuedRun> {
        let ts = crate::platform::clock::now_rfc3339();
        let conn = self.lock()?;
        // 计数与插入在同一持锁区间内完成：并发入队不会双双越过上限。
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_queue WHERE session_id=?1",
            [session_id],
            |r| r.get(0),
        )?;
        if pending >= Self::MAX_QUEUE_PER_SESSION {
            return Err(QueueFull {
                limit: Self::MAX_QUEUE_PER_SESSION,
            }
            .into());
        }
        // 会话存在性写进 INSERT 自己的 WHERE：多一步 `query_row` 与插入之间仍是两个时点。
        let inserted = conn.execute(
            "INSERT INTO run_queue(session_id, content, images, created_at)
             SELECT ?1,?2,?3,?4 WHERE EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
            rusqlite::params![session_id, content, images, ts],
        )?;
        if inserted == 0 {
            return Err(SessionGone.into());
        }
        Ok(QueuedRun {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            content: content.into(),
            images: images.map(String::from),
            created_at: ts,
        })
    }

    /// 有排队任务、但该会话没有任何「待跑 / 在跑」run 的会话 id。
    ///
    /// **兜底扫描用**，与哪条路径收尾无关。
    ///
    /// # 为何必须有
    ///
    /// [`crate::engine::agent::promote_queued_run`] 的调用点都是「某条特定终态路径」
    /// （`finalize_run` / `finalize_panicked_run` / 队列端点）。新增一条终态路径就会漏：
    /// 实测「取消一个还没注册内存 entry 的 pending run」之后，`run_dispatch` 读到
    /// `cancelled` 直接返回，该会话的队列**永久停住**——界面照旧显示「排队中」，
    /// 重启也不自愈（`recover_runs` 不碰队列）（2026-12 审查 P1）。
    ///
    /// 单轮上限：一次只捞 `limit` 个会话，不把整表扫进内存（7x24 的内存有界）。
    /// 被漏掉的那些不是永久丢：下一轮维护继续捞。
    /// 单轮最多检查多少个会话。漏掉的不是永久丢：下一轮维护继续捞。
    const STALLED_QUEUE_SWEEP_LIMIT: usize = 200;

    pub fn sessions_with_stalled_queue(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT q.session_id FROM run_queue q \
             WHERE NOT EXISTS (SELECT 1 FROM runs r WHERE r.session_id = q.session_id \
             AND r.status IN ('pending','running')) \
             ORDER BY q.session_id LIMIT ?1",
        )?;
        let rows = stmt.query_map([Self::STALLED_QUEUE_SWEEP_LIMIT as i64], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 取出队首（FIFO）并**原子删除**——「取出即出队」，避免并发/重启下同一条被提交两次。
    pub fn dequeue_run(&self, session_id: &str) -> anyhow::Result<Option<QueuedRun>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let row: Option<QueuedRun> = tx
            .query_row(
                "SELECT id, session_id, content, images, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id LIMIT 1",
                [session_id],
                queued_run_row,
            )
            .optional()?;
        if let Some(q) = &row {
            tx.execute("DELETE FROM run_queue WHERE id=?1", [q.id])?;
        }
        tx.commit()?;
        Ok(row)
    }

    /// 某个排队的输入（撤销用）；不存在 → None。
    pub fn get_queued_run(&self, id: i64) -> anyhow::Result<Option<QueuedRun>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, content, images, created_at FROM run_queue WHERE id=?1",
            )?;
            let mut rows = stmt.query_map([id], queued_run_row)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 移除一条排队输入（用户撤销）。返回是否确有该条目。
    pub fn remove_queued_run(&self, id: i64) -> anyhow::Result<bool> {
        let n = self
            .lock()?
            .execute("DELETE FROM run_queue WHERE id=?1", [id])?;
        Ok(n > 0)
    }

    /// 修改一条排队输入的**正文**（用户在执行前编辑待执行任务）。
    ///
    /// **只更新 `content`**，`images` 原样保留：
    /// 用户已经选定的附件，一次文字编辑不该把它丢掉。
    ///
    /// 返回是否确有该条目。返回 `false` 时**什么都没写**：条目要么已被出队（出队是
    /// 「取出即删除」的原子动作，此刻它已经变成 run），要么已被用户撤销，
    /// 调用方据此回 404 而不是假装改成功。
    pub fn update_queued_run(&self, id: i64, content: &str) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE run_queue SET content=?2 WHERE id=?1",
            rusqlite::params![id, content],
        )?;
        Ok(n > 0)
    }

    /// 会话的待执行队列（按入队顺序）。
    pub fn list_queued_runs(&self, session_id: &str) -> anyhow::Result<Vec<QueuedRun>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, content, images, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id",
            )?;
            let it = stmt.query_map([session_id], queued_run_row)?;
            Ok(it.collect::<Result<_, _>>()?)
        })
    }

    /// 全部会话的待执行队列计数（`session_id` → 条数），供会话列表一次性带出。
    pub fn queued_counts(&self) -> anyhow::Result<std::collections::HashMap<String, i64>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT session_id, COUNT(*) FROM run_queue GROUP BY session_id")?;
        let it = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(it.collect::<Result<_, _>>()?)
    }

    /// 落一条补入消息，并在**同一事务**里回填 input ↔ message 关联。
    ///
    /// # 为什么必须是一个事务（2026-12 修掉的一条真实数据丢失路径）
    ///
    /// 修前 `inject_pending_inputs` 是两步：`insert_message` 落消息，再
    /// `mark_run_input_consumed` 回填 `message_id`。两步之间崩溃/重启会留下
    /// `consumed=1 且 message_id IS NULL` 的行——它「已被取走」但「没有关联消息」，
    /// 而重启恢复的判据正是 `message_id IS NULL`，于是那条输入会被重放一次。
    ///
    /// 当时为了让重放不重复，恢复路径在重放前先执行了一条
    /// `DELETE … WHERE message_id IS NULL`——**那条删除同时命中
    /// 「还没有任何代码取过」的行**（`consumed=0`、`message_id IS NULL`）：用户在任务
    /// 中途敲进去的纠偏被整行删除，既不在 `messages`、也不在 `run_inputs`，日志一个字
    /// 都没有，本轮重启之后模型与用户都再也看不到它。而它宣称的兜底（「前端
    /// pending-input 计划会提示重发」）从来不存在——前端只渲染一个计数徽标。
    ///
    /// 事务化之后 `message_id IS NULL` 只剩一个含义：**这条输入还没落成消息**。
    /// 于是恢复路径直接 `take_pending_run_inputs` 重放即可，不重也不漏，删除动作
    /// 随之消失——`run_inputs` 的行只会以两种方式消失：本事务回填关联，
    /// 或 `finish_run` 先把未落消息的条目转成 `messages` 再统一回收。
    ///
    /// 护栏：`恢复路径不得删除尚未落成消息的补入输入`（结构）与
    /// `补入插入与回填必须同时成立`（行为）。
    pub fn insert_message_confirming_input(
        &self,
        session_id: &str,
        msg: NewMessage<'_>,
        input_id: i64,
    ) -> anyhow::Result<Message> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let m = Self::insert_message_on(&tx, session_id, msg)?;
        tx.execute(
            "UPDATE run_inputs SET consumed=1, message_id=?2 WHERE id=?1",
            rusqlite::params![input_id, m.id],
        )?;
        tx.commit()?;
        Ok(m)
    }
}
