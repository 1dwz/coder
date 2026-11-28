//! `run_file_edits` 的判定口径：累加、交付范围、回收。

use super::*;

fn fresh(tag: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-file-edits-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    (Db::open(&dir).unwrap(), dir)
}

fn rows(edits: &[(&str, i64, i64)]) -> Vec<(String, i64, i64)> {
    edits
        .iter()
        .map(|(p, a, d)| (p.to_string(), *a, *d))
        .collect()
}

/// 同一 run 同一路径**累加**；`add`/`del` 全 0 的条目不落库。
#[test]
fn 同一文件多次编辑累加且零差异不入账() {
    let (db, dir) = fresh("accumulate");
    db.record_file_edits("run-1", "sess-1", &rows(&[("src/a.rs", 3, 1)]))
        .unwrap();
    db.record_file_edits("run-1", "sess-1", &rows(&[("src/a.rs", 2, 4)]))
        .unwrap();
    assert_eq!(
        db.record_file_edits("run-1", "sess-1", &rows(&[("src/b.rs", 0, 0)]))
            .unwrap(),
        0
    );
    let got = db.file_edits_for_delivery("sess-1", "run-1").unwrap();
    assert_eq!(
        got,
        vec![FileEdit {
            path: "src/a.rs".into(),
            add: 5,
            del: 5
        }]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 交付范围只认本 run；同会话的其它 run 不得混入。
#[test]
fn 交付只聚合本run() {
    let (db, dir) = fresh("delivery");
    let s = db.create_session("D:/ws").unwrap();
    db.record_file_edits("run-1", &s.id, &rows(&[("src/a.rs", 3, 1)]))
        .unwrap();
    db.record_file_edits("run-2", &s.id, &rows(&[("src/b.rs", 9, 9)]))
        .unwrap();
    let got = db.file_edits_for_delivery(&s.id, "run-1").unwrap();
    assert_eq!(
        got.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["src/a.rs"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 回收孤儿行与过期行() {
    let (db, dir) = fresh("prune");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_file_edits(&run.id, &s.id, &rows(&[("src/fresh.rs", 1, 0)]))
        .unwrap();
    db.record_file_edits(&run.id, &s.id, &rows(&[("src/stale.rs", 2, 0)]))
        .unwrap();
    db.record_file_edits("run-gone", &s.id, &rows(&[("src/orphan.rs", 3, 0)]))
        .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE run_file_edits SET updated_at='2000-01-01T00:00:00Z' WHERE path='src/stale.rs'",
            [],
        )
        .unwrap();
    }
    let removed = { prune_file_edits_on(&db.lock().unwrap(), 24 * 3600).unwrap() };
    assert_eq!(removed, 2);
    let left = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    assert_eq!(
        left.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["src/fresh.rs"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 删会话级联清读数() {
    let (db, dir) = fresh("cascade");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_file_edits(&run.id, &s.id, &rows(&[("src/a.rs", 1, 0)]))
        .unwrap();
    db.delete_session(&s.id).unwrap();
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM run_file_edits", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let _ = std::fs::remove_dir_all(&dir);
}
