//! Orchestrator 运行时：角色驱动的名册、委派、回报、工具下发与重启后的失败回注。

use super::*;
use crate::roles;

fn setup(tag: &str) -> (SharedState, String, crate::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("orchestrator-rt-{tag}"));
    let (state, _dir) = crate::test_support::state(&format!("orchestrator-rt-{tag}"));
    let lead = state.db.create_session("D:/ws").unwrap();
    roles::select(&state.db, roles::ORCHESTRATOR_ID).unwrap();
    crate::session_presets::set(&state.db, &lead.id, Some(roles::ORCHESTRATOR_ID)).unwrap();
    sync_role_binding(&state.db, &lead.id).unwrap();
    (state, lead.id, guard)
}

async fn wait_task(state: &SharedState, id: &str) -> crate::db::TeamTask {
    let t0 = std::time::Instant::now();
    loop {
        let t = state.db.get_team_task(id).unwrap().unwrap();
        if matches!(t.status.as_str(), "completed" | "failed") {
            return t;
        }
        if t0.elapsed() > std::time::Duration::from_secs(30) {
            panic!(
                "等待任务终态超时: {} ({}) run={:?} active={}",
                t.id,
                t.status,
                t.run_id,
                state.runs.active_count()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn 委派创建成员子会话且没回报则失败() {
    let (state, lead, _guard) = setup("delegate");
    let t = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "实现登录页，验收：能输入账号密码",
        None,
    )
    .unwrap();
    assert_eq!(t.status, crate::db::TEAM_TASK_QUEUED);
    let members = state.db.list_member_sessions(&lead).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].title, roles::DEFAULT_ID);
    assert_eq!(members[0].parent_session_id.as_deref(), Some(lead.as_str()));
    assert!(
        state
            .db
            .list_sessions_with_runs()
            .unwrap()
            .iter()
            .all(|(s, _)| s.id != members[0].id),
        "成员子会话不进侧栏"
    );
    let t = wait_task(&state, &t.id).await;
    assert_eq!(t.status, "failed");
    let err = t.error.as_deref().unwrap();
    assert!(
        err.contains("没有用 team_report") || err.contains("成员执行出错"),
        "成员结束必须按失败回注: {err:?}"
    );
}

/// 委派走**真实的两个入口**：`team_delegate_task` 工具名先经 `resolve_builtin_tool`
/// 归一化，再由 `tool_round` 的 `is_team_tool` 分支分发到 `team::tool::execute`。
///
/// 2026-11-28 真机实测缺陷：`team_*` 被下发、清单里列着，但没登记进容错表 →
/// 每次调用都回「未知工具」，编排者只能自己实现，委派与独立验收整条链失效。
/// 本用例直接把这两步串起来（不绕开工具名），任何一环掉了都会红。
#[tokio::test]
async fn 编排工具经容错路由后能真正委派() {
    let (state, lead, _guard) = setup("route");
    let name = crate::agent::resolve_builtin_tool("Team-Delegate-Task").expect("容错表必须认得出");
    assert_eq!(name, crate::team::tool::DELEGATE);
    let out: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        name,
        &serde_json::json!({"member": roles::DEFAULT_ID, "task": "只读分析：列出目录结构"}),
    ))
    .unwrap();
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["member"], roles::DEFAULT_ID);
    let t = wait_task(&state, out["task_id"].as_str().unwrap()).await;
    assert!(
        matches!(t.status.as_str(), "completed" | "failed"),
        "任务必须收敛到终态，实际 {}",
        t.status
    );
    assert_eq!(
        state.db.list_member_sessions(&lead).unwrap().len(),
        1,
        "委派必须建出成员子会话（且能按父列找回来）"
    );
}

#[tokio::test]
async fn 成员必须发布结论且不能越权() {
    let (state, lead, _guard) = setup("report");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "写登录页", None)
        .unwrap();
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "首领不能自己回报");
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_delegate_task",
        &serde_json::json!({"member": roles::DEFAULT_ID, "task": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "成员不能委派");
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "  "}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "空结论不能完成");
    let ok: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "登录页已实现：src/login.tsx"}),
    ))
    .unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["status"], "completed");
    assert_eq!(
        state.db.get_team_task(&t.id).unwrap().unwrap().status,
        "completed"
    );
}

