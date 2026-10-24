//! 系统提示词预览（只读）。
//!
//! - `GET /api/prompt`：主 agent 的 system 全文 + 首轮上下文。
//! - `GET /api/prompt/preview?kind=agent&name=&cwd=|session_id=`：子代理类型的 system 全文。
//!
//! 与真实运行**同源**：直接调 `agent::build_system_prompt` /
//! `agent::build_system_prompt_with_override`，不另写一份装配，避免「预览说一套、实际发一套」。

use axum::extract::{Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;

#[derive(Deserialize)]
pub(super) struct PromptQuery {
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
    /// `agent`（缺省）；`main` 等价于 `GET /api/prompt`。
    #[serde(default)]
    pub(super) kind: String,
    #[serde(default)]
    pub(super) name: String,
}

/// `GET /api/prompt`：主 agent 的 system + 首轮上下文。
pub(super) async fn main_prompt(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<PromptQuery>,
) -> Response {
    let as_rules = super::RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    let cwd = match super::respond::resolve_query_cwd(&state, &as_rules) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let session_id = q.session_id.trim();
    // 规则 `globs` 档的命中依据要从**会话**的读写历史里取：预览带 session_id 时用真的，
    // 只给 cwd 时无历史可查（表现为 Glob 档只列介绍行，与一轮刚开头的真实行为一致）。
    let touched = if session_id.is_empty() {
        Vec::new()
    } else {
        crate::agent::touched_paths(&state, session_id, &cwd)
    };
    let model_identity = crate::settings::resolve_model(
        &state.db,
        crate::settings::Purpose::Chat {
            session_id: (!session_id.is_empty()).then_some(session_id),
        },
    )
    .model
    .map(|m| m.identity());
    let (system, context) = crate::agent::build_system_prompt(
        &cwd,
        &state,
        true,
        model_identity.as_ref(),
        None,
        &touched,
    )
    .await;
    // 角色来源：`null` = 内置默认；否则是生效的那个文件（`.coder/system.md` 优先于 `.pi/system.md`）。
    // 两个候选同时存在时只说「用了哪个」不够——用户会先怀疑自己的文件没被读到。
    let role_source = crate::identity::role_file(&cwd);
    Json(serde_json::json!({
        "system": system,
        "context": context,
        "role_source": role_source,
    }))
    .into_response()
}

/// `GET /api/prompt/preview?kind=agent&name=&cwd=|session_id=`：子代理类型预览。
pub(super) async fn preview(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<PromptQuery>,
) -> Response {
    let kind = q.kind.trim();
    if !kind.is_empty() && !kind.eq_ignore_ascii_case("agent") {
        return super::bad_request(format!(
            "未知 kind {kind:?}：只支持 agent（主 agent 预览请用 GET /api/prompt）"
        ));
    }
    let name = q.name.trim();
    if name.is_empty() {
        return super::bad_request("kind=agent 时必须提供 name（子代理类型名）");
    }
    let as_rules = super::RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    let cwd = match super::respond::resolve_query_cwd(&state, &as_rules) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let Some(a) = crate::agents::find(&cwd, name) else {
        return super::error_response(
            axum::http::StatusCode::NOT_FOUND,
            format!("未知子代理类型: {name}"),
        );
    };
    let session_id = q.session_id.trim();
    let model_identity = crate::settings::resolve_model(
        &state.db,
        crate::settings::Purpose::Subagent {
            agent_type: name,
            parent_session_id: session_id,
        },
    )
    .model
    .map(|m| m.identity());
    let tool_limit = if a.tools.is_empty() {
        None
    } else {
        Some(a.tools.as_slice())
    };
    let touched = if session_id.is_empty() {
        Vec::new()
    } else {
        crate::agent::touched_paths(&state, session_id, &cwd)
    };
    let (system, context) = crate::agent::build_system_prompt_with_override(
        &cwd,
        &state,
        false,
        model_identity.as_ref(),
        Some(a.instructions.as_str()),
        tool_limit,
        &touched,
    )
    .await;
    Json(serde_json::json!({ "system": system, "context": context })).into_response()
}
