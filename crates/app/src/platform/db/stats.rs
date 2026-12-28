//! 读数类型与行映射
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

/// 数据库文件取证读数。见 [`Db::file_stats`]。
#[derive(Debug, Clone, Default, Serialize)]
pub struct DbFileStats {
    /// 主库文件字节数
    pub main_bytes: u64,
    /// 主库文件创建时间（Unix 毫秒）；取不到时为 0
    pub main_created_ms: i64,
    /// `-wal` 是否存在
    pub wal_exists: bool,
    /// `-wal` 字节数（不存在时为 0）
    pub wal_bytes: u64,
    /// 最近一份数据库快照的时间戳（`YYYYMMDD-HHMMSSmmm`）。
    ///
    /// 为什么必须报出来：迁移是**成功路径**（`Db::open` 返回 Ok），日志里只有一行 info，
    /// 而用户可能只看到「怎么重启了一下」。有了这个读数，`/api/health` 就能直接回答
    /// 「库最近有没有被迁移过、回滚点在哪」——否则取证只能靠翻日志与文件创建时间。
    ///
    /// 取 `data.db.premigrate-*`（迁移前快照）与旧口径留下的 `data.db.rebuild-*` 中
    /// 时间戳最大的那份；`None` = 目录里一份快照都没有。
    pub last_snapshot_stamp: Option<String>,
    /// 当前库的 `PRAGMA user_version`（取不到时为 `None`，**不是 0**：
    /// 0 会被读成「全新空库」）。
    pub schema_version: Option<i64>,
}

/// 文件创建时间（Unix 毫秒）。文件系统不支持创建时间时返回 0。
pub(in crate::platform::db) fn created_epoch_ms(p: &std::path::Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.created())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `messages` 表的行数与体积读数（健康自省用）。见 [`Db::message_stats`]。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct MessageStats {
    /// 消息总行数（含已被压缩取代的行）
    pub total: i64,
    /// 其中已被压缩取代（`superseded_by IS NOT NULL`）的行数。
    /// 这些行不再进入模型上下文，但按设计保留供 UI/审计查看，故随压缩次数只增不减。
    pub superseded: i64,
    /// 正文与工具结果的字符数合计（历史的逻辑体积，**不含**图片 base64）
    pub bytes: i64,
    /// `messages.images` 列的字符数合计（图片 base64）。
    ///
    /// 为什么要单独报：`bytes` 有意不含图片，于是「截图把库撑大」这件事在健康读数上
    /// 完全看不见。实测两次全屏截图就往库里写了 **9.97 MB**
    /// （单张约 4.98 MB），而同期 `bytes` 只有 35 KB、`db.main_bytes` 从 160 KB 跳到 10.4 MB
    /// ——三个读数没有一个说得出「是图片在长」。
    /// 回收口径见 [`Db::prune_tool_images`]（工具图片按会话保留上限即时回收，
    /// 用户上传的截图不回收）。
    pub images_bytes: i64,
}

/// 数据库磁盘占用明细（字节）。见 [`Db::disk_usage`]。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct DbDiskUsage {
    pub main_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
}

impl DbDiskUsage {
    pub fn total_bytes(&self) -> u64 {
        self.main_bytes + self.wal_bytes + self.shm_bytes
    }
}

/// `messages` 表全部业务列（顺序即 [`row_to_message`] 的列序，必须与之一致）。
///
/// 两处查询（[`Db::list_messages`] 全量 / [`Db::load_history`] 可见集）共用同一份
/// 列清单。此前两处各自硬编码一遍 21 列，增列时漏改一处就会让 `row_to_message`
/// 读到错位的列——而 SQLite 不做类型校验，错位只会表现为「字段串了」的脏数据，
/// 不报错。这是 `RUN_COLUMNS` 早已解决过的同一问题，`messages` 这里漏了。
///
/// 注意：本常量**只是列清单**，`WHERE` / `ORDER BY` 仍由各查询自己写
/// （两者语义不同：全量包含被压缩行，可见集排除）。
pub(in crate::platform::db) const MESSAGE_COLUMNS: &str =
    "id, session_id, role, content, tool_calls, \
     tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, \
     total_tokens, cache_read_tokens, cache_write_tokens, superseded_by, compacted_at, \
     surface_seq, images, kind, reasoning, created_at, goal_id, goal_revision, goal_turn_id";

/// messages 行 → Message 结构（列顺序与 [`MESSAGE_COLUMNS`] 一致）。
pub(in crate::platform::db) fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        session_id: r.get(1)?,
        role: r.get(2)?,
        content: r.get(3)?,
        tool_calls: r.get(4)?,
        tool_call_id: r.get(5)?,
        tool_name: r.get(6)?,
        tool_args: r.get(7)?,
        tool_result: r.get(8)?,
        prompt_tokens: r.get(9)?,
        completion_tokens: r.get(10)?,
        total_tokens: r.get(11)?,
        cache_read_tokens: r.get(12)?,
        cache_write_tokens: r.get(13)?,
        superseded_by: r.get(14)?,
        compacted_at: r.get(15)?,
        surface_seq: r.get(16)?,
        images: r.get(17)?,
        kind: r.get(18)?,
        reasoning: r.get(19)?,
        created_at: r.get(20)?,
        // v4 追加列（列尾）：旧库经迁移补上的行这两组均为 NULL。
        goal_id: r.get(21)?,
        goal_revision: r.get(22)?,
        goal_turn_id: r.get(23)?,
    })
}

