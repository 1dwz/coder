//! 建表 / 建索引 / 会话删除 / 表存在性探测。
//!
//! # 没有迁移层（2026-11 起）
//!
//! 本仓是单人自托管，没有「旧版二进制 + 旧库」需要并行兼容的部署形态。因此不再保留
//! 逐次 `ALTER TABLE` 的补列迁移：schema 版本不符时**直接删库重建**
//! （见 [`super::sessions::Db::open`] 的 `SCHEMA_VERSION` 判定）。
//!
//! 代价是升级会丢历史会话；收益是 schema 只有一份权威定义，不存在「幽灵列」
//! （`runs.role` / `runs.mode` 这类当年为回滚保留、后来必须再写迁移去删的列），
//! 也不会出现「新库与旧库列序不同、`row_to_*` 的下标必须同时兼容两者」这种隐性耦合。

use super::*;

/// 权威 schema（**唯一**事实源）。
///
/// 库在 [`Db::open`](super::sessions::Db::open) 里按 `SCHEMA_VERSION` 判定：
/// 版本不符即整库重建，因此这里建的永远是全新库。所有语句仍带 `IF NOT EXISTS`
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
            updated_at TEXT NOT NULL
        );
",
    )?;
    Ok(())
}

/// 把**已有数据**的旧库就地升级到当前 schema。
///
/// # 升级模型：显式的版本链（`v(n) → v(n+1)` 一步一个函数）
///
/// 版本不符时**不再整库重建**（那会让每次发版清空历史会话）。改成逐级调用迁移函数：
///
/// ```text
/// 旧库(user_version = 4) ──migrate_v4_to_v5──▶ v5 结构（数据一行不丢）──▶ 打 user_version = 5
/// ```
///
/// 每次改 schema 就 `SCHEMA_VERSION += 1` 并**加一个 `migrate_vN_to_vN+1`**（同时登记到
/// [`MIGRATIONS`]）。从更旧的库升上来时会依次跑过中间每一步，因此只需保证「每一小步
/// 自身正确」，不必写 1→N 的跳跃逻辑。这与「json → json 转换」是同一个思路：每步都
/// 定义「旧形状 → 新形状」，数据跟着转换，而不是丢掉重来。
///
/// # 两条硬边界
///
/// 1. **用户数据表永不删行**：`sessions` / `messages` / `settings` / `compactions` /
///    `session_todos` 只允许 `ALTER TABLE ADD COLUMN`（补缺列）或 `UPDATE`（改写值）。
///    迁移函数里写 `DROP TABLE` 或 `DELETE FROM` 这三张表属于**违规**。
/// 2. **找不到迁移路径就拒绝启动**（保留原文件），不是「猜一个」。未知版本号说明库来自
///    别的代码分支，继续跑只会以更隐蔽的方式出错。
pub(in crate::db) fn upgrade_schema(conn: &Connection, from: i64) -> anyhow::Result<()> {
    // 版本 0（无版本号的远古库）与已删功能的中间版本都可能存在；统一按「跑遍所有
    // 比 from 大的迁移步骤」处理，因此 0 直接落到第一步。
    let mut version = from;
    for (target, migrate) in MIGRATIONS {
        if *target <= version {
            continue;
        }
        tracing::info!(from = version, to = target, "升级数据库 schema（数据保留）");
        migrate(conn)?;
        version = *target;
    }
    // 结构对齐兜底：迁移链覆盖了「已知的旧版本」，但同一版本内加列（发版时忘了升版本号）
    // 仍是可能的。这里按权威 DDL 补齐缺列，保证 `row_to_*` 不会读到不存在的列。
    // 只补列、不删行；多出来的历史列无害（所有 SELECT 都写全列名，不依赖列序）。
    align_columns(conn)?;
    Ok(())
}

/// 版本迁移表：`(目标版本, 迁移函数)`，**必须按目标版本升序**。
///
/// 新增一步的做法：`SCHEMA_VERSION += 1`，在下面加 `migrate_vN_to_vN1`，并在这里登记一行。
pub(in crate::db) type Migration = (i64, fn(&Connection) -> anyhow::Result<()>);

/// 升级链本身（见 [`Migration`] 的登记约定）。
pub(in crate::db) const MIGRATIONS: &[Migration] = &[
    (5, migrate_v4_to_v5),
    (6, migrate_v5_to_v6),
    (7, migrate_v6_to_v7),
];

