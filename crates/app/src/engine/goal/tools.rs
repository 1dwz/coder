//! Goal 模型工具：`get_goal` / `update_goal` / `propose_goal`（逐条对应上游 `goal-tools.ts`）。
//!
//! # 职责边界
//!
//! 本模块只做三件事：**校验模型参数**、**把调用映射到 [`GoalService`] 的 permit 操作**、
//! **按上游形状组装回执**。所有状态迁移仍在 `runtime.rs` / `reducer.rs`：`update_goal`
//! 只是登记一条提案（`record_terminal_proposal`），并不改 Goal 状态；verifier / turn 收尾
//! 才真正裁决。`propose_goal` 也只把已批准的提案停进 pending 表，**不立即 dispatch**——
//! 中途设 Goal 会把本轮剩下的模型调用变成没有 permit 的孤儿（上游 `client.ts` 同因）。
//!
//! # `execute` 返回的 JSON 形状（G3 适配约定）
//!
//! 契约签名是 `execute(...) -> Value`（不另造 `ExecuteResponse`），统一成下面两种对象：
//!
//! - 成功：`{ "ok": true, "output": "<模型可见正文>", "display": "<一行展示>",
//!   "terminateTurn": true? }`
//! - 失败：`{ "ok": false, "error": "<可执行错误文案>", "output": "<同 error>",
//!   "display": "<同 error>" }`
//!
//! `output` 即上游 `llmContent`（JSON 载荷已 `serde_json::to_string` 成字符串），G3 写进
//! tool 消息正文即可；`terminateTurn: true` 表示本 turn 应就此结束（上游 `ToolResult`
//! 的带外字段，`waiting` 成功与 `readyForVerification` 的 `update_goal` 两种情形）。
//!
//! # 服务从哪来（为什么不占 SharedState / runtime）
//!
//! 契约签名的 `execute` 没有 service 参数，而 `GoalService` 目前还没挂进 `SharedState`
//! （那是 G3 的装配活）。这里提供三条入口：
//!
//! 1. [`execute`]：契约签名。读进程级注册的 [`GoalService`]（G3 启动时调
//!    [`set_goal_service`] 注册）；未注册时按「无 runtime」降级（`get_goal` 回
//!    `{active:false}`、`update_goal` 回无许可错误、`propose_goal` 回不可用），不 panic。
//! 2. [`execute_with_service`]：显式传 service——G3 的工具分发处若手里已有 service，
//!    直接走这条可绕开进程级注册（也避免并行测试互相污染）。
//! 3. [`execute_with_approval`]：在 2 的基础上注入审批函数（单测用；G3 用来桥接
//!    `engine::ask`——见下）。
//!
//! # propose_goal 的审批通道（G3 待接线）
//!
//! 上游的批准是一个同步 `onConfirm` 回调；coder 的 `engine::ask::execute` 是 **async** 且
//! 要 `AskHandle`（`registry + run_id + call_id`），`execute` 的同步参数里拿不到它。所以
//! 这里把审批抽成 `&dyn Fn(&ProposalPrompt) -> bool`：G3 的 ask 适配器把
//! [`ProposalPrompt`] 映射成一个两选项（批准 / 拒绝）的 `AskQuestion`（objective 全文放
//! 选项 `description`/`preview`，受 ask 的 2000/4000 上限约束；objective ≤1500 码点所以放得下），
//! 等 `ask::execute` 返回后判成 `bool` 再传给 [`execute_with_approval`]。**未注入审批函数时
//! 失败关闭**（不当作已批准、不记 pending），回一条「没有审批通道」的说明。
//!
//! # pending proposal 的存储与有界清理
//!
//! 批准后的提案按会话停在模块内的 `HashMap<session_id, PendingGoalProposal>`（上游住
//! `Config.setPendingGoalProposal`；coder 不能改 `SharedState`，先住这里）：
//! - 容量上限 [`MAX_PENDING_GOAL_PROPOSALS`]（正常每会话至多一条，上限是守卫失效时的兜底），
//!   满了拒绝新提案（回上游 PENDING 报文），绝不驱逐别人的待应用提案；
//! - [`apply_pending_goal_proposal`] / [`take_pending_goal_proposal`] 都会把它取走；
//! - **G3 需在会话删除 / 历史回退 / run 取消的同一挂点调 [`clear_pending_goal_proposal`]**，
//!   否则被放弃的提案会一直停在表里直到同会话下一次提案（`has_pending_goal_proposal`
//!   会一直挡着新提案）。

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde_json::{json, Map, Value};

use super::protocol::{
    validate_goal_proposal_reason, GoalBlockerKind, GoalControlRequest, GoalExpectedVersion,
    GoalProposalStatus, GoalRecord, GoalSnapshotV2, GoalStatus, GoalTerminalProposal,
    GoalTurnPermit,
};
use super::runtime::{GoalRuntimeError, GoalService, STALE_GOAL_TURN_MESSAGE};
use super::settings;
use crate::contracts::ToolDef;
use crate::platform::state::SharedState;

/// 工具名（分发 / 装配 / 测试共用这一处）。
pub const GET_GOAL: &str = "get_goal";
pub const UPDATE_GOAL: &str = "update_goal";
pub const PROPOSE_GOAL: &str = "propose_goal";

const TOOL_NAMES: [&str; 3] = [GET_GOAL, UPDATE_GOAL, PROPOSE_GOAL];

/// 三个 Goal 工具名的唯一清单。
pub fn tool_names() -> &'static [&'static str] {
    &TOOL_NAMES
}

/// `propose_goal` 的 objective 上限（码点）。全文在批准对话框里给用户看，必须可读。
pub const PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS: usize = 1500;

// ---------------------------------------------------------------------------
// 上游文案（逐字照 `goal-tools.ts`；模型会照着这些句子决定下一步，不能改写）
// ---------------------------------------------------------------------------

const NO_ACTIVE_GOAL_FOR_TURN: &str = "No active Goal is available for this turn";

