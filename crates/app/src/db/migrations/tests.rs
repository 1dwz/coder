//! 迁移链的判定口径（`docs/DESIGN-db-upgrade.md` §10 的用例清单）。
//!
//! 每条都写明「把哪行改回什么 → 哪条红」。造旧库的办法只有一个：用**当前** `Db::open`
//! 建出一个新库，再把 `user_version` 手改回 `8`、并删掉 v9 加的列/表/索引——这样
//! 「v8 形状」永远等于「今天的 schema 减去 v9 的改动」，不会随版本漂移成另一份陈旧的 DDL。

use super::*;
use crate::db::sessions::SCHEMA_VERSION;
use crate::db::{Db, NewMessage};

/// 造一个 v8 形状、带数据的库（1 会话 / 3 消息 / 1 run / 2 事件），返回其目录。
///
/// 做法是「建新库 → 倒回 v8」而不是手写 v8 DDL：手写的 DDL 会随版本漂移，
/// 而倒回只会用到 `migrations.rs` 里那一步的逆操作，与真实 v8 库逐列一致。
fn make_v8_db(tag: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("coder-test-migrate-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let session_id = {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\migrate").unwrap();
        db.insert_message(&s.id, NewMessage::user("你好")).unwrap();
        db.insert_message(&s.id, NewMessage::assistant("你好，有什么可以帮你"))
            .unwrap();
        db.insert_message(&s.id, NewMessage::user("再见")).unwrap();
        let run = db.create_run_if_idle(&s.id, "你好", None).unwrap();
        db.finish_run_or_log(&run.id, "done", None);
        s.id
    };
    // 倒回 v8：先 checkpoint 让 WAL 落盘，再删 v9 的列/表/索引，最后打回版本号。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             DROP INDEX IF EXISTS idx_sessions_parent;
             DROP INDEX IF EXISTS idx_team_tasks_team;
             DROP TABLE IF EXISTS team_tasks;
             ALTER TABLE sessions DROP COLUMN parent_session_id;
             ALTER TABLE sessions DROP COLUMN team_id;
             PRAGMA user_version = 8;",
        )
        .unwrap();
    }
    (dir, session_id)
}

fn user_version(dir: &std::path::Path) -> i64 {
    let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn files_with(dir: &std::path::Path, needle: &str) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(needle))
        .collect()
}

