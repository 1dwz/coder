//! 目标的三个模型工具：\`get_goal\` / \`create_goal\` / \`update_goal\`（Qoder 的 \`djn\`/\`gjn\`/\`fjn\`）。
//!
//! 描述、参数 schema、回执文本**逐字**来自 Qoder CN 0.5.18（原文见
//! \`docs/DESIGN-goal-qoder.md\` §1.9）。语义：
//!
//! - \`create_goal\`：只在用户/系统**显式要求**时调用；已有未完成目标时失败；
//!   已有 \`complete\` 目标时**先删再建**（Qoder \`clearGoal({reason:"completed"})\`）。
//! - \`update_goal\`：只接受 \`complete\` / \`blocked\`。\`blocked\` 只对 active 生效；
//!   \`complete\` 对任意状态直接改（Qoder \`setGoal({status:"complete"})\`）。
//!   **恢复不是模型的事**（参数 schema 里根本没有这个取值）。
//! - \`get_goal\`：只读；没有目标时回 \`No active goal.\`（不是错误）。
//!
//! 与 Qoder 的差异只有一处（宿主差异）：工具执行后本仓会主动 \`continueGoalIfIdle\`
//! （Qoder 由 SDK 层在 \`set_goal\` 之后调用）。工具在 run 内执行，此时本 run 正活跃，
//! 这次调用只会如实落空；真正的续跑由本轮收尾后的 Stop 判定接管。

use serde_json::json;

use crate::engine::runs::RunSink;
use crate::platform::db::{self, SessionGoal};
use crate::platform::state::SharedState;

use super::manager::{self, Origin};

pub const GET_GOAL_TOOL_NAME: &str = "get_goal";
pub const CREATE_GOAL_TOOL_NAME: &str = "create_goal";
pub const UPDATE_GOAL_TOOL_NAME: &str = "update_goal";

/// 工具回执原文（Qoder `Lko`；`docs/goal-templates.json` 的 `tool_ack_*` 键由 `工具回执逐字等于原文` 校验）。
pub const ACK_NO_GOAL: &str = "No active goal.";
pub const ACK_CREATE_EXISTS: &str = "cannot create a new goal because this thread already has a goal; use UpdateGoal only when the existing goal is complete";
pub const ACK_UPDATE_NO_GOAL: &str = "Error: No active goal to update.";
pub const ACK_BLOCKED_NOTE: &str = "The goal loop is halted. Report the blocker to the user and stop; the user can revive the goal with /goal resume.";
pub const ACK_BLOCK_FAILED: &str =
    "Error: Goal is not in active state and cannot be marked blocked.";
pub const ACK_BAD_STATUS: &str = "Error: Only \"complete\" or \"blocked\" status is allowed.";
/// 三个工具名的唯一清单（装配 / 分发 / 测试共用）。
pub fn tool_names() -> [&'static str; 3] {
    [
        GET_GOAL_TOOL_NAME,
        CREATE_GOAL_TOOL_NAME,
        UPDATE_GOAL_TOOL_NAME,
    ]
}

const GET_DESCRIPTION: &str =
    "Retrieve the current active goal, including its objective, status, and turn usage.";

const CREATE_DESCRIPTION: &str = "Create a goal only when explicitly requested by the user or system/developer instructions; do not infer goals from ordinary tasks. Set max_turns only when an explicit turn budget is requested. Do NOT call this when a goal already exists — a goal set via /goal is already registered and is surfaced to you in a goal system-reminder. Fails if a non-completed goal already exists.";

const UPDATE_DESCRIPTION: &str = "Update the current goal status. Set to \"complete\" only when the objective is achieved and no required work remains. Set to \"blocked\" only after the same blocking condition has recurred for at least three consecutive goal turns and you cannot make meaningful progress without user input or an external-state change; after a previously blocked goal is resumed, the resumed run starts a fresh blocked audit. Resuming a stopped goal is the user's job — never try to revive it yourself.";