const WAITING_UNAVAILABLE_ERROR: &str = "Cannot wait for this shell. Check whether the task has already finished or waiting is unavailable on this host.";
const WAITING_LLM_CONTENT: &str = "Waiting for the background shell notification. After it arrives, verify the task's output (it is injected into this session; use background_output for the full text if needed) and any requested files before proposing completion.";

const NEXT_ACTION_READY: &str = "End this turn without user-facing text. Do not claim the Goal is complete or blocked. The Goal status card will report the independent verification result.";
const NEXT_ACTION_CONTINUE: &str = "Continue this turn without claiming the Goal is complete or blocked. A repeated-blocker audit requires the same blocker mode and exact same reason text across three consecutive Goal turns, each of which must show the blocker in its own tool results.";

const DISPLAY_ALREADY_RECORDED: &str = "A Goal proposal is already recorded for this turn; no terminal lifecycle change was committed.";
const DISPLAY_QUEUED: &str = "Proposal queued for independent verification at the turn boundary; no terminal lifecycle change was committed.";
const DISPLAY_PAUSED: &str =
    "Proposal recorded while the Goal is paused; no terminal lifecycle change was committed.";
const DISPLAY_AUDIT: &str = "Proposal recorded for blocker audit; it is not yet ready for independent verification and no terminal lifecycle change was committed.";

/// 上游导出：会话无法持久化 Goal（或运行时不可达）时的说明。
pub const PROPOSE_GOAL_UNAVAILABLE_MESSAGE: &str =
    "This session cannot persist Goals, so no Goal can be set.";
/// 上游导出：调用无法归属到某个 turn（批准无法绑定 turnKey）。
pub const PROPOSE_GOAL_NO_TURN_MESSAGE: &str = "The Goal was not set: this call is not attributable to a turn, so its approval could not be bound to one. Hand the user a `/goal set <objective>` line instead.";
/// 上游导出：已有待应用的批准提案。
pub const PROPOSE_GOAL_PENDING_MESSAGE: &str = "Another approved Goal proposal is already waiting for this turn to end. Do not propose another one.";
/// 上游私有（模型读不到；保留原文用于回执与 apply 的 reason）。
const PROPOSE_GOAL_CHANGED_MESSAGE: &str = "The Goal changed after the proposal was shown. The approved proposal was not applied; review the current Goal before proposing again.";
/// 上游私有（模型读不到；`execute` 返回给模型的 error 用原文）。
const PROPOSE_GOAL_NOT_APPROVED_MESSAGE: &str = "The Goal was not set: the user did not approve it. Do not ask why and do not propose the same or a reworded objective again.";
const PROPOSE_GOAL_APPROVED_NEXT: &str = "The user approved the Goal. It is set the moment this turn ends: reply with one sentence acknowledging it and stop. Do not call more tools and do not begin the objective; the Goal runtime starts the first Goal turn on its own.";

/// coder 专有：`goal_model_proposed=disabled` 时 propose_goal 不下发，硬调也拒绝。
/// 上游没有这条报文（它直接把工具从清单里摘掉），半句「给用户一行 `/goal set`」与上游
/// 「缺通道时给出替代做法」的写法保持一致。
pub const PROPOSE_GOAL_DISABLED_MESSAGE: &str = "Proposing Goals is disabled in this session (goal_model_proposed=disabled). Hand the user a `/goal set <objective>` line instead.";
/// coder 专有：审批通道（`engine::ask` 适配器）没有注入时不批准任何提案（失败关闭）。
pub const PROPOSE_GOAL_APPROVAL_UNAVAILABLE_MESSAGE: &str = "The Goal was not set: no approval channel is available to ask the user in this turn. Hand the user a `/goal set <objective>` line instead.";

/// 上游导出：已批准的 Goal 因 turn 未正常结束而没启动时的兜底命令文案。
pub fn format_propose_goal_recovery_not_started(objective: &str) -> String {
    format!("The approved Goal was not started because the turn did not finish normally. To start it, run:\n/goal set {objective}")
}

/// 上游导出：已批准的 Goal 应用失败时的兜底命令文案。
pub fn format_propose_goal_recovery_failed(objective: &str) -> String {
    format!("The approved Goal could not be started. Check the Goal status before trying again, or run:\n/goal set {objective}")
}

fn active_goal_message(revision: i64) -> String {
    format!(
        "A Goal is already active (revision {revision}); this tool does not replace a running Goal. Hand the user a `/goal edit <objective>` line to tighten it or a `/goal set <objective>` line to replace it, and stop."
    )
}

// ---------------------------------------------------------------------------
// tool_defs
// ---------------------------------------------------------------------------

/// 三个 Goal 工具的定义（schema 照 `goal-tools.ts`；描述用中文覆盖全部行为规则）。
///
/// `model_proposed_allowed == false` 时**不下发** `propose_goal`（上游只在
/// `goals.modelProposed !== 'disabled'` 时注册它）。`waiting` 状态在 coder 恒可用
///（后台任务系统始终存在，等价上游 interactive 分支）。
pub fn tool_defs(model_proposed_allowed: bool) -> Vec<ToolDef> {
    let mut defs = vec![
        ToolDef {
            name: GET_GOAL.into(),
            description: GET_GOAL_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: UPDATE_GOAL.into(),
            description: UPDATE_GOAL_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["complete", "blocked", "waiting"],
                        "description": "提案类型：complete（认为目标已完成）/ blocked（认为目标受阻）/ waiting（等唯一一项后台 shell 结束）。"
                    },
                    "task_id": {
                        "type": "string",
                        "minLength": 1,
                        "description": "运行中的后台 shell 任务 id；仅 status=waiting 时必填且必须省略 blockerKind。"
                    },
                    "reason": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 8000,
                        "description": "提案理由（非空、≤8000 码点且 ≤16000 UTF-8 字节）。verifier 只读最近对话记录，理由要写清依据。"
                    },
                    "blockerKind": {
                        "type": "string",
                        "enum": ["authority", "external", "repeated", "infeasible"],
                        "description": "blocked 提案报告的阻塞类型；各取值的含义与适用条件见工具描述。"
                    }
                },
                "required": ["status", "reason"],
                "additionalProperties": false
            }),
        },
    ];
    if model_proposed_allowed {
        defs.push(ToolDef {
            name: PROPOSE_GOAL.into(),
            description: PROPOSE_GOAL_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "objective": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS,
                        "description": format!("目标正文：写成一行（不得含换行），最多 {PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS} 字符；用户在批准对话框里会读到全文。")
                    }
                },
                "required": ["objective"],
                "additionalProperties": false
            }),
        });
    }
    defs
}

