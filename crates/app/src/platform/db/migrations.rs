//! schema 版本闸门与**逐级迁移链**：`v1 → v2 → … → LATEST`。
//!
//! # 为什么要迁移，而不是「版本不符就归档重建」
//!
//! 旧口径是「版本不符 ⇒ `VACUUM INTO` 归档成 `data.db.rebuild-<stamp>` 后重建空库」。
//! 它保证了结构永远与代码一致，代价是**每次升版都清空用户数据**——2026-12-09 那次
//! v16→v17 升级就是这样让用户看到「数据全没了」（副本还在，但界面是空的）。
//! 数据库的基础不该建立在「出问题就换一个」上：结构演进必须能在原库上完成。
//!
//! 因此现在只有一条路径：**能迁移就迁移**。
//!
//! - `user_version == LATEST` → 直接用；
//! - `user_version < LATEST` → 落一份 `premigrate` 快照，然后逐级执行 [`MIGRATIONS`]，
//!   每步一个事务、成功即推进 `user_version`。任何一步失败 ⇒ 事务回滚，库停在上一步的
//!   版本，结构与其版本号仍然自洽，下次启动可重试同一步——**数据完好，启动失败**；
//! - `user_version > LATEST` → 拒绝启动（exe 被换回旧版，继续跑会把新结构当旧结构用）。
//!
//! # 版本的语义（2026-12-09 重设，旧兼容代码已全部删除）
//!
//! 计数重新开始：**v1 是重设前最后一版的形状**（13 张表；`runs.status` 已有六态 CHECK，
//! 其余五个封闭集合没有），v2 起每改一次结构 +1。
//! 迁移链因此真实存在（`v1 → v2` 是本轮那一步），「迁移不丢数据」才有可验证的对象。
//!
//! **不识别任何旧编号世代的库**（旧计数的 16 / 17）：那类库的 `user_version` 大于
//! `LATEST`，一律按「比程序新」拒绝启动。这是刻意的取舍——保留旧世代识别等于永久维护
//! 一套没人能验证的兼容代码，而数据从 0 开始的这一轮没有任何旧库需要照顾。
//!
//! # 快照与回滚
//!
//! - 迁移前：`data.db.premigrate-<stamp>`（`VACUUM INTO`，单文件、含 WAL 已提交事务）。
//! - **快照不按数量回收**：它可能是这台机器上唯一一份含用户数据的副本。
//! - 落快照失败**必须上抛**：没有副本就动原库，等于把「可能失败」变成「不可回滚」。

use std::path::Path;

use super::sessions::{snapshot_database, SCHEMA_VERSION};
use super::*;

/// 迁移链的终点。**必须与 [`SCHEMA_VERSION`](super::sessions::SCHEMA_VERSION) 相等**，
/// 判据由 `tests::迁移链必须连续且终点等于当前版本` 钉住：两者漂移会让「新库打到几版」
/// 与「老库升到几版」分叉，症状是每次启动都判版本不符、每次都白跑一遍迁移。
pub(crate) const LATEST: i64 = SCHEMA_VERSION;

/// 迁移步骤表：`to` 是**执行完这一步之后**的版本号，必须从 2 起连续、无空洞、无重复。
///
/// 加一步时的三条约定：
/// 1. 只写该步的**增量**，不重写 `create_schema` 已有的 DDL——基线形状的定义只有
///    `schema.rs` 一处；
/// 2. 步骤必须能在**已经处于 `to-1` 版的任意库**上执行成功，因此禁止写「假设某列为空」的
///    UPDATE；需要回填就写成可重复执行的形态；
/// 3. 改约束（CHECK / 主键 / 列类型）SQLite 只支持「建新表 → 搬交集列 → 删旧表 → 改名」，
///    用 [`rebuild_table`]，不要试图用 `ALTER TABLE` 绕。
pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        to: 2,
        name: "封闭集合补 CHECK",
        apply: step_v1_to_v2,
    },
    Migration {
        to: 3,
        name: "后台工具改名（一次性数据迁移）",
        apply: step_v2_to_v3,
    },
    Migration {
        to: 4,
        name: "goal 改为 qwen journal + 消息 goal 上下文列",
        apply: step_v3_to_v4,
    },
];

