//! 建表 / 建索引 / 会话删除 / 表存在性探测。
//!
//! # 没有迁移层（2026-11 起，2026-11-25 彻底删除）
//!
//! 本仓是单人自托管，没有「旧版二进制 + 旧库」需要并行兼容的部署形态。因此不保留
//! 逐次 `ALTER TABLE` 的补列迁移：schema 版本不符时**先 `VACUUM INTO` 归档成
//! `data.db.rebuild-<stamp>`，再删原库、重建空库**（见 [`super::sessions::Db::open`]
//! 的 `SCHEMA_VERSION` 判定）。归档副本是回滚点，`/api/health` 的
//! `db.last_rebuild_stamp` 直接报出它的时间戳。
//!
//! 收益是 schema 只有一份权威定义，不存在「幽灵列」
//! （`runs.role` / `runs.mode` 这类当年为回滚保留、后来必须再写迁移去删的列），
//! 也不会出现「新库与旧库列序不同、`row_to_*` 的下标必须同时兼容两者」这种隐性耦合。

use super::*;

/// 权威 schema（**唯一**事实源）。
///
/// 库在 [`Db::open`](super::sessions::Db::open) 里按 `SCHEMA_VERSION` 判定：
/// 版本不符即归档后整库重建，因此这里建的永远是全新库。所有语句仍带 `IF NOT EXISTS`
/// （重建后首次 open 之外的路径、以及测试里重复 open 都不该炸）。
///
/// 设计要点：
/// - `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾；
/// - 索引只建真正被查询用到的：`idx_messages_visible` 覆盖 `load_history` 的
///   `session_id + superseded_by IS NULL + surface_seq` 过滤与排序，其前缀已能服务
///   「按会话取消息」，因此不再单建 `idx_messages_session`（那是纯冗余写入负担）；
/// - `idx_runs_one_active` 是部分唯一索引，兜底「同一会话至多一个活跃 run」的并发竞态。
pub(in crate::db) fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    // 建表与建索引分两步（[`create_indexes`]）：索引依赖的列必须先全部存在，
    // 分成两个函数也便于测试单独验证索引集合。
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions(
            id TEXT PRIMARY KEY,
            cwd TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS messages(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT,
            tool_calls TEXT,
            tool_call_id TEXT,
            tool_name TEXT,
            tool_args TEXT,
            tool_result TEXT,
            prompt_tokens INTEGER,
            completion_tokens INTEGER,
            total_tokens INTEGER,
            cache_read_tokens INTEGER,
            cache_write_tokens INTEGER,
            superseded_by INTEGER,
            compacted_at TEXT,
            surface_seq REAL,
            images TEXT,
            kind TEXT,
            reasoning TEXT,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS compactions(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            summary_message_id INTEGER,
            start_id INTEGER,
            end_id INTEGER,
            dropped_count INTEGER NOT NULL DEFAULT 0,
            tokens_before INTEGER,
            tokens_after INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS settings(
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS runs(
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            user_content TEXT NOT NULL,
            images TEXT,
            user_message_id INTEGER,
            status TEXT NOT NULL,
            phase TEXT,
            error TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            finished_at TEXT
        );
        CREATE TABLE IF NOT EXISTS run_events(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            payload TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_inputs(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            kind TEXT,
            consumed INTEGER NOT NULL DEFAULT 0,
            message_id INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            created_at TEXT NOT NULL
        );
        -- 会话的**当前待办清单**（`todo_write` 的最新一份，右栏「待办」块的数据源）。
        --
        -- 为何独立成表而不从 `messages` 捞最近一条 `todo_write` 结果：
        -- ① 压缩会把较早的工具行标 `superseded_by`，可见行里就再也找不到那份清单，
        --    右栏会显示「还没建清单」而模型手上明明有一份；
        -- ② `messages` 没有 run_id 列，「这份清单属于哪次任务」反查最新 run 只能靠猜。
        -- 一行一个会话（主键就是 session_id）⇒ 规模上限 = 会话数，且有级联删除路径
        -- （`delete_session_rows`），不存在只增不删。
        CREATE TABLE IF NOT EXISTS session_todos(
            session_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            payload TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        -- 会话**当前目标**（`/goal`）：一行一个会话，覆盖式语义。
        --
        -- 为什么独立成表而不是从目标工具的历史结果里捞：目标状态会被**系统**改写
        -- （预算耗尽 → budget_limited、轮次出错 → blocked、用户暂停），那些改写没有
        -- 对应的模型工具调用；从工具结果反推会把「系统事实」说成「模型决定」。
        --
        -- 规模上限 = 会话数（主键 `session_id`），随 `delete_session_rows` 级联删除；
        -- 不存在只增不删的路径。
        CREATE TABLE IF NOT EXISTS session_goals(
            session_id TEXT PRIMARY KEY,
            goal_id TEXT NOT NULL,
            objective TEXT NOT NULL,
            status TEXT NOT NULL,
            token_budget INTEGER,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            time_used_seconds INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            -- Qoder Goal 协议层（见 `docs/DESIGN-goal-qoder.md` §3）：轮次预算（-1 = 不限）、
            -- 已用轮次、credits 预算/用量、本段 active 会话已走过但尚未结算的秒数。
            max_turns INTEGER NOT NULL DEFAULT 20,
            turns_used INTEGER NOT NULL DEFAULT 0,
            credits_budget REAL,
            credits_used REAL NOT NULL DEFAULT 0,
            run_seconds INTEGER NOT NULL DEFAULT 0
        );
",
    )?;
    Ok(())
}

/// 建索引（必须在 [`create_schema`] 之后调用：索引引用的列此刻才保证存在）。
///
/// `idx_messages_visible` 覆盖 `load_history` 的 `session_id + superseded_by IS NULL +
/// surface_seq` 过滤与排序；其前缀已能服务「按会话取消息」，故不再单建
/// `idx_messages_session`（纯冗余写入负担）。
pub(in crate::db) fn create_indexes(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_messages_visible
            ON messages(session_id, superseded_by, surface_seq);
        CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);
        CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id);
        CREATE INDEX IF NOT EXISTS idx_run_inputs_run ON run_inputs(run_id, consumed, id);
        CREATE INDEX IF NOT EXISTS idx_run_queue_session ON run_queue(session_id, id);
        -- 启动恢复：只按状态查「还在跑的目标」，一个会话最多一行。
        CREATE INDEX IF NOT EXISTS idx_session_goals_status
            ON session_goals(status);",
    )?;
    // 同一会话至多一个活跃 run：部分唯一索引兜底并发提交竞态
    // （应用层 check-then-insert 非原子，两个并发 /api/chat 可双双通过检查）。
    // 索引只覆盖 pending/running，终态行不受约束；建索引前先清理历史脏数据（若已有重复活跃 run）。
    cleanup_duplicate_active_runs(conn)?;
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_one_active
            ON runs(session_id) WHERE status IN ('pending','running');",
    )?;
    Ok(())
}