const GET_GOAL_DESCRIPTION: &str = "读取当前 Goal：目标正文、状态、预算读数与 verifier 反馈。只读，绝不改变 Goal 状态。\n\n不在 Goal 轮次内调用时返回 \"active\": false，并附本次会话最近一个 Goal 的摘要 \"lastGoal\"（仅标量字段，不含 objective）。静默使用结果，不要向用户提及这次读取。";

const UPDATE_GOAL_DESCRIPTION: &str = concat!(
    "当只剩唯一一项有限的后台 shell 还在跑时，用 status=\"waiting\" 并带上它的 task_id 与 reason 结束本轮，等后台通知到达后再继续；绝不要对服务器或 watcher 使用 waiting。\n\n",
    "提议当前 Goal 已完成（complete）或受阻（blocked）。由独立 verifier 裁决，本工具绝不改变 Goal 状态。\n\n",
    "verifier 只读本 Goal 对话记录里最近的记录（你的可见输出、工具结果、用户消息），所以调用前立刻跑能证明目标每一条要求都满足的检查。若完成依赖本轮才交付的内容，先只输出目标要求的正文，不要加进度或完成评论。\n\n",
    "blocked 时用 blockerKind 说明阻塞类型：\n",
    "- authority：需要用户或维护者的决定或授权；\n",
    "- external：有证据表明外部资源或能力不可用；\n",
    "- infeasible：必须由工具结果（不是你的文字）证明按当前写法无法满足目标——目标自相矛盾、点名的对象可验证地不存在，或需要任何工具都做不到的动作；绝不能用于「难、不确定、还能继续获取信息、想要提问」的情形，且 reason 必须写清检查了什么、为什么范围内没有任何工作能满足目标；\n",
    "- 以上三种 verifier 可能在首次提出时就接受；被拒绝的提案会让 Goal 继续运行；\n",
    "- 省略 blockerKind，或设为 repeated：同一阻塞、且完全相同的 reason 文案连续出现于三个 Goal 轮次（每轮都必须在其工具结果里展示该阻塞），只在第三次才送交 verifier。\n\n",
    "绝不要告诉用户 Goal 已完成或已阻塞：结果报 readyForVerification 时立即结束本轮且不再输出文字，否则继续工作。最终判定由 Goal 状态卡报告。"
);

const PROPOSE_GOAL_DESCRIPTION: &str = concat!(
    "只有在用户要求一个可验证的多轮结果时才提议会话 Goal，绝不用它来扩大用户的请求范围；由用户在确认框里批准。\n\n",
    "批准/拒绝确认框不能被任何权限规则或审批模式跳过，只有用户批准才会设目标。",
    "若已有活跃 Goal，本工具会拒绝：改为给用户一行 `/goal edit <目标>` 或 `/goal set <目标>`。已停止的 Goal 在批准后被替换。",
    "用户拒绝时不会告诉你原因：不要追问，也不要再提同样的或换措辞的目标。\n\n",
    "把 objective 写成一行、最多 1500 字符，让 verifier 只凭对话记录就能判定：一个结果；编号的二元「完成条件」检查并点名命令、要求粘贴其输出；不得改变什么；预算；遇到阻塞怎么办。",
    "批准后用一句话确认并停止，不再调用任何工具；本轮结束时 Goal 会自行开始第一个 Goal 轮次。"
);

// ---------------------------------------------------------------------------
// 进程级 service 注册（契约签名的 execute 没有 service 参数）
// ---------------------------------------------------------------------------

static GOAL_SERVICE: OnceLock<Mutex<Option<Arc<GoalService>>>> = OnceLock::new();

fn goal_service_slot() -> &'static Mutex<Option<Arc<GoalService>>> {
    GOAL_SERVICE.get_or_init(|| Mutex::new(None))
}

/// G3 装配期调用：把进程唯一的 `Arc<GoalService>` 注册给契约签名的 [`execute`]。
///
/// 为什么是显式注册而不是直接改 `SharedState`：本单元只允许改 `tools.rs`；注册口
/// 留在工具层，G3 若更愿意在工具分发处直接调 [`execute_with_service`] 也可以不注册。
pub fn set_goal_service(service: Arc<GoalService>) {
    let mut slot = goal_service_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(service);
}

fn registered_goal_service() -> Option<Arc<GoalService>> {
    goal_service_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
}

// ---------------------------------------------------------------------------
// execute
// ---------------------------------------------------------------------------

/// 契约签名的执行入口：用进程级注册的 [`GoalService`]（G3 经 [`set_goal_service`] 注入）。
///
/// 未注册 = 视为没有 runtime：`get_goal` 回 `{active:false}`（或磁盘上最近 Goal 的
/// `lastGoal` 摘要）、`update_goal` 回无许可错误、`propose_goal` 回不可用报文。
pub fn execute(
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    name: &str,
    args: &Value,
) -> Value {
    let service = registered_goal_service();
    execute_dispatch(
        service.as_deref(),
        state,
        session_id,
        turn_key,
        name,
        args,
        None,
    )
}

/// 显式传 `GoalService` 的入口（G3 手里已有 service 时走这条，避开进程级注册）。
pub fn execute_with_service(
    service: &GoalService,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    name: &str,
    args: &Value,
) -> Value {
    execute_dispatch(Some(service), state, session_id, turn_key, name, args, None)
}

