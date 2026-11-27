//! `team_tasks` 的判定口径。

use super::fail_orphan_running_team_tasks;
use super::*;

fn fresh(tag: &str) -> Db {
    let dir = std::env::temp_dir().join(format!("coder-test-team-tasks-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    Db::open(&dir).unwrap()
}

/// 状态机主干：queued → running → completed，且**完成必须带非空结论**。
///
/// 反向对照：把 `complete_team_task` 里的 `result.is_empty()` 拦截删掉 → 「空结论必须被拒」红。
#[test]
fn 任务从排队到完成且完成必须带结论() {
    let db = fresh("lifecycle");
    let t = db
        .create_team_task("lead", "dev", Some("m-dev"), "写登录页")
        .unwrap();
    assert_eq!(t.status, TEAM_TASK_QUEUED);
    assert!(
        db.start_team_task(&t.id, "run-1").unwrap(),
        "queued 才能进 running"
    );
    assert!(
        !db.start_team_task(&t.id, "run-2").unwrap(),
        "running 不得再 start 一次"
    );
    assert!(
        db.complete_team_task(&t.id, "  ").is_err(),
        "空结论不得完成"
    );
    assert!(db
        .complete_team_task(&t.id, "登录页已写好，见 src/login.tsx")
        .unwrap());
    let t = db.get_team_task(&t.id).unwrap().unwrap();
    assert_eq!(t.status, TEAM_TASK_COMPLETED);
    assert_eq!(t.result.as_deref(), Some("登录页已写好，见 src/login.tsx"));
    assert_eq!(t.run_id.as_deref(), Some("run-1"));
    // 终态不可再改
    assert!(
        !db.fail_team_task(&t.id, "x").unwrap(),
        "completed 不得再被标 failed"
    );
}

/// 取消：queued 直接取消；running 取消并返回它的 run id 供调用方停 run；已终态返回 None。
#[test]
fn 取消返回关联run且终态任务不可取消() {
    let db = fresh("cancel");
    let q = db.create_team_task("lead", "dev", None, "A").unwrap();
    assert_eq!(
        db.cancel_team_task(&q.id).unwrap(),
        Some(None),
        "queued 取消，没有 run"
    );
    assert_eq!(
        db.get_team_task(&q.id).unwrap().unwrap().status,
        TEAM_TASK_CANCELLED
    );
    assert!(
        !db.start_team_task(&q.id, "r").unwrap(),
        "已取消的任务不得复活"
    );
    let r = db.create_team_task("lead", "dev", None, "B").unwrap();
    db.start_team_task(&r.id, "run-9").unwrap();
    assert_eq!(
        db.cancel_team_task(&r.id).unwrap(),
        Some(Some("run-9".into()))
    );
    assert_eq!(db.cancel_team_task(&r.id).unwrap(), None, "已终态 → None");
    assert!(db.cancel_team_task("nope").is_err(), "不存在 → Err，不编造");
}

/// 一个成员一条车道：`active_team_task_for_member` 只返回活跃的那条。
#[test]
fn 成员车道只看活跃任务() {
    let db = fresh("lane");
    let a = db.create_team_task("lead", "dev", Some("m"), "A").unwrap();
    assert_eq!(
        db.active_team_task_for_member("m").unwrap().unwrap().id,
        a.id
    );
    db.complete_team_task(&a.id, "done").unwrap();
    assert!(db.active_team_task_for_member("m").unwrap().is_none());
}

/// 有界性：活跃任务达上限拒绝（`TeamTaskFull`）；终态任务达上限时淘汰最老的。
///
/// 反向对照：删掉 `evict_finished_team_tasks_on` → 「总数回到上限内」红。
#[test]
fn 活跃达上限拒绝_终态超限淘汰最老() {
    let db = fresh("bounded");
    for i in 0..MAX_TASKS_PER_SESSION {
        db.create_team_task("lead", "dev", None, &format!("活跃{i}"))
            .unwrap();
    }
    let err = db
        .create_team_task("lead", "dev", None, "溢出")
        .unwrap_err();
    assert!(
        err.is::<TeamTaskFull>(),
        "活跃满必须返回 TeamTaskFull，实际: {err:?}"
    );
    // 全部完成 → 终态满。再建一条应淘汰最老的一条，总数仍 == 上限。
    let all = db.list_team_tasks("lead").unwrap();
    let oldest = all[0].id.clone();
    for t in &all {
        db.complete_team_task(&t.id, "ok").unwrap();
    }
    let extra = db.create_team_task("lead", "dev", None, "新的").unwrap();
    assert_ne!(extra.id, oldest);
    assert!(
        db.get_team_task(&oldest).unwrap().is_none(),
        "最老的终态任务应被淘汰"
    );
    assert_eq!(
        db.list_team_tasks("lead").unwrap().len() as i64,
        MAX_TASKS_PER_SESSION
    );
}

/// 启动恢复：running 的任务如实标 failed，queued 不动。
#[test]
fn 孤儿running任务恢复时标失败() {
    let db = fresh("orphan");
    let a = db.create_team_task("lead", "dev", None, "A").unwrap();
    let b = db.create_team_task("lead", "dev", None, "B").unwrap();
    db.start_team_task(&a.id, "run-a").unwrap();
    {
        let conn = db.lock().unwrap();
        assert_eq!(fail_orphan_running_team_tasks(&conn).unwrap(), 1);
    }
    let a = db.get_team_task(&a.id).unwrap().unwrap();
    assert_eq!(a.status, TEAM_TASK_FAILED);
    assert!(a.error.as_deref().unwrap().contains("宿主重启"));
    assert_eq!(
        db.get_team_task(&b.id).unwrap().unwrap().status,
        TEAM_TASK_QUEUED,
        "queued 不动"
    );
}

/// 删队长会话级联清任务；删成员子会话不动任务（任务归属队长）。
#[test]
fn 删队长会话级联清任务() {
    let db = fresh("cascade");
    let s = db.create_session("D:/x").unwrap();
    let m = db.create_session("D:/x").unwrap();
    db.set_session_team(&s.id, None, Some("dev-team")).unwrap();
    db.set_session_team(&m.id, Some(&s.id), Some("dev-team"))
        .unwrap();
    db.create_team_task(&s.id, "dev", Some(&m.id), "A").unwrap();
    db.delete_session(&m.id).unwrap();
    assert_eq!(
        db.list_team_tasks(&s.id).unwrap().len(),
        1,
        "删成员子会话不清任务"
    );
    db.delete_session(&s.id).unwrap();
    assert_eq!(
        db.list_team_tasks(&s.id).unwrap().len(),
        0,
        "删队长会话清任务"
    );
    assert!(db.list_member_sessions(&s.id).unwrap().is_empty());
}

/// 空任务正文拒绝。
#[test]
fn 空正文拒绝() {
    let db = fresh("misc");
    assert!(db.create_team_task("lead", "dev", None, "   ").is_err());
}

/// 成员子会话的身份是 `parent_session_id`，**不是** `team_id`。
///
/// 2026-11-28 真机实测：名册条与任务面板都空了，而委派其实照常进行——列表判据若混进
/// `team_id`，任何一条只写父列/只写标记的路径都会让成员从名册里凭空消失。
/// 本用例直接写「父列有值、编排标记为空」，守这条判据。
#[test]
fn 成员列表只认父列不认编排标记() {
    let db = fresh("members-parent");
    let lead = db.create_session("D:/x").unwrap();
    let m = db.create_session("D:/x").unwrap();
    db.set_session_team(&m.id, Some(&lead.id), None).unwrap();
    db.rename_session(&m.id, "worker").unwrap();
    let got = db.get_session(&m.id).unwrap().unwrap();
    assert_eq!(got.title, "worker");
    assert_eq!(got.team_id, None);
    let members = db.list_member_sessions(&lead.id).unwrap();
    assert_eq!(
        members.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec![m.id.as_str()],
        "成员身份只看 parent_session_id"
    );
}

/// 列表排除成员子会话，`list_member_sessions` 按创建顺序给出。
#[test]
fn 会话列表不含成员子会话() {
    let db = fresh("list");
    let lead = db.create_session("D:/x").unwrap();
    let m1 = db.create_session("D:/x").unwrap();
    let m2 = db.create_session("D:/x").unwrap();
    db.set_session_team(&lead.id, None, Some("t")).unwrap();
    db.set_session_team(&m1.id, Some(&lead.id), Some("t"))
        .unwrap();
    db.set_session_team(&m2.id, Some(&lead.id), Some("t"))
        .unwrap();
    let listed: Vec<String> = db
        .list_sessions_with_runs()
        .unwrap()
        .into_iter()
        .map(|(s, _)| s.id)
        .collect();
    assert_eq!(listed, vec![lead.id.clone()], "成员子会话不进侧栏");
    let members = db.list_member_sessions(&lead.id).unwrap();
    assert_eq!(
        members.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec![m1.id.as_str(), m2.id.as_str()]
    );
    let got = db.get_session(&m1.id).unwrap().unwrap();
    assert_eq!(got.parent_session_id.as_deref(), Some(lead.id.as_str()));
    assert_eq!(got.team_id.as_deref(), Some("t"));
}
