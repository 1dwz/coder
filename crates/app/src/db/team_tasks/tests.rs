//! `team_tasks` 的判定口径。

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
        .create_team_task("lead", "dev", Some("m-dev"), "写登录页", None)
        .unwrap();
    assert_eq!(t.status, TEAM_TASK_QUEUED);
    assert!(
        db.claim_team_task(&t.id, "run-1").unwrap(),
        "queued 才能进 running"
    );
    assert!(
        !db.claim_team_task(&t.id, "run-2").unwrap(),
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
    let q = db.create_team_task("lead", "dev", None, "A", None).unwrap();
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
        !db.claim_team_task(&q.id, "r").unwrap(),
        "已取消的任务不得复活"
    );
    let r = db.create_team_task("lead", "dev", None, "B", None).unwrap();
    db.claim_team_task(&r.id, "run-9").unwrap();
    assert_eq!(
        db.cancel_team_task(&r.id).unwrap(),
        Some(Some("run-9".into()))
    );
    assert_eq!(db.cancel_team_task(&r.id).unwrap(), None, "已终态 → None");
    assert!(db.cancel_team_task("nope").is_err(), "不存在 → Err，不编造");
}

/// 一个成员一条车道：`active_team_task_for_member` 只返回**正在执行**的那条。
///
/// 反向对照（2026-11-28 实测）：把 SQL 改回 `ORDER BY created_at DESC` → 会返回刚建的
/// `queued` 那条，本用例红。这个错误曾导致收尾打在排队任务上、真正跑完的那条永远
/// `running`、车道永久卡死（见 `team::runtime::tests::成员收尾只动本次执行对应的任务`）。
#[test]
fn 成员车道优先返回正在执行的任务() {
    let db = fresh("lane");
    let a = db
        .create_team_task("lead", "dev", Some("m"), "A", None)
        .unwrap();
    assert_eq!(
        db.active_team_task_for_member("m").unwrap().unwrap().id,
        a.id
    );
    assert!(db.claim_team_task(&a.id, "run-a").unwrap());
    // 车道忙时新委派只能排队。**把 A 钉成较旧的、B 钉成较新的**：
    // 「按创建时间取最新活跃」这个错误判据只有在 running 那条不是最新时才暴露，
    // 而 id 带毫秒+序号，同一毫秒建两条时排序不稳——写死时刻让断言不依赖时钟精度。
    let b = db
        .create_team_task("lead", "dev", Some("m"), "B", None)
        .unwrap();
    assert_eq!(b.status, TEAM_TASK_QUEUED);
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at='2000-01-01T00:00:00Z' WHERE id=?1",
            [&a.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at='2099-01-01T00:00:00Z' WHERE id=?1",
            [&b.id],
        )
        .unwrap();
    }
    assert_eq!(
        db.active_team_task_for_member("m").unwrap().unwrap().id,
        a.id,
        "「当前执行」必须是 running 的那条，不是最新建的那条"
    );
    // 收尾判据是 run_id，与「最新活跃」无关。
    assert_eq!(
        db.team_task_of_run("run-a").unwrap().unwrap().id,
        a.id,
        "按 run 必须查到它承接的那条任务"
    );
    assert!(
        db.team_task_of_run("run-b").unwrap().is_none(),
        "B 还没有 run，按 run 查不到"
    );
    // 收尾只动 run-a 承接的那条：先按 run 查到任务，再判失败。
    let of_run = db.team_task_of_run("run-a").unwrap().unwrap();
    assert_eq!(of_run.id, a.id, "按 run 必须查到它承接的那条任务");
    assert!(db.fail_team_task(&of_run.id, "没发布结论").unwrap());
    assert_eq!(
        db.get_team_task(&a.id).unwrap().unwrap().status,
        TEAM_TASK_FAILED
    );
    assert_eq!(
        db.get_team_task(&b.id).unwrap().unwrap().status,
        TEAM_TASK_QUEUED,
        "排队的那条一个字都不能动"
    );
    db.complete_team_task(&b.id, "done").unwrap();
    assert!(db.active_team_task_for_member("m").unwrap().is_none());
}

/// 进度只写在活跃任务上；未投递结论按「队长会话」取，取走后不再重复。
#[test]
fn 进度写活跃任务且结论投递可标记() {
    let db = fresh("progress");
    let t = db
        .create_team_task("lead", "dev", Some("m"), "A", None)
        .unwrap();
    assert!(db.claim_team_task(&t.id, "run-g").unwrap());
    assert!(db
        .set_team_task_progress(&t.id, "正在执行 run_command")
        .unwrap());
    let got = db.get_team_task(&t.id).unwrap().unwrap();
    assert_eq!(got.progress.as_deref(), Some("正在执行 run_command"));
    assert!(
        got.progress_at.is_some(),
        "进度必须自带时刻，否则界面无法显示「多久没动静」"
    );
    assert!(db.complete_team_task(&t.id, "做完了").unwrap());
    assert!(
        !db.set_team_task_progress(&t.id, "还在跑").unwrap(),
        "终态任务不得再写进度（否则界面显示「已完成但还在跑」）"
    );

    let pending = db.undelivered_completed_reports("lead").unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, t.id);
    assert_eq!(
        db.mark_team_reports_delivered(std::slice::from_ref(&t.id))
            .unwrap(),
        1
    );
    assert!(db.undelivered_completed_reports("lead").unwrap().is_empty());
    assert_eq!(
        db.mark_team_reports_delivered(std::slice::from_ref(&t.id))
            .unwrap(),
        0,
        "重复标记不得把时刻改掉（幂等）"
    );
}

