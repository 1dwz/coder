//! `acceptance_rounds` 的判定口径：只增不减、按 scope 独立、过期回收、级联。

use super::*;

fn fresh(tag: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-acceptance-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    (Db::open(&dir).unwrap(), dir)
}

/// 走**生产路径**（`fail_team_task`）消耗轮次，而不是直接调内部原语：
/// 这条用例要证明的是「失败会消耗预算」，而消耗发生在哪、由谁触发，正是判据本身。
fn fail_once(db: &Db, scope: &str, team_session_id: &str) {
    let t = db
        .create_team_task(team_session_id, "dev", Some("m"), "一轮", Some(scope))
        .unwrap();
    db.fail_team_task(&t.id, "没通过").unwrap();
}

/// 轮次**只增不减**，且不同 scope 各自计数。
///
/// 反向对照：把 `bump_rounds_on` 的 `DO UPDATE SET rounds = rounds + 1` 改成
/// `excluded.rounds`（= 1）→ 「三次失败累计到 3」红；把 scope 键写成常量
/// → 「两个 scope 互不影响」红。
#[test]
fn 轮次只增不减且按scope独立() {
    let (db, dir) = fresh("bump");
    let s = db.create_session("D:/ws").unwrap();
    assert_eq!(db.acceptance_rounds("s:t1").unwrap(), 0, "没行 = 0 轮");
    for expect in 1..=3 {
        fail_once(&db, &format!("{}:t1", s.id), &s.id);
        assert_eq!(
            db.acceptance_rounds(&format!("{}:t1", s.id)).unwrap(),
            expect,
            "第 {expect} 次失败后应累计到 {expect}"
        );
    }
    fail_once(&db, &format!("{}:t2", s.id), &s.id);
    assert_eq!(
        db.acceptance_rounds(&format!("{}:t2", s.id)).unwrap(),
        1,
        "另一个 scope 的预算必须从 0 起算（不共享、不资助）"
    );
    assert_eq!(
        db.acceptance_rounds(&format!("{}:t1", s.id)).unwrap(),
        3,
        "别的 scope 计数不得改动这个 scope"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 过期行被回收；窗口内的保留。
///
/// 反向对照：去掉 `updated_at < ?` 一句 → 「过期行被清」红。
#[test]
fn 回收过期行() {
    let (db, dir) = fresh("prune");
    // 必须用**真实存在**的会话 id：不存在的归属会被孤儿判据先删掉，
    // 那样这条用例验的就不是「过期回收」而是「孤儿回收」了。
    let s = db.create_session("D:/ws").unwrap();
    fail_once(&db, &format!("{}:fresh", s.id), &s.id);
    fail_once(&db, &format!("{}:stale", s.id), &s.id);
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE acceptance_rounds SET updated_at='2000-01-01T00:00:00Z' WHERE scope_id=?1",
            [format!("{}:stale", s.id)],
        )
        .unwrap();
    }
    let removed = {
        let conn = db.lock().unwrap();
        prune_acceptance_rounds_on(&conn, 24 * 3600).unwrap()
    };
    assert_eq!(removed, 1, "只有过期那一条");
    assert_eq!(
        db.acceptance_rounds(&format!("{}:fresh", s.id)).unwrap(),
        1,
        "窗口内的保留"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删队长会话级联清它的返工预算。
#[test]
fn 删会话级联清预算() {
    let (db, dir) = fresh("cascade");
    let s = db.create_session("D:/ws").unwrap();
    let t = db
        .create_team_task(
            &s.id,
            "dev",
            Some("m"),
            "A",
            Some(&format!("{}:目标", s.id)),
        )
        .unwrap();
    db.fail_team_task(&t.id, "失败").unwrap();
    db.delete_session(&s.id).unwrap();
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM acceptance_rounds", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        left, 0,
        "删会话必须清掉它的返工预算（否则新会话会继承旧预算）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