/// 可注入审批函数的入口：`approval == None` 时 `propose_goal` 失败关闭（不批准、不记 pending）。
///
/// 审批落实为 `Fn(&ProposalPrompt) -> bool` 而不是 trait：G3 的桥接就是一个闭包——
/// 把 [`ProposalPrompt`] 拼成 `AskQuestion` 调 `engine::ask::execute`，回答是「批准」
/// 返回 `true`，拒绝 / 取消 / 超时都返回 `false`。
pub fn execute_with_approval(
    service: &GoalService,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    name: &str,
    args: &Value,
    approval: Option<&dyn Fn(&ProposalPrompt) -> bool>,
) -> Value {
    execute_dispatch(
        Some(service),
        state,
        session_id,
        turn_key,
        name,
        args,
        approval,
    )
}

fn execute_dispatch(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    name: &str,
    args: &Value,
    approval: Option<&dyn Fn(&ProposalPrompt) -> bool>,
) -> Value {
    match name {
        GET_GOAL => get_goal(service, state, session_id, turn_key, args),
        UPDATE_GOAL => update_goal(service, state, session_id, turn_key, args),
        PROPOSE_GOAL => propose_goal(service, state, session_id, turn_key, args, approval),
        other => error_result(format!("Unknown Goal tool: {other}")),
    }
}

// ---------------------------------------------------------------------------
// 回执构造
// ---------------------------------------------------------------------------

fn ok_result(output: String, display: String, terminate_turn: bool) -> Value {
    let mut value = json!({
        "ok": true,
        "output": output,
        "display": display,
    });
    if terminate_turn {
        value["terminateTurn"] = json!(true);
    }
    value
}

fn error_result(message: String) -> Value {
    json!({
        "ok": false,
        "error": message.clone(),
        "output": message.clone(),
        "display": message,
    })
}

fn parse_output(result: &Value) -> Option<Value> {
    serde_json::from_str(result["output"].as_str()?).ok()
}

fn normalized_runtime_error(message: &str) -> String {
    // 上游 `throwNormalizedRuntimeError`：stale/disposed 统一成 STALE_GOAL_TURN_MESSAGE，
    // 其余原样上抛。coder 的 runtime 只有 stale 一种哨兵（无 disposed 概念）。
    if message == STALE_GOAL_TURN_MESSAGE {
        STALE_GOAL_TURN_MESSAGE.to_string()
    } else {
        message.to_string()
    }
}

fn snapshot_matches_permit(snapshot: &GoalSnapshotV2, permit: &GoalTurnPermit) -> bool {
    snapshot
        .goal
        .as_ref()
        .is_some_and(|goal| goal.goal_id == permit.goal_id && goal.revision == permit.revision)
}

// ---------------------------------------------------------------------------
// 参数校验（闭键白名单 + 废弃参数剥离）
// ---------------------------------------------------------------------------

/// 剥掉上游已废弃参数并校验闭键白名单（等价 `withoutDeprecatedParams` + schema 的
/// `additionalProperties: false`）：模型学到的旧契约（`view` / `evidenceRefs`）仍能调用，
/// 其它未知键一律拒绝——静默吞掉拼错的参数会让模型以为改了什么而实际没有。
fn object_with_deprecated<'a>(
    tool: &str,
    args: &'a Value,
    allowed: &[&str],
    deprecated: &[&str],
) -> Result<&'a Map<String, Value>, String> {
    let Some(object) = args.as_object() else {
        return Err(format!("{tool} expects a JSON object of arguments."));
    };
    for key in object.keys() {
        if deprecated.contains(&key.as_str()) {
            continue;
        }
        if !allowed.contains(&key.as_str()) {
            return Err(unknown_parameter_message(tool, key, allowed));
        }
    }
    Ok(object)
}

fn unknown_parameter_message(tool: &str, key: &str, allowed: &[&str]) -> String {
    if allowed.is_empty() {
        format!("Unknown parameter \"{key}\" for {tool}: this tool takes no parameters.")
    } else {
        format!(
            "Unknown parameter \"{key}\" for {tool}. Allowed parameters: {}.",
            allowed.join(", ")
        )
    }
}

// ---------------------------------------------------------------------------
// get_goal
// ---------------------------------------------------------------------------

fn get_goal(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    args: &Value,
) -> Value {
    // 上游 `view` 是废弃参数：接受并忽略（模型照旧契约传它不该被拒），其余未知键拒绝。
    if let Err(message) = object_with_deprecated(GET_GOAL, args, &[], &["view"]) {
        return error_result(message);
    }
    let permit = match (service, turn_key) {
        (Some(service), Some(turn_key)) => service.permit_for_turn(state, session_id, turn_key),
        _ => None,
    };
    let Some(permit) = permit else {
        return unpermitted_goal_result(service, state, session_id);
    };
    let Some(service) = service else {
        // permit 只可能来自 service；这一支仅为不写 expect。
        return unpermitted_goal_result(None, state, session_id);
    };

    let view = match service.get_goal_for_worker(state, session_id, &permit) {
        Ok(view) => view,
        Err(message) => return error_result(normalized_runtime_error(&message)),
    };
    let snapshot = match service.get_snapshot(state, session_id) {
        Ok(snapshot) => snapshot,
        Err(error) => return error_result(normalized_runtime_error(&error.message())),
    };
    if view.goal_id != permit.goal_id || view.revision != permit.revision {
        return error_result(STALE_GOAL_TURN_MESSAGE.to_string());
    }
    // 上游 `getSnapshotForPermit` 的等价核验：快照必须仍指向这张许可（不能拿旧许可读新 Goal）。
    if !snapshot_matches_permit(&snapshot, &permit) {
        return error_result(STALE_GOAL_TURN_MESSAGE.to_string());
    }

    let mut payload = json!({
        "active": true,
        "snapshot": snapshot,
    });
    if let Some(feedback) = view
        .verifier_feedback
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        payload["verifierFeedback"] = json!(feedback);
    }
    ok_result(
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
        format!("Active goal · revision {}", view.revision),
        false,
    )
}