/// 一条迁移步骤。
pub(crate) struct Migration {
    /// 执行完这一步之后的版本号。
    pub to: i64,
    /// 一句话说明这一版改了什么（进日志，也是排障时唯一能读的说明）。
    pub name: &'static str,
    /// 具体动作。签名收 `&Connection`（事务由调用方开），便于「重建表」这种多语句动作。
    pub apply: fn(&Connection) -> anyhow::Result<()>,
}

/// 一次启动时版本闸门的结论（供日志与测试读取，不参与业务逻辑）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VersionReport {
    /// 打开时读到的版本号；全新安装为 0。
    pub from: i64,
    /// 处理完之后的版本号（恒为 [`LATEST`]）。
    pub to: i64,
    /// 是否执行过迁移。`false` = 版本本就相同。
    pub migrated: bool,
    /// 落盘快照的时间戳（`premigrate-<stamp>` 的后缀）。
    pub snapshot: Option<String>,
}

/// 读 `PRAGMA user_version`，**失败必须上抛**（不能压成 0）。
///
/// 这条是 2026-11-20 数据丢失事故的判据分界：「读不出来」与「版本号是 0」被压成同一个值，
/// 后者意味着「旧版本 ⇒ 迁移」。迁移虽不再清库，但把坏文件当合法库去动，同样是灾难。
fn read_user_version(conn: &Connection) -> anyhow::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .context(
            "读取 PRAGMA user_version 失败（库可能已损坏或被独占锁住），已保留原文件、拒绝启动",
        )
}

/// 库里一张用户表都没有（= 全新安装刚建出来的空文件，而不是「有数据但版本旧」）。
///
/// 判据只数 `type='table'` 且名字不以 `sqlite_` 开头的行：SQLite 自己会建
/// `sqlite_sequence` 之类的内部表，把它们数进来会让「空库」永远判成「有数据」。
fn is_empty_database(conn: &Connection) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        [],
        |r| r.get(0),
    )?;
    Ok(n == 0)
}

/// 库真的能被 SQLite 读吗：能查出 `sqlite_master` 才算。
///
/// 为什么不能只看 [`read_user_version`] 成功与否：新建的空库对任何 PRAGMA 都会返回
/// 合法值，但「文件不是 SQLite」的形态在 `Connection::open` 时是**惰性**失败的
/// （SQLite 不校验文件头，第一次真正读页才报 `file is not a database`）。
fn is_sqlite_database(conn: &Connection) -> bool {
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .is_ok()
}

/// 表是否存在（迁移步骤要用：老库可能缺某张表）。
fn has_table(conn: &Connection, table: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 现有表的列名（按声明顺序）。[`rebuild_table`] 用它求交集，只搬两边都有的列。
fn columns_of(conn: &Connection, table: &str) -> anyhow::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cols)
}

/// 某张表是否已有该列——加列迁移的可重复执行判据。
///
/// 为什么需要它：库的起点不一定是「旧形状」——测试里会把全新库的 `user_version` 压回旧版
/// 再走迁移链（结构已含新列），重跑同一步时 `ALTER TABLE ADD COLUMN` 会报 `duplicate column`
/// 把迁移整步打回滚。有它就能在两种形状上都成功且结果一致。
fn has_column(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    Ok(columns_of(conn, table)?.iter().any(|c| c == column))
}