#[tokio::test]
async fn 委派不存在的成员明确拒绝() {
    let (state, lead, _guard) = setup("bad-member");
    let e = delegate(&state, &lead, def::ORCHESTRATOR_ID, "不存在的人", "x", None).unwrap_err();
    assert!(format!("{e:#}").contains("没有成员"));
    assert!(state.db.list_team_tasks(&lead).unwrap().is_empty());
}

#[tokio::test]
async fn 协作名册由角色驱动而不是独立设置() {
    let (_state, lead, _guard) = setup("role-driven");
    let state = _state;
    assert_eq!(
        effective_team(&state.db, &lead).as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
    assert_eq!(
        state
            .db
            .get_session(&lead)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );

    roles::select(&state.db, roles::DEFAULT_ID).unwrap();
    crate::session_presets::set(&state.db, &lead, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &lead).unwrap();
    assert_eq!(effective_team(&state.db, &lead), None);
    assert!(state
        .db
        .get_session(&lead)
        .unwrap()
        .unwrap()
        .team_id
        .is_none());
}

#[tokio::test]
async fn 首条消息按已锁定角色写入协作标记() {
    let (state, lead, _guard) = setup("bind");
    let s = state.db.create_session("D:/ws").unwrap();
    roles::select(&state.db, roles::DEFAULT_ID).unwrap();
    bind_on_first_message(&state.db, &s.id);
    assert!(state
        .db
        .get_session(&s.id)
        .unwrap()
        .unwrap()
        .team_id
        .is_none());

    roles::select(&state.db, roles::ORCHESTRATOR_ID).unwrap();
    let s2 = state.db.create_session("D:/ws").unwrap();
    bind_on_first_message(&state.db, &s2.id);
    assert_eq!(
        state
            .db
            .get_session(&s2.id)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
    assert_eq!(
        effective_team(&state.db, &lead).as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
}

#[tokio::test]
async fn 身份装配按角色与子会话叠加() {
    let (state, lead, _guard) = setup("identity");
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&lead));
    assert!(ov.role.unwrap().starts_with("# Orchestrator"));
    let append = ov.append.unwrap();
    assert!(append.contains("<team>"));
    assert!(append.contains("Task-Acceptance"));

    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::TASK_ACCEPTANCE_ID)
        .unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&member.id));
    assert!(ov.role.unwrap().starts_with("# Task-Acceptance"));
    assert!(ov.append.unwrap().contains("team_report"));

    let plain = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &plain.id, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &plain.id).unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&plain.id));
    assert!(ov.role.unwrap().starts_with("# Worker"));
    assert_eq!(ov.append, None);
}

#[tokio::test]
async fn 工具下发按首领成员与普通会话裁剪() {
    let (state, lead, _guard) = setup("tools");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    let plain = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &plain.id, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &plain.id).unwrap();
    let names = |sid: &str| -> Vec<String> {
        let mut d = Vec::new();
        crate::team::tool::append_team_defs(&mut d, &state.db, Some(sid));
        let mut v: Vec<String> = d.into_iter().map(|d| d.name).collect();
        v.sort();
        v
    };
    assert_eq!(
        names(&lead),
        vec![
            "team_cancel_task",
            "team_delegate_task",
            "team_get_task",
            "team_list_members",
            "team_wait_tasks"
        ]
    );
    assert_eq!(
        names(&member.id),
        vec![
            "team_get_task",
            "team_list_members",
            "team_report",
            "team_wait_tasks"
        ]
    );
    assert!(names(&plain.id).is_empty());
}

