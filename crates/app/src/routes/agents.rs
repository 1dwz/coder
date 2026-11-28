//! 角色端点：内置角色 / 外部 Agents 的列表、选择、正文预览，以及会话维度的协作名册。
//!
//! - `GET  /api/agents`                 → `{ root, selected, agents[], locked? }`
//! - `POST /api/agents/select`          → `{ selected }`
//! - `GET  /api/agents/:id/body`        → `{ id, name, body, ... }`
//! - `GET  /api/sessions/:id/agents`    → 该会话的 Orchestrator 名册、成员状态与任务
//!
//! 角色是会话级事实：首条 user 消息落库后锁定，切换返回 409。`agent-option: false`
//! 的外部子代理与内置 Task-Acceptance 只能由 Orchestrator 委派，不能在这里被选为主代理。

use super::*;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct AgentsQuery {
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

pub(in crate::routes) async fn list_agents(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<AgentsQuery>,
) -> Response {
    let mut body = crate::roles::list_as_json(&state.db);
    if let Some(sid) = q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match crate::session_presets::is_locked(&state.db, sid) {
            Ok(locked) => {
                if let serde_json::Value::Object(map) = &mut body {
                    map.insert("locked".into(), serde_json::json!(locked));
                    map.insert(
                        "session_selected".into(),
                        serde_json::json!(crate::session_presets::effective(&state.db, sid)),
                    );
                }
            }
            Err(e) => tracing::warn!(session = %sid, "读取角色锁定状态失败: {e:#}"),
        }
    }
    Json(body).into_response()
}