/// 有界性：活跃任务达上限拒绝（`TeamTaskFull`）；终态任务达上限时淘汰最老的。
///
/// 反向对照：删掉 `evict_finished_team_tasks_on` → 「总数回到上限内」红。
#[test]
fn 活跃达上限拒绝_终态超限淘汰最老() {
    let db = fresh("bounded");
    for i in 0..MAX_TASKS_PER_SESSION {
        db.create_team_task("lead", "dev", None, &format!("活跃{i}"), None)
            .unwrap();
    }
    let err = db
        .create_team_task("lead", "dev", None, "溢出", None)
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
    let extra = db
        .create_team_task("lead", "dev", None, "新的", None)
        .unwrap();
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

/// 重启恢复的**新语义**：`running` 的任务不再被标 failed，而是换绑到新 run 继续执行。
///
/// 反向对照：把 `recover_after_restart` 改回「批量标 failed」（旧实现
/// `fail_orphan_running_team_tasks`）→ 本用例红。旧语义下一次 `build.ps1` 部署就会把
/// 正在执行的成员任务全部作废，用户看到「重启后任务失败」并被迫重新委派。
#[test]
fn 续跑时任务换绑到新run且不标失败() {
    let db = fresh("rebind");
    let a = db.create_team_task("lead", "dev", None, "A", None).unwrap();
    assert!(db.claim_team_task(&a.id, "run-old").unwrap());
    // 旧 run 在重启后已不存在；新 run 起跑时把任务换绑过去。
    assert!(
        db.rebind_team_task_run(&a.id, "run-new").unwrap(),
        "running 的任务必须能换绑"
    );
    let t = db.get_team_task(&a.id).unwrap().unwrap();
    assert_eq!(t.status, TEAM_TASK_RUNNING, "续跑期间任务仍是 running");
    assert_eq!(t.run_id.as_deref(), Some("run-new"));
    assert!(t.error.is_none(), "续跑不得留下「宿主重启」的失败原因");
    // 收尾判据跟着换绑：按新 run 能查到任务，按旧 run 查不到。
    assert_eq!(db.team_task_of_run("run-new").unwrap().unwrap().id, a.id);
    assert!(db.team_task_of_run("run-old").unwrap().is_none());
    // 终态任务不得被一次续跑复活。
    assert!(db.complete_team_task(&a.id, "做完了").unwrap());
    assert!(!db.rebind_team_task_run(&a.id, "run-late").unwrap());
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
    db.create_team_task(&s.id, "dev", Some(&m.id), "A", None)
        .unwrap();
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
    assert!(db
        .create_team_task("lead", "dev", None, "   ", None)
        .is_err());
}

/// 认领把「时刻」与「执行」一起写下来：`claimed_at` 是这条事实唯一的可见读数。
///
/// 反向对照：把 `claim_team_task` 的 `claimed_at=?4` 去掉 → 「认领必须留下时刻」红。
#[test]
fn 认领记录时刻且不可重复认领() {
    let db = fresh("claim");
    let t = db
        .create_team_task("lead", "dev", Some("m"), "A", None)
        .unwrap();
    assert!(t.claimed_at.is_none(), "刚建出来的任务还没被认领");
    assert!(db.claim_team_task(&t.id, "run-1").unwrap());
    let got = db.get_team_task(&t.id).unwrap().unwrap();
    assert_eq!(got.status, TEAM_TASK_RUNNING);
    assert_eq!(got.run_id.as_deref(), Some("run-1"));
    assert!(got.claimed_at.is_some(), "认领必须留下时刻：{got:?}");
    assert!(
        !db.claim_team_task(&t.id, "run-2").unwrap(),
        "已被认领的任务不得被第二个执行抢走（并发调度的唯一防线）"
    );
}

/// **失败消耗返工预算**，取消不消耗，且不同 scope 各算各的。
///
/// 判据落在 `fail_team_task` 上而不是各个回报路径上：成员直接崩掉、没来得及回报时
/// 只有这条路径会跑——计数挂在回报上的话，最常见的那种失败永远不会消耗预算。
///
/// 反向对照：删掉 `fail_team_task` 里那段 `bump_rounds_on` → 「一次失败 = 一轮」红。
#[test]
fn 失败消耗返工预算而取消不消耗() {
    let db = fresh("budget");
    let scope = "lead:登录页";
    let a = db
        .create_team_task("lead", "dev", Some("m"), "第一轮", Some(scope))
        .unwrap();
    db.fail_team_task(&a.id, "没做完").unwrap();
    assert_eq!(db.acceptance_rounds(scope).unwrap(), 1, "一次失败 = 一轮");

    let b = db
        .create_team_task("lead", "dev", Some("m"), "第二轮", Some(scope))
        .unwrap();
    db.cancel_team_task(&b.id).unwrap();
    assert_eq!(
        db.acceptance_rounds(scope).unwrap(),
        1,
        "取消是队长的决定，不算一次失败的尝试"
    );

    let c = db
        .create_team_task("lead", "dev", Some("m"), "别的目标", Some("lead:注册页"))
        .unwrap();
    db.fail_team_task(&c.id, "也不顺").unwrap();
    assert_eq!(
        db.acceptance_rounds(scope).unwrap(),
        1,
        "另一个 scope 的失败不得消耗这个 scope 的预算"
    );
    assert_eq!(db.acceptance_rounds("lead:注册页").unwrap(), 1);

    // 没有 scope 的任务不进任何返工链。
    let d = db
        .create_team_task("lead", "dev", Some("m"), "一次性任务", None)
        .unwrap();
    db.fail_team_task(&d.id, "失败").unwrap();
    assert_eq!(
        db.acceptance_rounds(scope).unwrap(),
        1,
        "无 scope 的任务不消耗任何预算"
    );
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
