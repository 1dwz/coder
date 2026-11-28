//! 多角色团队：模型工具（队长的委派 / 查询 / 取消 / 名册；成员的回报）。
//!
//! 工具名与语义复刻 open-vetta 的 `team_*`，裁到本仓需要的子集：
//!
//! | 工具 | 作用 | 谁能用 |
//! |---|---|---|
//! | `team_delegate_task` | **一次派一或多个目标，并阻塞到这一批全部结束**，返回每位成员的结论与它调用过的工具 | 仅队长 |
//! | `team_get_task` | 读某项任务的当前状态与已发布结果 | 全体 |
//! | `team_cancel_task` | 取消派给他人的一项任务 | 仅队长 |
//! | `team_list_members` | 读当前名册：职责、可用状态 | 全体 |
//! | `team_report` | 成员发布结论；**只有它能让任务进入 completed** | 仅成员 |
//!
//! # 为什么没有 `team_wait_tasks`
//!
//! 老形状是「派发立刻返回 + 另调一个工具等」。代价有两个：模型每轮要自己维护
//! 「我派了哪些、还差哪些」；**用户看到的是两张互不相干的卡片**——委派那张只有一行
//! 「ok」，等待那张只有「已等 3s」。把等待并进委派之后，一次调用就是一段完整的工作：
//! 派了什么、每个成员做到哪一步、结论是什么，全在同一张卡片的同一次展开里。
//!
//! 超时语义原样保留：**超时不是失败、不取消任何任务**，未完成的结论由下一轮或轮首注入补齐。
//!
//! # 谁能调哪个由**下发集合**决定，不由执行期拒绝决定
//!
//! 队长的 run 不下发 `team_report`，成员的 run 不下发 `team_delegate_task` / `team_cancel_task`。
//! 对模型而言看不到的工具完全不可见——下发一个只会报错的工具只会诱使它反复试错。
//! 执行期仍再判一次（[`execute`] 里），兜住模型幻觉出的同名调用。

use serde_json::json;

use crate::state::SharedState;

use super::def;
use super::runtime::{self, is_member_session};

pub const DELEGATE: &str = "team_delegate_task";
pub const GET_TASK: &str = "team_get_task";
pub const CANCEL: &str = "team_cancel_task";
pub const LIST_MEMBERS: &str = "team_list_members";
pub const REPORT: &str = "team_report";

/// 一次委派最多带几个任务。
///
/// 取 8：一支团队同时在飞的任务通常两三个，8 足够一次把一轮并行工作全派出去，
/// 又不至于让一次工具结果（每项都带结论与工具流水）大到吞掉上下文。
pub const MAX_DELEGATE_BATCH: usize = 8;

/// 默认等待上限（秒）。超时**不是失败**：任务继续跑，未完成的结论下一轮补上。
pub const DEFAULT_WAIT_SECS: u64 = 900;
/// 等待上限的硬顶（秒）。
pub const MAX_WAIT_SECS: u64 = 3600;

/// 模型可能调到的全部团队工具名（含两边共用的）。
pub fn all_tool_names() -> [&'static str; 5] {
    [DELEGATE, GET_TASK, CANCEL, LIST_MEMBERS, REPORT]
}

/// 是不是团队工具（`agent` 工具轮据此分流）。
pub fn is_team_tool(name: &str) -> bool {
    all_tool_names().contains(&name)
}

/// 队长工具名清单（装配 / 分发 / 测试共用）。
pub fn leader_tool_names() -> [&'static str; 4] {
    [DELEGATE, GET_TASK, CANCEL, LIST_MEMBERS]
}

/// 成员工具名清单。
pub fn member_tool_names() -> [&'static str; 3] {
    [GET_TASK, LIST_MEMBERS, REPORT]
}

fn def_(
    name: &str,
    description: &str,
    properties: serde_json::Value,
    required: &[&str],
) -> common::ToolDef {
    common::ToolDef {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }),
    }
}