/// 「建新表 → 搬交集列 → 删旧表 → 改名」——SQLite 改约束的唯一办法。
///
/// `ddl` 必须是 `CREATE TABLE <临时名>(...)` 的完整语句；`target` 是最终表名。
/// 搬数据只搬**两侧都存在的列**：老库少列时新列取默认值（NULL / DEFAULT），多列时
/// 多余的列随旧表一起丢弃——这正是「升级」应有的语义，而不是报错。
///
/// **索引会随 `DROP TABLE` 一起消失**，必须由调用方在之后用 `create_indexes` 重建
/// （它是 `IF NOT EXISTS`，重复调用无副作用）。
fn rebuild_table(
    conn: &Connection,
    target: &str,
    temp: &str,
    ddl: &str,
    new_cols: &[&str],
) -> anyhow::Result<()> {
    let existing = columns_of(conn, target)?;
    let shared: Vec<&str> = new_cols
        .iter()
        .copied()
        .filter(|c| existing.iter().any(|e| e == c))
        .collect();
    let list = shared.join(", ");
    conn.execute_batch(&format!(
        "{ddl};
         INSERT INTO {temp}({list}) SELECT {list} FROM {target};
         DROP TABLE {target};
         ALTER TABLE {temp} RENAME TO {target};"
    ))?;
    Ok(())
}

/// **v1 → v2**：给五个封闭集合补 CHECK，数据一行不动。
///
/// 只重建 4 张表：`messages`（role）、`run_inputs`（consumed）、`run_execs`（ok）、
/// `scheduled_tasks`（kind / enabled × 2）。其余 9 张表自 v1 起形状就一致，
/// `create_schema` 的 `IF NOT EXISTS` 对它们是空操作。
///
/// 每张表各自一段事务：失败即整体上抛、原库停在上一步的版本，不会留下「一半新一半旧」。
fn step_v1_to_v2(conn: &Connection) -> anyhow::Result<()> {
    if has_table(conn, "messages")? {
        rebuild_table(
            conn,
            "messages",
            "messages_v2",
            "CREATE TABLE messages_v2(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL CHECK (role IN ('user','assistant','tool','summary')),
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
            )",
            &[
                "id",
                "session_id",
                "role",
                "content",
                "tool_calls",
                "tool_call_id",
                "tool_name",
                "tool_args",
                "tool_result",
                "prompt_tokens",
                "completion_tokens",
                "total_tokens",
                "cache_read_tokens",
                "cache_write_tokens",
                "superseded_by",
                "compacted_at",
                "surface_seq",
                "images",
                "kind",
                "reasoning",
                "created_at",
            ],
        )?;
    }
    if has_table(conn, "run_inputs")? {
        rebuild_table(
            conn,
            "run_inputs",
            "run_inputs_v2",
            "CREATE TABLE run_inputs_v2(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                content TEXT NOT NULL,
                images TEXT,
                kind TEXT,
                consumed INTEGER NOT NULL DEFAULT 0 CHECK (consumed IN (0,1)),
                message_id INTEGER,
                created_at TEXT NOT NULL
            )",
            &[
                "id",
                "run_id",
                "content",
                "images",
                "kind",
                "consumed",
                "message_id",
                "created_at",
            ],
        )?;
    }
    if has_table(conn, "run_execs")? {
        rebuild_table(
            conn,
            "run_execs",
            "run_execs_v2",
            "CREATE TABLE run_execs_v2(
                run_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                tool TEXT NOT NULL,
                detail TEXT NOT NULL,
                created_at TEXT NOT NULL,
                ok INTEGER NOT NULL DEFAULT 1 CHECK (ok IN (0,1)),
                PRIMARY KEY(run_id, tool, detail)
            )",
            &["run_id", "session_id", "tool", "detail", "created_at", "ok"],
        )?;
    }
    if has_table(conn, "scheduled_tasks")? {
        rebuild_table(
            conn,
            "scheduled_tasks",
            "scheduled_tasks_v2",
            "CREATE TABLE scheduled_tasks_v2(
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                cwd TEXT NOT NULL,
                prompt TEXT NOT NULL,
                kind TEXT NOT NULL CHECK (kind IN ('cron','interval')),
                spec TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
                next_run_at INTEGER NOT NULL DEFAULT 0,
                session_id TEXT,
                last_run_at INTEGER,
                last_run_id TEXT,
                last_error TEXT,
                last_skip_at INTEGER,
                last_skip_reason TEXT,
                run_count INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
            &[
                "id",
                "title",
                "cwd",
                "prompt",
                "kind",
                "spec",
                "enabled",
                "next_run_at",
                "session_id",
                "last_run_at",
                "last_run_id",
                "last_error",
                "last_skip_at",
                "last_skip_reason",
                "run_count",
                "created_at",
                "updated_at",
            ],
        )?;
    }
    Ok(())
}