#[derive(Deserialize)]
pub(in crate::routes) struct SelectAgentReq {
    #[serde(default)]
    pub(in crate::routes) id: String,
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

pub(in crate::routes) async fn select_agent(
    State(state): State<SharedState>,
    Json(req): Json<SelectAgentReq>,
) -> Response {
    let sid = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(sid) = sid {
        match state.db.get_session(sid) {
            Ok(Some(_)) => {}
            Ok(None) => return session_not_found(),
            Err(e) => return server_err(e),
        }
        match crate::session_presets::is_locked(&state.db, sid) {
            Ok(false) => {}
            Ok(true) => {
                // 409 文案要说「当初绑的是谁」：用户选过的 id 原样回显（哪怕它的
                // `Agents/` 文件后来被删），只有确实没绑定过时才回落到实际生效的角色。
                let bound = crate::session_presets::effective(&state.db, sid)
                    .or_else(|| crate::session_presets::get(&state.db, sid))
                    .unwrap_or_else(|| crate::roles::DEFAULT_ID.to_string());
                return error_response(
                    StatusCode::CONFLICT,
                    format!("本会话已开始（角色：{bound}），不能切换角色；换角色请新建会话"),
                );
            }
            Err(e) => return server_err(e),
        }
    }
    let selected = match crate::roles::selectable_id(&req.id) {
        Ok(id) => id,
        Err(e) => return bad_request(format!("{e:#}")),
    };
    // 作用域必须分开：带会话 = 只绑定这一条会话（全局默认保持不动）；不带 = 改全局默认。
    // 旧实现两条路径都先写全局，于是「在 A 会话里换个角色」会悄悄换掉以后所有新会话的身份。
    match sid {
        Some(sid) => {
            if let Err(e) = crate::session_presets::set(&state.db, sid, Some(&selected)) {
                return server_err(e);
            }
            if let Err(e) = crate::team::runtime::sync_role_binding(&state.db, sid) {
                return server_err(e);
            }
        }
        None => {
            if let Err(e) = crate::roles::select(&state.db, &selected) {
                return server_err(e);
            }
        }
    }
    tracing::info!(selected = %selected, session = ?sid, "已切换角色");
    Json(serde_json::json!({ "selected": selected })).into_response()
}

pub(in crate::routes) async fn agent_body(
    State(_state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(role) = crate::roles::find(&id) else {
        return not_found(format!("角色 {id} 不存在"));
    };
    Json(serde_json::json!({
        "id": role.id,
        "name": role.name,
        "description": role.description,
        "when_use": role.when_use,
        "selectable": role.selectable,
        "builtin": role.builtin,
        "source": role.source.map(|p| p.to_string_lossy().to_string()),
        "body": role.body,
    }))
    .into_response()
}

/// `GET /api/sessions/:id/agents`：Orchestrator 的名册（含忙碌状态）与任务列表。
pub(in crate::routes) async fn session_agents(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let session = match state.db.get_session(&id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    let leader_id = session
        .parent_session_id
        .clone()
        .unwrap_or_else(|| id.clone());
    let Some(team_id) = crate::team::runtime::effective_team(&state.db, &leader_id) else {
        return Json(serde_json::json!({ "team": null, "tasks": [], "members": [] }))
            .into_response();
    };
    let Some(team) = crate::team::def::load(&team_id) else {
        return Json(serde_json::json!({
            "team": null,
            "missing": team_id,
            "tasks": [],
            "members": [],
            "error": "Orchestrator 名册不可用",
        }))
        .into_response();
    };
    let tasks = match state.db.list_team_tasks(&leader_id) {
        Ok(t) => t,
        Err(e) => return server_err(e),
    };
    let members: Vec<serde_json::Value> = state
        .db
        .list_member_sessions(&leader_id)
        .unwrap_or_default()
        .into_iter()
        .map(|s| {
            // 读库失败**不能**塌成「这个成员空闲」：那会让名册条谎称没人在干活。
            // 用 `match` 分流，失败如实记日志（成员条退化成 idle 但日志里有原因）。
            let task = match state.db.active_team_task_for_member(&s.id) {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!(session = %s.id, "读成员当前任务失败: {e:#}");
                    None
                }
            };
            // 该成员**当前执行**的那个 run：前端据此显示「跑了多久」与「在干什么」。
            // 这比任务状态细一档：任务是「派了什么」，run 是「现在做到哪」。
            let run_id = task.as_ref().and_then(|t| t.run_id.clone());
            let phase = match run_id.as_deref() {
                Some(rid) => match state.db.get_run(rid) {
                    Ok(r) => r.and_then(|r| r.phase),
                    Err(e) => {
                        tracing::warn!(run = %rid, "读成员当前 run 失败: {e:#}");
                        None
                    }
                },
                None => None,
            };
            // 工具调用流水：从该 run 的事件日志**读时投影**（`Db::recent_tool_calls`）。
            //
            // 为什么不靠成员自己上报：`progress` 那一列是限频的一句话（「正在执行 X」），
            // 而用户要看的是「它到底动了哪些工具」。事件日志本来就是这次执行的权威记录，
            // 在这里折出最近若干条即可，不必再引入一条写路径与一份需要清理的副本。
            //
            // 读失败**不塌成「这个成员没调过工具」**：那会让面板谎称流水为空。如实记日志、
            // 流水为空，其余读数照常返回。
            let tool_calls = match run_id.as_deref() {
                Some(rid) => match state.db.recent_tool_calls(rid) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(run = %rid, "读成员工具调用流水失败: {e:#}");
                        Vec::new()
                    }
                },
                None => Vec::new(),
            };
            serde_json::json!({
                "id": s.title,
                "session_id": s.id,
                "status": task.as_ref().map(|t| t.status.as_str()).unwrap_or("idle"),
                "task_id": task.as_ref().map(|t| t.id.clone()),
                // v10：进度摘要与它写入的时刻（「多久没动静」由前端读时刻算，
                // 服务端不给相对时间——相对时间是读数，不是事实）。
                "progress": task.as_ref().and_then(|t| t.progress.clone()),
                "progress_at": task.as_ref().and_then(|t| t.progress_at.clone()),
                // 当前任务的创建时刻：前端据此算「这一项跑了多久」。
                "since": task.as_ref().map(|t| t.created_at.clone()),
                "run_phase": phase,
                // 成员当前 run 的 id：前端据此对齐「这条流水属于哪次执行」。
                "run_id": run_id,
                // 最近若干次工具调用（读时投影，见 `Db::recent_tool_calls`）。
                "tool_calls": tool_calls,
            })
        })
        .collect();
    // 「进行中 / 排队」的计数在这里一并给出：名册条顶部只用这两个数，
    // 让它从任务数组里自己 filter 会在任务多时白搬一遍正文。
    let running = tasks.iter().filter(|t| t.status == "running").count();
    let queued = tasks.iter().filter(|t| t.status == "queued").count();
    Json(serde_json::json!({
        "team": crate::team::def::to_json(&team_id, &team),
        "is_lead": session.parent_session_id.is_none(),
        "members": members,
        "counts": { "running": running, "queued": queued },
        "tasks": tasks.iter().map(|t| serde_json::json!({
            "id": t.id, "member": t.member_id, "status": t.status, "task": t.task,
            "result": t.result, "error": t.error, "progress": t.progress,
            "created_at": t.created_at, "updated_at": t.updated_at,
        })).collect::<Vec<_>>(),
    }))
    .into_response()
}