/// 用例 1：v8 → v9 **数据一条不少**、版本号到位、新列取默认值。
///
/// 反向对照：把 `migrate_to` 改成 `archive_for_rebuild` + 重建 → 「行数一条不少」立刻红。
#[test]
fn 迁移保留全部数据并打到新版本() {
    let (dir, sid) = make_v8_db("keep-data");
    assert_eq!(user_version(&dir), 8, "前置：造出来的要是 v8 库");
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        user_version(&dir),
        SCHEMA_VERSION,
        "迁移后版本号必须是当前版本"
    );
    let s = db.get_session(&sid).expect("会话必须还在").unwrap();
    assert_eq!(s.title, "migrate");
    assert_eq!(s.parent_session_id, None, "老会话的新列取默认值 NULL");
    assert_eq!(s.team_id, None);
    let msgs = db.list_messages(&sid).unwrap();
    assert_eq!(msgs.len(), 3, "三条消息一条都不能少");
    assert_eq!(msgs[0].content.as_deref(), Some("你好"));
    assert_eq!(
        db.list_sessions_with_runs(crate::db::DEFAULT_SESSION_LIST_ROWS)
            .unwrap()
            .len(),
        1,
        "会话列表里必须还能看到它"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 1c：**v9 → v10 迁移保留已有团队任务**，新列取默认值（未投递 / 无进度）。
///
/// 为什么单独一条：v10 的三列是「结论投递」与「进度显示」的唯一载体，
/// 老库里的任务若在迁移中丢失或新列读到非 NULL 值，表现是「历史任务凭空消失」
/// 或「一升级就满屏重复结论」——两者都不会有任何报错。
///
/// 反向对照：把 `v10_orchestration_visibility` 里的 `add_column_if_missing` 删掉一条 →
/// 「新列存在」断言红（查询会直接 `no such column`）。
#[test]
fn 迁移到v10保留团队任务且新列取默认值() {
    let dir = std::env::temp_dir().join("coder-test-migrate-v10-tasks");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let task_id = "tt-legacy-0001";
    {
        let db = Db::open(&dir).unwrap();
        db.create_session("D:/tmp/migrate").unwrap();
        // 直接写一行「老形状」的任务：v9 表没有 delivered_at / progress / progress_at。
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO team_tasks(id, team_session_id, member_id, member_session_id, task, \
                 status, result, error, run_id, created_at, updated_at) \
                 VALUES(?1,'lead','worker','m','做事','completed','做完了',NULL,NULL,'2026-01-01','2026-01-01')",
                [task_id],
            )
            .unwrap();
        }
        drop(db);
    }
    // 打回 v9：删掉 v10 加的三列（结构倒回）。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             ALTER TABLE team_tasks DROP COLUMN delivered_at;
             ALTER TABLE team_tasks DROP COLUMN progress;
             ALTER TABLE team_tasks DROP COLUMN progress_at;
             PRAGMA user_version = 9;",
        )
        .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    assert_eq!(user_version(&dir), SCHEMA_VERSION, "迁移后必须到达当前版本");
    let row: (String, Option<String>, Option<String>, Option<String>) = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT result, delivered_at, progress, progress_at FROM team_tasks WHERE id=?1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("老任务必须还在");
    assert_eq!(row.0, "做完了", "结论一条都不能少");
    assert_eq!(row.1, None, "老任务必须算「未投递」，不能凭空变成已读");
    assert_eq!(row.2, None, "老任务没有进度摘要");
    assert_eq!(row.3, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 1b（R5，最重要的一条）：**迁移后的结构 == 全新安装建出的结构**。
///
/// 逐表逐列比对 `PRAGMA table_info` 与索引名集合。迁移与 `create_schema` 两处描述同一结构，
/// 这条用例是它们之间唯一的机械判据——漂移时任何一边改漏都不会有别的报错。
///
/// 反向对照：在 `v9_multi_agent` 里少建一个索引（或把列名拼错）→ 本用例红。
#[test]
fn 迁移后的结构与全新安装一致() {
    let (dir, _) = make_v8_db("shape-eq");
    Db::open(&dir).unwrap();
    let fresh = std::env::temp_dir().join("coder-test-migrate-shape-fresh");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh).unwrap();
    Db::open(&fresh).unwrap();
    let shape = |d: &std::path::Path| -> Vec<(String, String, String)> {
        let c = rusqlite::Connection::open(d.join("data.db")).unwrap();
        let tables: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut out = Vec::new();
        for t in &tables {
            let cols: Vec<String> = c
                .prepare(&format!("PRAGMA table_info({t})"))
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "{} {} {} {}",
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        if r.get::<_, i64>(3)? == 1 {
                            "NOT NULL"
                        } else {
                            "NULL"
                        },
                        r.get::<_, Option<String>>(4)?.unwrap_or_default()
                    ))
                })
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            out.push(("table".into(), t.clone(), cols.join(" | ")));
        }
        let idx: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        out.push(("index".into(), "*".into(), idx.join(" | ")));
        out.sort();
        out
    };
    assert_eq!(
        shape(&dir),
        shape(&fresh),
        "迁移出的结构必须与全新安装逐列一致"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&fresh);
}