/// 三个工具定义（描述与 schema 逐字来自 Qoder \`cjn\` / \`ljn\` / \`ujn\`）。
pub fn tool_defs() -> Vec<crate::contracts::ToolDef> {
    vec![
        crate::contracts::ToolDef {
            name: GET_GOAL_TOOL_NAME.into(),
            description: GET_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        crate::contracts::ToolDef {
            name: CREATE_GOAL_TOOL_NAME.into(),
            description: CREATE_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "objective": {
                        "type": "string",
                        "description": "The objective to achieve."
                    },
                    "max_turns": {
                        "type": "integer",
                        "description": "Optional maximum number of interaction turns for this goal. Omit unless explicitly requested."
                    }
                },
                "required": ["objective"],
                "additionalProperties": false
            }),
        },
        crate::contracts::ToolDef {
            name: UPDATE_GOAL_TOOL_NAME.into(),
            description: UPDATE_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["complete", "blocked"],
                        "description": "The new status for the goal: \"complete\" to finish it, \"blocked\" when at an impasse per the three-turn rule."
                    }
                },
                "required": ["status"],
                "additionalProperties": false
            }),
        },
    ]
}

/// 分发一次目标工具调用。返回值直接作为 tool 结果正文（JSON 字符串）。
pub fn execute(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    name: &str,
    args: &serde_json::Value,
) -> String {
    match name {
        GET_GOAL_TOOL_NAME => get_goal(state, session_id),
        CREATE_GOAL_TOOL_NAME => create_goal(state, session_id, sink, args),
        UPDATE_GOAL_TOOL_NAME => update_goal(state, session_id, sink, args),
        other => format!("未知的目标工具: {other}"),
    }
}

fn get_goal(state: &SharedState, session_id: &str) -> String {
    match manager::refresh(&state.db, session_id) {
        Ok(Some(goal)) => json!({
            "objective": goal.objective,
            "status": goal.status,
            "turns_used": goal.turns_used,
            "max_turns": if goal.is_unlimited_turns() { serde_json::Value::Null } else { json!(goal.max_turns) },
            "remaining_turns": if goal.is_unlimited_turns() { serde_json::Value::Null } else { json!(goal.remaining_turns()) },
            "time_used_seconds": goal.time_used_display(),
        })
        .to_string(),
        Ok(None) => ACK_NO_GOAL.to_string(),
        Err(e) => format!("Error: failed to read goal: {e}"),
    }
}

fn create_goal(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    args: &serde_json::Value,
) -> String {
    // 总开关关闭时工具本就不下发，但模型可能凭历史消息/变形名调用：执行期必须再拒一次，
    // 否则会写入一条 active 目标（与「关闭后拒绝设置」的契约矛盾，且停止判定按关闭放行）。
    match super::enabled_checked(&state.db) {
        Ok(true) => {}
        Ok(false) => {
            return "Error: goal feature is disabled (goal_enabled=0); creating a goal is rejected."
                .to_string();
        }
        Err(e) => return format!("Error: failed to read goal: {e}"),
    }
    let objective = args
        .get("objective")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if objective.is_empty() {
        return "cannot create a new goal because the objective is empty".to_string();
    }
    let max_turns = args.get("max_turns").and_then(|v| v.as_i64());
    let existing = match manager::refresh(&state.db, session_id) {
        Ok(existing) => existing,
        Err(e) => return format!("Error: failed to read goal: {e}"),
    };
    if let Some(existing) = existing {
        if existing.status != db::GOAL_STATUS_COMPLETE {
            return ACK_CREATE_EXISTS.to_string();
        }
        match manager::clear_goal(
            &state.db,
            session_id,
            Origin::new(manager::TRIGGER_CREATE_TOOL, "completed"),
        ) {
            Ok(Some(change)) => super::stop::emit_state_changed(&change, false),
            Ok(None) => {}
            Err(e) => return format!("Error: failed to clear the completed goal: {e}"),
        }
        super::emit_updated(sink, None);
    }
    let default_turns = manager::default_turns(&state.db);
    match manager::set_goal(
        &state.db,
        session_id,
        manager::new_goal_input(objective, max_turns, None),
        default_turns,
        Origin::new(manager::TRIGGER_CREATE_TOOL, "agent"),
    ) {
        Ok(change) => {
            super::stop::emit_state_changed(&change, false);
            let goal = match manager::active_after_set(&state.db, session_id) {
                Ok(Some(g)) => g,
                Ok(None) => {
                    return "cannot create a new goal: goal vanished after write".to_string()
                }
                Err(e) => return format!("failed to create goal: {e}"),
            };
            super::emit_updated(sink, Some(&goal));
            json!({
                "id": goal.goal_id,
                "objective": goal.objective,
                "status": goal.status,
                "turns_used": goal.turns_used,
                "max_turns": goal.max_turns,
                "turn_limit_note": if goal.is_unlimited_turns() { "unlimited" } else { "the goal is force-paused automatically once max_turns is reached" },
                "current_time": crate::platform::clock::now_rfc3339(),
            })
            .to_string()
        }
        Err(e) => format!("failed to create goal: {e}"),
    }
}

