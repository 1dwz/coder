//! 迁移链的机械判据：链完整性、迁移不丢数据、迁移后结构收敛、失败停在上一版且数据完好。
//!
//! 这些用例都直接在临时目录里造库再 `Db::open`，因此走的是**生产路径**
//! （`migrations::prepare`），没有测试专用后门。

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;

/// v2 → v3：后台工具改名的一次性数据迁移（旧名从历史库抹平；畸形行原样保留不阻断）。
///
/// 守的失败模式：新代码只认新名，而历史 `messages.tool_name` / `tool_calls`、
/// `run_events.payload`、`run_execs.tool` 里仍是旧名 → 旧工具卡渲染成通用卡、历史工具调用
/// 与结果名不一致。反向对照：删掉 `step_v2_to_v3` 里任一处 UPDATE → 对应断言红。
#[test]
fn v3迁移重写旧后台工具名且不碰自由文本与畸形行() {
    let dir = std::env::temp_dir().join(format!(
        "coder-test-migrate-v3-tool-names-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    drop(Db::open(&dir).unwrap());
    let p = dir.join("data.db");
    {
        let c = Connection::open(&p).unwrap();
        c.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_name, created_at) \
             VALUES('s1','assistant',NULL,?1,NULL,'2026-01-01T00:00:00Z')",
            rusqlite::params![
                r#"[{"id":"c1","type":"function","function":{"name":"wait_task","arguments":"{}"}},{"id":"c2","type":"function","function":{"name":"Kill-Task","arguments":"{}"}}]"#
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_name, created_at) \
             VALUES('s1','assistant',NULL,'not-json',NULL,'2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        for (tool, call) in [
            ("run_background", "c1"),
            ("get_task_output", "c2"),
            ("kill_task", "c3"),
        ] {
            c.execute(
                "INSERT INTO messages(session_id, role, tool_call_id, tool_name, created_at) \
                 VALUES('s1','tool',?1,?2,'2026-01-01T00:00:00Z')",
                rusqlite::params![call, tool],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES('r1',?1,'2026-01-01T00:00:00Z')",
            rusqlite::params![
                r#"{"type":"block_start","block_type":"tool","data":{"tool":"wait_task","view":"wait_task","result":"自由文本里的 wait_task 不改"}}"#
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES('r1','{broken json','2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO run_execs(run_id, session_id, tool, detail, created_at, ok) \
             VALUES('r1','s1','run_background','cargo build','2026-01-01T00:00:00Z',1)",
            [],
        )
        .unwrap();
        c.pragma_update(None, "user_version", 2).unwrap();
    }
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        db.file_stats().schema_version,
        Some(LATEST),
        "v2 库应升到 LATEST（v3）"
    );
    drop(db);
    let c = Connection::open(&p).unwrap();
    // ① tool_name
    let names: Vec<String> = {
        let mut stmt = c
            .prepare("SELECT tool_name FROM messages WHERE role='tool' ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    assert_eq!(
        names,
        vec!["background_run", "background_output", "background_kill"],
        "tool_name 必须全部换成新名"
    );
    // ② tool_calls（含分隔符/大小写变体；畸形 JSON 原样保留）
    let calls: Vec<Option<String>> = {
        let mut stmt = c
            .prepare("SELECT tool_calls FROM messages WHERE role='assistant' ORDER BY id")
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, Option<String>>(0))
            .unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    let rewriten: serde_json::Value = serde_json::from_str(calls[0].as_deref().unwrap()).unwrap();
    assert_eq!(rewriten[0]["function"]["name"], "background_wait");
    assert_eq!(rewriten[1]["function"]["name"], "background_kill");
    assert_eq!(
        calls[1].as_deref(),
        Some("not-json"),
        "畸形 tool_calls 不得让迁移失败、也不得被改写"
    );
    // ③ run_events：结构化字段换名，自由文本、畸形行不动
    let payloads: Vec<String> = {
        let mut stmt = c
            .prepare("SELECT payload FROM run_events ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    let ev: serde_json::Value = serde_json::from_str(&payloads[0]).unwrap();
    assert_eq!(ev["data"]["tool"], "background_wait");
    assert_eq!(ev["data"]["view"], "background_wait");
    assert_eq!(
        ev["data"]["result"], "自由文本里的 wait_task 不改",
        "结果自由文本不改写（那是历史内容本身）"
    );
    assert_eq!(payloads[1], "{broken json", "畸形 payload 不得让迁移失败");
    // ④ run_execs.tool
    let exec_tool: String = c
        .query_row("SELECT tool FROM run_execs WHERE run_id='r1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(exec_tool, "background_run");
    // 迁移前快照存在（回滚点）
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .count();
    assert_eq!(snapshots, 1, "v2→v3 迁移前必须落一份 premigrate 快照");
    drop(c);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 迁移链必须从 v2 起连续、无空洞、无重复，且终点等于 `SCHEMA_VERSION`。
///
/// 守的失败模式：加了 `SCHEMA_VERSION = 5` 却忘了往 `MIGRATIONS` 里补 2/3/4 的步骤，
/// 于是老库升到一半报「链断了」——而全新安装的库一切正常，只有老用户升级时炸。
/// 这条判据让「忘了补步骤」在 CI 就红，而不是等到升级那一刻。
///
/// 反向对照：把某一步的 `to` 从 2 改成 3 → 本用例点名 v2 缺失。
#[test]
fn 迁移链必须连续且终点等于当前版本() {
    let mut expect = 2;
    for m in MIGRATIONS {
        assert_eq!(
            m.to, expect,
            "迁移链在 v{expect} 处断裂或重复（实际有 to={}）；链必须从 v2 起逐级连续",
            m.to
        );
        assert!(!m.name.trim().is_empty(), "迁移步骤 v{} 缺 name", m.to);
        expect += 1;
    }
    let chain_end = expect - 1;
    assert_eq!(
        chain_end.max(1),
        LATEST,
        "迁移链终点 v{chain_end} 与 SCHEMA_VERSION v{LATEST} 不一致：\
         两者漂移会让「新库打到几版」与「老库升到几版」分叉"
    );
}

/// 全新安装：建表并把版本打到 `LATEST`，不落任何快照。
///
/// 反向对照：把 `prepare` 的「全新安装」分支删掉（让它落到迁移分支）→
/// 本用例红（首启就多一份 `premigrate` 快照）。
#[test]
fn 全新安装不落快照() {
    let (db, dir) = crate::test_support::db("migrate-fresh");
    let stamp = db.file_stats().schema_version;
    assert_eq!(stamp, Some(LATEST), "全新库的 user_version 必须是 LATEST");
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .count();
    assert_eq!(snapshots, 0, "全新安装不该产生迁移快照（每次首启一份垃圾）");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **迁移必须保数据**：这是本模块存在的全部理由。
///
/// 造一个「版本较低但结构是当前形状」的库（把 `user_version` 改成 1），写入真数据，
/// 再 `Db::open`：会话与消息必须**一行不少**，版本打到 `LATEST`，且有一份 `premigrate` 快照。
///
/// 反向对照：把 `prepare` 的迁移分支改回「归档 + 重建空库」→ 本用例第一条断言立刻红
/// （数据没了）。这正是 2026-12-09 那次事故的形态。
#[test]
fn 旧版本迁移后数据一行不少() {
    let dir = std::env::temp_dir().join("coder-test-migrate-keeps-data");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 先用生产路径建出一个当前结构的库，写数据，再把版本压到 1。
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session("D:/migrate").unwrap();
        db.insert_message(
            &s.id,
            crate::platform::db::NewMessage::user("迁移前的用户消息"),
        )
        .unwrap();
        db.insert_message(
            &s.id,
            crate::platform::db::NewMessage::assistant("迁移前的模型回复"),
        )
        .unwrap();
    }
    {
        let c = Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
    }
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        db.file_stats().schema_version,
        Some(LATEST),
        "迁移后版本必须是 LATEST"
    );
    let sessions = db.list_sessions_with_runs(50).unwrap();
    assert_eq!(sessions.len(), 1, "会话必须还在（迁移不丢数据）");
    let hist = db.load_history(&sessions[0].0.id).unwrap();
    assert_eq!(hist.len(), 2, "消息必须一条不少，实际 {} 条", hist.len());
    assert!(
        hist.iter()
            .any(|m| m.content.as_deref() == Some("迁移前的用户消息")),
        "原消息正文必须原样保留"
    );
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .count();
    assert_eq!(snapshots, 1, "迁移前必须恰好落一份快照（回滚点）");
    // 快照里必须真有数据，不是空壳。
    let snap = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .unwrap();
    let archived = Connection::open(snap.path()).unwrap();
    let n: i64 = archived
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2, "快照里必须是迁移前的真实数据");
    drop(archived);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 库比程序新（新世代、版本号高于 LATEST）必须**拒绝启动**且不动原文件。
///
/// 反向对照：把那个分支删掉（让它进迁移链）→ 本用例红（`Db::open` 返回 Ok 并改了文件）。
#[test]
fn 比程序新的库拒绝启动且文件不动() {
    let (db, dir) = crate::test_support::db("migrate-future-version");
    drop(db);
    let p = dir.join("data.db");
    {
        let c = Connection::open(&p).unwrap();
        c.pragma_update(None, "user_version", LATEST + 1).unwrap();
    }
    let before = std::fs::read(&p).unwrap();
    let err = match Db::open(&dir) {
        Ok(_) => panic!("版本比程序新时必须拒绝启动"),
        Err(e) => e,
    };
    assert!(
        format!("{err:#}").contains("比程序新"),
        "错误文案必须说清原因，实际: {err:#}"
    );
    assert_eq!(
        std::fs::read(&p).unwrap(),
        before,
        "拒绝启动时原库必须一个字节都没变"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非 SQLite 文件不得被删除、不得被当成旧库迁移。
#[test]
fn 非SQLite文件不得被迁移或删除() {
    let dir = std::env::temp_dir().join("coder-test-migrate-garbage");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.db");
    let garbage = b"not a sqlite database at all";
    std::fs::write(&p, garbage).unwrap();
    let err = match Db::open(&dir) {
        Ok(_) => panic!("文件不是库时必须报错"),
        Err(e) => e,
    };
    assert!(
        format!("{err:#}").contains("拒绝启动") || format!("{err:#}").contains("user_version"),
        "错误文案必须说清「保留原文件、拒绝启动」"
    );
    assert_eq!(
        std::fs::read(&p).unwrap(),
        garbage,
        "原文件必须一个字节都没动"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 快照不按数量回收：它可能是唯一一份含用户数据的副本。
///
/// 反向对照：在 `snapshot_database` 之后加「只保留最近 3 份」的清理 →
/// 连做 5 轮迁移后本用例红。
#[test]
fn 迁移快照不因反复迁移被回收() {
    let (db, dir) = crate::test_support::db("migrate-snapshot-keep");
    drop(db);
    let p = dir.join("data.db");
    for _ in 0..5 {
        {
            let c = Connection::open(&p).unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
        }
        let _ = Db::open(&dir).unwrap();
    }
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .count();
    assert!(
        snapshots >= 5,
        "迁移快照必须逐轮保留（实际 {snapshots} 份）；删掉它们等于删掉唯一的回滚点"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 把一张表降回 v1 形状：去掉 v2 才补的 CHECK，v1 已有的列与列序保持不变。
///
/// 这是**历史夹具**，不是生产路径。搬数据只搬「两边都存在的列」——与生产
/// `rebuild_table` 同一口径。这样未来版本给这些表加列时，v1 夹具仍保持历史形状，
/// 新增列由迁移步骤补上，收敛用例继续有效，而不是先炸在夹具构造上。
fn downgrade_table(conn: &Connection, target: &str, temp: &str, ddl: &str) {
    conn.execute_batch(&format!("DROP TABLE IF EXISTS {temp}; {ddl};"))
        .unwrap_or_else(|e| panic!("建 {target} 的 v1 形状表失败: {e}"));
    let target_cols = columns_of(conn, target);
    let temp_cols = columns_of(conn, temp);
    let shared: Vec<&str> = temp_cols
        .iter()
        .map(String::as_str)
        .filter(|c| target_cols.iter().any(|t| t == c))
        .collect();
    let list = shared.join(", ");
    conn.execute_batch(&format!(
        "INSERT INTO {temp}({list}) SELECT {list} FROM {target};
         DROP TABLE {target};
         ALTER TABLE {temp} RENAME TO {target};"
    ))
    .unwrap_or_else(|e| panic!("把 {target} 降回 v1 形状失败: {e}"));
}

fn columns_of(conn: &Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

/// 把一个当前形状的库整体降成 v1（只差 v2 补的五处 CHECK）。
fn downgrade_to_v1(conn: &Connection) {
    downgrade_table(
        conn,
        "messages",
        "messages_v1",
        "CREATE TABLE messages_v1(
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
        )",
    );
    downgrade_table(
        conn,
        "run_inputs",
        "run_inputs_v1",
        "CREATE TABLE run_inputs_v1(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            kind TEXT,
            consumed INTEGER NOT NULL DEFAULT 0,
            message_id INTEGER,
            created_at TEXT NOT NULL
        )",
    );
    downgrade_table(
        conn,
        "run_execs",
        "run_execs_v1",
        "CREATE TABLE run_execs_v1(
            run_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            tool TEXT NOT NULL,
            detail TEXT NOT NULL,
            created_at TEXT NOT NULL,
            ok INTEGER NOT NULL DEFAULT 1,
            PRIMARY KEY(run_id, tool, detail)
        )",
    );
    downgrade_table(
        conn,
        "scheduled_tasks",
        "scheduled_tasks_v1",
        "CREATE TABLE scheduled_tasks_v1(
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            cwd TEXT NOT NULL,
            prompt TEXT NOT NULL,
            kind TEXT NOT NULL,
            spec TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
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
    );
}

/// 造一个 v1 形状、带真实数据的库，返回临时目录。
fn v1_database_with_data(tag: &str) -> PathBuf {
    let (db, dir) = crate::test_support::db(tag);
    let s = db.create_session("D:/migrate-v1-fixture").unwrap();
    db.insert_message(
        &s.id,
        crate::platform::db::NewMessage::user("v1 形状里的用户消息"),
    )
    .unwrap();
    db.insert_message(
        &s.id,
        crate::platform::db::NewMessage::assistant("v1 形状里的模型回复"),
    )
    .unwrap();
    drop(db);
    {
        let conn = Connection::open(dir.join("data.db")).unwrap();
        downgrade_to_v1(&conn);
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    dir
}

/// 结构签名：`type:name → 归一化 SQL`。
///
/// 归一化只抹掉**不构成形状差异**的东西：注释、空白、`ALTER TABLE RENAME` 给表名
/// 加的双引号、`IF NOT EXISTS`（SQLite 落 `sqlite_master` 时已剥掉）。列定义、约束、
/// 索引列与顺序必须逐字相等——那才是「结构一致」的定义。
fn schema_signature(conn: &Connection) -> BTreeMap<String, String> {
    let mut stmt = conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
              WHERE type IN ('table','index') AND sql IS NOT NULL
                AND name NOT LIKE 'sqlite_%'",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    rows.into_iter()
        .map(|(ty, name, sql)| (format!("{ty}:{name}"), normalize_sql(&sql)))
        .collect()
}

fn normalize_sql(sql: &str) -> String {
    let without_comments = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ");
    without_comments
        .replace(['"', '`', '[', ']'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// **迁移后的结构必须与全新安装逐字一致**（归一化注释/空白/引号后）。
///
/// 守的失败模式：某一步迁移漏了 DDL（例如只改了 `create_schema`，老库却没人补），
/// 老库升上来缺列 / 缺索引 / 缺 CHECK，而版本号已经推到最新——此后新老用户的库
/// 永久分叉，症状只在运行时以 `no such column` 或「约束没生效」暴露。
///
/// 反向对照：删掉 `step_v1_to_v2` 里 `messages` 的 CHECK → 本用例点名 `table:messages` 不一致。
#[test]
fn 迁移后的结构与全新安装完全一致() {
    let (fresh, fresh_dir) = crate::test_support::db("migrate-schema-fresh");
    drop(fresh);
    let migrated_dir = v1_database_with_data("migrate-schema-v1");
    {
        let db = Db::open(&migrated_dir).unwrap();
        assert_eq!(db.file_stats().schema_version, Some(LATEST));
        let sessions = db.list_sessions_with_runs(10).unwrap();
        assert_eq!(sessions.len(), 1, "迁移不丢会话");
        assert_eq!(
            db.load_history(&sessions[0].0.id).unwrap().len(),
            2,
            "迁移不丢消息"
        );
    }

    let fresh_conn = Connection::open(fresh_dir.join("data.db")).unwrap();
    let migrated_conn = Connection::open(migrated_dir.join("data.db")).unwrap();
    let fresh_sig = schema_signature(&fresh_conn);
    let migrated_sig = schema_signature(&migrated_conn);
    for (key, fresh_sql) in &fresh_sig {
        match migrated_sig.get(key) {
            Some(migrated_sql) if migrated_sql == fresh_sql => {}
            Some(migrated_sql) => panic!(
                "{key} 迁移后的结构 ≠ 全新安装：\n  全新: {fresh_sql}\n  迁移: {migrated_sql}"
            ),
            None => panic!("迁移后的库缺少 {key}（全新安装有）"),
        }
    }
    for key in migrated_sig.keys() {
        assert!(
            fresh_sig.contains_key(key),
            "迁移后的库多出 {key}（全新安装没有）"
        );
    }
    let _ = std::fs::remove_dir_all(&migrated_dir);
}

/// **迁移失败必须停在上一版且数据一行不动**：失败可回滚是「不丢数据」的另一半。
///
/// 造一个 v1 库并写入一条 v2 的 CHECK 不认的 role（`human`）。迁移重建 `messages`
/// 时 SQLite 拒写 → 事务回滚。判据：`Db::open` 返回 Err、`user_version` 仍是 1、
/// 三条消息（含坏行）逐字还在、迁移前快照存在且同样含这三条。
///
/// 反向对照：让 `run_chain` 在失败时也提交（或先写版本号）→ `user_version` 变 2，
/// 本用例红。
#[test]
fn 迁移失败停在上一步且数据一行不动() {
    let dir = v1_database_with_data("migrate-failure-rollback");
    {
        let conn = Connection::open(dir.join("data.db")).unwrap();
        conn.execute(
            "INSERT INTO messages(session_id, role, content, created_at)
             VALUES((SELECT id FROM sessions LIMIT 1), 'human', 'CHECK 不认的脏行', 't')",
            [],
        )
        .unwrap();
    }
    let err = match Db::open(&dir) {
        Ok(_) => panic!("脏数据让迁移步骤失败时，Db::open 必须返回 Err 而不是带着半成品启动"),
        Err(e) => e,
    };
    assert!(
        format!("{err:#}").contains("迁移"),
        "错误必须是「迁移失败」，实际: {err:#}"
    );

    let after = Connection::open(dir.join("data.db")).unwrap();
    let ver: i64 = after
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 1, "失败后必须停在上一版 v1，而不是把版本推到 v2");
    let n: i64 = after
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 3, "迁移失败不得丢任何一行（含触发失败的脏行）");
    let bad: String = after
        .query_row("SELECT content FROM messages WHERE role='human'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(bad, "CHECK 不认的脏行", "原行必须原样保留，供人工处置");

    let snapshots: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .collect();
    assert_eq!(snapshots.len(), 1, "迁移失败也必须留有迁移前快照");
    let snap = Connection::open(snapshots[0].path()).unwrap();
    let sn: i64 = snap
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sn, 3, "快照里必须是迁移前的三条消息");

    let _ = std::fs::remove_dir_all(&dir);
}
