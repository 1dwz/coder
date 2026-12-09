//! db 测试分片：版本闸门：归档重建、非 SQLite 拒删、归档副本保留。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
/// **版本不符：旧库先归档成 `data.db.rebuild-*`，再重建空库**。
///
/// 这是「删除旧库之前副本必须已落盘」的核心用例。造一个版本号不对、带数据的库，
/// 再 `Db::open`：新库必须是空的、版本号打到当前，而旧内容必须原样躺在归档副本里
/// ——副本是唯一的回滚点，`/api/health` 的 `db.last_rebuild_stamp` 指向它。
///
/// 反向对照：把 `archive_for_rebuild` 改成直接 `remove_db_files`（不先归档）→
/// 本用例第一条「归档副本存在且含旧会话」立刻红。
#[test]
fn 版本不符时先归档旧库再重建空库() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-archives-first");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE sessions(
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
        c.execute(
            "INSERT INTO sessions(id,cwd,title,created_at,updated_at)
             VALUES('s-old','D:/old','旧会话','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    // ① 归档副本已落盘，且旧数据在副本里可读（不是空壳）
    let archives: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".rebuild-"))
        .collect();
    assert_eq!(archives.len(), 1, "必须恰好留一份归档副本");
    let archived = rusqlite::Connection::open(archives[0].path()).unwrap();
    let title: String = archived
        .query_row("SELECT title FROM sessions WHERE id='s-old'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(title, "旧会话", "归档副本里必须是真数据，不是空壳");
    drop(archived);
    // ② 新库是空的、版本号已打到当前
    assert!(
        db.get_session("s-old").unwrap().is_none(),
        "重建后的空库不得含旧会话"
    );
    assert_eq!(
        db.list_sessions_with_runs(crate::db::DEFAULT_SESSION_LIST_ROWS)
            .unwrap()
            .len(),
        0
    );
    // ③ 健康读数指向那份归档（取证入口）
    let stamp = db
        .file_stats()
        .last_rebuild_stamp
        .expect("重建后必须报出归档时间戳");
    assert!(archives[0].file_name().to_string_lossy().contains(&stamp));
    let _ = std::fs::remove_dir_all(&dir);
}

