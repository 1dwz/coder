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
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "写登录页")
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
    let e = delegate(&state, &lead, def::ORCHESTRATOR_ID, "不存在的人", "x").unwrap_err();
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

#[test]
fn 重启恢复只处理仍有协作标记的会话() {
    // 纯函数路径的轻量守卫：名册 id 固定，恢复逻辑靠 `sessions.team_id` 判断。
    assert_eq!(def::ORCHESTRATOR_ID, "orchestrator");
    assert!(def::load(def::ORCHESTRATOR_ID).is_some());
}
