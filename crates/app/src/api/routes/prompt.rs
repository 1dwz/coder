//! 系统提示词预览（只读）。
//!
//! - `GET /api/prompt`：主 agent 的 system 全文 + 首轮上下文。
//!
//! 与真实运行**同源**：直接调 `agent::build_system_prompt`，不另写一份装配，避免
//! 「预览说一套、实际发一套」。

use axum::extract::{Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

#[derive(Deserialize)]
pub(super) struct PromptQuery {
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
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
        crate::engine::agent::touched_paths(&state, session_id, &cwd)
    };
    // 模型解析：**整份 Resolution 都要透出**，不能只取 `.model`。
    //
    // `problems` 是「这条绑定为什么没生效」的唯一出口（`settings::resolve_model` 在链上
    // 每个被跳过的名字处 push 一条：已删 / 已停用）。只取 `.model` 时，用户给会话绑了
    // 一个已删除的模型，预览看到的是「一切正常」，而真实运行会静默回落到默认模型——
    // 两条路径给出相反答案，且谁都不报错。
    //
    // 同一条判据的另一半在 `routes::settings::purpose_views`：它一直透出 `problems`。
    // 两处必须同构，否则「设置页说绑定失效、预览说没问题」成为常驻矛盾。
    //
    // 注意 `session_id` 为空时 `problems` 恒为空——不是「全都正常」，而是**会话级绑定
    // 压根没参与解析**（`Purpose::Chat { session_id: None }` 等价于纯默认模型）。这一点
    // 写在这里而不是塞进 `problems`：后者回答的是「你配的那条为什么没生效」，
    // 而「你没在预览某个会话」不是一条失效。
    let resolution = crate::config::settings::resolve_model(
        &state.db,
        crate::config::settings::Purpose::Chat {
            session_id: (!session_id.is_empty()).then_some(session_id),
        },
    );
    let model_identity = resolution.model.as_ref().map(|m| m.identity());
    let (system, context, sections) = crate::engine::agent::build_system_prompt(
        &cwd,
        &state,
        (!session_id.is_empty()).then_some(session_id),
        model_identity.as_ref(),
        &touched,
    )
    .await;
    // 角色来源：会话绑定 / 全局默认角色，或内置 Default（工作区身份文件已删除）。
    let role_source = crate::prompt::identity::role_source(
        &state.db,
        (!session_id.is_empty()).then_some(session_id),
    )
    .label();
    Json(serde_json::json!({
        "system": system,
        "context": context,
        // 各段体积（字符数）：他直接取自**同一次渲染**，不是在 `system` 字符串上重新
        // 切标签——两套口径迟早对不上，而这条读数存在的意义就是「这一轮比上一轮贵了没有」。
        // 各段之和恒等于 `system` 的字符数（门禁在 `routes::tests`）。
        "sections": sections,
        "role_source": role_source,
        // 生效模型来自哪一层（`session_override` / `default` / `first_available`）；
        // `null` = 当前没有任何可用模型（mock 模式）。
        "model_source": resolution.source,
        // 链条上**被跳过**的绑定（已删 / 已停用）。空数组 = 都生效了。
        // 必须透出：它是「我配的模型为什么没生效」的唯一答案，与设置页同源。
        "model_problems": resolution.problems,
    }))
    .into_response()
}
