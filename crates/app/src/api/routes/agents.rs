//! 角色端点：列出 / 选择 / 预览，一角色一份 Markdown。
//!
//! - `GET  /api/agents?session_id=` → `{ root, selected, session_selected?, locked?, agents[] }`
//! - `POST /api/agents/select`       → `{ selected }`
//! - `GET  /api/agents/:id/body`     → `{ id, name, description, when_to_use, groups, body, source }`
//! - `POST /api/agents/import`       → `{ imported[], overwritten[] }`（Zoo-Code `customModes`）
//! - `GET  /api/agents/:id/export`   → `{ id, filename, yaml }`（可迁移的单模式 YAML）
//! - `DELETE /api/agents/:id`        → `{ deleted }`（只收外部角色）
//!
//! 带 `session_id` = 改这一条会话的绑定（会话已开口则 409）；不带 = 改新会话的默认值。
//! 两者分开写入：旧实现两条路径都先写全局，于是「在 A 会话里换个角色」会悄悄换掉以后
//! 所有新会话的身份。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

#[derive(Debug, Default, Deserialize)]
pub(in crate::api::routes) struct AgentsQuery {
    #[serde(default)]
    pub(in crate::api::routes) session_id: Option<String>,
}

fn row(role: &crate::prompt::roles::Role, selected: &str) -> serde_json::Value {
    serde_json::json!({
        "id": role.id,
        "name": role.name,
        "description": role.description,
        // 完整的 Zoo-Code `whenToUse`：设置页只放一行，但前端/调试接口需要能拿到全文。
        "when_to_use": role.when_to_use,
        // 能力组（`read` / `edit` / `command` / `mcp` / `modes` / `ask`）。
        // `groups_declared=false` 才是「不限制」；显式 `groups: []` 是「没有工作区能力」。
        "groups": role.groups.iter().map(|g| g.as_str()).collect::<Vec<_>>(),
        "groups_declared": role.groups_declared,
        // Zoo-Code `allowedMcpServers`：null = 全部，[] = 一个都不允许。
        "allowed_mcp_servers": role.allowed_mcp_servers,
        // Zoo-Code `fileRegex`：只限制 `edit` 的目标路径。
        "file_restrictions": role.file_restrictions.iter().map(|r| serde_json::json!({
            "group": r.group.as_str(),
            "regex": r.regex,
            "description": r.description,
        })).collect::<Vec<_>>(),
        // `selectable` = 「能在新建会话 / 默认角色里选」，与 `entry` 同一个事实（两字留给旧前端）。
        // 审查 / 研究角色**不是入口**——它们靠派发进入，出现在下拉里只会让用户选一个
        // 「只能看」的身份去写代码。
        "selectable": role.entry,
        "entry": role.entry,
        "dispatchable": role.dispatchable,
        "builtin": role.builtin,
        "default": role.id == selected,
        "source": role.source.as_ref().map(|p| p.to_string_lossy().to_string()),
    })
}

pub(in crate::api::routes) async fn list_agents(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<AgentsQuery>,
) -> Response {
    let selected = match crate::prompt::roles::selected_id_checked(&state.db) {
        Ok(v) => v,
        Err(e) => return super::respond::server_err(e),
    };
    // 内置角色池已在 `roles::list()` 里（含内置默认 `coder`，它曾经在这里单独拼一行——
    // 两处拼同一行会让「内置 Default」与「用户角色」的字段集合由两个作者维护）。
    let agents: Vec<serde_json::Value> = crate::prompt::roles::list()
        .iter()
        .map(|r| row(r, &selected))
        .collect();
    let mut body = serde_json::json!({
        "root": crate::prompt::roles::root().to_string_lossy().to_string(),
        "selected": selected,
        "agents": agents,
    });
    if let Some(sid) = q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // 先把「会话不存在」(404) 与「读库失败」(500) 分开：旧实现不查存在性，
        // 并对 is_locked 的 Err 只 warn 后照回 200，前端把已锁会话显示成可切换。
        match state.db.get_session(sid) {
            Ok(Some(_)) => {}
            Ok(None) => return super::respond::session_not_found(),
            Err(e) => return super::respond::server_err(e),
        }
        match crate::config::session_roles::is_locked(&state.db, sid) {
            Ok(locked) => {
                if let Some(map) = body.as_object_mut() {
                    map.insert("locked".into(), serde_json::json!(locked));
                    map.insert(
                        "session_selected".into(),
                        serde_json::json!(crate::config::session_roles::effective(&state.db, sid)),
                    );
                }
            }
            Err(e) => return super::respond::server_err(e),
        }
    }
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
pub(in crate::api::routes) struct SelectAgentReq {
    #[serde(default)]
    pub(in crate::api::routes) id: String,
    #[serde(default)]
    pub(in crate::api::routes) session_id: Option<String>,
}