/// 用例 3：**幂等**——把 `user_version` 手改回 8 再 open，不报错、数据不变、不多出副本。
///
/// 这对应「版本号落后于结构」的现场（人工修过库、`user_version` 被手改）：
/// `ADD COLUMN` 会撞 `duplicate column name`，所以迁移体必须先查列再决定加不加。
///
/// 反向对照：把 `add_column_if_missing` 换成裸 `ALTER TABLE … ADD COLUMN` → 本用例红。
#[test]
fn 版本号落后于结构时重放迁移不报错() {
    let (dir, sid) = make_v8_db("idempotent");
    Db::open(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "user_version", 8).unwrap();
    }
    let before = files_with(&dir, ".premigrate-").len();
    let db = Db::open(&dir).unwrap();
    assert_eq!(user_version(&dir), SCHEMA_VERSION);
    assert_eq!(db.list_messages(&sid).unwrap().len(), 3, "重放不得改数据");
    assert_eq!(
        files_with(&dir, ".premigrate-").len(),
        before + 1,
        "重放也会先落一份副本（每次真实迁移都落，不按数量回收）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 4：**事务原子性 + 失败不降级成重建**。
///
/// 注入一个必定失败的迁移体：`migrate_to` 返回 `Err`，`user_version` 停在**失败那一步的起点**，
/// **没有** `rebuild-*` 产出（失败被吞成重建正是要防的事故形态）。
///
/// 反向对照：让 `Db::open` 在迁移失败时 fallthrough 到归档重建 → 「没有 rebuild」红。
#[test]
fn 迁移失败时保留原库且不降级成重建() {
    let dir = std::env::temp_dir().join("coder-test-migrate-fail-atomic");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 一个「有 user_version=8、但表名与链期望不符」的库：`ALTER TABLE sessions` 必失败。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE sessions(id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
             INSERT INTO sessions VALUES('s1','D:/x','t','t','t');
             PRAGMA user_version = 8;",
        )
        .unwrap();
    }
    // 这个库缺 messages/runs 等表，v9 的 `ALTER TABLE sessions ADD COLUMN` 与
    // `CREATE TABLE team_tasks` 都会成功（DDL 都是幂等形态），所以要让它失败在**链的最后一步**：
    // 把 v11 新建的 `run_file_edits` 换成视图，链尾那条 `CREATE INDEX … ON run_file_edits`
    // 就会报错（视图不能被索引；`CREATE TABLE IF NOT EXISTS` 遇到同名视图是 no-op）。
    //
    // 断言「版本号停在 10」而不是 8：失败发生在 v11 那一步，v9/v10 已在各自的事务里提交——
    // 「一步一事务」正是这个形状，回滚的是**失败那一步**，不是整条链。
    //
    // 注入点随链尾移动：索引只许出现在链的最后一步（门禁 `indexLast`），因此每次升版本
    // 都要把这里指向**新的链尾表**，否则失败会落到链中某一步，版本号断言随之失准。
    let err = {
        // 先让 Db::open 跑过一次以验证前置：它应当成功（表都在，DDL 都是 IF NOT EXISTS/ADD COLUMN）。
        // 然后把版本打回 8 并把链尾表换成视图，再 open：链尾那条 CREATE INDEX 即失败。
        let db = Db::open(&dir).unwrap();
        drop(db);
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "user_version", 8).unwrap();
        c.execute_batch(
            "DROP TABLE run_file_edits;
             CREATE VIEW run_file_edits AS SELECT 1 AS path;",
        )
        .unwrap();
        match Db::open(&dir) {
            Ok(_) => panic!("迁移失败时必须返回 Err（不得带着半套结构继续跑）"),
            Err(e) => format!("{e:#}"),
        }
    };
    assert!(
        err.contains("迁移失败"),
        "错误文案必须点名「迁移失败」，实际: {err}"
    );
    assert_eq!(
        user_version(&dir),
        SCHEMA_VERSION - 1,
        "失败那一步不得写版本号（事务回滚），前面的步骤保持已提交"
    );
    assert!(
        files_with(&dir, ".rebuild-").is_empty(),
        "迁移失败**不得**降级成归档重建"
    );
    assert!(
        !files_with(&dir, ".premigrate-").is_empty(),
        "失败时迁移前副本必须已落盘（回滚点）"
    );
    let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM sessions WHERE id='s1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1, "原库数据必须原样保留");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 5：**库比程序新 → 拒绝启动**，绝不落进重建分支。