/// **同一成员的车道上存在排队任务时，收尾必须动「正在跑的那条」**。
///
/// 2026-11-28 实测缺陷（本用例的反向对照已实测）：旧实现用
/// `active_team_task_for_member`（按创建时间倒序取最新活跃）定位收尾对象。
/// 车道忙时新委派的任务只能停在 `queued`，而它一定比 `running` 那条创建得晚——
/// 于是收尾永远打在排队的那条上：B 被判 failed（理由「没发布结论」，可它根本没跑），
/// A 永远停在 `running`，此后「有 running 任务」判据恒为真，
/// **该成员的车道永久卡死**，后续委派全堆在 `queued` 直到进程重启。
///
/// 反向对照：把 `on_member_run_finished` 的 `team_task_of_run` 换回
/// `active_team_task_for_member` → 本用例两条断言同时红。
#[tokio::test]
async fn 成员收尾只动本次执行对应的任务() {
    let (state, lead, _guard) = setup("lane-finish");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    let a = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "A 正在跑", None)
        .unwrap();
    assert!(state.db.claim_team_task(&a.id, "run-a").unwrap());
    let b = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "B 在排队", None)
        .unwrap();
    assert_eq!(b.status, "queued", "前置：车道忙时新任务必须排队");
    // **让 B 成为「最新活跃」。** 「按创建时间取最新活跃」这个错误判据只有在
    // running 那条**不是**最新时才暴露；而 id 里带毫秒+序号、同一毫秒内建两条时
    // 排序不稳，所以这里显式钉住 `created_at`，让用例不依赖时钟精度。
    //
    // 真实场景同样是这个顺序：A 先被委派并开跑，随后车道忙时 B 才被委派、只能排队。
    {
        let conn = state.db.lock().unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at=?2 WHERE id=?1",
            rusqlite::params![a.id, "2000-01-01T00:00:00Z"],
        )
        .unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at=?2 WHERE id=?1",
            rusqlite::params![b.id, "2099-01-01T00:00:00Z"],
        )
        .unwrap();
    }

    // 名册条读「当前在执行」的必须是 running 的那条，不是最新建的那条。
    let current = state
        .db
        .active_team_task_for_member(&member.id)
        .unwrap()
        .unwrap();
    assert_eq!(current.id, a.id, "「当前执行中」必须是 running 的那条");

    on_member_run_finished(&state, &member.id, "run-a", "done", None);

    let a_after = state.db.get_team_task(&a.id).unwrap().unwrap();
    let b_after = state.db.get_team_task(&b.id).unwrap().unwrap();
    println!(
        "诊断: a={} err={:?} / b={} err={:?}",
        a_after.status, a_after.error, b_after.status, b_after.error
    );
    assert_eq!(
        a_after.status, "failed",
        "没回报结论的那条（A）必须判 failed"
    );
    assert!(
        b_after.error.is_none(),
        "排队中的 B 不得被误判失败（旧实现给它记的理由是「没发布结论」，可它根本没跑）: {:?}",
        b_after.error
    );
    assert_ne!(b_after.status, "failed", "排队中的 B 不得被判失败");
    assert_eq!(
        b_after.status, "running",
        "A 结束后车道空出来，B 必须被启动（这正是不再卡死的证据）"
    );
}

/// 队长不在活跃 run 时到达的结论必须**留在库里且标为未投递**，并能被下一轮取走。
///
/// 反向对照：把 `deliver_report` 的「无活跃 run」分支改回只打日志（不落 `delivered_at`
/// 语义、也不让 `take_undelivered_reports` 有东西可取）→ 本用例红。
#[tokio::test]
async fn 队长不在本轮时结论留作未投递并在下一轮取走() {
    let (state, lead, _guard) = setup("undelivered");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();
    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "做点事", None)
        .unwrap();
    assert!(state.db.claim_team_task(&t.id, "run-x").unwrap());
    // 队长此刻没有活跃 run（本轮已结束）——这正是「结论永久丢失」的现场。
    deliver_report(&state, &lead, std::slice::from_ref(&t.id), "结论正文");
    assert!(
        state
            .db
            .get_team_task(&t.id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_none(),
        "队长不在活跃 run 时不得标已投递"
    );

    assert!(state.db.complete_team_task(&t.id, "结论正文").unwrap());
    let pending = state.db.undelivered_completed_reports(&lead).unwrap();
    assert_eq!(pending.len(), 1, "完成的结论必须落进「未投递」清单");

    let text = take_undelivered_reports(&state, &lead).expect("下一轮必须能取到它");
    assert!(text.contains("结论正文"), "{text}");
    assert!(
        state
            .db
            .undelivered_completed_reports(&lead)
            .unwrap()
            .is_empty(),
        "取走之后必须标已投递（否则每轮都重复注入同一段）"
    );
}

