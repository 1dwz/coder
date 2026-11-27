//! 运行推进：重启恢复、状态流转、finish、run_events
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

/// 进程重启恢复的计数键前缀（值为 JSON `{attempt, progress}`；旧库是纯整数字符串）。
///
/// 键只在 run **活跃**期间有意义：`finish_run` 在同一终态事务里删掉它，
/// 周期维护另有兜底清扫（见 [`Db::prune_run_control_keys`]）。
pub const RECOVERY_KEY_PREFIX: &str = "recover_attempt:";

/// 用户已请求停止、但进程在终态落库前被杀时留下的持久标记。
///
/// 没有它，一次「点停止 → 进程恰好重启」会让 run 以 `running` 留在库里，
/// 启动恢复把它当成未完成任务继续跑——用户已经做出的停止决定被静默撤销。
pub const CANCEL_REQUESTED_KEY_PREFIX: &str = "cancel_requested:";

impl Db {
    /// 进程重启后需恢复的任务（pending/running）。
    pub fn list_recoverable_runs(&self) -> anyhow::Result<Vec<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs
                         WHERE status IN ('pending','running') ORDER BY created_at"
            ))?;
            let rows = stmt.query_map([], row_to_run)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// 为「声明了工具调用但没有对应结果」的 assistant 消息补写显式占位 tool 结果。
    ///
    /// **调用方必须先确认会话没有活跃 run**（见 [`Db::session_has_active_run`]）。
    /// 会话还在跑时，未返回的 tool 是进行中，不是中断；误补会写成假失败。
    ///
    /// **为什么必须在写入侧做**：工具循环里 assistant(tool_calls) 先入库、tool 结果后入库
    /// （见 `agent.rs` 的 `insert_message` 调用点）。进程在两者之间被杀（本项目自迭代构建
    /// 时看门狗重启正是这种情形）就会在 DB 里永久留下「有调用无结果」的缺口。
    ///
    /// 旧实现只在**读取侧**用 `heal_orphan_tool_calls` 自愈内存序列，DB 里的缺口从不落盘，
    /// 于是：① 用户重新打开会话看到的是「助手说了要做但什么都没发生」，无从判断是被中断；
    /// ② 缺口只能靠每次重放时重新推断，属隐性状态。
    ///
    /// 本函数把占位结果**落盘**，使中断成为可持久化、可展示的事实。
    /// 只补缺失项，绝不改写已有结果；幂等（已补过的 call_id 不再重复插入）。
    ///
    /// **并发安全**：扫描与插入在**同一次持锁 + 单事务**内完成。若像早期草稿那样
    /// 「先持锁扫描、释放后逐条插入」，两个并发调用（多标签页 GET `/messages`、
    /// 或 `run_exec` 与 GET 并发）会各自扫出同一缺口、各自插入一遍，同一 call_id 得到
    /// 多条占位行。单事务下第二个调用看到的是已补写的行，自然幂等。
    ///
    /// 补写的占位行按 `surface_seq` 中值鎢定在声明它的 assistant 之后（经
    /// [`place_message_after_conn`]），保证展示顺序不依赖 id；忽略已被压缩取代
    /// （`superseded_by` 非空）的声明——那段历史不再进上下文，补写只会制造游离 tool 行。
    ///
    /// 返回补写的条数。
    pub fn backfill_dangling_tool_results(
        &self,
        session_id: &str,
        reason: &str,
    ) -> anyhow::Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 声明过的调用 → (call_id, assistant 行 id, 工具名, 参数 JSON)；已有结果的 call_id
        let mut declared: Vec<(String, i64, String, String)> = Vec::new();
        let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, role, tool_calls, tool_call_id FROM messages\n                 WHERE session_id=?1 AND superseded_by IS NULL\n                 ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
            )?;
            let rows = stmt.query_map([session_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (id, role, calls, call_id) = row?;
                match role.as_str() {
                    "assistant" => {
                        let Some(raw) = calls else { continue };
                        let Some(arr) = parse_tool_call_ids(&raw) else {
                            continue;
                        };
                        for (cid, name, args) in arr {
                            declared.push((cid, id, name, args));
                        }
                    }
                    "tool" => {
                        if let Some(cid) = call_id {
                            answered.insert(cid);
                        }
                    }
                    _ => {}
                }
            }
        }
        let missing: Vec<(String, i64, String, String)> = declared
            .into_iter()
            .filter(|(cid, _, _, _)| !answered.contains(cid))
            .collect();
        if missing.is_empty() {
            return Ok(0);
        }
        let ts = crate::clock::now_rfc3339();
        let mut backfilled = 0usize;
        // 同一 assistant 声明多个缺失调用时的顺序锚：下一条鎢定刚插入的行，
        // 而非仍鎢 assistant（否则多条会挤向同一中值、次序不确定）。
        let mut order_anchor: Option<(i64, i64)> = None; // (assistant 行 id, 上次插入行 id)
        for (cid, after_id, name, args) in &missing {
            let text = format!(
                "{{\"ok\":false,\"error\":\"工具结果缺失：{reason}；调用 {cid}（{name}）未返回结果。\"}}"
            );
            // 参数原样带入（供前端回放命令摘要）；解析失败时用空对象占位。
            let args_json = if args.is_empty() { "{}" } else { args.as_str() };
            let _inserted = tx.execute(
                "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, created_at)\n                 VALUES(?1,'tool',NULL,NULL,?2,?3,?4,?5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,?6)",
                rusqlite::params![session_id, cid, name, args_json, text, ts],
            )?;
            let new_id = tx.last_insert_rowid();
            // 表层顺序：鎢点（上一次插入行 / assistant）之后的中值。
            let anchor_id: i64 = match order_anchor {
                Some((prev_after, inserted_id)) if prev_after == *after_id => inserted_id,
                _ => *after_id,
            };
            place_message_after_conn(&tx, session_id, new_id, anchor_id)?;
            order_anchor = Some((*after_id, new_id));
            backfilled += 1;
        }
        tx.commit()?;
        Ok(backfilled)
    }

    /// 更新任务状态（running/phase 等，不改终态列）。
    pub fn update_run_status(&self, id: &str, status: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET status=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, status, crate::clock::now_rfc3339()],
        )?;
        Ok(())
    }

    /// 更新任务阶段（thinking/tool，侧栏与恢复用）。
    pub fn update_run_phase(&self, id: &str, phase: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET phase=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, phase, crate::clock::now_rfc3339()],
        )?;
        Ok(())
    }

    /// 回填 user 消息 id（恢复时幂等：有值则跳过插入）。
    pub fn set_run_user_message(&self, id: &str, message_id: i64) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![id, message_id],
        )?;
        Ok(())
    }

    /// 任务终态（含错误信息与完成时间）。幂等可重复调用。
    ///
    /// 同一事务内顺带做三件收尾（都是「终态后不再有消费者」的数据）：
    /// 1. 删掉该 run 的**重型事件日志**，保留一条紧凑的 `outcome` 摘要（见下）；
    /// 2. 删掉该 run 的 `run_inputs` 行（见 [`Db::finish_run`] 内的说明）；
    ///
    /// 为何事件日志要删：终态 run 的流式事件没有任何消费者（前端只对活跃 run 重放事件，
    /// 终态 run 一律从 `messages` 重建历史），而 `tool_result`/`block_done` 会把整份工具
    /// 输出再存一遍，是库体积的主要来源。但「任务怎么结束的」必须留证，故保留摘要
    /// （见 [`outcome_payload`]）。放在终态落库的同一事务里，保证「任务已结束」与
    /// 「事件已回收」不会出现中间态，也使运行期间结束的任务无需等到下次启动才回收。
    ///
    /// 为何 `run_inputs` 也要收尾：它是**运行中补入输入**的落库副本，只在「活跃 run 的崩溃
    /// 恢复窗口」里有消费者（[`Db::take_pending_run_inputs`] 供 `run_dispatch` 重放）。
    /// 已关联消息的条目只是副本，未关联消息的条目则先在本事务内转为 `messages(kind='input')`，
    /// 再统一删除副本；这样终态不会丢掉已经提交、但尚未到达注入边界的用户输入。
    ///
    /// 两者此前都留在表里（`mark_run_input_consumed` 只置 `consumed=1`、从不行删），
    /// 于是每个长命会话的「插入过几次输入」就永久累积几行——违反 7x24 标准的数据有界。
    /// 终态落库失败时记 `tracing::error!` 并入**有界重试队列**（周期维护重试），
    /// 不吞掉原因；run 已删除的条目在重试时放弃。
    ///
    /// 生产路径禁止 `let _ = db.finish_run(...)`：失败会让 run 停在 pending/running，
    /// `idx_runs_one_active` 锁死该会话。本包装是唯一允许的「尽力而为」出口。
    pub fn finish_run_or_log(&self, id: &str, status: &str, error: Option<&str>) {
        if let Err(e) = self.finish_run(id, status, error) {
            tracing::error!(
                run = %id,
                status,
                "终态落库失败（已入重试队列，周期维护会重试）: {e:#}"
            );
            self.enqueue_finish_retry(id, status, error);
        }
    }

    /// 入队一条终态落库重试；同一 run 只保留**最新**意图。
    fn enqueue_finish_retry(&self, id: &str, status: &str, error: Option<&str>) {
        let mut q = self
            .finish_retries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.retain(|x| x.run_id != id);
        if q.len() >= MAX_FINISH_RETRIES {
            let dropped = q.remove(0);
            tracing::error!(
                run = %dropped.run_id,
                status = %dropped.status,
                "终态重试队列已满，丢弃最旧一条（该 run 需等下一次重启恢复）"
            );
        }
        q.push(FinishRetry {
            run_id: id.to_string(),
            status: status.to_string(),
            error: error.map(str::to_string),
        });
    }

    /// 当前待重试的终态落库条数（维护轮日志与测试读数）。
    pub fn pending_finish_count(&self) -> usize {
        self.finish_retries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 重试所有终态落库失败的 run。由周期维护调用。
    ///
    /// 返回 `(attempted, succeeded)`；失败项重新入队，下一轮再试。
    /// 先取走再逐条重试，避免持队列锁去抢 DB 连接锁（两把锁的嵌套顺序）。
    /// run 已被删除（例如会话被级联删除）时**放弃**该条，不无限重试。
    pub fn retry_pending_finishes(&self) -> (usize, usize) {
        let items = {
            let mut q = self
                .finish_retries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *q)
        };
        if items.is_empty() {
            return (0, 0);
        }
        let attempted = items.len();
        let mut succeeded = 0usize;
        for it in items {
            match self.finish_run(&it.run_id, &it.status, it.error.as_deref()) {
                Ok(()) => {
                    succeeded += 1;
                    tracing::info!(
                        run = %it.run_id,
                        status = %it.status,
                        "终态落库重试成功"
                    );
                }
                Err(e) => {
                    // 「run 已不存在」不是可恢复故障：会话可能已被删除，重试永远不会成功。
                    // 「读 run 也失败」则是 DB 仍在故障，重新入队等下一轮。
                    match self.get_run(&it.run_id) {
                        Ok(None) => {
                            tracing::info!(run = %it.run_id, "终态重试放弃：run 已不存在");
                        }
                        _ => {
                            tracing::warn!(
                                run = %it.run_id,
                                status = %it.status,
                                "终态落库重试仍失败（下轮再试）: {e:#}"
                            );
                            self.enqueue_finish_retry(&it.run_id, &it.status, it.error.as_deref());
                        }
                    }
                }
            }
        }
        (attempted, succeeded)
    }

    pub fn finish_run(&self, id: &str, status: &str, error: Option<&str>) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            // `phase` 必须一起清空：它是「**正在**做什么」（thinking / tool / 等），
            // 终态之后再说「thinking」是假读数。`list_sessions` 会把 brief 的 status 与
            // phase 一并交给模型（实测 2026-11-05：修完 `busy` 后同屏出现
            // `busy:false` + `phase:"thinking"` 的矛盾组合）。同屏两个矛盾的读数
            // 比少一个读数更糟——模型会去猜哪个才是真的。
            "UPDATE runs SET status=?2, error=?3, phase=NULL, updated_at=?4, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, status, error, crate::clock::now_rfc3339()],
        )?;
        // 终态前把尚未关联真实消息的输入补写为 user 消息，再删除副本。
        // 这一步必须和终态更新、run_inputs 清理处于同一事务：否则进程在两者之间退出
        // 会让用户已经提交的输入既不在消息历史里，也不再有活跃消费者可以恢复。
        {
            // 只取**还需要写入 messages 的四列**：`id` 不必取——本函数末尾会把该 run 的
            // `run_inputs` 整批删除，那两列（`consumed` / `message_id`）随行一起消失。
            let pending: Vec<(String, Option<String>, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT content, images, kind FROM run_inputs
                     WHERE run_id=?1 AND message_id IS NULL ORDER BY id",
                )?;
                let rows = stmt.query_map([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?;
                rows.collect::<Result<_, _>>()?
            };
            let session_id: String =
                tx.query_row("SELECT session_id FROM runs WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
            let ts = crate::clock::now_rfc3339();
            for (content, images, kind) in pending {
                // kind 沿用条目自带的（未指定则退化为 `input`，与历史行为一致）。
                let kind = resolve_message_kind(kind.as_deref());
                tx.execute(
                    "INSERT INTO messages(session_id, role, content, images, kind, created_at)
                     VALUES(?1, 'user', ?2, ?3, ?4, ?5)",
                    rusqlite::params![session_id, content, images, kind, ts],
                )?;
                // 不回写 `consumed=1, message_id=?`：那两列的唯一读者是活跃 run 的崩溃恢复
                // 路径（`take_pending_run_inputs`），而这里已是终态收尾，末尾就会删掉这些行。
            }
        }
        tx.execute("DELETE FROM run_inputs WHERE run_id=?1", [id])?;
        // 恢复计数与停止标记只为**活跃** run 服务：终态之后它们的唯一读者
        // （`runner::recover_runs`）再也不会看这条 run。不删会随「每次重启恢复一条 run」
        // 在 settings 里无界累积（实测本机 5 个键里有 3 个属于早已 done 的 run）。
        for prefix in [RECOVERY_KEY_PREFIX, CANCEL_REQUESTED_KEY_PREFIX] {
            tx.execute(
                "DELETE FROM settings WHERE key=?1",
                [format!("{prefix}{id}")],
            )?;
        }
        // 终态清理：删掉该 run 的**全部事件**，再插入一条紧凑的 outcome 摘要。
        //
        // 为何不能整表不删：`tool_result` / `block_done` 把整份工具输出**再存一遍**
        // （同内容已在 `messages.tool_result`），实测占库体积主体；而终态 run 的流式事件
        // 没有任何消费者（前端只对活跃 run 重放），全删无损失。
        //
        // 为何仍要插回一条摘要：run_events 是「任务怎么结束的」唯一持久化凭证——`runs` 表
        // 只留最终 status，而事件日志原本带着过程量（阶段、迭代轮数、最后一条错误、耗时）。
        // 全删之后排查「任务为何中断/为何没做完」只能靠 inference。
        //
        // **一条语句删干净**（旧实现是两条 `json_extract(payload,'$.outcome')` 分别删
        // 非摘要与摘要，合起来等价于「全删」）：
        // 1. 少一次全表 JSON 解析——旧形态对本 run 的每一行都要解一遍 payload；
        // 2. 更要紧的是**去掉了一条永久失败路径**：`json_extract` 遇到畸形 payload 会
        //    `malformed JSON` 报错，于是整个终态事务回滚、run 停在 pending/running，
        //    被 `idx_runs_one_active` 锁死该会话（且没有任何自愈路径）。改用 run_id
        //    索引删除后，终态落库完全不碰 JSON。
        tx.execute("DELETE FROM run_events WHERE run_id=?1", [id])?;
        tx.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![
                id,
                outcome_payload(status, error),
                crate::clock::now_rfc3339()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 清掉**不属于活跃 run** 的恢复/停止标记。
    ///
    /// `finish_run` 已在终态事务里精确删除这两个键；这里兜住两类残留：
    /// ① `request_cancel` 与终态落库并发时可能后写进去的键（极小窗口）；
    /// ② 本次修复之前已经累积在 `settings` 里的历史键（实测本机 5 个键里 3 个属于 done 的 run）。
    ///
    /// 7x24 标准要求 `settings` 不随运行时间无界增长，因此启动恢复与周期维护各扫一次。
    /// 返回删除条数。
    pub fn prune_run_control_keys(&self) -> anyhow::Result<usize> {
        let conn = self.lock()?;
        let n = conn.execute(
            "DELETE FROM settings
              WHERE (key LIKE ?1 || '%' OR key LIKE ?2 || '%')
                AND substr(key, instr(key, ':') + 1) NOT IN (
                    SELECT id FROM runs WHERE status IN ('pending','running')
                )",
            rusqlite::params![RECOVERY_KEY_PREFIX, CANCEL_REQUESTED_KEY_PREFIX],
        )?;
        Ok(n)
    }

    /// 追加事件日志，返回单调递增 seq。
    ///
    /// **顺带收紧该 run 的事件条数**：活跃 run 的流式帧是「只插入、从不删除」的，
    /// 一次长输出（逐 token 的 `block_delta`）实测可积累两万余行 / 2.5 MB。
    /// 终态 run 由 `finish_run` 收敛为一条摘要，但**运行中的** run
    /// 此前没有任何上界——违反 7x24 标准的「磁盘有界」。故每次追加后调用
    /// [`cap_active_run_events`] 把该 run 的流式帧裁到窗口内。
    pub fn append_run_event(&self, run_id: &str, payload: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run_id, payload, crate::clock::now_rfc3339()],
        )?;
        let seq = conn.last_insert_rowid();
        // 用 seq 作廉价节流：每 STREAM_PRUNE_STRIDE 条才真正扫描一次，
        // 把「每次追加一次 DELETE 子查询」的常数开销摊薄（见其文档）。
        if seq % STREAM_PRUNE_STRIDE == 0 {
            cap_active_run_events(&conn, run_id)?;
        }
        Ok(seq)
    }

    /// 原子「检查活跃 run + 创建新 run」（单事务），并发提交时最多一个成功。
    ///
    /// 语义与 [`crate::runs::RunManager::create_with_images`] 的应用层检查一致，但把
    /// check-then-insert 收进同一事务，消除两个并发 `/api/chat` 双双通过检查、
    /// 为同一会话创建两个 pending run 的竞态。部分唯一索引 `idx_runs_one_active`
    /// 作为最后一道防线（即便逻辑回归也不会插入第二个活跃 run）。
    ///
    /// 返回 `Err` 的消息面向用户（HTTP 409 直接透出）。
    pub fn create_run_if_idle(
        &self,
        session_id: &str,
        user_content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = crate::clock::now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 事务内检查 ①：会话仍在。调用方（`background_inject::deliver` 等）通常先
        // `get_session` 确认过一次，但那是**另一个**取锁区间——两步之间用户可能删掉会话，
        // 而 `delete_session_rows` 已经跑完，这里新插入的 run 不会被级联删除。
        // 那条 run 会被 `runner::recover_runs` 当成「未完成任务」自动恢复执行：
        // 一个已被删除的会话里跑起一轮模型，且用户看不到它。
        let session_exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sessions WHERE id=?1",
            [session_id],
            |r| r.get(0),
        )?;
        if session_exists == 0 {
            anyhow::bail!("会话不存在（可能已被删除），无法为它创建任务");
        }
        // 事务内检查 ②：与索引同条件（pending/running 视为活跃）
        let active: Option<String> = tx
            .query_row(
                "SELECT id FROM runs WHERE session_id=?1 AND status IN ('pending','running')
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                [session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(active_id) = active {
            anyhow::bail!("该会话已有任务在运行中（{active_id}），请等待完成或取消后再发送");
        }
        tx.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, images, ts],
        )?;
        tx.commit()?;
        Ok(Run::pending(id, session_id, user_content, images, ts))
    }

    /// 事件重放：run_id 且 id > after_id，按 id 升序。
    pub fn list_run_events(&self, run_id: &str, after_id: i64) -> anyhow::Result<Vec<RunEvent>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, payload FROM run_events WHERE run_id=?1 AND id>?2 ORDER BY id",
            )?;
            let rows = stmt.query_map(rusqlite::params![run_id, after_id], |r| {
                Ok(RunEvent {
                    id: r.get(0)?,
                    payload: r.get(1)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    // `update_run_event_payload` 已删除（2026-11-21）。它曾是 `RunSink::emit` 里
    // 「拿到 seq 后把 seq 注入 payload 再 UPDATE 回去」的一步，而 seq 的真实出口是
    // 广播元组与 SSE 的 `id:` 行——payload 里的那个字段没有消费者。
    //
    // 删它的理由不止省一次热路径写：INSERT 是原子的、UPDATE 与进程被强杀之间没有保证，
    // 于是这一步自己造出了「payload 只写一半」的失败面。`cap_active_run_events` 的
    // 容错 `payload_json` 与 `finish_run` 放弃 `json_extract` 都是为兜它而加的
    // （见 `db/storage.rs` 的注释与护栏 `畸形事件不得让流式帧裁剪失败`）。
    //
    // **不要把它加回来**：任何需要「事件行 id」的消费者都应该读 `RunEvent.id`
    // 或 SSE 的 `id:` 行，而不是解析 payload。

    /// 任务当前事件计数（订阅起点）。
    pub fn run_event_max_seq(&self, run_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT COALESCE(MAX(id),0) FROM run_events WHERE run_id=?1",
                [run_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    // ---------------------------------------------------------------------
    // 运行中插入的输入（run_inputs）与会话任务队列（run_queue）
    // ---------------------------------------------------------------------

    /// 单个 run 的**待注入输入上限**。
    ///
    /// 与 [`Db::MAX_QUEUE_PER_SESSION`] 同口径：`POST /api/runs/:id/input` 是 LAN 可达的
    /// 无鉴权端点，活跃窗口内 inbox / `run_inputs` 若无上限即可把内存和磁盘灌满。
    /// 上限取 100：远超正常纠偏次数，又能挡住滥用。`finish_run` 会清掉该 run 的输入行。
    pub const MAX_INPUTS_PER_RUN: i64 = 100;
}
