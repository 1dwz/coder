//! 角色端点：内置/外部列表、不可选角色拒绝、锁定会话拒绝、正文与会话名册。

use super::agents::{
    agent_body, list_agents, select_agent, session_agents, AgentsQuery, SelectAgentReq,
};
use super::*;

fn fixture(tag: &str) -> (SharedState, crate::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("routes-agents-{tag}"));
    let (state, _dir) = crate::test_support::state(&format!("routes-agents-{tag}"));
    (state, guard)
}

#[tokio::test]
async fn 列表包含内置与外部子代理且标出可选性() {
    let (state, _pin) = fixture("list");
    std::fs::create_dir_all(crate::roles::root()).unwrap();
    std::fs::write(
        crate::roles::root().join("scout.md"),
        "---\nname: Scout\ndescription: 调研\nwhen-use: 需要外部视角\nagent-option: false\n---\n正文\n",
    )
    .unwrap();
    let resp = list_agents(State(state), AxumQuery(AgentsQuery { session_id: None })).await;
    let v = crate::test_support::json_body(resp).await;
    assert_eq!(v["selected"], crate::roles::DEFAULT_ID);
    let agents = v["agents"].as_array().unwrap();
    let by_id = |id: &str| agents.iter().find(|a| a["id"] == id).unwrap();
    assert_eq!(by_id(crate::roles::DEFAULT_ID)["selectable"], true);
    assert_eq!(by_id(crate::roles::ORCHESTRATOR_ID)["selectable"], true);
    assert_eq!(by_id(crate::roles::TASK_ACCEPTANCE_ID)["selectable"], false);
    let scout = by_id("scout");
    assert_eq!(scout["when_use"], "需要外部视角");
    assert_eq!(scout["selectable"], false);
}

#[tokio::test]
async fn 不可选角色返回400() {
    let (state, _pin) = fixture("reject");
    let resp = select_agent(
        State(state),
        Json(SelectAgentReq {
            id: crate::roles::TASK_ACCEPTANCE_ID.into(),
            session_id: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn 已开始的会话拒绝切换() {
    let (state, _pin) = fixture("locked");
    let s = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .insert_message(&s.id, crate::db::NewMessage::user("开始"))
        .unwrap();
    let resp = select_agent(
        State(state),
        Json(SelectAgentReq {
            id: crate::roles::ORCHESTRATOR_ID.into(),
            session_id: Some(s.id),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn 切到orchestrator立即写入协作标记() {
    let (state, _pin) = fixture("orchestrator");
    let s = state.db.create_session("D:/ws").unwrap();
    let resp = select_agent(
        State(state.clone()),
        Json(SelectAgentReq {
            id: crate::roles::ORCHESTRATOR_ID.into(),
            session_id: Some(s.id.clone()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        state
            .db
            .get_session(&s.id)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(crate::team::def::ORCHESTRATOR_ID)
    );
}

/// 有会话时只绑定这一条会话，不得顺带改掉「新会话的默认角色」。
///
/// 2026-11-28 重设计：输入区删掉「协作」选择器后，角色是唯一入口；两种作用域
/// （本会话 / 全局默认）必须分开，否则「在 A 会话里换个角色」会悄悄改掉以后所有新会话。
#[tokio::test]
async fn 会话内切换不改全局默认() {
    let (state, _pin) = fixture("session-scope");
    crate::roles::select(&state.db, crate::roles::DEFAULT_ID).unwrap();
    let s = state.db.create_session("D:/ws").unwrap();
    let resp = select_agent(
        State(state.clone()),
        Json(SelectAgentReq {
            id: crate::roles::ORCHESTRATOR_ID.into(),
            session_id: Some(s.id.clone()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        crate::session_presets::effective(&state.db, &s.id).as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    assert_eq!(
        crate::roles::selected_id(&state.db),
        crate::roles::DEFAULT_ID,
        "会话内切换不得改全局默认"
    );
}

#[tokio::test]
async fn 无会话时改全局默认() {
    let (state, _pin) = fixture("global-scope");
    let resp = select_agent(
        State(state.clone()),
        Json(SelectAgentReq {
            id: crate::roles::ORCHESTRATOR_ID.into(),
            session_id: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        crate::roles::selected_id(&state.db),
        crate::roles::ORCHESTRATOR_ID
    );
}

#[tokio::test]
async fn 正文端点返回元数据且不含frontmatter() {
    let (state, _pin) = fixture("body");
    std::fs::create_dir_all(crate::roles::root()).unwrap();
    std::fs::write(
        crate::roles::root().join("scout.md"),
        "---\nname: Scout\ndescription: 调研\nwhen-use: 需要外部视角\n---\n# Scout\n\n只调研。\n",
    )
    .unwrap();
    let resp = agent_body(State(state), AxumPath("scout".into())).await;
    let v = crate::test_support::json_body(resp).await;
    assert_eq!(v["name"], "Scout");
    assert_eq!(v["when_use"], "需要外部视角");
    assert!(v["body"].as_str().unwrap().starts_with("# Scout"));
    assert!(!v["body"].as_str().unwrap().contains("when-use"));
}

#[tokio::test]
async fn 新建会话立即钉住当前默认角色并派生编排标记() {
    let (state, _pin) = fixture("new-session-bind");
    crate::roles::select(&state.db, crate::roles::ORCHESTRATOR_ID).unwrap();
    let s = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::bind_new_session(&state.db, &s.id).unwrap();
    crate::team::runtime::sync_role_binding(&state.db, &s.id).unwrap();
    assert_eq!(
        crate::session_presets::effective(&state.db, &s.id).as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID),
        "建会话那一刻的默认角色必须落成该会话的绑定"
    );
    assert_eq!(
        state
            .db
            .get_session(&s.id)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(crate::team::def::ORCHESTRATOR_ID),
        "绑定 Orchestrator 后立刻有编排标记"
    );
    // 之后再改全局默认，不影响已建会话（它已经钉住）。
    crate::roles::select(&state.db, crate::roles::DEFAULT_ID).unwrap();
    assert_eq!(
        crate::session_presets::effective(&state.db, &s.id).as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    // 未开口仍可切：显式选择写的是本条绑定，并同步编排标记。
    let resp = select_agent(
        State(state.clone()),
        Json(SelectAgentReq {
            id: crate::roles::DEFAULT_ID.into(),
            session_id: Some(s.id.clone()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(state.db.get_session(&s.id).unwrap().unwrap().team_id, None);
}

#[tokio::test]
async fn 会话名册端点返回内置协作成员() {
    let (state, _pin) = fixture("session");
    let lead = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &lead.id, Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    crate::team::runtime::sync_role_binding(&state.db, &lead.id).unwrap();
    let resp = session_agents(State(state), AxumPath(lead.id)).await;
    let v = crate::test_support::json_body(resp).await;
    assert_eq!(v["team"]["lead"], crate::roles::ORCHESTRATOR_ID);
    let members = v["team"]["members"].as_array().unwrap();
    assert!(members
        .iter()
        .any(|m| m["id"] == crate::roles::TASK_ACCEPTANCE_ID));
}