/// `sessions` 表全部业务列（顺序即 [`row_to_session`] 的列序，必须与之一致）。
///
/// 与 `MESSAGE_COLUMNS` 同一理由：三处查询（按 id / 列表 / 成员子会话）共用同一份列清单，
/// 增列时漏改一处就会让 `row_to_session` 读到错位的列。
pub(in crate::platform::db) const SESSION_COLUMNS: &str =
    "id, cwd, title, created_at, updated_at, parent_session_id";

/// [`SESSION_COLUMNS`] 的列数（列表查询在它后面拼 run 摘要列时用它算下标）。
pub(in crate::platform::db) const SESSION_ARITY: usize = 6;

/// 带表别名的 [`SESSION_COLUMNS`]（列表查询 `FROM sessions s` 时用）。
pub(in crate::platform::db) fn prefixed_session_columns(prefix: &str) -> String {
    SESSION_COLUMNS
        .split(", ")
        .map(|c| format!("{prefix}.{c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// sessions 行 → Session 结构（列顺序与 [`SESSION_COLUMNS`] 一致）。
pub(in crate::platform::db) fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        cwd: r.get(1)?,
        title: r.get(2)?,
        created_at: r.get(3)?,
        updated_at: r.get(4)?,
        parent_session_id: r.get(5)?,
    })
}

/// `runs` 表全部业务列（顺序即 [`row_to_run`] 的列序，必须与之一致）。
///
/// 三处查询（按 id / 会话最新 / 待恢复）共用同一份列清单：此前各自硬编码一遍，
/// 增列时漏改一处就会让 `row_to_run` 读到错位的列。
pub(in crate::platform::db) const RUN_COLUMNS: &str =
    "id, session_id, user_content, images, user_message_id, \
                           status, phase, error, created_at, updated_at, finished_at";

/// run_inputs 行 → RunInput 结构（列序与所有 SELECT 一致）。
pub(in crate::platform::db) fn row_to_run_input(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<RunInput> {
    Ok(RunInput {
        id: r.get(0)?,
        run_id: r.get(1)?,
        content: r.get(2)?,
        images: r.get(3)?,
        consumed: r.get::<_, i64>(4)? != 0,
        message_id: r.get(5)?,
        created_at: r.get(6)?,
        kind: r.get(7)?,
    })
}

/// runs 行 → Run 结构（列顺序与 [`RUN_COLUMNS`] 一致）。
pub(in crate::platform::db) fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        session_id: r.get(1)?,
        user_content: r.get(2)?,
        images: r.get(3)?,
        user_message_id: r.get(4)?,
        status: r.get(5)?,
        phase: r.get(6)?,
        error: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        finished_at: r.get(10)?,
    })
}

/// 构造终态 `outcome` 事件（紧凑 JSON，几十字节）。
///
/// 这是 `finish_run` 唯一保留的事件：`run_events` 里的重型流式事件在终态时被清掉
/// （它们与 `messages.tool_result` 重复存整份工具输出），但「任务怎么结束的」必须留证。
///
/// **帧形状唯一实现是 [`crate::contracts::event::terminal_payload`]**（本函数只负责「落库」这一侧，
/// 「SSE 兜底合成」）：同样带 `type`/`terminal`/`status`/`message`，
/// 这样前端重放到这条事件时能直接按既有终态契约收尾，不需区分它来自库里还是合成。
/// 两处字段若漂移，会出现「重放能收尾、合成不能（或反之）」的不一致。
///
/// 时间戳由 `finish_run` 的 INSERT 单独写 `created_at`，不在此重复。
pub(in crate::platform::db) fn outcome_payload(status: &str, error: Option<&str>) -> String {
    // 与 routes 侧共用同一套 status→type/message 映射（避免两处各写一份而漂移）
    crate::contracts::event::terminal_payload(status, error, 0).to_string()
}

/// 工具图片保留上限的执行处：把每个会话**超出最新 [`TOOL_IMAGE_KEEP_LAST`] 张**的
/// 工具图片（`kind='tool_image'`）的 base64 回收掉，只留一句说明。
///
/// 为什么必须回收（实测，2026-09-25）：一个会话里两次全屏截图就往
/// `messages.images` 写了 **9.97 MB**，而同一时刻 `messages.bytes`（只算正文）只有 35 KB、
/// `/api/health` 三个读数没有一个说得出「是图片在长」。这些 base64 不只是占库：
/// 历史重建会把它们**逐条重新发给模型**，于是每次请求都带着全部历史截图。
///
/// 只回收工具图片，**不碰用户上传的图**（`images` 同样落在这一列，但 kind 为空）：
/// 用户贴的截图丢了就回不来，工具截的图重拍一张就有。
///
/// 幂等：条件要求 `images IS NOT NULL`，已回收过的行不会被再次改写（也不会重复追加说明）。
/// 返回被回收的行数。
pub(in crate::platform::db) fn prune_tool_images_on(
    conn: &Connection,
    keep: i64,
) -> anyhow::Result<u64> {
    let reclaimed = conn.execute(
        "UPDATE messages
            SET images = NULL,
                content = COALESCE(content,'') || ?1
          WHERE kind = 'tool_image'
            AND images IS NOT NULL AND images <> ''
            AND id NOT IN (
                SELECT id FROM (
                    SELECT id, row_number() OVER (PARTITION BY session_id ORDER BY id DESC) AS rn
                      FROM messages
                     WHERE kind = 'tool_image' AND images IS NOT NULL AND images <> ''
                ) WHERE rn <= ?2
            )",
        rusqlite::params![TOOL_IMAGE_RECLAIMED_NOTE, keep],
    )?;
    Ok(reclaimed as u64)
}