fn update_goal(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    args: &serde_json::Value,
) -> String {
    let status = args
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let goal = match manager::refresh(&state.db, session_id) {
        Ok(Some(goal)) => goal,
        Ok(None) => return ACK_UPDATE_NO_GOAL.to_string(),
        Err(e) => return format!("Error: failed to read goal: {e}"),
    };
    if status == db::GOAL_STATUS_BLOCKED {
        match manager::mark_blocked(
            &state.db,
            session_id,
            Origin::new(manager::TRIGGER_UPDATE_TOOL, "blocked"),
        ) {
            Ok(Some(change)) => {
                super::stop::emit_state_changed(&change, false);
                if let Some(g) = &change.goal {
                    super::emit_updated(sink, Some(g));
                }
                return json!({
                    "id": goal.goal_id,
                    "status": "blocked",
                    "note": ACK_BLOCKED_NOTE
                })
                .to_string();
            }
            Ok(None) => return ACK_BLOCK_FAILED.to_string(),
            Err(e) => return format!("failed to update goal: {e}"),
        }
    }
    if status != db::GOAL_STATUS_COMPLETE {
        return ACK_BAD_STATUS.to_string();
    }
    let change = match manager::set_goal(
        &state.db,
        session_id,
        manager::SetGoalInput {
            objective: None,
            status: Some(db::GOAL_STATUS_COMPLETE.to_string()),
            max_turns: None,
            credits_budget: None,
        },
        manager::default_turns(&state.db),
        Origin::new(manager::TRIGGER_UPDATE_TOOL, "agent"),
    ) {
        Ok(change) => change,
        Err(e) => return format!("failed to update goal: {e}"),
    };
    super::stop::emit_state_changed(&change, false);
    if let Some(g) = &change.goal {
        super::emit_updated(sink, Some(g));
    }
    json!({
        "id": goal.goal_id,
        "status": "complete",
        "completion_report": completion_report(&goal),
    })
    .to_string()
}