/// 删除一个会话自身的全部行。
///
/// 清表顺序只有这一份实现——各模块自己拼 DELETE 时漏一张表，症状是孤儿行长期滞留
/// （`messages` 漏了尤其隐蔽：它不带外键，库只涨不缩却没有任何报错）。
pub(crate) fn delete_session_rows(conn: &Connection, id: &str) -> anyhow::Result<()> {
    conn.execute(
        "DELETE FROM run_events WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute(
        "DELETE FROM run_inputs WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute("DELETE FROM run_queue WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM runs WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM messages WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM compactions WHERE session_id=?1", [id])?;
    // 待办清单（`session_todos`）：与其它表同一条口径——漏删就是孤儿行，
    // 而它**有主键约束**，同一个 session id 理论上不会再出现……但「理论上不会」
    // 不足以当理由：孤儿行的代价是库只涨不缩，且没有任何报错会提示。
    // 判据由 `db::todos::tests::删除会话时清单一并回收` 钉住。
    conn.execute("DELETE FROM session_todos WHERE session_id=?1", [id])?;
    // 目标：一行一个会话，随会话一起走。漏删的形态同样是「库只涨不缩、没有报错」。
    conn.execute("DELETE FROM session_goals WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM sessions WHERE id=?1", [id])?;
    Ok(())
}

/// 判断表是否存在（`sqlite_master`）。用于「可选表尚未建」的分支。
pub(crate) fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}
