//! 会话目标的 HTTP 面（`/api/sessions/:id/goal`）：读、执行 `/goal` 命令、清除。
//!
//! 语义归属：解析与状态迁移在 `crate::engine::goal`，这里只负责
//! 会话存在性（404）、错误分类（400/500）、以及 `Set` 建出 run 时回 **202**。
//!
//! 为什么 `POST` 带上**整条命令文本**而不是让前端拆成字段：`/goal pause` 与
//! `/goal pause everything and ship` 只差一个空格，命令词与目标正文的边界只有
//! 解析器知道。前端传原文、后端用同一个解析器（`goal::parse_command`），
//! 人机两个入口（composer 与 `/api/chat` 兜底）就不存在两套判定。

use super::*;

/// `POST /api/sessions/:id/goal` 的请求体。
#[derive(Deserialize)]
pub(in crate::api::routes) struct GoalCommandReq {
    /// 完整命令文本（`/goal ...`）。也接受裸参数（`pause` / `clear` / 目标正文），
    /// 便于非斜杠客户端直接调用。
    pub(in crate::api::routes) command: String,
    /// 可选：设置/恢复时覆盖 token 预算（正数；上限见设置项 `goal_max_token_budget`）。
    #[serde(default)]
    pub(in crate::api::routes) token_budget: Option<i64>,
}

/// 把裸参数归一成 `/goal <参数>`：解析器只认斜杠形式（它同时被 `/api/chat` 复用）。
fn normalize_command(raw: &str) -> String {
    let text = raw.trim();
    if crate::engine::goal::parse_command(text).is_some() {
        return text.to_string();
    }
    // 以 `/` 开头却不是合法 `/goal` 命令（如 `/goalpause`）：原样返回，让解析器拒绝。
    // 补前缀会把拼错的命令变成一个**目标正文**（`/goal /goalpause`），静默建出目标。
    if text.starts_with('/') {
        return text.to_string();
    }
    format!("/goal {text}")
}

/// 会话不存在 → 404；读库失败 → 500。三个 handler 共用的前置校验（口径见
/// [`super::respond::assert_session_exists`]，此处只是把 `Err` 直接变成返回值）。
fn require_session(state: &SharedState, id: &str) -> Option<Response> {
    super::respond::assert_session_exists(state, id)
        .err()
        .map(|boxed| *boxed)
}

/// `GET /api/sessions/:id/goal`：`{goal: {...} | null}`。
///
/// `goal:null` 是**事实**（这个会话还没设过目标），不是故障：前端据此隐藏目标条。
pub(in crate::api::routes) async fn get_goal(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    match state.db.session_goal(&id) {
        Ok(goal) => Json(serde_json::json!({ "goal": goal })).into_response(),
        Err(e) => server_err(e),
    }
}

/// `POST /api/sessions/:id/goal`：执行一条 `/goal` 命令。
///
/// 返回码：
/// - **202**：命令建出了一轮任务（`Set` 成功开跑），回 `{goal, run}`；
/// - **200**：纯状态命令（view/pause/resume/clear），回 `{goal, run:null}`；
/// - **400**：用户可纠正的错误（没有目标可暂停、正文过长、预算非法、功能已关闭）；
/// - **404**：会话不存在；**500**：宿主故障（读库失败）。
pub(in crate::api::routes) async fn goal_command(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<GoalCommandReq>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    let text = normalize_command(&req.command);
    let Some(command) = crate::engine::goal::parse_command(&text) else {
        return bad_request("不是有效的 /goal 命令：请用 `/goal <目标>`、`/goal pause`、`/goal resume`、`/goal clear` 或 `/goal view`");
    };
    match crate::engine::goal::engine::run_command(&state, &id, command, req.token_budget) {
        Ok(outcome) => {
            // Qoder `pFs`：`clear` / `pause` 的 info 行跟着命令自己的 handler 一起落到会话里
            // （重播、必显示），不依赖前端怎么解读响应体。
            if outcome.replay {
                if let Some(text) = &outcome.notice {
                    crate::engine::goal::engine::announce(&state, &id, text);
                }
            }
            let created = outcome.run.is_some();
            // `notice`：Qoder 斜杠命令的立即回执（`Goal set: …` / `Goal paused: …`）。
            // `replay`：Qoder `pFs` 重播（只有 clear / pause 走它），前端据此决定提示的呈现。
            let body = serde_json::json!({
                "goal": outcome.goal,
                "run": outcome.run,
                "notice": outcome.notice,
                "replay": outcome.replay,
            });
            if created {
                (StatusCode::ACCEPTED, Json(body)).into_response()
            } else {
                Json(body).into_response()
            }
        }
        Err(crate::engine::goal::engine::CommandError::Invalid(message)) => bad_request(message),
        Err(crate::engine::goal::engine::CommandError::Internal(message)) => {
            server_err(anyhow::anyhow!(message))
        }
    }
}

/// `DELETE /api/sessions/:id/goal`：清除目标（幂等：本来没有目标也返回 200）。
pub(in crate::api::routes) async fn clear_goal(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    match crate::engine::goal::engine::run_command(
        &state,
        &id,
        crate::engine::goal::Command::Clear,
        None,
    ) {
        Ok(outcome) => {
            // Qoder `pFs`：`/goal clear` 的 info 行是独立产物，与「有没有目标」无关——
            // 没有目标时 `clearGoal` 返回 false，但 `No active goal to clear.` 照样显示。
            if outcome.replay {
                if let Some(text) = &outcome.notice {
                    crate::engine::goal::engine::announce(&state, &id, text);
                }
            }
            Json(serde_json::json!({ "goal": serde_json::Value::Null })).into_response()
        }
        Err(crate::engine::goal::engine::CommandError::Invalid(message)) => bad_request(message),
        Err(crate::engine::goal::engine::CommandError::Internal(message)) => {
            server_err(anyhow::anyhow!(message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_command;

    /// 裸参数补上 `/goal ` 前缀；已经带前缀的原文不动（目标正文里的 `/goal` 不被二次包装）。
    #[test]
    fn 裸参数归一成斜杠命令() {
        assert_eq!(normalize_command("pause"), "/goal pause");
        assert_eq!(normalize_command("/goal clear"), "/goal clear");
        assert_eq!(
            normalize_command("/goal 把 p95 降到 120ms"),
            "/goal 把 p95 降到 120ms"
        );
    }

    /// 拼错的斜杠命令不能被补成「目标正文」——那是静默建出一个错目标。
    #[test]
    fn 拼错的斜杠命令原样拒绝() {
        assert_eq!(normalize_command("/goalpause"), "/goalpause");
        assert_eq!(
            crate::engine::goal::parse_command(&normalize_command("/goalpause")),
            None
        );
    }
}
