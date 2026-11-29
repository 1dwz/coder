//! 角色端点：列出 / 选择 / 预览，一角色一份 Markdown。
//!
//! - `GET  /api/agents?session_id=` → `{ root, selected, session_selected?, locked?, agents[] }`
//! - `POST /api/agents/select`       → `{ selected }`
//! - `GET  /api/agents/:id/body`     → `{ id, name, description, body, source }`
//!
//! 带 `session_id` = 改这一条会话的绑定（会话已开口则 409）；不带 = 改新会话的默认值。
//! 两者分开写入：旧实现两条路径都先写全局，于是「在 A 会话里换个角色」会悄悄换掉以后
//! 所有新会话的身份。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct AgentsQuery {
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

fn row(role: &crate::roles::Role, selected: &str) -> serde_json::Value {
    serde_json::json!({
        "id": role.id,
        "name": role.name,
        "description": role.description,
        "selectable": true,
        "builtin": role.builtin,
        "default": role.id == selected,
        "source": role.source.as_ref().map(|p| p.to_string_lossy().to_string()),
    })
}

/// 内置默认也要出现在清单里：它是「没有角色文件时」的那个选择，不能只存在于回落逻辑里。
fn builtin_row(selected: &str) -> serde_json::Value {
    serde_json::json!({
        "id": crate::roles::DEFAULT_ID,
        "name": crate::roles::DEFAULT_NAME,
        "description": "内置默认身份；未选择其它角色、也没有工作区覆盖时生效。",
        "selectable": true,
        "builtin": true,
        "default": crate::roles::DEFAULT_ID == selected,
        "source": serde_json::Value::Null,
    })
}

pub(in crate::routes) async fn list_agents(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<AgentsQuery>,
) -> Response {
    let selected = crate::roles::selected_id(&state.db);
    let mut agents = vec![builtin_row(&selected)];
    agents.extend(crate::roles::list().iter().map(|r| row(r, &selected)));
    let mut body = serde_json::json!({
        "root": crate::roles::root().to_string_lossy().to_string(),
        "selected": selected,
        "agents": agents,
    });
    if let Some(sid) = q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match crate::session_roles::is_locked(&state.db, sid) {
            Ok(locked) => {
                if let Some(map) = body.as_object_mut() {
                    map.insert("locked".into(), serde_json::json!(locked));
                    map.insert(
                        "session_selected".into(),
                        serde_json::json!(crate::session_roles::effective(&state.db, sid)),
                    );
                }
            }
            Err(e) => tracing::warn!(session = %sid, "读取角色锁定状态失败: {e:#}"),
        }
    }
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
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
            Ok(None) => return super::respond::session_not_found(),
            Err(e) => return super::respond::server_err(e),
        }
        match crate::session_roles::is_locked(&state.db, sid) {
            Ok(false) => {}
            Ok(true) => {
                let bound = crate::session_roles::effective(&state.db, sid);
                return super::respond::error_response(
                    axum::http::StatusCode::CONFLICT,
                    format!("本会话已开始（角色：{bound}），不能切换角色；换角色请新建会话"),
                );
            }
            Err(e) => return super::respond::server_err(e),
        }
    }
    let selected = match crate::roles::selectable_id(&req.id) {
        Ok(id) => id,
        Err(e) => return super::respond::bad_request(e),
    };
    match sid {
        Some(sid) => {
            if let Err(e) = crate::session_roles::set(&state.db, sid, Some(&selected)) {
                return super::respond::server_err(e);
            }
        }
        None => {
            if let Err(e) = crate::roles::select(&state.db, &selected) {
                return super::respond::server_err(e);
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
    if id.trim() == crate::roles::DEFAULT_ID {
        return Json(serde_json::json!({
            "id": crate::roles::DEFAULT_ID,
            "name": crate::roles::DEFAULT_NAME,
            "description": "内置默认身份。",
            "builtin": true,
            "source": serde_json::Value::Null,
            "body": crate::prompt_builtin::DEFAULT_ROLE,
        }))
        .into_response();
    }
    let Some(role) = crate::roles::find(&id) else {
        return super::respond::error_response(
            axum::http::StatusCode::NOT_FOUND,
            format!("角色 {id} 不存在"),
        );
    };
    Json(serde_json::json!({
        "id": role.id,
        "name": role.name,
        "description": role.description,
        "builtin": false,
        "source": role.source.as_ref().map(|p| p.to_string_lossy().to_string()),
        "body": role.body,
    }))
    .into_response()
}