/// `v6 → v7`：删除跨会话信箱表（该子系统整份移除）。**派生表，可重建**。
///
/// 为什么可以直接 DROP：`session_messages` 的每一行都是一次瞬时投递（一行一次），
/// 投递完成即被消费、过期即被周期维护回收——它不是用户数据，也不承载任何可回读的
/// 会话正文。跨会话整份移除后它不再有读写方，留着只是库里的死重。
///
/// 用户数据表（`sessions` / `messages` / `settings` / `compactions` / `session_todos` /
/// `session_goals`）一行不动。
fn migrate_v6_to_v7(conn: &Connection) -> anyhow::Result<()> {
    if table_exists(conn, "session_messages")? {
        tracing::info!(
            table = "session_messages",
            "升级：删除已移除功能的派生表（可重建）"
        );
        conn.execute("DROP TABLE IF EXISTS session_messages", [])?;
    }
    Ok(())
}

/// `v5 → v6`：新增 `session_goals` 表。**无需搬数据**。
///
/// `create_schema` 里的 `CREATE TABLE IF NOT EXISTS session_goals` 会在本函数之后
/// 立刻执行，旧库里没有这张表时由它建出；这里保留一步是为了让升级链「版本 ⇄ 步骤」
/// 保持一一对应（`schemaVersion.test.mjs` 的判据），而不是靠对建表顺序的隐含假设。
fn migrate_v5_to_v6(_conn: &Connection) -> anyhow::Result<()> {
    tracing::info!("升级：新增 session_goals（/goal 持久目标），旧库数据不受影响");
    Ok(())
}

/// `v4 → v5`：删除两份派生表（向量检索整份移除）。用户数据表一律不动。
///
/// 向量索引表是纯派生数据（可随时从工作区重建），删掉它们不影响任何会话正文与配置。
/// 派生表 `runs` / `run_events` / `run_inputs` / `run_queue` 的
/// 陈旧列由 [`align_columns`] 统一处理（缺列才重建，多列留着）。
fn migrate_v4_to_v5(conn: &Connection) -> anyhow::Result<()> {
    for doomed in ["code_chunks", "code_files"] {
        if table_exists(conn, doomed)? {
            tracing::info!(table = doomed, "升级：删除已移除功能的派生表（可重建）");
            conn.execute(&format!("DROP TABLE IF EXISTS {doomed}"), [])?;
        }
    }
    Ok(())
}

/// 用户数据表：升级时只补列、绝不丢行。
pub(in crate::db) const USER_DATA_TABLES: &[&str] = &[
    "sessions",
    "messages",
    "settings",
    "compactions",
    "session_todos",
    "session_goals",
];

/// 派生/瞬时表：列结构过旧时**整表重建**（行描述的是一瞬执行态，重建代价可接受）。
pub(in crate::db) const DERIVED_TABLES: &[&str] =
    &["runs", "run_events", "run_inputs", "run_queue"];

/// 按权威 DDL 对齐现有库的列结构：派生表缺列就整表重建；用户数据表只补缺列。
fn align_columns(conn: &Connection) -> anyhow::Result<()> {
    let mem = Connection::open_in_memory()?;
    create_schema(&mem)?;

    for table in DERIVED_TABLES {
        if !table_exists(conn, table)? {
            continue;
        }
        let want = existing_columns(&mem, table)?;
        let have = existing_columns(conn, table)?;
        if want.iter().all(|c| have.contains(c)) {
            continue; // 列结构已满足；多出来的历史列无害
        }
        tracing::warn!(
            table,
            ?want,
            ?have,
            "派生表列结构过旧，整表重建（不影响 sessions/messages/settings）"
        );
        conn.execute(&format!("DROP TABLE IF EXISTS {table}"), [])?;
    }
    for table in USER_DATA_TABLES {
        if !table_exists(conn, table)? {
            continue;
        }
        let want = existing_columns(&mem, table)?;
        let have = existing_columns(conn, table)?;
        for col in want {
            if have.contains(&col) {
                continue;
            }
            let def = column_definition(&mem, table, &col)?;
            tracing::info!(table, column = %col, "旧库缺列，就地补上（历史数据保留）");
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {def}"), [])?;
        }
    }
    Ok(())
}

/// 一张表当前的列名集合（`PRAGMA table_info`）。
fn existing_columns(conn: &Connection, table: &str) -> anyhow::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(cols)
}

/// 某列在权威 DDL 里的完整定义片段（`name TYPE ...`），供 `ALTER TABLE ADD COLUMN` 使用。
fn column_definition(
    conn_with_schema: &Connection,
    table: &str,
    column: &str,
) -> anyhow::Result<String> {
    let mut stmt = conn_with_schema.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(1)?,         // name
            r.get::<_, String>(2)?,         // type
            r.get::<_, i64>(3)?,            // notnull
            r.get::<_, Option<String>>(4)?, // default
        ))
    })?;
    for row in rows {
        let (name, ty, notnull, default) = row?;
        if name != column {
            continue;
        }
        let mut def = format!("{name} {ty}");
        if notnull != 0 {
            if let Some(d) = &default {
                def.push_str(&format!(" NOT NULL DEFAULT {d}"));
            }
        }
        return Ok(def);
    }
    anyhow::bail!("权威 schema 里找不到 {table}.{column}")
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