/// 队长的四个工具定义。
pub fn leader_tool_defs() -> Vec<common::ToolDef> {
    vec![
        def_(
            DELEGATE,
            "Delegate one or more bounded tasks to team members, then WAIT until every task in this call has finished. Members work in their own sessions **in parallel**, so put independent work in the same call (up to 8 tasks) instead of calling this repeatedly. The result carries, per task: status, the member's published conclusion, and the tools that member actually ran (path/command + success).\n\nTask text must be self-contained (goal, acceptance criteria, relevant files) — the member cannot see this conversation.\n\n`scope` names the deliverable a task belongs to (e.g. \"login-fix\"). Every task for the SAME deliverable must reuse the SAME scope: acceptance failures are counted per scope with a hard cap, so a re-assignment after a failed review belongs to the same scope. Omit it for one-off tasks.\n\nWaiting is bounded (`wait_secs`, default 900). `timed_out: true` is NOT a failure and nothing was cancelled: the members are still working and their conclusions arrive as public messages (next turn, or at the start of your next message).",
            json!({
                "tasks": {
                    "type": "array",
                    "description": "Tasks to delegate in this call (1-8). They run in parallel.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "member": {"type": "string", "description": "Member id from team_list_members."},
                            "task": {"type": "string", "description": "Self-contained task: goal, acceptance criteria, relevant files."},
                            "scope": {"type": "string", "description": "Deliverable name; reuse it when reassigning the same deliverable after a failed review."}
                        },
                        "required": ["member", "task"]
                    }
                },
                "wait_secs": {"type": "integer", "description": "Max seconds to wait for this batch (default 900, max 3600). A timeout is not a failure."},
                "member": {"type": "string", "description": "Shorthand for a single-task call: member id (use `tasks` to delegate more than one)."},
                "task": {"type": "string", "description": "Shorthand for a single-task call: the task text."},
                "scope": {"type": "string", "description": "Shorthand for a single-task call: deliverable name."}
            }),
            &[],
        ),
        def_(
            GET_TASK,
            "Read a team task's current status, waiting reason and published result.",
            json!({"task_id": {"type": "string"}}),
            &["task_id"],
        ),
        def_(
            CANCEL,
            "Cancel a task you delegated to a member (lead only). Running members are stopped.",
            json!({"task_id": {"type": "string"}}),
            &["task_id"],
        ),
        def_(
            LIST_MEMBERS,
            "List the team roster: each member's id, effective role and whether it is idle or busy.",
            json!({}),
            &[],
        ),
    ]
}

/// 成员的 `team_report` 定义。
pub fn report_tool_def() -> common::ToolDef {
    def_(
        REPORT,
        "Publish your result for a delegated task back to the team lead. This is the ONLY way a task becomes completed — the lead cannot see anything you did not publish here. Use status=failed with a precise reason when blocked; the lead decides whether to retry or reassign.",
        json!({
            "task_id": {"type": "string", "description": "The task id from the delegation message."},
            "status": {"type": "string", "enum": ["done", "failed"], "description": "done = goal achieved; failed = blocked or could not complete."},
            "result": {"type": "string", "description": "Your conclusion: what was done, where (files/paths), how to verify. For failed: the precise reason and what you need."}
        }),
        &["task_id", "status", "result"],
    )
}

/// 统一执行入口（由 `agent` 的工具轮分流到这里；与 `goal::tool::execute` 同一形态）。
///
/// 返回交给模型的 JSON 字符串。身份判定用**会话归属**（`parent_session_id`），不用模型自报。
pub fn execute(
    state: &SharedState,
    session_id: &str,
    name: &str,
    args: &serde_json::Value,
) -> String {
    let member = is_member_session(&state.db, session_id);
    let allowed = if member {
        member_tool_names().contains(&name)
    } else {
        leader_tool_names().contains(&name)
    };
    if !allowed {
        return json!({
            "ok": false,
            "error": format!("{name} 不是你在这个团队里可用的工具（{}）", if member {"成员"} else {"队长"})
        })
        .to_string();
    }
    let out = match name {
        // 委派必须走异步通道：它派完一批之后**阻塞等待**这些任务结束（见 [`delegate_async`]）。
        // 同步表里给一条明确的错误，而不是在这里假装派完就返回——那会让模型以为
        // 「已经拿到结果」，而实际上一个成员都还没开始。
        DELEGATE if !member => json!({
            "ok": false,
            "error": "team_delegate_task 必须经异步通道执行（它派完会等待这批任务结束）"
        }),
        CANCEL if !member => cancel(state, session_id, args),
        REPORT if member => report(state, session_id, args),
        GET_TASK => get_task(state, session_id, args),
        LIST_MEMBERS => list_members(state, session_id, member),
        _ => json!({"ok": false, "error": format!("未知团队工具: {name}")}),
    };
    out.to_string()
}

