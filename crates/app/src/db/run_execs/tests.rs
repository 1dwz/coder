//! `run_execs` 的判定口径：去重、截断、交付范围、回收。

use super::*;

fn fresh(tag: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-run-execs-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    (Db::open(&dir).unwrap(), dir)
}

fn details(db: &Db) -> Vec<String> {
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT detail FROM run_execs ORDER BY rowid")
        .unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

#[test]
fn 同一命令重复执行只留一行() {
    let (db, dir) = fresh("dedup");
    assert_eq!(
        db.record_exec("run-1", "s", "run_command", "cargo test")
            .unwrap(),
        1
    );
    assert_eq!(
        db.record_exec("run-1", "s", "run_command", "cargo test")
            .unwrap(),
        0
    );
    db.record_exec("run-1", "s", "run_command", "npm run build")
        .unwrap();
    assert_eq!(db.exec_count_for_delivery("s", "run-1").unwrap(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 命令明细被截断到上限() {
    let (db, dir) = fresh("truncate");
    let long = "x".repeat(MAX_DETAIL_CHARS * 3);
    db.record_exec("run-1", "s", "run_command", &long).unwrap();
    assert_eq!(details(&db)[0].chars().count(), MAX_DETAIL_CHARS);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 交付范围只认本 run；同会话别的 run 不得混入。
#[test]
fn 交付只聚合本run() {
    let (db, dir) = fresh("delivery");
    let s = db.create_session("D:/ws").unwrap();
    db.record_exec("run-1", &s.id, "run_command", "git status")
        .unwrap();
    db.record_exec("run-2", &s.id, "run_command", "cargo test")
        .unwrap();
    assert_eq!(db.exec_count_for_delivery(&s.id, "run-1").unwrap(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 回收孤儿行与过期行() {
    let (db, dir) = fresh("prune");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_exec(&run.id, &s.id, "run_command", "fresh-cmd")
        .unwrap();
    db.record_exec(&run.id, &s.id, "run_command", "stale-cmd")
        .unwrap();
    db.record_exec("run-gone", &s.id, "run_command", "orphan-cmd")
        .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE run_execs SET created_at='2000-01-01T00:00:00Z' WHERE detail='stale-cmd'",
            [],
        )
        .unwrap();
    }
    let removed = { prune_run_execs_on(&db.lock().unwrap(), 24 * 3600).unwrap() };
    assert_eq!(removed, 2);
    assert_eq!(details(&db), ["fresh-cmd"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 删会话级联清记录() {
    let (db, dir) = fresh("cascade");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_exec(&run.id, &s.id, "run_command", "cargo test")
        .unwrap();
    db.delete_session(&s.id).unwrap();
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM run_execs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let _ = std::fs::remove_dir_all(&dir);
}
