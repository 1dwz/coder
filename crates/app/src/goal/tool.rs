//! 目标的三个模型工具：`create_goal` / `update_goal` / `get_goal`。
//!
//! 语义逐条移植自 codex `ext/goal/src/spec.rs` 与 `tool.rs`：
//!
//! - `create_goal` 只应在用户/系统**显式要求**时调用，不从普通任务里推断目标；
//!   会话已有未完成目标时失败（把「替换」留给用户命令，模型无权顶掉进行中的目标）。
//! - `update_goal` 只能标记 `complete` / `blocked` / `paused`；恢复与预算/额度状态由
//!   用户或系统控制。`paused` 必须来自用户的明确要求。
//! - `get_goal` 无副作用，可并行。
//!
//! 结果形状（驼峰，与 codex 的 `GoalToolResponse` 一致）：
//! `{ ok, goal, remainingTokens, completionBudgetReport }`。目标为 `null` 时表示
//! 当前会话还没有目标（`get_goal` 的正常结果，不是错误）。

use crate::db::{self, GoalUpdate, SessionGoal};
use crate::state::SharedState;

pub const GET_GOAL_TOOL_NAME: &str = "get_goal";
pub const CREATE_GOAL_TOOL_NAME: &str = "create_goal";
pub const UPDATE_GOAL_TOOL_NAME: &str = "update_goal";

/// 三个工具名（装配、分发与测试共用的唯一清单）。
pub fn tool_names() -> [&'static str; 3] {
    [
        GET_GOAL_TOOL_NAME,
        CREATE_GOAL_TOOL_NAME,
        UPDATE_GOAL_TOOL_NAME,
    ]
}

/// 三个工具的定义（`create` / `update` 的说明逐字移植 codex，含 `blocked` 三轮门槛）。
pub fn tool_defs() -> Vec<common::ToolDef> {
    vec![
        common::ToolDef {
            name: GET_GOAL_TOOL_NAME.into(),
            description:
                "Get the current goal for this session, including status, budgets, token and \
                          elapsed-time usage, and remaining token budget."
                    .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        common::ToolDef {
            name: CREATE_GOAL_TOOL_NAME.into(),
            description: format!(
                "Create a goal only when explicitly requested by the user or system/developer \
                 instructions; do not infer goals from ordinary tasks.\n\
                 Set token_budget only when an explicit token budget is requested. Fails if an \
                 unfinished goal exists; use {UPDATE_GOAL_TOOL_NAME} only for status."
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "objective": {
                        "type": "string",
                        "description": "Required. The concrete objective to start pursuing. This starts a new active goal when no goal exists or replaces the current goal when it is complete."
                    },
                    "token_budget": {
                        "type": "integer",
                        "description": "Positive token budget for the new goal. Omit unless explicitly requested."
                    }
                },
                "required": ["objective"]
            }),
        },
        common::ToolDef {
            name: UPDATE_GOAL_TOOL_NAME.into(),
            description: ("Update the existing goal.\n\
                 Set status to `paused` only at the user's explicit request to pause this goal, \
                 never on your own initiative. Ask if unclear; a later resume revokes that \
                 request. Report the returned status and stop goal work. Budget limits take \
                 precedence over pausing.\n\
                 Set status to `complete` only when the objective has actually been achieved and \
                 no required work remains.\n\
                 Set status to `blocked` only when the same blocking condition has repeated for \
                 at least three consecutive goal turns, counting the original/user-triggered \
                 turn and any automatic continuations, and the agent cannot make meaningful \
                 progress without user input or an external-state change.\n\
                 If the user resumes a goal that was previously marked `blocked`, treat the \
                 resumed run as a fresh blocked audit. If the same blocking condition then \
                 repeats for at least three consecutive resumed goal turns, set status to \
                 `blocked` again.\n\
                 Once the blocked threshold is satisfied, do not keep reporting that you are \
                 still blocked while leaving the goal active; set status to `blocked`.\n\
                 Do not use `blocked` merely because the work is hard, slow, uncertain, \
                 incomplete, or would benefit from clarification.\n\
                 Do not mark a goal complete merely because its budget is nearly exhausted or \
                 because you are stopping work.\n\
                 You cannot use this tool to resume, budget-limit, or usage-limit a goal; those \
                 status changes are controlled by the user or system.\n\
                 When marking a budgeted goal achieved with status `complete`, report the final \
                 token usage from the tool result to the user.")
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["complete", "blocked", "paused"],
                        "description": "Required. `paused` requires an explicit user request. Set to `complete` only when the objective is achieved and no required work remains. Set to `blocked` only after the same blocking condition has recurred for at least three consecutive goal turns and the agent is at an impasse. After a previously blocked goal is resumed, the resumed run starts a fresh blocked audit."
                    }
                },
                "required": ["status"]
            }),
        },
    ]
}