/// **文件不是 SQLite 时，绝不删除、拒绝启动**——2026-11-20 数据丢失事故的根因用例。
///
/// 事故形态：`pragma_i64` 把 PRAGMA 失败压成 0，`found != SCHEMA_VERSION` 成立，
/// 于是 `Db::open` 对一段非数据库字节**返回 Ok**，原文件被删、换成一个空库，
/// 启动日志只有一行「整库重建（历史会话将丢失）」。
///
/// 反向对照（已实测）：把 `read_user_version` 的 `?` 换回 `pragma_i64`（失败返回 0），
/// 本用例立即红——`Db::open` 返回 Ok 且原文件字节变了。
#[test]
fn 非SQLite文件不得被删除也不得静默重建() {
    let dir = std::env::temp_dir().join("coder-test-refuse-garbage-db");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.db");
    let garbage = b"not a sqlite database at all";
    std::fs::write(&p, garbage).unwrap();

    let err = match Db::open(&dir) {
        Ok(_) => panic!("文件不是库时必须报错，不得返回 Ok（那等于静默清库）"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("拒绝启动") || msg.contains("user_version"),
        "错误文案必须说清「保留原文件、拒绝启动」，实际: {msg}"
    );
    assert_eq!(
        std::fs::read(&p).unwrap(),
        garbage,
        "原文件必须一个字节都没动"
    );
    assert!(
        !std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".rebuild-")),
        "不是库的文件不该走「归档后重建」分支"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 健康读数必须能回答「库是不是刚被重建过」，且指向的副本真实存在。
///
/// 为什么必须有：重建是**成功路径**（`Db::open` 返回 Ok），日志只有一行 warn，
/// 而用户看到的是「我的会话全没了」。这条读数让人不必翻日志就能定位归档副本。
#[test]
fn 取证读数_重建后能说出归档时间戳() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-stamp-readout");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 全新库：从未重建过，必须报 null 而不是空串/伪造值。
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        db.file_stats().last_rebuild_stamp,
        None,
        "全新库不该报「重建过」"
    );
    drop(db);
    // 把已建好的库标成旧版本 → 再次 open 会走归档 + 重建。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
    }
    let db = Db::open(&dir).unwrap();
    let stamp = db
        .file_stats()
        .last_rebuild_stamp
        .expect("重建后必须报出归档时间戳");
    // `%Y%m%d` + `-` + `%H%M%S%3f` = 8 + 1 + 9 = 18 位。
    assert_eq!(
        stamp.len(),
        18,
        "时间戳应为 YYYYMMDD-HHMMSSmmm，实际: {stamp}"
    );
    assert!(
        stamp.as_bytes()[8] == b'-',
        "时间戳第 9 位必须是日期与时间的分隔符，实际: {stamp}"
    );
    assert!(
        dir.join(format!("data.db.rebuild-{stamp}")).is_file(),
        "读数指向的归档文件必须真实存在（否则读数会把人引到空处）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **归档副本永不按数量回收**：那是这台机器上可能唯一一份含用户数据的副本。
///
/// 为什么必须钉住（2026-11-21 实测事故）：旧实现把「空壳归档保留 3 份」的上限套在
/// 真数据副本上，实测那一轮里 7.8 MB 的真实会话数据差点被后续升级挤掉。
///
/// 反向对照：在 `archive_for_rebuild` 之后加回「只保留最近 3 份」的清理 →
/// 连做 5 轮重建后本用例红（只剩 3 份）。
#[test]
fn 归档副本不因反复重建被回收() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-snap-keep");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.db");
    // 5 轮足够证明「不回收」：旧实现（上限 3）在此会红。
    let rounds = 5;
    // 每轮造一个「合法 SQLite 但版本号不对、且有数据」的库 → open 走归档 + 重建。
    for i in 0..rounds {
        let _ = std::fs::remove_file(&p);
        {
            let c = rusqlite::Connection::open(&p).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
            )
            .unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute(
                "INSERT INTO sessions(id,cwd,created_at,updated_at) VALUES(?1,'D:/x','t','t')",
                [format!("s-{i}")],
            )
            .unwrap();
        }
        let _ = Db::open(&dir).unwrap();
    }
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".rebuild-"))
        .count();
    assert!(
        snapshots >= rounds,
        "归档副本必须逐轮保留（实际 {snapshots} 份，期望 ≥ {rounds}）；删掉它们等于删掉唯一的回滚点"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- v17 结构升级

fn plan_text(conn: &rusqlite::Connection, sql: &str) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    // `EXPLAIN` 不执行查询，但 rusqlite 仍会校验参数个数；绑一组 NULL 让带 `?1` 的
    // 生产 SQL 能原样拿来做计划断言（计划在 prepare 时就定了，绑定值不影响它）。
    let nulls: Vec<Option<i64>> = vec![None; stmt.parameter_count()];
    let params: Vec<&dyn rusqlite::ToSql> =
        nulls.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let rows: Vec<String> = stmt
        .query_map(params.as_slice(), |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.join(" | ")
}

/// **v17 补的索引必须真的建出来**（而不是写了一条没人执行的 DDL）。
///
/// 守的失败模式：`create_indexes` 里一条 `CREATE INDEX IF NOT EXISTS` 被写错表名/列名、
/// 或名字与已有索引撞车时，SQLite 对 `IF NOT EXISTS` 是**静默跳过**；于是
/// 「以为加了索引」与「实际全表扫」在库里不可区分——而性能退化永不报错。
///
/// 反向对照：删掉 `idx_messages_tool_image` 那一行 → 本用例红并点名它。
#[test]
fn v17新增索引必须真的建出来() {
    let (db, dir) = crate::test_support::db("schema-v17-indexes");
    let conn = db.lock().unwrap();
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='index' AND sql IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for want in [
        "idx_sessions_updated",
        "idx_sessions_cwd",
        "idx_messages_kind",
        "idx_messages_session_id",
        "idx_messages_tool_image",
        "idx_runs_status",
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "缺索引 {want}：索引清单 {names:?}"
        );
    }
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 索引不仅要建出来，还要**被规划器选中**。
///
/// 这条专治一种看起来「已经修好了」的失败：索引建了但规划器不用它（条件不匹配、或被
/// 另一条更便宜的索引抢走），于是查询仍是全表扫，而库里一切正常、不报错。实测取证
/// （2026-12，`node:sqlite` 上对同一批 DDL 跑 `EXPLAIN QUERY PLAN`）：
///
/// - `tool_touched_paths`（每次 system 装配）→ `idx_messages_session_id`；
/// - 会话内图片回收 → `idx_messages_kind`（等值列全覆盖，比部分索引更优）；
/// - **全局**图片回收（`prune_tool_images_on`）→ `idx_messages_tool_image`；
///   去掉这个部分索引就变成 `SCAN messages`（全表）。
///
/// 三条查询恰好覆盖三个不同的索引，因此每条断言都有独立的反向对象。
/// 反向对照：删 `idx_messages_session_id` → 第一条红；删 `idx_messages_tool_image` →
/// 第三条红（计划变 `SCAN messages`）。
#[test]
fn v17关键查询必须走索引而不是全表扫() {
    let (db, dir) = crate::test_support::db("schema-v17-plans");
    let conn = db.lock().unwrap();
    let plan = plan_text(
        &conn,
        "SELECT tool_args FROM messages\n             WHERE session_id=?1 AND role='tool' AND tool_args IS NOT NULL\n               AND tool_name IN ('read_file','write_file','edit_file')\n             ORDER BY id DESC LIMIT 50",
    );
    assert!(
        plan.contains("idx_messages_session_id"),
        "取最近 N 条工具消息必须走 (session_id,id) 索引，实际计划：{plan}"
    );
    let plan = plan_text(
        &conn,
        "UPDATE messages SET images=NULL\n              WHERE session_id=?1 AND kind='tool_image'\n                AND images IS NOT NULL AND images <> ''",
    );
    assert!(
        plan.contains("idx_messages_kind"),
        "会话内图片回收必须走 (session_id,kind) 索引，实际计划：{plan}"
    );
    // 全局回收：没有 session_id 条件，而 `idx_messages_kind` 的前缀是 session_id，
    // 服务不了它——这条只有部分索引能救，否则就是 `SCAN messages`。
    let plan = plan_text(
        &conn,
        "UPDATE messages SET images=NULL, content='x'\n              WHERE kind='tool_image' AND images IS NOT NULL AND images <> ''\n                AND id NOT IN (SELECT id FROM (\n                        SELECT id, row_number() OVER (PARTITION BY session_id ORDER BY id DESC) AS rn\n                          FROM messages\n                         WHERE kind = 'tool_image' AND images IS NOT NULL AND images <> ''\n                    ) WHERE rn <= 3)",
    );
    assert!(
        plan.contains("idx_messages_tool_image"),
        "全局图片回收必须走部分索引（否则每次扫整张 messages，而图片是最大的行），实际计划：{plan}"
    );
    let plan = plan_text(
        &conn,
        "SELECT id, cwd, title FROM sessions ORDER BY updated_at DESC LIMIT 50",
    );
    assert!(
        plan.contains("idx_sessions_updated"),
        "侧栏列表必须走 updated_at 索引而不是全表排序，实际计划：{plan}"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `runs.status` 只认六个值：写错一个必须被 SQLite 拒写。
///
/// 守的失败模式：这些字面量同时被 `idx_runs_one_active` 的部分索引与十余条 SQL 引用。
/// 拼错一个值（例如把终态写成 `blocked`）时，旧 schema 会**静默接受**：该 run 既不进活跃集
/// （不阻提交）也不是任何终态（不会被回收 / 重试），而 `session_has_active_run` 永远报 false——
/// 症状是「一个会话可以同时跑两个任务」，无从排查。
///
/// 反向对照：把 `status` 的 CHECK 去掉（只留 `TEXT NOT NULL`）→ 本用例红（插入成功）。
#[test]
fn 非法任务状态必须被拒写() {
    let (db, dir) = crate::test_support::db("schema-v17-run-status-check");
    let s = db.create_session(r"D:\tmp\status-check").unwrap();
    let err = db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO runs(id, session_id, user_content, status, created_at, updated_at)
             VALUES('r-bad', ?1, 't', 'blocked', 't', 't')",
            [&s.id],
        )
        .expect_err("非法状态必须被 CHECK 拒写（否则它既不活跃也非终态，会话可同时跑两个任务）");
    let msg = format!("{err}");
    assert!(
        msg.contains("CHECK") || msg.to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK 约束，而不是别的错误: {msg}"
    );
    // 合法的活跃状态仍必须能写（否则本用例只证明了「什么都写不进去」）。
    db.create_run(&s.id, "正常任务", None)
        .expect("pending 是合法状态，必须能写入");
    let _ = std::fs::remove_dir_all(&dir);
}