fn str_arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("参数 {key} 必须是非空字符串"))
}

/// 队长会话 id：队长自己就是队长；成员回指 `parent_session_id`。
fn leader_session_of(state: &SharedState, session_id: &str) -> Option<String> {
    let s = state.db.get_session(session_id).ok().flatten()?;
    Some(s.parent_session_id.unwrap_or_else(|| s.id.clone()))
}

fn team_of(state: &SharedState, session_id: &str) -> Option<(String, def::Team)> {
    let s = state.db.get_session(session_id).ok().flatten()?;
    let id = s.team_id?;
    let team = def::load(&id)?;
    Some((id, team))
}

fn task_json(t: &crate::db::TeamTask) -> serde_json::Value {
    json!({
        "id": t.id,
        "member": t.member_id,
        "member_session_id": t.member_session_id,
        "status": t.status,
        "task": t.task,
        "result": t.result,
        "error": t.error,
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

/// 一项目标（`tasks` 数组的一项，或单任务模式的简写）。
#[derive(Debug)]
pub(crate) struct DelegateReq {
    pub(crate) member: String,
    pub(crate) task: String,
    pub(crate) scope: Option<String>,
}

/// 解析委派参数：`tasks` 数组优先，其次单任务简写（`member` + `task`）。
///
/// 两种形态都收：`tasks` 是一次派多个的正路（同一调用内并行、一次等完），
/// 单任务简写保留是为了让模型在「只派一件事」时不至于因为少写一层数组就失败。
pub(crate) fn parse_delegate_reqs(args: &serde_json::Value) -> Result<Vec<DelegateReq>, String> {
    let scope_of = |v: &serde_json::Value| {
        v.get("scope")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut out: Vec<DelegateReq> = Vec::new();
    if let Some(items) = args.get("tasks").and_then(|v| v.as_array()) {
        for (i, item) in items.iter().enumerate() {
            let member = item
                .get("member")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("tasks[{i}].member 必须是非空字符串"))?;
            let task = item
                .get("task")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("tasks[{i}].task 必须是非空字符串"))?;
            out.push(DelegateReq {
                member: member.to_string(),
                task: task.to_string(),
                scope: scope_of(item),
            });
        }
    }
    if out.is_empty() {
        // 单任务简写
        let member = str_arg(args, "member")?;
        let task = str_arg(args, "task")?;
        out.push(DelegateReq {
            member: member.to_string(),
            task: task.to_string(),
            scope: scope_of(args),
        });
    }
    if out.len() > MAX_DELEGATE_BATCH {
        return Err(format!(
            "一次最多派 {MAX_DELEGATE_BATCH} 个任务（本次 {} 个）；多出来的请下一轮再派",
            out.len()
        ));
    }
    Ok(out)
}

/// 把一条任务的执行读数带进结果：状态、结论、它这次调用过哪些工具。
///
/// `tools` 是**服务端读时投影**（`Db::team_task_tools`：收尾快照优先、运行中读事件日志），
/// 不是模型自报——卡片三层展开的第 3 层就是它。
fn task_result_json(state: &SharedState, t: &crate::db::TeamTask) -> serde_json::Value {
    let tools = match state.db.team_task_tools(t) {
        Ok(v) => v,
        Err(e) => {
            // 读不出来如实降级：面板少一段流水，但**不能**谎称「它没调过工具」。
            tracing::warn!(task = %t.id, "读取成员工具流水失败（结果里按空给出）: {e:#}");
            Vec::new()
        }
    };
    json!({
        "id": t.id,
        "member": t.member_id,
        "status": t.status,
        "task": t.task,
        "result": t.result,
        "error": t.error,
        "tools": tools,
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

/// `team_delegate_task`：**派一批 + 阻塞等这批全部结束**。
///
/// # 一次调用就是一段完整工作
///
/// 派出去的任务在**不同成员的会话里并行执行**（同一成员按车道排队）。派完之后这里等
/// 它们全部进入终态（completed / failed / cancelled），再一次性把结果交回去：
/// 每个成员的状态、已发布的结论、以及它这次**实际调用过的工具**。
///
/// # 三条边界
///
/// - **超时不是失败**：`timed_out: true` 表示这批没在时限内结束，任务继续跑、
///   不取消任何东西；未完成的结论由下一轮或轮首注入补齐（`delivered_at IS NULL`）。
/// - **可被打断**：与取消信号竞速，用户点停止时立刻返回（`cancelled: true`），
///   任务本身不受影响。
/// - **窗口内不重复投递结论**：等待期间登记 `runtime::register_wait`，`deliver_report`
///   见到它就只落库不注入——结论会作为本工具的结果送达，同一事实不该有两条通路。
pub async fn delegate_async(
    state: &SharedState,
    session_id: &str,
    args: &serde_json::Value,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> serde_json::Value {
    // 身份兜底：本函数被 `agent` 的工具轮直接调用，绕过了 `execute` 的那道检查。
    // 成员再派任务会造出「成员指挥成员」的链，而那套子会话的工具集里根本没有这个工具。
    if is_member_session(&state.db, session_id) {
        return json!({ "ok": false, "error": "team_delegate_task 只有编排者可用" });
    }
    let reqs = match parse_delegate_reqs(args) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let Some((team_id, _)) = team_of(state, session_id) else {
        return json!({ "ok": false, "error": "本会话没有绑定团队；用 team_list_members 确认" });
    };
    let wait_secs = args
        .get("wait_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_WAIT_SECS)
        .clamp(1, MAX_WAIT_SECS);

    // ① 逐个派发。个别失败不推倒整批：把失败项如实列在 `rejected` 里，
    //    成功的那些仍然并行跑——「一个成员忙/额度满」不该废掉另外三个人的工作。
    let mut ids: Vec<String> = Vec::new();
    let mut rejected: Vec<serde_json::Value> = Vec::new();
    for req in &reqs {
        match runtime::delegate(
            state,
            session_id,
            &team_id,
            &req.member,
            &req.task,
            req.scope.as_deref(),
        ) {
            Ok(t) => ids.push(t.id),
            Err(e) => {
                let msg = format!("{e:#}");
                let full = e.chain().any(|c| c.is::<crate::db::TeamTaskFull>());
                // 返工预算用尽必须与「任务满了」「参数错了」区分开：它是**按规则拒绝**，
                // 模型该据此向用户交付阻塞，而不是换个措辞重试。
                let exhausted = e
                    .chain()
                    .find_map(|c| c.downcast_ref::<runtime::AcceptanceExhausted>());
                let mut item = json!({
                    "ok": false, "member": req.member, "error": msg, "task_limit_reached": full,
                });
                if let Some(x) = exhausted {
                    item["acceptance_exhausted"] = json!(true);
                    item["scope"] = json!(x.scope);
                    item["rounds"] = json!(x.rounds);
                }
                rejected.push(item);
            }
        }
    }
    if ids.is_empty() {
        let first_error = rejected
            .first()
            .and_then(|v| v.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("没有任务被派出")
            .to_string();
        let mut out = json!({
            "ok": false, "error": first_error, "rejected": rejected,
            "note": "一个任务都没派出去；先按上面的原因修正，再重派。",
        });
        if let Some(x) = rejected
            .iter()
            .find(|v| v.get("acceptance_exhausted") == Some(&json!(true)))
        {
            out["acceptance_exhausted"] = json!(true);
            out["scope"] = x["scope"].clone();
            out["rounds"] = x["rounds"].clone();
        }
        return out;
    }

    // ② 等这批全部终态。**登记等待**：这期间成员结论不注入对话流（见 `register_wait`）。
    let _wait = state
        .runs
        .active_run_for_session(session_id)
        .map(|rid| runtime::register_wait(&rid));
    let started = tokio::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(wait_secs);
    let mut cancelled = false;
    loop {
        let tasks = match state.db.list_team_tasks(session_id) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(leader = %session_id, "读取团队任务失败（继续等待）: {e:#}");
                Vec::new()
            }
        };
        let pending = tasks
            .iter()
            .filter(|t| ids.iter().any(|id| id == &t.id))
            .filter(|t| matches!(t.status.as_str(), "queued" | "running"))
            .count();
        if pending == 0 {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        // 与取消信号竞速；无 run 上下文（测试）时只睡眠。
        let sleep = tokio::time::sleep(std::time::Duration::from_millis(400));
        if let Some(rx) = cancel.as_ref() {
            let mut rx = rx.clone();
            tokio::select! {
                biased;
                _ = rx.changed() => {
                    if *rx.borrow() {
                        cancelled = true;
                        break;
                    }
                }
                _ = sleep => {}
            }
        } else {
            sleep.await;
        }
    }
    let elapsed_secs = started.elapsed().as_secs();

    // ③ 收尾读数：按派发顺序给每一项（顺序稳定，模型与卡片都按同一顺序读）。
    let all = state.db.list_team_tasks(session_id).unwrap_or_default();
    let mut out_tasks: Vec<serde_json::Value> = Vec::new();
    let mut pending = 0usize;
    let mut delivered: Vec<String> = Vec::new();
    for id in &ids {
        let Some(t) = all.iter().find(|t| &t.id == id) else {
            continue;
        };
        if matches!(t.status.as_str(), "queued" | "running") {
            pending += 1;
        } else {
            // 已经在本结果里交出去的结论，不必再在下一轮重复注入。
            delivered.push(t.id.clone());
        }
        out_tasks.push(task_result_json(state, t));
    }
    if !delivered.is_empty() {
        if let Err(e) = state.db.mark_team_reports_delivered(&delivered) {
            tracing::warn!("标记成员结论已投递失败（下轮会重复读到）: {e:#}");
        }
    }
    let timed_out = pending > 0 && !cancelled;
    json!({
        "ok": true,
        "cancelled": cancelled,
        "timed_out": timed_out,
        "elapsed_secs": elapsed_secs,
        "pending": pending,
        "tasks": out_tasks,
        "rejected": rejected,
        "note": if cancelled {
            "等待被停止；已派出的任务未受影响，会继续跑到结束。"
        } else if timed_out {
            "这批没在时限内全部结束。这不是失败、也没有取消任何任务；仍在执行的成员会继续工作，它们的结论会作为公开消息送到下一轮。"
        } else {
            "这一批全部结束。"
        },
    })
}

fn cancel(state: &SharedState, session_id: &str, args: &serde_json::Value) -> serde_json::Value {
    let Ok(id) = str_arg(args, "task_id") else {
        return json!({"ok": false, "error": "参数 task_id 必须是非空字符串"});
    };
    // 归属校验：任务 id 不是授权凭据。`report` / `get_task` 都校验了，
    // 这里漏掉意味着任何编排会话都能取消别的会话的任务。
    match state.db.get_team_task(id) {
        Ok(Some(t)) if t.team_session_id == session_id => {}
        Ok(Some(_)) => return json!({"ok": false, "error": "这个任务不属于本会话的团队"}),
        Ok(None) => return json!({"ok": false, "error": format!("任务 {id} 不存在")}),
        Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
    }
    match state.db.cancel_team_task(id) {
        Ok(Some(run_id)) => {
            if let Some(run) = run_id.as_deref() {
                state.runs.request_cancel(run);
            }
            // 车道空出来了：把该成员的下一条 queued 启动起来。
            if let Ok(Some(t)) = state.db.get_team_task(id) {
                runtime::start_next_for_member(state, session_id, &t.member_id);
            }
            json!({"ok": true, "task_id": id, "status": "cancelled"})
        }
        Ok(None) => json!({"ok": false, "error": "任务已是终态（完成/失败/已取消），无法取消"}),
        Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
    }
}

fn report(state: &SharedState, session_id: &str, args: &serde_json::Value) -> serde_json::Value {
    let Ok(id) = str_arg(args, "task_id") else {
        return json!({"ok": false, "error": "参数 task_id 必须是非空字符串"});
    };
    let status = args
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("done");
    let Ok(result) = str_arg(args, "result") else {
        return json!({"ok": false, "error": "结论 result 不能为空：没发布的结论队长收不到"});
    };
    let Some(task) = state.db.get_team_task(id).ok().flatten() else {
        return json!({"ok": false, "error": format!("任务 {id} 不存在")});
    };
    let Some(leader) = leader_session_of(state, session_id) else {
        return json!({"ok": false, "error": "找不到队长会话"});
    };
    if task.team_session_id != leader || task.member_session_id.as_deref() != Some(session_id) {
        return json!({"ok": false, "error": "这个任务不是派给你的"});
    }
    let done = status == "done";
    let changed = if done {
        state.db.complete_team_task(id, result).unwrap_or(false)
    } else {
        state.db.fail_team_task(id, result).unwrap_or(false)
    };
    if !changed {
        return json!({"ok": false, "error": "任务已不处于进行中（可能已被取消），结论未被记录"});
    }
    // **返工预算**已在 `fail_team_task` 里消耗（唯一判据：任务变成 failed 就消耗一轮，
    // 覆盖成员回报失败 / run 出错 / 重启起不动全部路径）。这里只把读数带回去，
    // 让模型知道还剩几轮——不知道预算，它就会一直重派。
    let mut scope_rounds: Option<(String, i64)> = None;
    if !done {
        if let Some(scope) = task.scope_id.clone() {
            match state.db.acceptance_rounds(&scope) {
                Ok(n) => scope_rounds = Some((scope, n)),
                Err(e) => tracing::warn!(task = %id, "读取返工轮次失败（预算仍按规则生效）: {e:#}"),
            }
        }
    }
    let member_id = task.member_id.clone();
    let text = format!(
        "[团队成员 `{member_id}` {}] 任务 {id}\n{result}",
        if done {
            "发布了结论"
        } else {
            "报告失败"
        }
    );
    runtime::deliver_report(state, &leader, &[id.to_string()], &text);
    let mut out = json!({"ok": true, "task_id": id, "status": if done {"completed"} else {"failed"},
           "note": "结论已公开发布给队长。"});
    if let Some((scope, rounds)) = scope_rounds {
        out["scope"] = json!(scope);
        out["rounds"] = json!(rounds);
        out["rounds_left"] = json!((runtime::MAX_ACCEPTANCE_ROUNDS - rounds).max(0));
    }
    out
}

fn get_task(state: &SharedState, session_id: &str, args: &serde_json::Value) -> serde_json::Value {
    let Ok(id) = str_arg(args, "task_id") else {
        return json!({"ok": false, "error": "参数 task_id 必须是非空字符串"});
    };
    match state.db.get_team_task(id) {
        Ok(Some(t)) => {
            // 成员只能看自己的；队长看全部。
            if is_member_session(&state.db, session_id)
                && t.member_session_id.as_deref() != Some(session_id)
            {
                return json!({"ok": false, "error": "成员只能读自己的任务"});
            }
            json!({"ok": true, "task": task_json(&t)})
        }
        Ok(None) => json!({"ok": false, "error": format!("任务 {id} 不存在")}),
        Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
    }
}

fn list_members(state: &SharedState, session_id: &str, member: bool) -> serde_json::Value {
    let Some((team_id, team)) = team_of(state, session_id) else {
        return json!({"ok": false, "error": "本会话没有绑定团队"});
    };
    let leader = leader_session_of(state, session_id).unwrap_or_else(|| session_id.to_string());
    let tasks = state.db.list_team_tasks(&leader).unwrap_or_default();
    let members: Vec<serde_json::Value> = team
        .members
        .iter()
        .map(|m| {
            let busy = tasks
                .iter()
                .any(|t| t.member_id == m.id && matches!(t.status.as_str(), "queued" | "running"));
            json!({
                "id": m.id,
                "role": def::effective_role(m),
                "is_lead": m.id == team.lead,
                "busy": busy,
                "agent_exists": crate::roles::find(&m.id).is_some(),
            })
        })
        .collect();
    let _ = member;
    json!({"ok": true, "team": team_id, "members": members})
}

/// 按会话归属把团队工具追加进下发集合：队长 4 个、成员 3 个、非团队会话 0 个。
///
/// 与 `tool_assembly::append_goal_defs` 同一形态：先去重（MCP / 插件可能恰好注册了同名工具，
/// 上游对重名以 400 拒收）。
pub fn append_team_defs(
    defs: &mut Vec<common::ToolDef>,
    db: &crate::db::Db,
    session: Option<&str>,
) {
    let Some(sid) = session.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Ok(Some(s)) = db.get_session(sid) else {
        return;
    };
    // 判据走 `effective_team`（含未开始会话的当前选择），与 `identity::team_layer` 同源——
    // 两处各读一列必然分叉：预览里有团队段、工具却没下发。
    if crate::team::runtime::effective_team(db, sid).is_none() {
        return;
    }
    let member = s.parent_session_id.is_some();
    let all = leader_tool_defs();
    let add: Vec<common::ToolDef> = if member {
        all.into_iter()
            .filter(|d| matches!(d.name.as_str(), GET_TASK | LIST_MEMBERS))
            .chain(std::iter::once(report_tool_def()))
            .collect()
    } else {
        all
    };
    for d in add {
        if !defs.iter().any(|x| x.name == d.name) {
            defs.push(d);
        }
    }
}