/// 执行一个目标工具。
///
/// `sink` 用于把状态变化即时推给前端（目标条）并落进事件日志。
pub fn execute(
    state: &SharedState,
    session_id: &str,
    sink: &crate::runs::RunSink,
    tool: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    // 开关关闭时三个工具**不下发**；模型仍可能幻觉出调用（或旧轮次的调用被重放）。
    // 这里如实拒绝，而不是让一次「功能已关闭」的操作悄悄改库。
    if !super::enabled(&state.db) {
        return error(format!(
            "目标功能已关闭（设置项 {}）；打开后再试",
            super::ENABLED_KEY
        ));
    }
    match tool {
        GET_GOAL_TOOL_NAME => handle_get(state, session_id),
        CREATE_GOAL_TOOL_NAME => handle_create(state, session_id, sink, args),
        UPDATE_GOAL_TOOL_NAME => handle_update(state, session_id, sink, args),
        other => error(format!("未知目标工具: {other}")),
    }
}

fn handle_get(state: &SharedState, session_id: &str) -> serde_json::Value {
    match state.db.session_goal(session_id) {
        Ok(goal) => response(goal.as_ref(), ReportMode::Omit),
        Err(e) => error(format!("failed to read goal: {e}")),
    }
}

fn handle_create(
    state: &SharedState,
    session_id: &str,
    sink: &crate::runs::RunSink,
    args: &serde_json::Value,
) -> serde_json::Value {
    let objective = args
        .get("objective")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if let Err(e) = super::validate_objective(&objective) {
        return error(e);
    }
    let requested = match args.get("token_budget") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) => Some(n),
            None => return error("token_budget 必须是整数".to_string()),
        },
    };
    let max = super::max_token_budget(&state.db);
    // 与 codex 同口径：没显式给预算、但设置了上限时，用上限作为默认预算。
    let token_budget = requested.or(max);
    if let Err(e) = super::validate_budget(token_budget, max) {
        return error(e);
    }
    match state
        .db
        .insert_session_goal(session_id, &objective, token_budget)
    {
        Ok(Some(goal)) => {
            super::emit_updated(sink, Some(&goal));
            tracing::info!(session = %session_id, goal = %goal.goal_id, "模型新建了目标");
            response(Some(&goal), ReportMode::Omit)
        }
        Ok(None) => error(
            "cannot create a new goal because this session has an unfinished goal; complete the \
             existing goal first"
                .to_string(),
        ),
        Err(e) => error(format!("failed to create goal: {e}")),
    }
}