///
/// 这只意味着 exe 被换回了旧版；重建会把新版数据全部归档掉。
///
/// 反向对照：把 `found > SCHEMA_VERSION` 的 bail 删掉（让它落进 `found < MIN` 的重建分支）→
/// 「原文件字节不变」与「没有 rebuild」同时红。
#[test]
fn 库比程序新时拒绝启动且不动原文件() {
    let dir = std::env::temp_dir().join("coder-test-migrate-newer-db");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp").unwrap();
        db.insert_message(&s.id, NewMessage::user("未来数据"))
            .unwrap();
    }
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        c.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
    }
    let bytes_before = std::fs::read(dir.join("data.db")).unwrap();
    let err = match Db::open(&dir) {
        Ok(_) => panic!("库比程序新时必须拒绝启动"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        err.contains("比程序新"),
        "错误文案必须说清「库比程序新」，实际: {err}"
    );
    assert_eq!(
        std::fs::read(dir.join("data.db")).unwrap(),
        bytes_before,
        "原文件必须一个字节都没动"
    );
    assert!(files_with(&dir, ".rebuild-").is_empty(), "不得归档");
    assert!(
        files_with(&dir, ".premigrate-").is_empty(),
        "不得落迁移副本"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 6：低于可迁移基线 → 仍归档重建（`MIN_MIGRATABLE_VERSION` 的兜底）。
#[test]
fn 低于可迁移基线的库仍归档重建() {
    let dir = std::env::temp_dir().join("coder-test-migrate-too-old");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE sessions(id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
             INSERT INTO sessions VALUES('s-old','D:/x','旧','t','t');
             PRAGMA user_version = 7;",
        )
        .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    assert!(
        db.get_session("s-old").unwrap().is_none(),
        "重建后的空库不含旧会话"
    );
    assert!(
        db.file_stats().last_rebuild_stamp.is_some(),
        "必须报出归档时间戳"
    );
    assert_eq!(
        db.file_stats().last_premigrate_stamp,
        None,
        "重建路径不落迁移副本"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 8：健康读数三键就位；读不到时是 `None` 而不是 0。
#[test]
fn 健康读数报出版本号与两种快照时间戳() {
    let (dir, _) = make_v8_db("readouts");
    let db = Db::open(&dir).unwrap();
    let st = db.file_stats();
    assert_eq!(
        st.schema_version,
        Some(SCHEMA_VERSION),
        "版本号必须如实报出"
    );
    assert!(
        st.last_premigrate_stamp.is_some(),
        "迁移过就必须报出 premigrate 时间戳"
    );
    assert_eq!(st.last_rebuild_stamp, None, "迁移路径不产生 rebuild");
    assert_eq!(st.last_premigrate_stamp.as_deref().map(str::len), Some(18));
    assert!(
        dir.join(format!(
            "data.db.premigrate-{}",
            st.last_premigrate_stamp.as_deref().unwrap()
        ))
        .is_file(),
        "读数指向的副本必须真实存在"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回滚副本必须真的能用，而不只是存在**。
///
/// 反例（2026-12 复核）：全仓对 `data.db.premigrate-*` 的断言只有 `is_file()`——没有任何一条
/// 用例打开过它。而迁移是本仓唯一会搬动数据的路径，副本是**唯一**的回滚点：它若是 0 字节、
/// 若是迁移**之后**的状态、或页级已坏，只有真出事那天才会发现，而那时原库早已被逐步改写。
/// 本仓已经有「存在 ≠ 可用」的教训（`integrity_ok` 的 null 口径、`wal_dominant` 的占比读数）。
///
/// 判据四段（缺一段等于没测）：
/// 1. 副本可被打开；
/// 2. `PRAGMA quick_check` 为 `ok`（页结构完好）；
/// 3. `user_version` 是**迁移前**的版本（迁移后再拍快照等于没有回滚点）；
/// 4. 行数与**内容**都在（只数行数会漏掉「行在但正文被换」）。
///
/// 反向对照：在 `snapshot_database` 的 `VACUUM INTO` 之后追加
/// `std::fs::write(&dest, b"")`（造一个存在但不可用的副本）→ 第 1、2 段红（实测）。
#[test]
fn 迁移前的回滚副本可被打开且是迁移前状态() {
    let (dir, session_id) = make_v8_db("snapshot-usable");

    // 迁移前先量一遍（直接打开 v8 库，不经 `Db`）。
    let (sessions_before, messages_before) = {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        let s: i64 = c
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        let m: i64 = c
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        (s, m)
    };
    assert_eq!(user_version(&dir), 8, "前置条件：迁移前是 v8");

    let db = Db::open(&dir).unwrap();
    assert_eq!(user_version(&dir), SCHEMA_VERSION, "活库应已迁移到当前版本");
    let stamp = db
        .file_stats()
        .last_premigrate_stamp
        .expect("就地迁移必须落一份回滚副本");
    let copy = dir.join(format!("data.db.premigrate-{stamp}"));

    // ① 可打开
    let c = rusqlite::Connection::open(&copy)
        .expect("回滚副本必须能被打开（0 字节 / 残缺副本在这里就红）");
    // ② 页结构完好
    let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
    assert_eq!(check, "ok", "回滚副本的页结构必须完好");
    // ③ 是迁移**前**的状态
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        v, 8,
        "副本必须是迁移前的版本：迁移之后再拍快照，等于没有回滚点"
    );
    // ④ 行数与内容都在
    let s: i64 = c
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .unwrap();
    let m: i64 = c
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        (s, m),
        (sessions_before, messages_before),
        "副本里必须一行不少"
    );
    let sid: String = c
        .query_row("SELECT id FROM sessions WHERE id=?1", [&session_id], |r| {
            r.get(0)
        })
        .expect("迁移前的会话必须还在副本里");
    assert_eq!(sid, session_id);
    let first: String = c
        .query_row(
            "SELECT content FROM messages WHERE role='user' ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(first, "你好", "正文必须原样保留——只对行数不足以证明内容对");
    drop(c);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用例 9（耗时护栏）：10 万行加 2 列 + 建 1 索引必须 < 2 s。
///
/// 这条不是为了跑得快，而是为了**捕获退化**：有人把 `ADD COLUMN` 写成「建新表 + 拷数据 + 换名」，
/// 耗时立刻从毫秒跳到秒级。
#[test]
fn 十万行迁移耗时在两秒内() {
    let dir = std::env::temp_dir().join("coder-test-migrate-perf");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sid = {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\perf").unwrap();
        let conn = db.lock().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for i in 0..100_000 {
            tx.execute(
                "INSERT INTO messages(session_id, role, content, created_at) VALUES(?1,'user',?2,'t')",
                rusqlite::params![s.id, format!("行{i}")],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        s.id
    };
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "DROP INDEX IF EXISTS idx_sessions_parent;
             DROP INDEX IF EXISTS idx_team_tasks_team;
             DROP TABLE IF EXISTS team_tasks;
             ALTER TABLE sessions DROP COLUMN parent_session_id;
             ALTER TABLE sessions DROP COLUMN team_id;
             PRAGMA user_version = 8;",
        )
        .unwrap();
    }
    let t0 = std::time::Instant::now();
    let db = Db::open(&dir).unwrap();
    let elapsed = t0.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "10 万行迁移耗时 {elapsed:?}，超过 2 s——有人把加列写成了表重建"
    );
    assert_eq!(db.list_messages(&sid).unwrap().len(), 100_000);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `chain` 的静态判定：起点找不到、越出链尾都要点名；正常路径给出准确切片。
#[test]
fn 迁移链查找_断层点名_正常给切片() {
    let ok = chain(MIN_MIGRATABLE_VERSION, SCHEMA_VERSION);
    assert!(ok.is_ok());
    assert_eq!(
        ok.unwrap().len() as i64,
        SCHEMA_VERSION - MIN_MIGRATABLE_VERSION
    );
    let e = chain(3, SCHEMA_VERSION).unwrap_err();
    assert!(
        format!("{e:#}").contains("断层"),
        "起点缺失要点名断层，实际: {e:#}"
    );
    let e = chain(MIN_MIGRATABLE_VERSION, SCHEMA_VERSION + 5).unwrap_err();
    assert!(
        format!("{e:#}").contains("越出链尾"),
        "越界要点名，实际: {e:#}"
    );
}

/// `PRAGMA user_version` 必须随事务回滚（C2 的前提；rusqlite 升级时这条会先红）。
#[test]
fn 版本号写入随事务回滚() {
    let dir = std::env::temp_dir().join("coder-test-migrate-pragma-tx");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
    c.pragma_update(None, "user_version", 8).unwrap();
    {
        let tx = c
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.pragma_update(None, "user_version", 99).unwrap();
        // 不 commit：drop 即回滚
    }
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        v, 8,
        "回滚后版本号必须回到原值，否则 C2「版本号与结构同生共死」不成立"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