/// 旧后台工具名 → 新名（v2→v3 一次性迁移；**运行时不做任何兼容**）。
///
/// 只在这里出现旧名——迁移之后库里全部是新名，代码路径只认新名。
const OLD_BACKGROUND_TOOL_NAMES: &[(&str, &str)] = &[
    ("run_background", "background_run"),
    ("wait_task", "background_wait"),
    ("get_task_output", "background_output"),
    ("kill_task", "background_kill"),
];

/// 把旧名（含模型写的分隔符/大小写变体、`_tool` 后缀）映射成新名；不是旧名返回 `None`。
fn map_old_tool_name(name: &str) -> Option<&'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let collapsed: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | '.' | ' '))
        .flat_map(|c| c.to_lowercase())
        .collect();
    let stem = collapsed.strip_suffix("tool").unwrap_or(&collapsed);
    for (old, new) in OLD_BACKGROUND_TOOL_NAMES {
        let old_collapsed: String = old.chars().filter(|c| *c != '_').collect();
        if stem == old_collapsed {
            return Some(new);
        }
    }
    None
}

/// 重写一条 assistant 消息的 `tool_calls` JSON 数组里的 `function.name`。
/// 非法 JSON / 不是数组 → `None`（原样保留，不让一条旧脏行把迁移整步打回滚）。
fn rewrite_tool_calls_json(raw: &str) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let arr = v.as_array_mut()?;
    let mut changed = false;
    for item in arr {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        if let Some(name) = obj
            .get_mut("function")
            .and_then(|f| f.as_object_mut())
            .and_then(|f| f.get_mut("name"))
            .and_then(|n| n.as_str().map(str::to_string))
        {
            if let Some(new) = map_old_tool_name(&name) {
                obj["function"]["name"] = serde_json::Value::String(new.to_string());
                changed = true;
            }
        }
    }
    if changed {
        serde_json::to_string(&v).ok()
    } else {
        None
    }
}

/// 重写一条 `run_events.payload` 里**结构化字段**中的旧工具名（`tool` / `view` / `tool_name`）。
///
/// 只改这些键的字符串值；`result` / `args` / `content` 等自由文本不动（那是历史内容本身）。
/// 非法 JSON → `None`（原样保留）。
fn rewrite_event_payload_json(raw: &str) -> Option<String> {
    fn walk(v: &mut serde_json::Value) -> bool {
        let mut changed = false;
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    match k.as_str() {
                        "tool" | "view" | "tool_name" | "canonical" => {
                            if let serde_json::Value::String(s) = val {
                                if let Some(new) = map_old_tool_name(s) {
                                    *s = new.to_string();
                                    changed = true;
                                }
                            }
                        }
                        "args" | "result" | "content" | "text" | "command" | "output" | "error"
                        | "message" => {}
                        _ => changed |= walk(val),
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    changed |= walk(item);
                }
            }
            _ => {}
        }
        changed
    }
    let mut v: serde_json::Value = serde_json::from_str(raw).ok()?;
    if walk(&mut v) {
        serde_json::to_string(&v).ok()
    } else {
        None
    }
}

