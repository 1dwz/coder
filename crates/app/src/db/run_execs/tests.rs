//! `run_execs` 的判定口径：去重、交付范围（编排模式）、回收、级联。

use super::*;

fn fresh(tag: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-run-execs-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    (Db::open(&dir).unwrap(), dir)
}

/// 直接读表里的命令明细（按写入顺序）。用例要验的是**落库的形态**，
/// 所以读最原始的一张表，而不是再经一层聚合方法。
fn details(db: &Db) -> Vec<String> {
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT detail FROM run_execs ORDER BY rowid")
        .unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

/// 同一条命令在一次 run 里重复执行只留一行；不同命令各自一行。
///
/// 反向对照：把 `ON CONFLICT … DO NOTHING` 换成普通 `INSERT` → 第二次同名记录报
/// 主键冲突（`Err`），本用例第一段断言直接红。
#[test]
fn 同一命令重复执行只留一行() {
    let (db, dir) = fresh("dedup");
    assert_eq!(
        db.record_exec("run-1", "sess-1", "run_command", "cargo test")
            .unwrap(),
        1
    );
    assert_eq!(
        db.record_exec("run-1", "sess-1", "run_command", "cargo test")
            .unwrap(),
        0,
        "重复执行同一命令不该产生新行"
    );
    db.record_exec("run-1", "sess-1", "run_command", "npm run build")
        .unwrap();
    assert_eq!(
        db.exec_count_for_delivery("sess-1", "run-1").unwrap(),
        2,
        "两条不同命令 = 两行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `detail` 必须有硬上界：整段内联脚本存进库等于给这一列引入无界增长。
#[test]
fn 命令明细被截断到上限() {
    let (db, dir) = fresh("truncate");
    let long = "x".repeat(MAX_DETAIL_CHARS * 3);
    db.record_exec("run-1", "sess-1", "run_command", &long)
        .unwrap();
    let got = details(&db);
    assert_eq!(
        got[0].chars().count(),
        MAX_DETAIL_CHARS,
        "明细必须截到 {MAX_DETAIL_CHARS} 字符"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 交付范围：本 run 自己的执行 + 本次任务期间成员子会话的执行；上一件活的排除。
///
/// 反向对照（各自单独红）：
/// ① 去掉 `created_at >= (SELECT created_at FROM runs …)` 时间窗 → 「上一个任务的执行
///    不得计入」红；
/// ② 把 `parent_session_id = ?1` 改成 `= ?2` → 「成员执行必须计入」红。
#[test]
fn 交付聚合含成员执行但排除上一件活() {
    let (db, dir) = fresh("delivery");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("orchestrator"))
        .unwrap();
    let lead_run = db.create_run(&lead.id, "做一件小事", None).unwrap();

    // ① 队长自己跑的
    db.record_exec(&lead_run.id, &lead.id, "run_command", "git status")
        .unwrap();
    // ② 成员在本 run 开始之后跑的
    db.record_exec("run-member-1", &member.id, "run_command", "npm run build")
        .unwrap();
    // ③ 成员上一个任务留下的执行记录（时刻早于本 run）：必须被时间窗排除
    db.record_exec("run-member-old", &member.id, "run_command", "old-cmd")
        .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE run_execs SET created_at='2000-01-01T00:00:00Z' WHERE run_id='run-member-old'",
            [],
        )
        .unwrap();
    }

    assert_eq!(
        db.exec_count_for_delivery(&lead.id, &lead_run.id).unwrap(),
        2,
        "只该有本 run 与本次任务期间成员的执行；\
         成员不计入会是 1，把上一件活算进来会是 3"
    );
    // 成员自己交付时只看它自己这个 run（它没有成员子会话）。
    assert_eq!(
        db.exec_count_for_delivery(&member.id, "run-member-1")
            .unwrap(),
        1,
        "成员交付不含队长的执行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// run 不在 `runs` 表里时不得把成员历史执行算进来（读失败 ≠ 全都要）。
#[test]
fn run不存在时只认run_id命中行() {
    let (db, dir) = fresh("no-run");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("t"))
        .unwrap();
    db.record_exec("run-x", &lead.id, "run_command", "a")
        .unwrap();
    db.record_exec("run-y", &member.id, "run_command", "b")
        .unwrap();
    assert_eq!(
        db.exec_count_for_delivery(&lead.id, "run-x").unwrap(),
        1,
        "查不到 run 的创建时刻时，成员行一律不计入（宁可少算）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回收：孤儿行与过期行都清掉，新鲜的保留。
///
/// 反向对照：删掉 `run_id NOT IN (SELECT id FROM runs)` → 「孤儿行被清」红；
/// 删掉 `created_at < ?` → 「过期行被清」红。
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
    let removed = {
        let conn = db.lock().unwrap();
        prune_run_execs_on(&conn, 24 * 3600).unwrap()
    };
    assert_eq!(removed, 2, "孤儿行 + 过期行各一条");
    let left = details(&db);
    assert_eq!(left, vec!["fresh-cmd"], "窗口内的记录必须保留：{left:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删会话级联清执行记录（不留孤儿行）。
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
    assert_eq!(left, 0, "删会话必须清掉它的执行记录");
    let _ = std::fs::remove_dir_all(&dir);
}
