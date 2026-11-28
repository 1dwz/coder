//! `run_file_edits` 的判定口径：累加、交付范围（编排模式）、回收。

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

/// 同一 run 同一路径**累加**；`add`/`del` 全 0 的条目不落库（失败调用不得伪造改动）。
///
/// 反向对照：把 `ON CONFLICT … DO UPDATE` 换成 `INSERT OR REPLACE` → 第二条断言红
/// （第二次调用的读数把第一次覆盖掉，症状是「改动比实际少」，没有任何报错）。
#[test]
fn 同一文件多次编辑累加且零差异不入账() {
    let (db, dir) = fresh("accumulate");
    assert_eq!(
        db.record_file_edits("run-1", "sess-1", &rows(&[("src/a.rs", 3, 1)]))
            .unwrap(),
        1
    );
    db.record_file_edits("run-1", "sess-1", &rows(&[("src/a.rs", 2, 4)]))
        .unwrap();
    // 零差异（dryRun / 编辑未命中）：不产生记录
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
        }],
        "两次调用的读数必须相加，且零差异条目不得出现：{got:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 交付范围：**本 run 自己**的改动 + **本次任务期间**成员子会话的改动，跨会话同路径合并。
///
/// 反向对照（两处，各自单独红）：
/// ① 删掉 `created_at >= (SELECT created_at FROM runs …)` → 「上一个任务的改动必须被排除」
///    那条断言红（成员子会话跨任务复用，历史读数会被算进本次交付）；
/// ② 把 `parent_session_id = ?1` 改成 `= ?2`（或去掉子查询）→ 「成员改动必须计入」红。
#[test]
fn 交付聚合含成员子会话但排除上一件活() {
    let (db, dir) = fresh("delivery");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("orchestrator"))
        .unwrap();
    let lead_run = db.create_run(&lead.id, "做一件小事", None).unwrap();

    // ① 队长自己改的
    db.record_file_edits(&lead_run.id, &lead.id, &rows(&[("src/lead.rs", 3, 1)]))
        .unwrap();
    // ② 成员在本 run 开始之后改的（同一路径也与队长合并）
    db.record_file_edits(
        "run-member-1",
        &member.id,
        &rows(&[("src/member.rs", 5, 0)]),
    )
    .unwrap();
    db.record_file_edits("run-member-1", &member.id, &rows(&[("src/lead.rs", 2, 0)]))
        .unwrap();
    // ③ 成员**上一个任务**留下的读数（时刻早于本 run）：必须被时间窗排除
    db.record_file_edits(
        "run-member-old",
        &member.id,
        &rows(&[("src/old.rs", 99, 99)]),
    )
    .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE run_file_edits SET created_at='2000-01-01T00:00:00Z' WHERE run_id='run-member-old'",
            [],
        )
        .unwrap();
    }
    // ④ 队长会话里**另一个 run** 的读数：不是本次交付的改动
    db.record_file_edits("run-lead-other", &lead.id, &rows(&[("src/prev.rs", 7, 7)]))
        .unwrap();

    let got = db.file_edits_for_delivery(&lead.id, &lead_run.id).unwrap();
    let paths: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["src/lead.rs", "src/member.rs"],
        "只该有本 run 与本次任务期间成员的改动，按改动量降序（lead.rs 合并后 6 行 > member.rs 5 行）：{got:?}"
    );
    assert_eq!(
        got[0],
        FileEdit {
            path: "src/lead.rs".into(),
            add: 5,
            del: 1
        },
        "同一路径跨会话必须合并（队长 3/1 + 成员 2/0）：{got:?}"
    );
    assert!(
        !paths.contains(&"src/old.rs"),
        "上一个任务的成员读数必须被时间窗排除：{got:?}"
    );
    assert!(
        !paths.contains(&"src/prev.rs"),
        "同会话别的 run 的读数不属于本次交付：{got:?}"
    );

    // 成员的交付只看它自己这个 run（它没有成员子会话）。
    let mine = db
        .file_edits_for_delivery(&member.id, "run-member-1")
        .unwrap();
    assert_eq!(
        mine.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        vec!["src/member.rs", "src/lead.rs"],
        "成员自己交付时不含队长与旧任务：{mine:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// run 不存在时不得把成员的历史读数算进来（读失败 ≠ 全都要）。
#[test]
fn run不存在时只认run_id命中行() {
    let (db, dir) = fresh("no-run");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("t"))
        .unwrap();
    db.record_file_edits("run-x", &lead.id, &rows(&[("src/a.rs", 1, 0)]))
        .unwrap();
    db.record_file_edits("run-y", &member.id, &rows(&[("src/b.rs", 9, 0)]))
        .unwrap();
    let got = db.file_edits_for_delivery(&lead.id, "run-x").unwrap();
    assert_eq!(
        got.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        vec!["src/a.rs"],
        "查不到 run 的创建时刻时，成员行一律不计入（宁可少算）：{got:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回收：孤儿行（run 已不存在）与过期行都被清掉，新鲜的保留。
///
/// 反向对照：删掉 `run_id NOT IN (SELECT id FROM runs)` 那一句 → 「孤儿行被清」红；
/// 删掉 `updated_at < ?` 那一句 → 「过期行被清」红。
#[test]
fn 回收孤儿行与过期行() {
    let (db, dir) = fresh("prune");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_file_edits(&run.id, &s.id, &rows(&[("src/fresh.rs", 1, 0)]))
        .unwrap();
    db.record_file_edits(&run.id, &s.id, &rows(&[("src/stale.rs", 1, 0)]))
        .unwrap();
    db.record_file_edits("run-gone", &s.id, &rows(&[("src/orphan.rs", 1, 0)]))
        .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE run_file_edits SET updated_at='2000-01-01T00:00:00Z' WHERE path='src/stale.rs'",
            [],
        )
        .unwrap();
    }
    let removed = {
        let conn = db.lock().unwrap();
        prune_file_edits_on(&conn, 24 * 3600).unwrap()
    };
    assert_eq!(removed, 2, "孤儿行 + 过期行各一条");
    let left = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    assert_eq!(
        left.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        vec!["src/fresh.rs"],
        "窗口内的读数必须保留：{left:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删会话级联清读数（不留孤儿行）。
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
    assert_eq!(left, 0, "删会话必须清掉它的改动读数（库只涨不缩是隐患）");
    let _ = std::fs::remove_dir_all(&dir);
}