/// **v2 → v3**：四个后台工具改名的一次性数据迁移（`run_background` → `background_run` 等）。
///
/// 覆盖四处存储面（单用户一次性迁移，**不做运行时兼容**：新代码只认新名）：
/// - `messages.tool_name`：工具结果行的工具名；
/// - `messages.tool_calls`：assistant 行里 `function.name`（未来发给模型的历史会按新名）；
/// - `run_events.payload`：活跃/保留事件的 `tool` / `view` 结构化字段；
/// - `run_execs.tool`：执行记录的验证证据。
///
/// 只改写能解析、能映射的行；畸形 JSON 原样留下（迁移不因一条旧脏行回滚）。
/// 表不存在时跳过：夹具可能有只有别的表的库（`reclaim_handles_pragma_set_but_never_converted_db`
/// 就造了一个只有 `big` 表、版本标 v2 的库）。
fn step_v2_to_v3(conn: &Connection) -> anyhow::Result<()> {
    // ① messages.tool_name
    if has_table(conn, "messages")? {
        let mut name_updates: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt =
                conn.prepare("SELECT id, tool_name FROM messages WHERE tool_name IS NOT NULL")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, name) = row?;
                if let Some(new) = map_old_tool_name(&name) {
                    name_updates.push((id, new.to_string()));
                }
            }
        }
        for (id, new) in name_updates {
            conn.execute(
                "UPDATE messages SET tool_name = ?1 WHERE id = ?2",
                rusqlite::params![new, id],
            )?;
        }

        // ② messages.tool_calls（assistant 声明）
        let mut call_updates: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt =
                conn.prepare("SELECT id, tool_calls FROM messages WHERE tool_calls IS NOT NULL")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                if let Some(rewritten) = rewrite_tool_calls_json(&raw) {
                    call_updates.push((id, rewritten));
                }
            }
        }
        for (id, new) in call_updates {
            conn.execute(
                "UPDATE messages SET tool_calls = ?1 WHERE id = ?2",
                rusqlite::params![new, id],
            )?;
        }
    }

    // ③ run_events.payload（只改结构化字段，不动自由文本）
    if has_table(conn, "run_events")? {
        let mut event_updates: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT id, payload FROM run_events")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                if let Some(rewritten) = rewrite_event_payload_json(&raw) {
                    event_updates.push((id, rewritten));
                }
            }
        }
        for (id, new) in event_updates {
            conn.execute(
                "UPDATE run_events SET payload = ?1 WHERE id = ?2",
                rusqlite::params![new, id],
            )?;
        }
    }

    // ④ run_execs.tool（执行证据表；主键含 tool，用 OR REPLACE 防冲突）
    if has_table(conn, "run_execs")? {
        let mut tool_updates: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT DISTINCT tool FROM run_execs")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let name = row?;
                if let Some(new) = map_old_tool_name(&name) {
                    tool_updates.push((name, new.to_string()));
                }
            }
        }
        for (old, new) in tool_updates {
            conn.execute(
                "UPDATE OR REPLACE run_execs SET tool = ?1 WHERE tool = ?2",
                rusqlite::params![new, old],
            )?;
        }
    }
    Ok(())
}