pub(in crate::api::routes) async fn select_agent(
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
        match crate::config::session_roles::is_locked(&state.db, sid) {
            Ok(false) => {}
            Ok(true) => {
                let bound = crate::config::session_roles::effective(&state.db, sid);
                return super::respond::error_response(
                    axum::http::StatusCode::CONFLICT,
                    format!("本会话已开始（角色：{bound}），不能切换角色；换角色请新建会话"),
                );
            }
            Err(e) => return super::respond::server_err(e),
        }
    }
    let selected = match crate::prompt::roles::selectable_id(&req.id) {
        Ok(id) => id,
        Err(e) => return super::respond::bad_request(e),
    };
    match sid {
        Some(sid) => {
            if let Err(e) = crate::config::session_roles::set(&state.db, sid, Some(&selected)) {
                return super::respond::server_err(e);
            }
        }
        None => {
            if let Err(e) = crate::prompt::roles::select(&state.db, &selected) {
                return super::respond::server_err(e);
            }
        }
    }
    tracing::info!(selected = %selected, session = ?sid, "已切换角色");
    Json(serde_json::json!({ "selected": selected })).into_response()
}

pub(in crate::api::routes) async fn agent_body(
    State(_state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(role) = crate::prompt::roles::find(&id) else {
        return super::respond::error_response(
            axum::http::StatusCode::NOT_FOUND,
            format!("角色 {id} 不存在"),
        );
    };
    Json(serde_json::json!({
        "id": role.id,
        "name": role.name,
        "description": role.description,
        "when_to_use": role.when_to_use,
        "groups": role.groups.iter().map(|g| g.as_str()).collect::<Vec<_>>(),
        "groups_declared": role.groups_declared,
        "allowed_mcp_servers": role.allowed_mcp_servers,
        "file_restrictions": role.file_restrictions.iter().map(|r| serde_json::json!({
            "group": r.group.as_str(),
            "regex": r.regex,
            "description": r.description,
        })).collect::<Vec<_>>(),
        // 以前这里对非默认角色硬编码 `false`：内置 `reviewer` 的正文页于是会说
        // 「不是内置」——两个字段各写一份判断，漂移时界面自洽而事实错。
        "builtin": role.builtin,
        "entry": role.entry,
        "selectable": role.entry,
        "source": role.source.as_ref().map(|p| p.to_string_lossy().to_string()),
        "body": role.body,
    }))
    .into_response()
}

/// 生命周期错误 → HTTP 状态。分类住 `roles::ManageError`，路由不重新判断。
fn manage_error(e: crate::prompt::roles::ManageError) -> Response {
    let status = match &e {
        crate::prompt::roles::ManageError::Invalid(_) => StatusCode::BAD_REQUEST,
        crate::prompt::roles::ManageError::Conflict(_) => StatusCode::CONFLICT,
        crate::prompt::roles::ManageError::Forbidden(_) => StatusCode::FORBIDDEN,
        crate::prompt::roles::ManageError::NotFound(_) => StatusCode::NOT_FOUND,
        crate::prompt::roles::ManageError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    super::respond::error_response(status, e.message().to_string())
}

#[derive(Debug, Deserialize)]
pub(in crate::api::routes) struct ImportAgentsReq {
    #[serde(default)]
    pub(in crate::api::routes) yaml: String,
    #[serde(default)]
    pub(in crate::api::routes) overwrite: bool,
}

pub(in crate::api::routes) async fn import_agents(Json(req): Json<ImportAgentsReq>) -> Response {
    match crate::prompt::roles::import_yaml(&req.yaml, req.overwrite) {
        Ok(r) => Json(serde_json::json!({
            "imported": r.imported,
            "overwritten": r.overwritten,
        }))
        .into_response(),
        Err(e) => manage_error(e),
    }
}

pub(in crate::api::routes) async fn export_agent(AxumPath(id): AxumPath<String>) -> Response {
    let Some(role) = crate::prompt::roles::find(&id) else {
        return super::respond::error_response(StatusCode::NOT_FOUND, format!("角色 {id} 不存在"));
    };
    Json(serde_json::json!({
        "id": role.id.clone(),
        "filename": format!("{}.yaml", role.id),
        "yaml": crate::prompt::roles::export_yaml(&role),
    }))
    .into_response()
}

pub(in crate::api::routes) async fn delete_agent(AxumPath(id): AxumPath<String>) -> Response {
    match crate::prompt::roles::delete_user(&id) {
        Ok(()) => Json(serde_json::json!({ "deleted": id })).into_response(),
        Err(e) => manage_error(e),
    }
}