/// 无 permit 的 `get_goal`：`{active:false}`；若运行时有该会话最近的 Goal，再附标量摘要
/// `lastGoal`——**故意不含 `objective`**（目标正文只在持有 permit 的 Goal 轮次里可见）。
fn unpermitted_goal_result(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
) -> Value {
    let last_goal = service.and_then(|service| service.latest_goal_record(state, session_id));
    let Some(goal) = last_goal else {
        return ok_result(
            "{\"active\":false}".to_string(),
            "No active Goal is available for this turn.".to_string(),
            false,
        );
    };
    let payload = json!({
        "active": false,
        "lastGoal": last_goal_summary(&goal),
    });
    let turns = if goal.turn_count == 1 {
        "turn"
    } else {
        "turns"
    };
    ok_result(
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
        format!(
            "No Goal turn is permitted · last Goal {} after {} {turns}",
            goal.status.as_wire_str(),
            goal.turn_count
        ),
        false,
    )
}

/// 上游 `LastGoalSummary`：只剩标量字段（objective / 证据游标留在 permit 后面）。
fn last_goal_summary(goal: &GoalRecord) -> Value {
    let mut summary = json!({
        "goalId": &goal.goal_id,
        "revision": goal.revision,
        "status": goal.status.as_wire_str(),
        "turnCount": goal.turn_count,
        "activeTimeMs": goal.active_time_ms,
        "tokensUsed": goal.tokens_used,
    });
    if let Some(token_budget) = goal.token_budget {
        summary["tokenBudget"] = json!(token_budget);
    }
    if let Some(turn_budget) = goal.turn_budget {
        summary["turnBudget"] = json!(turn_budget);
    }
    if let Some(active_time_budget_ms) = goal.active_time_budget_ms {
        summary["activeTimeBudgetMs"] = json!(active_time_budget_ms);
    }
    if let Some(last_reason) = &goal.last_reason {
        summary["lastReason"] = json!(last_reason);
    }
    summary
}

// ---------------------------------------------------------------------------
// update_goal
// ---------------------------------------------------------------------------

enum UpdateGoalAction {
    Waiting {
        task_id: String,
    },
    Terminal {
        status: GoalProposalStatus,
        reason: String,
        blocker_kind: Option<GoalBlockerKind>,
    },
}

fn parse_update_goal_args(args: &Value) -> Result<UpdateGoalAction, String> {
    let object = object_with_deprecated(
        UPDATE_GOAL,
        args,
        &["status", "task_id", "reason", "blockerKind"],
        &["evidenceRefs"],
    )?;

    let status =
        match object.get("status").and_then(Value::as_str) {
            Some("complete") => UpdateStatus::Complete,
            Some("blocked") => UpdateStatus::Blocked,
            Some("waiting") => UpdateStatus::Waiting,
            _ => return Err(
                "status is required and must be one of: \"complete\", \"blocked\", \"waiting\"."
                    .to_string(),
            ),
        };
    let reason = match object.get("reason") {
        Some(Value::String(text)) => text.clone(),
        _ => return Err("reason is required and must be a string.".to_string()),
    };
    let task_id = match object.get("task_id") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("task_id must be a string.".to_string()),
    };
    let blocker_kind = match object.get("blockerKind") {
        None => None,
        Some(Value::String(text)) => match GoalBlockerKind::from_wire_str(text) {
            Some(kind) => Some(kind),
            None => return Err(BLOCKER_KIND_ERROR.to_string()),
        },
        Some(_) => return Err(BLOCKER_KIND_ERROR.to_string()),
    };

    // 值级校验（goal-tools.ts:432-440）：waiting 必须有 task_id 且不得带 blockerKind；
    // 非 waiting 不得带 task_id；最后才是 reason 的非空 / 长度校验。
    if status == UpdateStatus::Waiting
        && (task_id.as_deref().is_none_or(str::is_empty) || blocker_kind.is_some())
    {
        return Err("Waiting requires a task_id and no blockerKind.".to_string());
    }
    if status != UpdateStatus::Waiting && task_id.is_some() {
        return Err("task_id is only valid for waiting.".to_string());
    }
    validate_goal_proposal_reason(&reason)?;

    Ok(match status {
        UpdateStatus::Waiting => UpdateGoalAction::Waiting {
            task_id: task_id.unwrap_or_default(),
        },
        UpdateStatus::Complete => UpdateGoalAction::Terminal {
            status: GoalProposalStatus::Complete,
            reason: reason.trim().to_string(),
            blocker_kind,
        },
        UpdateStatus::Blocked => UpdateGoalAction::Terminal {
            status: GoalProposalStatus::Blocked,
            reason: reason.trim().to_string(),
            blocker_kind,
        },
    })
}

const BLOCKER_KIND_ERROR: &str =
    "blockerKind must be one of: \"authority\", \"external\", \"repeated\", \"infeasible\".";

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateStatus {
    Complete,
    Blocked,
    Waiting,
}