/// **v3 → v4**：qwen-code Goal 移植的存储面。
///
/// 四件事（全部可重复执行：任意 v3 形状、或结构已含新列的库上都不报错）：
/// 1. 建 `goal_state_records` 表与索引 `idx_goal_state_records_session`——基线形状只住在
///    `schema.rs`，这里写它的**增量**（与基线逐字一致，`迁移后的结构与全新安装完全一致` 比原文）；
/// 2. `messages` 追加 `goal_id` / `goal_revision` / `goal_turn_id` 三列（必须追加在列尾——
///    列序即 `row_to_message` 的取值下标）；`has_column` 判据让已带这三列的库跳过；
/// 3. `DROP TABLE IF EXISTS session_goals`：旧 Qoder 目标状态不迁移（被替换，不是升级）；
/// 4. 删废弃设置键 `goal_max_token_budget` 的行（qwen 版预算键是 `goal_token_budget`）。
///
/// 表不存在的夹具（只带单张表的库，如 `reclaim_handles_pragma_set_but_never_converted_db`）
/// 按已有约定跳过对应语句。
///
/// 反向对照：删掉任一条 `ALTER`（或建表 / DROP / DELETE）→ `v3升级到v4建目标日志表并加消息目标列`
/// 与 `迁移后的结构与全新安装完全一致` 对应断言红。
fn step_v3_to_v4(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS goal_state_records(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            uuid TEXT NOT NULL UNIQUE,
            session_id TEXT NOT NULL,
            run_id TEXT,
            payload TEXT NOT NULL,
            after_message_id INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_goal_state_records_session
            ON goal_state_records(session_id, seq);",
    )?;
    if has_table(conn, "messages")? {
        for (column, ddl) in [
            ("goal_id", "ALTER TABLE messages ADD COLUMN goal_id TEXT"),
            (
                "goal_revision",
                "ALTER TABLE messages ADD COLUMN goal_revision INTEGER",
            ),
            (
                "goal_turn_id",
                "ALTER TABLE messages ADD COLUMN goal_turn_id TEXT",
            ),
        ] {
            if !has_column(conn, "messages", column)? {
                conn.execute(ddl, [])?;
            }
        }
    }
    // 旧 Qoder 目标表：被 qwen journal 整体替代，状态不迁移（表在索引随之消失）。
    conn.execute_batch("DROP TABLE IF EXISTS session_goals;")?;
    // 旧设置键废弃：qwen 版预算键为 `goal_token_budget`（默认 30_000_000）。
    if has_table(conn, "settings")? {
        conn.execute(
            "DELETE FROM settings WHERE key IN ('goal_max_token_budget')",
            [],
        )?;
    }
    Ok(())
}

/// 执行 `from → to` 之间的每一级迁移（逐级前进、逐步提交）。
fn run_chain(conn: &mut Connection, from: i64, to: i64) -> anyhow::Result<()> {
    let mut cur = from;
    while cur < to {
        let next = cur + 1;
        let Some(step) = MIGRATIONS.iter().find(|m| m.to == next) else {
            anyhow::bail!(
                "迁移链在 v{cur} → v{next} 处断了（MIGRATIONS 里没有 to={next} 的步骤）：\
                 版本链必须连续，否则老库无法升级。"
            );
        };
        // 每一步单独一个事务：失败时 SQLite 整体回滚，库停在**上一步**的版本，
        // 结构与其版本号仍然自洽——下次启动可以重试同一步，而不是面对半成品。
        let tx = conn.transaction()?;
        (step.apply)(&tx).with_context(|| format!("迁移 v{cur} → v{next}（{}）失败", step.name))?;
        // 版本号与结构必须同事务落地：分开写会出现「结构已变、版本没变」，
        // 下次启动会把同一步再跑一遍（重建表则会再搬一次数据，代价是翻倍而非错误）。
        tx.pragma_update(None, "user_version", next)?;
        tx.commit()?;
        tracing::info!(from = cur, to = next, name = step.name, "数据库已迁移一步");
        cur = next;
    }
    Ok(())
}

/// 启动前的**只读预检**：能不能动这个库。必须在任何写操作（含 PRAGMA）之前跑。
///
/// 两条判据，都不改文件：
/// 1. **不是 SQLite** → 拒绝启动。「读不出结构」与「版本号是 0」必须分开：垃圾文件对新库
///    的每个 PRAGMA 都会返回合法值，若先判「版本 0 且空库」，它会走「全新安装」分支被
///    直接覆盖掉——这正是 2026-11-20 数据丢失事故的形态。
/// 2. **版本比程序新** → 拒绝启动。exe 被换回旧版时继续跑会把新结构当旧结构用。
///
/// 为什么单独拆出来：`Db::open` 在预检之后要设 `journal_mode=WAL` 这类**会改文件字节**的
/// PRAGMA。拒绝启动时要求「原文件一个字节都没动」，写操作就必须排在预检之后。
pub(crate) fn preflight(conn: &Connection) -> anyhow::Result<i64> {
    if !is_sqlite_database(conn) {
        anyhow::bail!("不是可用的 SQLite 数据库（读不出 sqlite_master），已保留原文件、拒绝启动");
    }
    let found = read_user_version(conn)?;
    if found > LATEST {
        anyhow::bail!(
            "数据库 schema 版本 v{found} 比程序新（程序期望 v{LATEST}）：\
             可能是可执行文件被换回了旧版，或这是版本计数重设之前的旧编号库\
             （旧世代只允许一次性人工归档重置）。已保留原文件、拒绝启动。"
        );
    }
    Ok(found)
}