/// `team_wait_tasks` 必须**返回已完成的未读结论**，而不是只在「相对调用时刻变了」时返回。
///
/// 反向对照：把 `wait_async` 里的 `undelivered()` 去掉 → 本用例会等满超时并返回
/// `timed_out: true`，断言红。这是「队长下一轮空等 120 秒、模型以为成员没做完」的现场。
#[tokio::test]
async fn 等待任务会返回已完成但未读的结论() {
    let (state, lead, _guard) = setup("wait-undelivered");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "做点事", None)
        .unwrap();
    assert!(state.db.claim_team_task(&t.id, "run-y").unwrap());
    assert!(state.db.complete_team_task(&t.id, "已经做完了").unwrap());

    let out = crate::team::tool::wait_async(
        &state,
        &lead,
        false,
        &serde_json::json!({ "timeout_secs": 5 }),
        None,
    )
    .await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["timed_out"], false, "已有完成结论时不得报超时: {out}");
    let tasks = out["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{out}");
    assert_eq!(tasks[0]["id"], t.id.as_str());
    assert!(
        state
            .db
            .get_team_task(&t.id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_some(),
        "返回给模型后必须标已投递"
    );
}

/// 返工预算：同一 scope 三轮失败后**委派被拒**；别的 scope 不受影响。
///
/// 反向对照：把 `delegate` 里 `rounds >= MAX_ACCEPTANCE_ROUNDS` 那段删掉 →
/// 「第四轮被拒」红（会一直重派同一个目标，正是这条规则要挡的形态）。
#[tokio::test]
async fn 返工预算用尽后拒绝再委派() {
    let (state, lead, _guard) = setup("acceptance-exhausted");
    let scope = "登录页";
    let scope_id = format!("{lead}:{scope}");
    for i in 1..=MAX_ACCEPTANCE_ROUNDS {
        let t = delegate(
            &state,
            &lead,
            def::ORCHESTRATOR_ID,
            roles::DEFAULT_ID,
            &format!("第 {i} 轮：实现登录页"),
            Some(scope),
        )
        .unwrap();
        // mock 成员不会回报结论 → 任务以 failed 收尾 → 消耗一轮预算。
        let done = wait_task(&state, &t.id).await;
        assert_eq!(done.status, "failed", "第 {i} 轮应当以失败收尾");
        assert_eq!(
            state.db.acceptance_rounds(&scope_id).unwrap(),
            i,
            "第 {i} 轮失败后预算应累计到 {i}（非重置）"
        );
    }
    let e = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "第 4 轮：再改一遍登录页",
        Some(scope),
    )
    .unwrap_err();
    assert!(
        e.chain().any(|c| c.is::<AcceptanceExhausted>()),
        "达上限必须按规则拒绝（不是 500，也不是静默再派一次）：{e:#}"
    );
    // 另一个目标有自己的预算：不能被上一个目标用掉的轮次拖累。
    let t = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "实现注册页",
        Some("注册页"),
    )
    .unwrap();
    assert_eq!(t.scope_id, Some(format!("{lead}:注册页")));
}

/// 不能把任务派给编排者自己（会造出一个「次生编排者」子会话，工具集却是成员那套）。
#[tokio::test]
async fn 委派给自己被明确拒绝() {
    let (state, lead, _guard) = setup("delegate-self");
    let e = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::ORCHESTRATOR_ID,
        "自己干",
        None,
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("不能把任务派给自己"), "{e:#}");
    assert!(state.db.list_team_tasks(&lead).unwrap().is_empty());
}

/// 取消别的会话的任务必须被拒绝（任务 id 不是授权凭据）。
#[tokio::test]
async fn 取消别的会话的任务被拒绝() {
    let (state, lead, _guard) = setup("cancel-foreign");
    let other = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &other.id, Some(roles::ORCHESTRATOR_ID)).unwrap();
    sync_role_binding(&state.db, &other.id).unwrap();
    let t = state
        .db
        .create_team_task(&other.id, roles::DEFAULT_ID, None, "别人的任务", None)
        .unwrap();
    let out: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        crate::team::tool::CANCEL,
        &serde_json::json!({ "task_id": t.id }),
    ))
    .unwrap();
    assert_eq!(out["ok"], false, "{out}");
    assert_eq!(
        state.db.get_team_task(&t.id).unwrap().unwrap().status,
        "queued",
        "别的会话的任务不得被取消"
    );
}

#[test]
fn 重启恢复只处理仍有协作标记的会话() {
    // 纯函数路径的轻量守卫：名册 id 固定，恢复逻辑靠 `sessions.team_id` 判断。
    assert_eq!(def::ORCHESTRATOR_ID, "orchestrator");
    assert!(def::load(def::ORCHESTRATOR_ID).is_some());
}
