//! 消息读写、压缩应用、token 用量累计
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

impl Db {
    /// 插入一条消息，返回落库后的完整行。
    ///
    /// 用 [`NewMessage`] 描述内容，避免 12 个位置参数的长 `None` 序列；
    /// `kind` 与内容在同一条 INSERT 中写入，不留「内容已入库、标记未落」的中间态。
    ///
    /// **需要与别的写入同处一个事务时用 [`Db::insert_message_on`]**（`&Connection` 版本）：
    /// 本函数自己取连接锁，而 `std::sync::Mutex` 不可重入——在已持有事务的连接上再调它会自锁。
    pub fn insert_message(&self, session_id: &str, msg: NewMessage<'_>) -> anyhow::Result<Message> {
        let conn = self.lock()?;
        Self::insert_message_on(&conn, session_id, msg)
    }

    /// 在**给定的连接/事务**上插入一条消息（[`Db::insert_message`] 的唯一实现体）。
    ///
    /// 为什么是关联函数而不是方法：它的第一参数是连接而不是 `&self`，调用方拿的是
    /// 已开启的事务（`&Transaction` 会 deref 成 `&Connection`）。写成方法就必须先拿到
    /// `&self`，而那时连接锁已在调用方手里，再取一次就是自锁。
    ///
    /// 消费方：`background_inject` 的「取待注入 + 落 messages 行 + 置已消费」必须在
    /// 同一事务里完成（分两步会让崩溃窗口留下「已消费但没有消息行」的永久丢失）。
    pub(crate) fn insert_message_on(
        conn: &Connection,
        session_id: &str,
        msg: NewMessage<'_>,
    ) -> anyhow::Result<Message> {
        let ts = crate::platform::clock::now_rfc3339();
        // **落库前的最后一道遮蔽**：`messages` 表是长期留存的唯一副本，一旦真实 token 写进去，
        // 它就再也追不回来了（备份、导出的会话、F5 后重拉的正文都会带上它）。这里也是**用户**
        // 粘贴正文的唯一入口——模型自己看不到真实值，但用户会把真实值贴进聊天框，而那条路不经过
        // 工具漏斗。`images` 不碰（base64，替换只会毁图）。
        let content = crate::security::tokens::scrub_opt_text(msg.content);
        let tool_calls = crate::security::tokens::scrub_opt_text(msg.tool_calls);
        let tool_args = crate::security::tokens::scrub_opt_text(msg.tool_args);
        let tool_result = crate::security::tokens::scrub_opt_text(msg.tool_result);
        let reasoning = crate::security::tokens::scrub_opt_text(msg.reasoning);
        // goal 轮上下文（v4）：NULL = 非目标轮（`GoalContext` 是 Copy，取出不影响后续对 msg 的使用）。
        let goal_id = msg.goal.map(|g| g.goal_id);
        let goal_revision = msg.goal.map(|g| g.revision);
        let goal_turn_id = msg.goal.map(|g| g.turn_id);
        conn.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, reasoning, created_at, goal_id, goal_revision, goal_turn_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            rusqlite::params![
                session_id,
                msg.role,
                content.as_deref(),
                tool_calls.as_deref(),
                msg.tool_call_id,
                msg.tool_name,
                tool_args.as_deref(),
                tool_result.as_deref(),
                msg.prompt_tokens,
                msg.completion_tokens,
                msg.total_tokens,
                None::<i64>, // cache_read_tokens：insert 时不填，由 set_message_usage 回填
                None::<i64>, // cache_write_tokens：同上
                msg.images,
                msg.kind,
                reasoning.as_deref(),
                ts,
                goal_id,
                goal_revision,
                goal_turn_id
            ],
        )?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            role: msg.role.into(),
            content,
            tool_calls,
            tool_call_id: msg.tool_call_id.map(String::from),
            tool_name: msg.tool_name.map(String::from),
            tool_args,
            tool_result,
            prompt_tokens: msg.prompt_tokens,
            completion_tokens: msg.completion_tokens,
            total_tokens: msg.total_tokens,
            cache_read_tokens: None,
            cache_write_tokens: None,
            superseded_by: None,
            compacted_at: None,
            surface_seq: None,
            images: msg.images.map(String::from),
            kind: msg.kind.map(String::from),
            reasoning,
            goal_id: goal_id.map(String::from),
            goal_revision,
            goal_turn_id: goal_turn_id.map(String::from),
            created_at: ts,
        })
    }

    /// 把一条**已经落库**的消息移到 `anchor_id` 之前（表层顺序 = 前驱与锚点的中值）。
    ///
    /// 用途唯一：`agent::round_support::persist_carry` 补写的那行「更早的半截正文」。
    /// 它是**新插入**的（id 最大），按 id 排序会落到本轮正文与工具卡之后——F5（或任何
    /// 一次 `list_messages` 重拉）之后用户看到的是「结论 → 更早的半截」，与流式期相反，
    /// 正是本仓「流式期渲染顺序必须与 F5 后的 DB 重建一致」那条硬要求禁止的形态。
    /// 按 `surface_seq` 定位后两边得到同一顺序。
    ///
    /// 锚点不存在 / 不属于该会话 / 语句失败时**不改动任何行**（顺序退回 id 序）：
    /// 记错位置只是观感问题，让落库失败才是真丢内容。
    pub fn place_message_before(
        &self,
        session_id: &str,
        message_id: i64,
        anchor_id: i64,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        place_message_before_conn(&conn, session_id, message_id, anchor_id)
    }

    /// 插入一条「上下文段」消息（`kind='context'`）。
    ///
    /// 用于首轮把技能/规则/记忆/MCP 状态段落库；该标记使「是否已注入」成为
    /// 结构化判据（[`Db::has_context_message`]），不依赖正文前缀嗅探。
    pub fn insert_context_message(
        &self,
        session_id: &str,
        content: &str,
    ) -> anyhow::Result<Message> {
        self.insert_message(
            session_id,
            NewMessage {
                kind: Some(CONTEXT_MESSAGE_KIND),
                ..NewMessage::user(content)
            },
        )
    }

    /// 会话内是否存在上下文段消息（**含已被压缩取代的行**）。
    ///
    /// 首轮注入判据：已存在 → 不再重复注入（重启/多轮/续跑均幂等）。
    /// 必须看全量而不只看可见行：一个会话**一辈子只注入一条**上下文段
    /// （`rebuild_messages_from_history` 用它做幂等），若只数可见行，压缩把那条
    /// 取代掉之后就会「再注入一次」，用户在历史里看到两遍工作区上下文。
    pub fn has_context_message(&self, session_id: &str) -> anyhow::Result<bool> {
        self.has_kind_message(session_id, CONTEXT_MESSAGE_KIND)
    }

    /// 会话内是否存在指定 `kind` 的消息（**含已被压缩取代的行**）。
    ///
    /// 通用化的注入判据：每种一次性注入的段落/工具对有自己的 `kind` 标记，
    /// 首轮注入前查一次即可保证幂等（重启 / 多轮 / 续跑一致）。
    /// 与 [`Db::has_context_message`] 同样看全量而不只看可见行——被压缩取代的行不再可见，
    /// 若只数可见行，压缩之后就会「再注入一次」，用户在历史里看到两遍。
    pub fn has_kind_message(&self, session_id: &str, kind: &str) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1 AND kind=?2",
            rusqlite::params![session_id, kind],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 会话已落库的最大消息 id（没有消息时为 0）。
    ///
    /// 用途：`runner::recover_runs` 判断「两次进程重启之间任务是否真的推进过」。
    /// 消息行是**持久化进度**的边界——完成至少一轮工具/回答才会多一行；仅流式的
    /// token 帧没有落库，重启后本来就要重做，不能算作这个任务在健康推进。
    pub fn max_message_id(&self, session_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE session_id=?1",
            [session_id],
            |r| r.get::<_, i64>(0),
        )?;
        Ok(v)
    }

    pub fn list_messages(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE session_id=?1 \
             ORDER BY COALESCE(surface_seq, id) ASC, id ASC"
        ))?;
        let rows = stmt.query_map([session_id], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话消息（可按需包含/排除被压缩取代的行）。
    ///
    /// `include_superseded=false`（默认，UI 展示）只返回可见行；
    /// `true` 用于审计/调试，返回全量历史。
    pub fn list_messages_filtered(
        &self,
        session_id: &str,
        include_superseded: bool,
    ) -> anyhow::Result<Vec<Message>> {
        if include_superseded {
            return self.list_messages(session_id);
        }
        self.load_history(session_id)
    }

    /// 本会话内**工具读写过的文件**（相对工作区的路径，供规则 `globs` 判定）。
    ///
    /// 为什么要从 DB 而不是内存：规则在 `render_system` 里装配，那一刻只有会话 id；
    /// 而「本轮上下文里有哪些文件」的事实就在历史里（`tool` 消息的 `tool_args`）。
    /// 从库里取使重启 / 续跑看到同一答案，不依赖任何进程内累积状态（7x24 有界）。
    ///
    /// 取最近 [`MAX_TOUCHED_ARGS`] 条工具消息里的 `path`（`edit_file` 的 `files[].path` 也收）：
    /// 更早的访问已经不在模型窗口的意义上「在上下文里」了，而且无限回溯只增长成本。
    /// 解析失败的单行跳过（`tool_args` 是模型给的原文，可能是任何东西）。
    pub fn tool_touched_paths(&self, session_id: &str) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT tool_args FROM messages
             WHERE session_id=?1 AND role='tool' AND tool_args IS NOT NULL
               AND tool_name IN ('read_file','write_file','edit_file')
             ORDER BY id DESC LIMIT ?2",
        )?;
        // `MAX_TOUCHED_ARGS` 是 `usize`（常量语义上是计数），而 rusqlite 0.41 起不再为
        // `usize` 实现 `ToSql`（平台相关宽度不适合直接落库），绑定时显式转成 `i64`。
        let rows = stmt.query_map(
            rusqlite::params![session_id, MAX_TOUCHED_ARGS as i64],
            |r| r.get::<_, String>(0),
        )?;
        let mut out: Vec<String> = Vec::new();
        for raw in rows.flatten() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            if let Some(p) = v.get("path").and_then(|x| x.as_str()) {
                out.push(p.to_string());
            }
            if let Some(files) = v.get("files").and_then(|x| x.as_array()) {
                for f in files {
                    if let Some(p) = f.get("path").and_then(|x| x.as_str()) {
                        out.push(p.to_string());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// 会话内**可见**消息（未被压缩取代）——模型上下文重建专用。
    ///
    /// 压缩采用替换语义：被摘要过的历史行不删除，而是标记 `superseded_by` 指向摘要行。
    /// 本方法只返回 `superseded_by IS NULL` 的行，因此重启重建得到的自然就是
    /// [摘要行 + 未被取代的尾部]，不会出现「全量历史 + 摘要」双重膨胀。
    pub fn load_history(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE session_id=?1 AND superseded_by IS NULL \
             ORDER BY COALESCE(surface_seq, id) ASC, id ASC"
        ))?;
        let rows = stmt.query_map([session_id], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话内**最近的几行会话上下文原料**（给「优化指令」的会话上下文裁剪用）。
    ///
    /// 只取「改写用户这句话需要知道的事实」：用户说了什么、你替他做过哪些决定
    /// （提问 + 答案）、上一轮交付了什么。**不取其他工具结果**：它们体积最大、信息密度最低。
    ///
    /// 三条硬约束：
    /// 1. **不看 `superseded_by`**：被压缩折叠的轮次仍然是「用户当时说过的话」，而这里要的
    ///    是最近几轮；按可见集取会让一条聊了很久、刚被压过的会话取不到任何东西。
    /// 2. **排除注入段**（`kind IS NULL`）：技能 / MCP / 命令清单不是人说的话。
    /// 3. `substr` 在 SQL 层截断：不让一条几百 KB 的工具结果被读进来再丢掉。
    ///
    /// 纯图无正文的用户消息**也要进来**：它是「用户当时给我看了什么」的唯一线索，
    /// 而渲染侧会把它写成「（只有图片）」并如实报张数。
    ///
    /// `limit` 是**行数**上限；真正的「取几轮」由调用方按 `role == 'user'` 切分。
    pub fn recent_context_messages(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ContextRow>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT role, substr(COALESCE(content,''), 1, 2000), tool_name,
                    substr(COALESCE(tool_args,''), 1, 4000), substr(COALESCE(tool_result,''), 1, 4000),
                    COALESCE(images,'[]')
             FROM messages
             WHERE session_id=?1 AND kind IS NULL
               AND (
                    (role IN ('user','assistant') AND TRIM(COALESCE(content,'')) <> '')
                 OR (role='tool' AND tool_name IN ('ask_user_question','finish_task'))
                 -- 纯图无正文的用户消息也要进来：它是「用户当时给我看了什么」的唯一线索
                 OR (role='user' AND COALESCE(images,'[]') NOT IN ('', '[]'))
               )
             ORDER BY COALESCE(surface_seq, id) DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![session_id, limit as i64], |r| {
            Ok(ContextRow {
                role: r.get::<_, String>(0)?,
                content: r.get::<_, String>(1)?,
                tool_name: r.get::<_, Option<String>>(2)?,
                tool_args: r.get::<_, Option<String>>(3)?,
                tool_result: r.get::<_, Option<String>>(4)?,
                images: r.get::<_, Option<String>>(5)?,
            })
        })?;
        let mut out = rows.collect::<Result<Vec<_>, _>>()?;
        // SQL 侧是「最近的在前」，调用方按时间顺序渲染。
        out.reverse();
        Ok(out)
    }

    /// 会话内**第一条** user 正文（`kind IS NULL`，即人真正说过的话）。
    ///
    /// 为什么需要它（2026-12，加「重新生成标题」时）：`title::generate_for_session` 的原文
    /// 来自**首轮** run 的 `user_content`（内存里的那份），而重新生成发生在会话任意时刻，
    /// 那一步已经没有首轮 run 了。若改成「取当前最后一条消息」，同一会话在不同时间点会
    /// 得到题材完全不同的标题——而标题是「这条会话在讲什么」的稳定标识，不是「最近在讲什么」。
    ///
    /// 三条口径，与 [`Db::recent_context_messages`] 对齐：
    /// - 排除注入段（`kind IS NULL`）：首轮上下文段不是人说过的话；
    /// - 不看 `superseded_by`：压缩会把早期消息折叠掉，而「第一句话」的语义在压缩前后不变
    ///   （按折叠后的可见集取会让一条聊了很久、已压过几次的会话取不到任何东西）；
    /// - `substr` 在 SQL 层截断，不要一条几十万字符的首轮需求整个读进内存。
    ///
    /// 无正文时返回 `Ok(None)`（不是错误）：调用方据此给出「这个会话还没有可概括的文字」。
    pub fn first_user_content(
        &self,
        session_id: &str,
        max_chars: usize,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT substr(COALESCE(content,''), 1, ?2) FROM messages
             WHERE session_id=?1 AND kind IS NULL AND role='user'
               AND TRIM(COALESCE(content,'')) <> ''
             ORDER BY COALESCE(surface_seq, id) ASC, id ASC
             LIMIT 1",
        )?;
        let mut rows = stmt.query_map(rusqlite::params![session_id, max_chars as i64], |r| {
            r.get::<_, String>(0)
        })?;
        match rows.next() {
            Some(v) => Ok(Some(v?)),
            None => Ok(None),
        }
    }

    /// 压缩落库（单事务）：插入摘要行，并把被取代的历史行标记为 `superseded_by`。
    ///
    /// - `summary_content` 已是 JSON 信封（`{summary, checkpoint, tokens_before, tokens_after, dropped_count}`），
    ///   其中 `checkpoint` 是**逐字**的检查点文本（历史重建时原样回放）、`summary` 是正文（UI 展示）；
    /// - `shadowed_ids` 是被本次摘要取代的 messages.id 列表（可为空，此时仅插摘要行）；
    /// - 同时写入 `compactions` 审计记录。
    ///
    /// 返回摘要行的 id（调用方把它写入内存消息 id 表，与 `messages` 等长）。
    ///
    /// # `own_run`：谁在压
    ///
    /// `Some(run_id)` = **这个常驻任务自己**在压（自动压缩 / 硬裁剪发生在 run 内部，
    /// 那时会话必然有活跃 run，就是它自己）；`None` = 不该有活跃 run（手动压缩）。
    ///
    /// 为何需要这个参数：会话正在跑的时候折历史，会让在跑的对话与库分叉——
    /// 它内存里还握着那些行、而库里已标为取代；它自己再触发一次压缩，同一区间会被
    /// 写进第二份摘要，两份同时可见（上下文白涨一份，用户看到两张检查点卡）。
    /// 而自动压缩本来就在 run 里发生，所以判据只能是「除我之外还有没有人在跑」。
    // 8 个参数 = 摘要行的列 + 被取代区间 + 「谁在压」的并发闸门；抽成结构体只会把
    // 同一批值包一层，调用点反而多一次构造（与 `stream_round` 同一处置）。
    #[allow(clippy::too_many_arguments)]
    pub fn apply_compaction(
        &self,
        session_id: &str,
        summary_content: &str,
        shadowed_ids: &[i64],
        dropped_count: usize,
        tokens_before: u64,
        tokens_after: u64,
        own_run: Option<&str>,
    ) -> anyhow::Result<i64> {
        let ts = crate::platform::clock::now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // **会话正在跑就不许折叠**，且这道闸必须在**同一个事务**里。
        //
        // 调用方（手动压缩）开工前查过一次，但中间隔着一次最长 120s 的摘要请求：
        // 这段窗口里用户完全可能在这个会话里再提一个任务。落库时若不复查，就会把
        // **正在跑的那个 run 手里的历史**（它内存里还握着这些行）标成已取代：
        // 库里已折叠、模型还在看原文；而它自己若又触发一次压缩，同一个区间会被写进
        // 第二份摘要——两份额同时可见，上下文白涨一份，用户看到两张检查点卡。
        // 放在事务里（而不是调用方）是因为自动压缩与手动压缩走同一入口，
        // 这个判据只能有一个作者。
        let active: i64 = tx.query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running') \
             AND (?2 IS NULL OR id<>?2)",
            rusqlite::params![session_id, own_run],
            |r| r.get(0),
        )?;
        if active > 0 {
            anyhow::bail!(
                "该会话有任务正在执行（pending/running）——此时折叠历史会让在跑的对话与库分叉，已放弃本次压缩"
            );
        }
        // 摘要行的表层位置 = 被取代区间中最小的表层序号 - 0.5，使其恰好落在该区间的位置上
        // （而不是追加到会话末尾）。无被取代行时退化为自动 id 排序。
        let mut surface_seq: Option<f64> = None;
        if !shadowed_ids.is_empty() {
            let placeholders = std::iter::repeat_n("?", shadowed_ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT MIN(COALESCE(surface_seq, CAST(id AS REAL))) FROM messages WHERE session_id=?1 AND id IN ({placeholders})"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> = vec![&session_id];
            for id in shadowed_ids {
                params.push(id);
            }
            surface_seq = tx.query_row(&sql, params.as_slice(), |r| r.get::<_, Option<f64>>(0))?;
            if let Some(v) = surface_seq {
                surface_seq = Some(v - 0.5);
            }
        }
        tx.execute(
            "INSERT INTO messages(session_id, role, content, prompt_tokens, completion_tokens, total_tokens,
                                  cache_read_tokens, cache_write_tokens, superseded_by, compacted_at, surface_seq, created_at)
             VALUES(?1, 'summary', ?2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?3, ?4)",
            rusqlite::params![session_id, summary_content, surface_seq, ts],
        )?;
        let summary_id = tx.last_insert_rowid();

        if !shadowed_ids.is_empty() {
            let placeholders = std::iter::repeat_n("?", shadowed_ids.len())
                .collect::<Vec<_>>()
                .join(",");
            // `AND superseded_by IS NULL`：已被取代过的行不得被**改指**到新摘要。
            // 没有它，同一个区间可以被折叠两次，旧摘要会变成没人指向的孤儿——
            // `load_history` 于是同时返回两份摘要，永久占着上下文。
            let sql = format!(
                "UPDATE messages SET superseded_by=?1, compacted_at=?2 \
                 WHERE session_id=?3 AND superseded_by IS NULL AND id IN ({placeholders})"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> = vec![&summary_id, &ts, &session_id];
            for id in shadowed_ids {
                params.push(id);
            }
            let updated = tx.execute(&sql, params.as_slice())?;
            // 影响行数对不上 = 调用方手里的 id 表已经过期（并发压缩 / 行已被删）。
            // 这时必须整笔回滚：半折叠的区间会让“哪些行已被摘要取代”变成不确定，
            // 而摘要行已经插入了——那才是真正的脏数据。
            if updated != shadowed_ids.len() {
                anyhow::bail!(
                    "压缩区间已过期（预期取代 {} 行，实际 {} 行仍可取代），已回滚本次压缩",
                    shadowed_ids.len(),
                    updated
                );
            }
        }

        // 审计区间取 min/max，与调用方传入顺序无关（曾被假定已排序，乱序时会写出 start>end 的荒谬记录）
        let start_id = shadowed_ids.iter().min().copied();
        let end_id = shadowed_ids.iter().max().copied();
        tx.execute(
            "INSERT INTO compactions(session_id, summary_message_id, start_id, end_id, dropped_count, tokens_before, tokens_after, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            rusqlite::params![
                session_id,
                summary_id,
                start_id,
                end_id,
                dropped_count as i64,
                tokens_before as i64,
                tokens_after as i64,
                ts
            ],
        )?;
        tx.commit()?;
        Ok(summary_id)
    }

    /// 会话的压缩历史（按时间正序）。
    /// 列出某会话的压缩记录（审计用）。
    ///
    /// 当前仅测试读取，见 [`CompactionRecord`]。
    #[cfg(test)]
    pub fn list_compactions(&self, session_id: &str) -> anyhow::Result<Vec<CompactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, summary_message_id, start_id, end_id, dropped_count, tokens_before, tokens_after, created_at
             FROM compactions WHERE session_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok(CompactionRecord {
                id: r.get(0)?,
                session_id: r.get(1)?,
                summary_message_id: r.get(2)?,
                start_id: r.get(3)?,
                end_id: r.get(4)?,
                dropped_count: r.get(5)?,
                tokens_before: r.get(6)?,
                tokens_after: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话内全部消息的 token 用量合计（真实 LLM usage 求和，无 usage 的记录计 0）。
    /// 返回 (prompt_tokens, completion_tokens, prompt_实收, cache_read, cache_write)：
    /// prompt 实收 = prompt_tokens - cache_read - cache_write（同 octopus 口径），均不小于 0。
    /// 供前端顶栏「输入总 / 输出总 / 当前上下文」展示。
    pub fn message_token_totals(
        &self,
        session_id: &str,
    ) -> anyhow::Result<(i64, i64, i64, i64, i64)> {
        let conn = self.lock()?;
        let (prompt, completion, cache_read, cache_write): (i64, i64, i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_write_tokens), 0)
             FROM messages WHERE session_id=?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let billed = (prompt - cache_read - cache_write).max(0);
        Ok((prompt, completion, billed, cache_read, cache_write))
    }

    /// 会话最近一次 LLM 请求的输入 token 数（当前上下文占用，用于顶栏 current/context_window 展示）。
    /// 取值：最近一条带 prompt_tokens 的 assistant 消息；无则返回 0。
    pub fn last_prompt_tokens(&self, session_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT prompt_tokens FROM messages
                 WHERE session_id=?1 AND role='assistant' AND prompt_tokens IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                [session_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    /// 从某条用户消息起**截断**该会话的历史：删除这条消息及其之后的全部消息行。
    ///
    /// 用途：消息「编辑并重发」。用户发错一句话时，从那一刻起重来比新开会话更省——
    /// 截断之前的上下文仍然有效。删除是**硬删除**（不是标 `superseded_by`）：被放弃的
    /// 那条消息不该以任何形式留在历史里（否则模型会看到「两种版本的我」）。
    ///
    /// 同时清掉派生状态：`runs`（那些轮次已不属于当前历史）、`run_events`、`run_inputs`、
    /// `run_queue`、`session_todos`（清单里的进度引用了被删的步骤）、`goal_state_records`。
    /// `sessions` / `settings` 不动。
    ///
    /// **被取代的历史要放回去**：压缩会把旧行标上 `superseded_by = 摘要行 id`（`load_history`
    /// 会过滤这些行——它们由摘要代表）。回退点只要落在**被压缩区间里**，摘要行也会被删，
    /// 于是那些旧行既不在历史里、也没有替代品：那段对话对用户**永久消失**，而且没有任何报错。
    /// 正常用户流碰不到（前端只能对可见消息点「编辑」，其 id 必然大于摘要行），
    /// 但接口是开放的——客户端直接传一个被压缩区间的 id 就能进这个分支。
    /// 所以与 `compactions` 审计记录同一条口径：**摘要没了就解除取代、过期审计就地删**。
    ///
    /// **目标状态记录必须一并清**（与 `delete_session_rows` 同口径）：`goal_state_records`
    /// 是 qwen Goal 的 transcript journal，恢复时从后往前找最新可解析的一条重建目标；
    /// 回退删掉了那段轮次却留着记录，恢复出的目标就带着指向已删消息的 `after_message_id`
    /// 游标（证据窗 `messages.id > after_message_id` 整个是空的）。
    ///
    /// 返回被删的消息条数。调用方必须先确认该会话没有活跃 run（截断正在跑的任务
    /// 会让内存里的上下文与库分叉）。
    pub fn truncate_from_message(
        &self,
        session_id: &str,
        message_id: i64,
    ) -> anyhow::Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 只允许截断**本会话**的消息：否则一个拼错的 id 会删掉别的会话。
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM messages WHERE id=?1 AND session_id=?2",
                rusqlite::params![message_id, session_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            // **类型化**错误：路由层靠 `err.is::<MessageNotInSession>()` 判 404，
            // 不靠文案（改一句文案就会变成 500，且无测试会红）。
            return Err(anyhow::Error::new(MessageNotInSession {
                message_id,
                session_id: session_id.to_string(),
            }));
        }
        let deleted = tx.execute(
            "DELETE FROM messages WHERE session_id=?1 AND id>=?2",
            rusqlite::params![session_id, message_id],
        )?;
        // 派生状态：这些轮次的产出已经不属于当前历史。
        tx.execute(
            "DELETE FROM run_events WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
            [session_id],
        )?;
        tx.execute(
            "DELETE FROM run_inputs WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
            [session_id],
        )?;
        // 写类工具的改动读数与执行记录：与 `delete_session_rows` **同一条口径**
        // （按会话列删）。回退把本会话的 runs 整批丢弃，这两张表记的正是那些 run 的产出，
        // 留着就会让「本轮改动」与「执行记录」读者看到已不存在的轮次。
        // 漏删的形态与它俩在 `delete_session_rows` 里的注释一样：库只涨不缩、没有报错。
        tx.execute(
            "DELETE FROM run_file_edits WHERE session_id=?1",
            [session_id],
        )?;
        tx.execute("DELETE FROM run_execs WHERE session_id=?1", [session_id])?;
        // 定时任务的 `last_run_id` 必须在 `DELETE FROM runs` **之前**清：排到后面时
        // 子查询已空，一条也清不到（`list_scheduled_tasks` 的 LEFT JOIN 静默给 NULL）。
        tx.execute(
            "UPDATE scheduled_tasks SET last_run_id=NULL
              WHERE last_run_id IN (SELECT id FROM runs WHERE session_id=?1)",
            [session_id],
        )?;
        tx.execute("DELETE FROM runs WHERE session_id=?1", [session_id])?;
        tx.execute("DELETE FROM run_queue WHERE session_id=?1", [session_id])?;
        tx.execute(
            "DELETE FROM session_todos WHERE session_id=?1",
            [session_id],
        )?;
        // 目标状态记录（`goal_state_records`）：与 `delete_session_rows` 同一条口径——
        // 回退后历史里已无那些轮次，留着记录等于留一个带旧 `after_message_id` 游标的
        // 目标状态（恢复会从这些记录重建出指向已删轮次的目标）。
        tx.execute(
            "DELETE FROM goal_state_records WHERE session_id=?1",
            [session_id],
        )?;
        // 摘要行若也被删了，靠它代表的那段历史就既不可见也没有替代品——把取代标记解掉，
        // 让那些行重新出现在历史里（丢一次「压缩」远轻于丢一段对话）。
        tx.execute(
            "UPDATE messages SET superseded_by = NULL, compacted_at = NULL
              WHERE session_id = ?1 AND superseded_by IS NOT NULL
                AND superseded_by NOT IN (SELECT id FROM messages)",
            [session_id],
        )?;
        // 压缩审计记录（`compactions`）：区间端点或摘要行指向已不存在的消息时，它记的是
        // 一件已经不成立的事。生产侧没有读者（`list_compactions` 只在测试里），但它会被
        // 将来的读数或报表当真——不要留一份指向空 id 的账。
        tx.execute(
            "DELETE FROM compactions WHERE session_id = ?1 AND (
                 (summary_message_id IS NOT NULL
                  AND summary_message_id NOT IN (SELECT id FROM messages))
                 OR (end_id IS NOT NULL AND end_id NOT IN (SELECT id FROM messages)))",
            [session_id],
        )?;
        tx.commit()?;
        Ok(deleted)
    }

    /// 找一条工具结果行的 id（按 `call_id`）。
    ///
    /// 唯一消费者是 `agent::backfill_interrupt_gaps` 的存量自愈：要给「有 `block_start`
    /// 却没有 `block_done`」的 live 块补发 `block_persisted`，就必须知道它落成了哪一行。
    ///
    /// 不排除被压缩取代的行：它们同样是历史事实，前端靠「快照里有更晚的行」自己摘掉
    /// （`pendingLive.ts` 的第三档），而**不补**就会留一张永远「进行中」的卡。
    pub fn find_tool_result_id(
        &self,
        session_id: &str,
        call_id: &str,
    ) -> anyhow::Result<Option<i64>> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id FROM messages WHERE session_id=?1 AND role='tool' AND tool_call_id=?2
                 ORDER BY id LIMIT 1",
                rusqlite::params![session_id, call_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// 把本轮 LLM 返回的真实 usage 记到最近一条 assistant 消息上（找不到则忽略）。
    /// 用于历史汇总：刷新/重开会话后前端仍能看到会话累计 token。
    pub fn set_message_usage(
        &self,
        message_id: i64,
        prompt_tokens: i64,
        completion_tokens: i64,
        total_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
    ) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE messages SET prompt_tokens=?2, completion_tokens=?3, total_tokens=?4, cache_read_tokens=?5, cache_write_tokens=?6 WHERE id=?1",
            rusqlite::params![
                message_id,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cache_read_tokens,
                cache_write_tokens
            ],
        )?;
        Ok(())
    }
}
