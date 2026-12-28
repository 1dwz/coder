//! 会话目标的 HTTP 面（`/api/sessions/:id/goal`）：读快照 + 历史卡片、执行 `/goal` 命令、清除。
//!
//! 语义归属：解析与回执文案在 `engine::goal::command`，状态迁移与持久化在
//! `engine::goal::runtime`（`GoalService::dispatch`）；这里只负责会话存在性（404）、
//! 错误分类（400/500）与响应体形状。
//!
//! 响应体形状（前端 `GoalView`）：
//! - `GET` → `{ snapshot: GoalSnapshotV2, cards: GoalCard[] }`
//! - `POST` → `{ snapshot, cards, notice }`（`notice` 是 `format_goal_state` 的命令回执）
//! - `DELETE` → `{ snapshot, cards }`（幂等：本来没有目标也 200）

use super::*;

use crate::engine::goal::command::{
    format_goal_state, parse_goal_command, plan_goal_control, GoalCommandPlan, ParsedGoalCommand,
};
use crate::engine::goal::runtime::GoalRuntimeError;
use crate::engine::goal::{goal_cards, service, GoalControlRequest};

/// `POST /api/sessions/:id/goal` 的请求体。
#[derive(Deserialize)]
pub(in crate::api::routes) struct GoalCommandReq {
    /// 完整命令文本（`/goal ...`，或裸参数 / 裸目标正文）。
    pub(in crate::api::routes) command: String,
}

/// 这行输入是不是一条 `/goal` 命令（斜杠形式：`/goal` 后必须跟空白或结束）。
///
/// `/goalpause` 不是命令（上游斜杠命令框架也只认整词）；不这样判会把拼错的命令
/// 当成一段目标正文静默建出目标。
pub(in crate::api::routes) fn is_goal_command_line(text: &str) -> bool {
    let text = text.trim_start();
    let Some(head) = text.get(.."/goal".len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case("/goal") {
        return false;
    }
    // 前缀字节全 ASCII ⇒ 切点必然是字符边界。
    match text["/goal".len()..].chars().next() {
        None => true,
        Some(next) => next.is_whitespace(),
    }
}

/// 会话不存在 → 404；读库失败 → 500。三个 handler 共用的前置校验。
fn require_session(state: &SharedState, id: &str) -> Option<Response> {
    super::respond::assert_session_exists(state, id)
        .err()
        .map(|boxed| *boxed)
}

/// 目标运行时错误 → HTTP：版本冲突 / 非法转移是客户端可纠正的 400；持久化不可用 / 内部
/// 错误是 500（不得把服务端故障说成「改改输入」）。
fn goal_error(error: GoalRuntimeError) -> Response {
    let message = error.message();
    match error {
        GoalRuntimeError::Conflict(_) | GoalRuntimeError::InvalidTransition(_, _) => {
            bad_request(message)
        }
        GoalRuntimeError::PersistenceUnavailable(_) | GoalRuntimeError::Internal(_) => {
            server_err(anyhow::anyhow!(message))
        }
    }
}

/// `GET /api/sessions/:id/goal`：`{snapshot, cards}`。
///
/// 没有目标时 `snapshot.goal = null`（是事实，不是故障）：前端据此隐藏目标条。
pub(in crate::api::routes) async fn get_goal(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    let snapshot = match service(&state).get_snapshot(&state, &id) {
        Ok(snapshot) => snapshot,
        Err(error) => return goal_error(error),
    };
    Json(serde_json::json!({
        "snapshot": snapshot,
        "cards": goal_cards(&state, &id),
    }))
    .into_response()
}

/// 执行一条 `/goal` 命令（`POST /api/sessions/:id/goal` 与 `/api/chat` 兜底入口共用）。
///
/// 命令完成后**再把宿主绑上**：`dispatch` 里排的续跑在宿主未绑时会挂在
/// `continuation_queued` 上，随后这次 `bind_host` 立刻把它放出来（目标仍 active 时
/// 开第一轮续跑）；反过来先绑会在 Replace 场景下替**旧目标**先排一轮续跑。
pub(in crate::api::routes) fn run_goal_command(
    state: &SharedState,
    id: &str,
    command_text: &str,
) -> Response {
    let parsed = parse_goal_command(command_text);
    // 总开关关闭：只拒「设置 / 改写 / 恢复」这类会起自动续跑的动作；status / pause / clear
    // 必须始终可用——把开关关掉不能变成「目标停不下来」。
    if !crate::engine::goal::settings::goal_enabled(&state.db)
        && matches!(
            &parsed,
            ParsedGoalCommand::Set(_) | ParsedGoalCommand::Edit(_) | ParsedGoalCommand::Resume
        )
    {
        return bad_request(
            "目标功能已关闭（设置项 goal_enabled）：请先在设置中开启，再使用 /goal <objective>、/goal edit、/goal resume",
        );
    }
    let snapshot = match service(state).get_snapshot(state, id) {
        Ok(snapshot) => snapshot,
        Err(error) => return goal_error(error),
    };
    let (snapshot, cleared) = match plan_goal_control(&parsed, &snapshot) {
        GoalCommandPlan::Status => (snapshot, false),
        GoalCommandPlan::SnapshotOnly => (snapshot, true),
        GoalCommandPlan::Error(message) => return bad_request(message),
        GoalCommandPlan::Request(request) => {
            match service(state).dispatch(state, id, request, false) {
                Ok(response) => (
                    response.snapshot,
                    matches!(parsed, ParsedGoalCommand::Clear),
                ),
                Err(error) => return goal_error(error),
            }
        }
    };
    crate::engine::agent::goal_host::bind_host(state, id);
    let notice = format_goal_state(&snapshot, cleared);
    Json(serde_json::json!({
        "snapshot": snapshot,
        "cards": goal_cards(state, id),
        "notice": notice,
    }))
    .into_response()
}

/// `POST /api/sessions/:id/goal`：执行一条 `/goal` 命令。
pub(in crate::api::routes) async fn goal_command(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<GoalCommandReq>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    run_goal_command(&state, &id, &req.command)
}

/// `DELETE /api/sessions/:id/goal`：清除目标（幂等：本来没有目标也返回 200）。
pub(in crate::api::routes) async fn clear_goal(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = require_session(&state, &id) {
        return resp;
    }
    let snapshot = match service(&state).get_snapshot(&state, &id) {
        Ok(snapshot) => snapshot,
        Err(error) => return goal_error(error),
    };
    let snapshot = match snapshot.goal.as_ref() {
        Some(goal) => {
            let request = GoalControlRequest::Clear {
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: goal.revision,
            };
            match service(&state).dispatch(&state, &id, request, false) {
                Ok(response) => response.snapshot,
                Err(error) => return goal_error(error),
            }
        }
        None => snapshot,
    };
    Json(serde_json::json!({
        "snapshot": snapshot,
        "cards": goal_cards(&state, &id),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::is_goal_command_line;

    /// 斜杠命令只认 `/goal` 整词（后跟空白或结束）；拼错的 `/goalpause` 不是命令，
    /// 否则它会被解析成一段目标正文静默建出目标。
    #[test]
    fn 目标命令判据只认整词前缀() {
        assert!(is_goal_command_line("/goal"));
        assert!(is_goal_command_line("/goal set 把 p95 降到 120ms"));
        assert!(is_goal_command_line("  /GOAL pause"));
        assert!(!is_goal_command_line("/goalpause"));
        assert!(!is_goal_command_line("/other"));
        assert!(!is_goal_command_line("普通消息"));
    }
}