/// 启动前的版本闸门：全新建表 / 直接使用 / 逐级迁移。
///
/// 调用点在 [`Db::open`](super::sessions::Db::open) 里、**任何业务代码之前**，且必须在
/// [`preflight`] 之后（那一支负责「这个文件能不能动」）。
/// 返回 [`VersionReport`] 供日志与用例读取；失败一律上抛（并保证原库未被改动）。
pub(crate) fn prepare(conn: &mut Connection, db_path: &Path) -> anyhow::Result<VersionReport> {
    let found = read_user_version(conn)?;

    // ① 全新安装：版本 0 且一张用户表都没有 → 直接建表，不落快照（否则每次首启一份垃圾）。
    //
    //    「一张表都没有」这一半不能省：已打过 DDL 但版本号仍是 0 的库（v1 就是这种形态，
    //    因为它之前没有更早的版本可记）必须走迁移，而不是被当成空库重建。
    if found == 0 && is_empty_database(conn)? {
        create_schema(conn)?;
        create_indexes(conn)?;
        conn.pragma_update(None, "user_version", LATEST)?;
        return Ok(VersionReport {
            from: 0,
            to: LATEST,
            migrated: false,
            snapshot: None,
        });
    }

    // ② 版本 0 但**已有表**：归一为 v1 走迁移链。这不是旧世代兼容——v1 就是本仓的
    //    第一版结构，它进链才有下一步可走。
    let from = found.max(1);

    // ③ 已经是最新：直接用（DDL 仍跑一遍兜住「结构已按当前代码补齐」这件事；
    //    `IF NOT EXISTS` 保证它是空操作）。
    if from == LATEST {
        create_schema(conn)?;
        create_indexes(conn)?;
        return Ok(VersionReport {
            from: found,
            to: LATEST,
            migrated: false,
            snapshot: None,
        });
    }

    // ④ 迁移：**先落快照再动库**。没有副本就动原库，等于把「可能失败」变成「不可回滚」。
    let stamp = snapshot_database(conn, db_path, "premigrate")?;
    tracing::warn!(
        found,
        from,
        want = LATEST,
        snapshot = %stamp,
        "数据库 schema 版本较低（v{from} → v{LATEST}）：已落快照 data.db.premigrate-{stamp}，开始逐级迁移"
    );
    if from != found {
        // 归一版本号后再推进：每步迁移都以 `user_version` 为「从哪一步开始」的判据。
        conn.pragma_update(None, "user_version", from)?;
    }
    run_chain(conn, from, LATEST)?;
    // 迁移只补增量，基线 DDL 仍要兜一遍（新增的表/索引不会写在每一步里）。
    create_schema(conn)?;
    create_indexes(conn)?;
    conn.pragma_update(None, "user_version", LATEST)?;
    Ok(VersionReport {
        from: found,
        to: LATEST,
        migrated: true,
        snapshot: Some(stamp),
    })
}

/// 删除库的三个文件（主库 + `-wal` + `-shm`）。**当前没有调用点**，保留的理由见下：
///
/// 迁移链把「换一个空库」这条路径整体删掉了；真要做一次人工重置时，
/// 「先落快照（`snapshot_database`）、再删三件套、再重开连接」是唯一允许的次序，
/// 缺任何一步都是静默丢数据。把它留在这里比让下一个人临场手写 `std::fs::remove_file`
/// 要安全得多（后者几乎总是漏掉 `-wal`）。
#[allow(dead_code)]
fn remove_db_files(db_path: &Path) -> anyhow::Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_owned();
        p.push(suffix);
        let p = std::path::PathBuf::from(p);
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("删除旧库文件失败: {}", p.display())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