fn update_goal(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    args: &Value,
) -> Value {
    let action = match parse_update_goal_args(args) {
        Ok(action) => action,
        Err(message) => return error_result(message),
    };
    let permit = match (service, turn_key) {
        (Some(service), Some(turn_key)) => service.permit_for_turn(state, session_id, turn_key),
        _ => None,
    };
    let (Some(service), Some(permit)) = (service, permit) else {
        return error_result(NO_ACTIVE_GOAL_FOR_TURN.to_string());
    };

    let view = match service.get_goal_for_worker(state, session_id, &permit) {
        Ok(view) => view,
        Err(message) => return error_result(normalized_runtime_error(&message)),
    };
    if view.goal_id != permit.goal_id || view.revision != permit.revision {
        return error_result(STALE_GOAL_TURN_MESSAGE.to_string());
    }
    match service.get_snapshot(state, session_id) {
        Ok(snapshot) if snapshot_matches_permit(&snapshot, &permit) => {}
        Ok(_) => return error_result(STALE_GOAL_TURN_MESSAGE.to_string()),
        Err(error) => return error_result(normalized_runtime_error(&error.message())),
    }

    match action {
        UpdateGoalAction::Waiting { task_id } => {
            if !service.request_shell_wait(state, session_id, &permit, &task_id) {
                return error_result(WAITING_UNAVAILABLE_ERROR.to_string());
            }
            ok_result(
                WAITING_LLM_CONTENT.to_string(),
                format!("Waiting for background shell {task_id}"),
                true,
            )
        }
        UpdateGoalAction::Terminal {
            status,
            reason,
            blocker_kind,
        } => {
            let proposal = GoalTerminalProposal {
                status,
                reason,
                evidence_refs: None,
                blocker_kind,
            };
            let receipt =
                match service.record_terminal_proposal(state, session_id, &permit, proposal) {
                    Ok(receipt) => receipt,
                    Err(message) => return error_result(normalized_runtime_error(&message)),
                };
            let snapshot = match service.get_snapshot(state, session_id) {
                Ok(snapshot) => snapshot,
                Err(error) => return error_result(normalized_runtime_error(&error.message())),
            };
            let payload = json!({
                "proposalRecorded": receipt.recorded,
                "readyForVerification": receipt.ready_for_verification,
                "goalLifecycleChanged": false,
                "nextAction": if receipt.ready_for_verification {
                    NEXT_ACTION_READY
                } else {
                    NEXT_ACTION_CONTINUE
                },
            });
            let goal_status = snapshot.goal.as_ref().map(|goal| goal.status);
            let display = if !receipt.recorded {
                DISPLAY_ALREADY_RECORDED
            } else if receipt.ready_for_verification && goal_status == Some(GoalStatus::Active) {
                DISPLAY_QUEUED
            } else if goal_status == Some(GoalStatus::Paused) {
                DISPLAY_PAUSED
            } else {
                DISPLAY_AUDIT
            };
            ok_result(
                serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
                display.to_string(),
                receipt.ready_for_verification,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// propose_goal
// ---------------------------------------------------------------------------

/// 批准确认框的内容（G3 的 ask 适配器从这里拼 `AskQuestion`）。
///
/// objective 全文放在 `objective` / `prompt` 里：ask 的 `question` 上限 400 字符装不下
/// 1500 码点的目标，G3 应把 `objective` 放进选项的 `description`（≤2000）或 `preview`
/// （≤4000），`question` 用 `headline`（或截短的 `title`），两个选项 label 用「批准」「拒绝」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalPrompt {
    /// 短标题（`Set this as the session Goal?` 的 coder 中文对应）。
    pub title: String,
    /// 用于 `question` 的首行：区分「新建」与「替换当前 {status} 的 Goal」。
    pub headline: String,
    /// 待批准的 objective 全文（已 trim）。
    pub objective: String,
    /// 完整正文：`{headline}\n\n{objective}`（上游 `prompt` 形状）。
    pub prompt: String,
}

impl ProposalPrompt {
    fn new(current: Option<&GoalRecord>, objective: &str) -> Self {
        let headline = proposal_headline(current);
        let prompt = format!("{headline}\n\n{objective}");
        Self {
            title: "把这个设为会话 Goal？".to_string(),
            headline,
            objective: objective.to_string(),
            prompt,
        }
    }
}

/// 宿主（`tool_round`）在弹确认框之前调用：跑与 `propose_goal` 同一份解析 + blocker 校验，
/// 通过则返回确认框内容，不通过则直接返回**最终的工具回执**（不再弹框）。
///
/// 为什么必须单独暴露：`propose_goal` 的审批是同步回调，而 coder 的提问通道是 async 的
/// （`engine::ask::execute`）——宿主只能先在工具外拿到 prompt、等用户作答，再把答案作为
/// 回调传进 [`execute_with_approval`]。校验顺序与 [`propose_goal`] 一字不差：先参数后 blocker。
pub fn propose_goal_prompt_for_approval(
    service: &GoalService,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    args: &Value,
) -> Result<ProposalPrompt, Value> {
    let objective = match parse_propose_goal_args(args) {
        Ok(objective) => objective,
        Err(message) => return Err(error_result(message)),
    };
    match propose_goal_blocker(Some(service), state, session_id, turn_key) {
        Ok(snapshot) => Ok(ProposalPrompt::new(snapshot.goal.as_ref(), &objective)),
        Err(message) => Err(error_result(message)),
    }
}

/// 把 [`ProposalPrompt`] 拼成 `engine::ask::execute` 的入参：两选项「批准 / 拒绝」。
///
/// `ask` 的 `question` 上限 400 字符装不下 1500 码点的 objective：question 用 `headline`，
/// objective 全文放「批准」项的 `preview`（≤4000）与「拒绝」之外的描述不重复塞两份。
pub fn proposal_ask_args(prompt: &ProposalPrompt) -> Value {
    json!({
        "questions": [{
            "question": prompt.headline,
            "header": "设置目标",
            "options": [
                {
                    "label": "批准",
                    // 提问卡只画 label + description（不画 preview）：objective 全文放 description
                    // 用户才看得到要批的是什么（≤1500 码点，加前缀仍在 ask 的 2000 上限内）。
                    "description": format!("目标：{}", prompt.objective),
                    "preview": prompt.objective,
                },
                {
                    "label": "拒绝",
                    "description": "不设置这个 Goal，本次提案作废。",
                }
            ]
        }]
    })
}

const PROPOSAL_HEADLINE_TAIL: &str =
    "批准后等同于 /goal set：每轮结束后由独立 verifier 检查对话记录，coder 会持续工作直到目标达成。";

fn proposal_headline(current: Option<&GoalRecord>) -> String {
    match current {
        Some(goal) => format!(
            "替换当前 {} 的 Goal 并按这个目标工作？{PROPOSAL_HEADLINE_TAIL}",
            goal.status.as_wire_str()
        ),
        None => format!("把它设为本次会话的 Goal？{PROPOSAL_HEADLINE_TAIL}"),
    }
}

/// 批准后的待应用提案（上游 `PendingGoalProposal`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingGoalProposal {
    /// 待设的目标正文（已 trim）。
    pub objective: String,
    /// 展示确认框时的 Goal 版本（`None` = 当时没有 Goal）。应用时必须与当前快照一致，
    /// 否则说明对话期间会话被 `/goal` 改过。
    pub reviewed_goal: Option<GoalExpectedVersion>,
    /// 批准它的那个 turn：只有这个 turn 的收尾才可以取走 / 应用它。
    pub turn_key: String,
}

/// pending 表容量上限（正常每会话至多一条；这是守卫失效时的兜底，满了**拒绝**新提案
/// 而不是驱逐别人等着应用的提案）。
pub const MAX_PENDING_GOAL_PROPOSALS: usize = 256;

static PENDING_GOAL_PROPOSALS: OnceLock<Mutex<HashMap<String, PendingGoalProposal>>> =
    OnceLock::new();

fn pending_registry() -> MutexGuard<'static, HashMap<String, PendingGoalProposal>> {
    let slot = PENDING_GOAL_PROPOSALS.get_or_init(|| Mutex::new(HashMap::new()));
    // 这张表只有内存提案；锁中毒（持锁线程 panic）时取回内层数据好过让整条路径永久不可用
    // ——与 DB 连接锁不同，这里没有 health/看门狗链去兜一个「重启我」的信号。
    slot.lock().unwrap_or_else(|poisoned| {
        tracing::error!("pending goal proposal 注册表锁曾中毒，已取回内层数据");
        poisoned.into_inner()
    })
}

/// 该会话是否已有一条待应用的批准提案（上游 `hasPendingGoalProposal`）。
pub fn has_pending_goal_proposal(session_id: &str) -> bool {
    pending_registry().contains_key(session_id)
}

/// 只读查看（克隆）：G3 在 turn 收尾可先核对 `turn_key` 是否等于本 turn 的键再决定应用。
pub fn pending_goal_proposal(session_id: &str) -> Option<PendingGoalProposal> {
    pending_registry().get(session_id).cloned()
}

/// 记一条待应用提案。同会话已有 / 表满 → `false`（上游 `setPendingGoalProposal` 的返回值）。
pub fn set_pending_goal_proposal(session_id: &str, proposal: PendingGoalProposal) -> bool {
    let mut registry = pending_registry();
    if registry.contains_key(session_id) {
        return false;
    }
    if registry.len() >= MAX_PENDING_GOAL_PROPOSALS {
        tracing::warn!(
            session_id,
            limit = MAX_PENDING_GOAL_PROPOSALS,
            "pending goal proposal 表已满，拒绝新提案"
        );
        return false;
    }
    registry.insert(session_id.to_string(), proposal);
    true
}

/// 按 turn 归属取走：只有 `turn_key` 对得上才取（别的 turn 的收尾不得顺走它——上游
/// 「unrelated frames leave it parked for its owner」）。
pub fn take_pending_goal_proposal(session_id: &str, turn_key: &str) -> Option<PendingGoalProposal> {
    let mut registry = pending_registry();
    match registry.get(session_id) {
        Some(proposal) if proposal.turn_key == turn_key => registry.remove(session_id),
        _ => None,
    }
}

/// 丢弃该会话的待应用提案（会话删除 / 历史回退 / run 取消时 G3 调用）。
pub fn clear_pending_goal_proposal(session_id: &str) -> Option<PendingGoalProposal> {
    pending_registry().remove(session_id)
}

fn matches_reviewed_goal(
    current: Option<&GoalRecord>,
    reviewed: &Option<GoalExpectedVersion>,
) -> bool {
    match reviewed {
        None => current.is_none(),
        Some(reviewed) => current.is_some_and(|goal| {
            goal.goal_id == reviewed.goal_id && goal.revision == reviewed.revision
        }),
    }
}

fn parse_propose_goal_args(args: &Value) -> Result<String, String> {
    let object = object_with_deprecated(PROPOSE_GOAL, args, &["objective"], &[])?;
    let objective = match object.get("objective").and_then(Value::as_str) {
        Some(text) if !text.trim().is_empty() => text,
        _ => return Err("objective must be a non-empty string.".to_string()),
    };
    // 长度按原始入参判（与上游 `params.objective.length` 对应），顺序也照上游：
    // 非空 → 超长 → 多行。
    if objective.chars().count() > PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS {
        return Err(format!(
            "objective must be at most {PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS} characters."
        ));
    }
    if objective.contains('\r') || objective.contains('\n') {
        return Err("objective must be written on one line.".to_string());
    }
    Ok(objective.trim().to_string())
}

/// 展示确认框之前的全部拒绝条件（上游 `blocker()`；plan mode 与 workspace trust 在
/// coder 没有对应物，按 D7 跳过）。顺序：disabled → 无 turn → 已有 pending → runtime
/// 不可用 → 当前 Goal 仍 active。返回当前快照供调用方记录 `reviewedGoal`。
fn propose_goal_blocker(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
) -> Result<GoalSnapshotV2, String> {
    if !settings::model_proposed_allowed(&state.db) {
        return Err(PROPOSE_GOAL_DISABLED_MESSAGE.to_string());
    }
    if turn_key.is_none() {
        return Err(PROPOSE_GOAL_NO_TURN_MESSAGE.to_string());
    }
    if has_pending_goal_proposal(session_id) {
        return Err(PROPOSE_GOAL_PENDING_MESSAGE.to_string());
    }
    let Some(service) = service else {
        return Err(PROPOSE_GOAL_UNAVAILABLE_MESSAGE.to_string());
    };
    let snapshot = service
        .get_snapshot(state, session_id)
        .map_err(|_| PROPOSE_GOAL_UNAVAILABLE_MESSAGE.to_string())?;
    if let Some(current) = &snapshot.goal {
        if current.status == GoalStatus::Active {
            return Err(active_goal_message(current.revision));
        }
    }
    Ok(snapshot)
}

fn cap_display(objective: &str) -> String {
    let first_line = objective.split('\n').next().unwrap_or(objective);
    if first_line.chars().count() > 96 {
        let mut out: String = first_line.chars().take(95).collect();
        out.push('…');
        out
    } else {
        first_line.to_string()
    }
}

fn propose_goal(
    service: Option<&GoalService>,
    state: &SharedState,
    session_id: &str,
    turn_key: Option<&str>,
    args: &Value,
    approval: Option<&dyn Fn(&ProposalPrompt) -> bool>,
) -> Value {
    let objective = match parse_propose_goal_args(args) {
        Ok(objective) => objective,
        Err(message) => return error_result(message),
    };
    // 先过 blocker：不给用户看一个注定设不上的提案（上游注释同因）。
    let snapshot = match propose_goal_blocker(service, state, session_id, turn_key) {
        Ok(snapshot) => snapshot,
        Err(message) => return error_result(message),
    };
    let Some(service) = service else {
        return error_result(PROPOSE_GOAL_UNAVAILABLE_MESSAGE.to_string());
    };

    let reviewed_goal = snapshot.goal.as_ref().map(|goal| GoalExpectedVersion {
        goal_id: goal.goal_id.clone(),
        revision: goal.revision,
    });
    let prompt = ProposalPrompt::new(snapshot.goal.as_ref(), &objective);
    let Some(approve) = approval else {
        // 审批通道未接线：失败关闭——绝不当成已批准，也不记 pending。
        return error_result(PROPOSE_GOAL_APPROVAL_UNAVAILABLE_MESSAGE.to_string());
    };
    if !approve(&prompt) {
        return error_result(PROPOSE_GOAL_NOT_APPROVED_MESSAGE.to_string());
    }

    // 确认框开着时 `/goal` 可能改过会话：批准后重跑 blocker，并核对展示确认框时的版本。
    let current = match propose_goal_blocker(Some(service), state, session_id, turn_key) {
        Ok(snapshot) => snapshot,
        Err(message) => return error_result(message),
    };
    if !matches_reviewed_goal(current.goal.as_ref(), &reviewed_goal) {
        return error_result(PROPOSE_GOAL_CHANGED_MESSAGE.to_string());
    }
    let Some(turn_key) = turn_key else {
        return error_result(PROPOSE_GOAL_NO_TURN_MESSAGE.to_string());
    };
    let proposal = PendingGoalProposal {
        objective: objective.clone(),
        reviewed_goal,
        turn_key: turn_key.to_string(),
    };
    if !set_pending_goal_proposal(session_id, proposal) {
        return error_result(PROPOSE_GOAL_PENDING_MESSAGE.to_string());
    }

    let mut payload = json!({
        "approved": true,
        "objective": objective.clone(),
        "next": PROPOSE_GOAL_APPROVED_NEXT,
    });
    if let Some(current_goal) = &current.goal {
        payload["replacesGoalId"] = json!(&current_goal.goal_id);
    }
    ok_result(
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
        format!("Goal approved · {}", cap_display(&objective)),
        false,
    )
}

// ---------------------------------------------------------------------------
// apply_pending_goal_proposal
// ---------------------------------------------------------------------------

/// 应用一条已批准的提案的结果（上游 `ApplyPendingGoalProposalResult` + coder 的「无提案」）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // `GoalRecord` 是 qwen 返回结构的一部分；装箱会改公开形状
pub enum ApplyOutcome {
    /// 该会话没有待应用的提案（turn 正常收尾的常见路径）：什么都不做。
    None,
    /// 提案已生效，返回新 Goal 记录。
    Applied(GoalRecord),
    /// 提案已过期：展示后 Goal 变了 / 变 active / 冲突 / 非法迁移。`reason` 可直接给用户。
    Changed(String),
    /// 运行时不可用（恢复失败、持久化失败、dispatch 后没有 Goal 等）。
    Unavailable(String),
}

/// 把已批准的提案设成会话 Goal（上游 `applyPendingGoalProposal`，goal-tools.ts:591-656）。
///
/// **只在提出该提案的那个 turn 真正结束时调用**：先 [`pending_goal_proposal`] 核对
/// `turn_key` 属于本 turn，再调本函数。函数会先把 pending 取走（无论成败都算消费掉，
/// 不重试；失败时给出回落到 `/goal set` 的后续文案由调用方决定）。
///
/// 与上游的差异：上游的 `approvalSignal`（plan mode 撤销批准）在 coder 没有对应物，跳过。
pub fn apply_pending_goal_proposal(
    service: &GoalService,
    state: &SharedState,
    session_id: &str,
) -> ApplyOutcome {
    let Some(proposal) = pending_registry().remove(session_id) else {
        return ApplyOutcome::None;
    };
    let objective = proposal.objective.trim().to_string();
    let snapshot = match service.get_snapshot(state, session_id) {
        Ok(snapshot) => snapshot,
        Err(error) => return ApplyOutcome::Unavailable(error.message()),
    };
    let current = snapshot.goal;
    if let Some(goal) = current.as_ref() {
        if goal.status == GoalStatus::Active {
            return ApplyOutcome::Changed(format!(
                "A Goal became active (revision {}) before the approved proposal could be set.",
                goal.revision
            ));
        }
    }
    if !matches_reviewed_goal(current.as_ref(), &proposal.reviewed_goal) {
        return ApplyOutcome::Changed(PROPOSE_GOAL_CHANGED_MESSAGE.to_string());
    }
    // 有 Goal → 只能按 reviewed 版本替换，且不得替换 active（refuse_if_active）；无 → create。
    let (request, refuse_if_active) = match &current {
        Some(goal) => (
            GoalControlRequest::Replace {
                objective,
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: goal.revision,
            },
            true,
        ),
        None => (GoalControlRequest::Create { objective }, false),
    };
    match service.dispatch(state, session_id, request, refuse_if_active) {
        Ok(response) => match response.snapshot.goal {
            Some(goal) => ApplyOutcome::Applied(goal),
            None => ApplyOutcome::Unavailable(
                "The Goal runtime accepted the request but reported no Goal.".to_string(),
            ),
        },
        Err(error @ GoalRuntimeError::Conflict(_)) => ApplyOutcome::Changed(error.message()),
        Err(error @ GoalRuntimeError::InvalidTransition(..)) => {
            ApplyOutcome::Changed(error.message())
        }
        Err(error @ GoalRuntimeError::PersistenceUnavailable(_)) => {
            ApplyOutcome::Unavailable(error.message())
        }
        Err(error @ GoalRuntimeError::Internal(_)) => ApplyOutcome::Unavailable(error.message()),
    }
}

#[cfg(test)]
mod tests;