/// Qoder \`Jou\`：完成回执里的用量报告指令（逐字）。
///
/// 两种形态：有 \`max_turns\` → \`turns used: X of Y\`（\`-1\` 写 \`unlimited\`）；
/// 没有 → 只写 \`turns used: X\`。\`timeUsedSeconds > 0\` 时追加计时。
pub fn completion_report(goal: &SessionGoal) -> String {
    let turns = if goal.is_unlimited_turns() {
        format!("turns used: {} of unlimited", goal.turns_used)
    } else {
        format!("turns used: {} of {}", goal.turns_used, goal.max_turns)
    };
    let mut parts = vec![turns];
    let time = goal.time_used_display();
    if time > 0 {
        parts.push(format!("time used: {time} seconds"));
    }
    format!(
        "Goal achieved. Report final usage to the user: {}.",
        parts.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三条描述与 Qoder 反编译原文**逐字相同**（`docs/goal-templates.json` 的 `tool_*` 键）。
    /// 反向对照：改一个字 → 本用例红（下面两条内部一致性断言只是补充）。
    #[test]
    fn 工具描述与原文副本逐字一致() {
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/goal-templates.json"))
                .expect("原文副本必须是合法 JSON");
        let want = |k: &str| golden.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let defs = tool_defs();
        let grab = |n: &str| {
            defs.iter()
                .find(|d| d.name == n)
                .map(|d| d.description.clone())
                .unwrap_or_default()
        };
        assert_eq!(grab(GET_GOAL_TOOL_NAME), want("tool_get_goal"));
        assert_eq!(grab(CREATE_GOAL_TOOL_NAME), want("tool_create_goal"));
        assert_eq!(grab(UPDATE_GOAL_TOOL_NAME), want("tool_update_goal"));
    }

    /// 描述常量与 `tool_defs()` 下发的一致（反向对照：改一个字本用例红）。
    #[test]
    fn 工具描述逐字等于qoder() {
        let defs = tool_defs();
        let get = defs.iter().find(|d| d.name == GET_GOAL_TOOL_NAME).unwrap();
        assert_eq!(get.description, GET_DESCRIPTION);
        let create = defs
            .iter()
            .find(|d| d.name == CREATE_GOAL_TOOL_NAME)
            .unwrap();
        assert_eq!(create.description, CREATE_DESCRIPTION);
        assert!(create
            .description
            .contains("Fails if a non-completed goal already exists."));
        let update = defs
            .iter()
            .find(|d| d.name == UPDATE_GOAL_TOOL_NAME)
            .unwrap();
        assert_eq!(update.description, UPDATE_DESCRIPTION);
        assert!(!update.description.contains("Recurred"));
        assert!(update
            .description
            .contains("at least three consecutive goal turns"));
    }

    /// \`update_goal\` 的 enum 只有两个值：\`complete\` / \`blocked\`（Qoder \`ujn\`）。
    #[test]
    fn 更新工具只允许完成与阻塞() {
        let def = tool_defs()
            .into_iter()
            .find(|d| d.name == UPDATE_GOAL_TOOL_NAME)
            .expect("update_goal 定义必须在");
        assert_eq!(
            def.parameters["properties"]["status"]["enum"],
            json!(["complete", "blocked"])
        );
        assert_eq!(def.parameters["additionalProperties"], json!(false));
    }

    /// \`create_goal\` 的 \`max_turns\` 是可选项，required 只有 objective。
    #[test]
    fn 创建工具参数形状() {
        let def = tool_defs()
            .into_iter()
            .find(|d| d.name == CREATE_GOAL_TOOL_NAME)
            .unwrap();
        assert_eq!(def.parameters["required"], json!(["objective"]));
        assert_eq!(
            def.parameters["properties"]["max_turns"]["type"],
            json!("integer")
        );
    }

    /// 完成报告：有限轮次写 \`of N\`，不限写 \`of unlimited\`，耗时 > 0 才追加。
    #[test]
    fn 完成报告原文() {
        let mut goal = SessionGoal {
            session_id: "s".into(),
            goal_id: "g".into(),
            objective: "o".into(),
            status: db::GOAL_STATUS_COMPLETE.into(),
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 12,
            run_seconds: 0,
            max_turns: 20,
            turns_used: 3,
            credits_budget: None,
            credits_used: 0.0,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(
            completion_report(&goal),
            "Goal achieved. Report final usage to the user: turns used: 3 of 20; time used: 12 seconds."
        );
        goal.max_turns = db::UNLIMITED_GOAL_TURNS;
        goal.time_used_seconds = 0;
        assert_eq!(
            completion_report(&goal),
            "Goal achieved. Report final usage to the user: turns used: 3 of unlimited."
        );
    }
}
