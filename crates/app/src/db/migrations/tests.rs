//! 迁移链的机械判据：链完整性、迁移不丢数据、旧世代补齐、失败不回滚数据。
//!
//! 这些用例都直接在临时目录里造库再 `Db::open`，因此走的是**生产路径**
//! （`migrations::prepare`），没有测试专用后门。

use super::*;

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
        db.insert_message(&s.id, crate::db::NewMessage::user("迁移前的用户消息"))
            .unwrap();
        db.insert_message(&s.id, crate::db::NewMessage::assistant("迁移前的模型回复"))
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
