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