fn handle_update(
    state: &SharedState,
    session_id: &str,
    sink: &crate::runs::RunSink,
    args: &serde_json::Value,
) -> serde_json::Value {
    let status = match args.get("status").and_then(|v| v.as_str()).unwrap_or("") {
        "complete" => db::GOAL_STATUS_COMPLETE,
        "blocked" => db::GOAL_STATUS_BLOCKED,
        "paused" => db::GOAL_STATUS_PAUSED,
        _ => {
            return error(
                "update_goal can only mark the existing goal complete, blocked, or paused at the \
                 user's explicit request; resume, budget-limited, and usage-limited status \
                 changes are controlled by the user or system"
                    .to_string(),
            );
        }
    };
    // 读库失败不得冒充「没有目标」：同函数末尾的 `update_session_goal` 分支已把
    // `Err` 与 `Ok(None)` 分开（后者报「no goal」、前者报「failed to update」），
    // 这一处读取没跟上。压成「no goal」会让模型以为目标不存在，从而**新建一个目标**
    // 覆盖掉原有进度。
    let current = match state.db.session_goal(session_id) {
        Ok(Some(g)) => g,
        Ok(None) => {
            return error("cannot update goal because this session has no goal".to_string())
        }
        Err(e) => return error(format!("failed to read goal: {e}")),
    };
    match state.db.update_session_goal(
        session_id,
        GoalUpdate {
            objective: None,
            status: Some(status.to_string()),
            token_budget: None,
            expected_goal_id: Some(current.goal_id),
        },
    ) {
        Ok(Some(goal)) => {
            super::emit_updated(sink, Some(&goal));
            tracing::info!(session = %session_id, status = %goal.status, "模型更新了目标状态");
            response(
                Some(&goal),
                if status == db::GOAL_STATUS_COMPLETE {
                    ReportMode::Include
                } else {
                    ReportMode::Omit
                },
            )
        }
        Ok(None) => error("cannot update goal because this session has no goal".to_string()),
        Err(e) => error(format!("failed to update goal: {e}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportMode {
    Include,
    Omit,
}

/// 成功回执。`goal` 为 `None` 时是「当前没有目标」（`get_goal` 的正常结果）。
fn response(goal: Option<&SessionGoal>, report_mode: ReportMode) -> serde_json::Value {
    let remaining = goal.and_then(SessionGoal::remaining_tokens);
    let completion_budget_report = match report_mode {
        ReportMode::Include => goal
            .filter(|g| g.status == db::GOAL_STATUS_COMPLETE)
            .and_then(completion_budget_report),
        ReportMode::Omit => None,
    };
    serde_json::json!({
        "ok": true,
        "goal": goal.map(goal_json).unwrap_or(serde_json::Value::Null),
        "remainingTokens": remaining,
        "completionBudgetReport": completion_budget_report,
    })
}

fn goal_json(goal: &SessionGoal) -> serde_json::Value {
    serde_json::json!({
        "sessionId": goal.session_id,
        "goalId": goal.goal_id,
        "objective": goal.objective,
        "status": goal.status,
        "tokenBudget": goal.token_budget,
        "tokensUsed": goal.tokens_used,
        "timeUsedSeconds": goal.time_used_seconds,
        "createdAt": goal.created_at,
        "updatedAt": goal.updated_at,
    })
}

fn completion_budget_report(goal: &SessionGoal) -> Option<String> {
    if goal.token_budget.is_none() && goal.time_used_seconds <= 0 {
        return None;
    }
    Some(
        "Goal achieved. Report final usage from this tool result's structured goal fields. If \
         `goal.tokenBudget` is present, include token usage from `goal.tokensUsed` and \
         `goal.tokenBudget`. If `goal.timeUsedSeconds` is greater than 0, summarize elapsed time \
         in a concise, human-friendly form appropriate to the response language."
            .to_string(),
    )
}

fn error(message: String) -> serde_json::Value {
    serde_json::json!({ "ok": false, "error": message })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三个工具名必须与分发分支一一对应（改名漏一处会变成「未知目标工具」）。
    #[test]
    fn 工具名清单与定义一致() {
        let defs = tool_defs();
        let mut names: Vec<String> = defs.into_iter().map(|d| d.name).collect();
        names.sort();
        let mut expected: Vec<String> = tool_names().into_iter().map(str::to_string).collect();
        expected.sort();
        assert_eq!(names, expected);
    }

    /// `update_goal` 的参数 schema 只接受三个状态（`active` 会由模型自己设回来越权）。
    #[test]
    fn 更新工具只允许三个状态() {
        let def = tool_defs()
            .into_iter()
            .find(|d| d.name == UPDATE_GOAL_TOOL_NAME)
            .expect("update_goal 定义必须在");
        assert_eq!(
            def.parameters["properties"]["status"]["enum"],
            serde_json::json!(["complete", "blocked", "paused"])
        );
    }
}
