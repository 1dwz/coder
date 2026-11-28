//! 多角色团队：模型工具（队长的委派 / 等待 / 查询 / 取消 / 名册；成员的回报）。
//!
//! 工具名与语义复刻 open-vetta 的 `team_*`，裁到本仓需要的子集：
//!
//! | 工具 | 作用 | 谁能用 |
//! |---|---|---|
//! | `team_delegate_task` | 把一项有边界的目标交给某位成员，**立刻**返回任务 id | 仅队长 |
//! | `team_wait_tasks` | 等最多 N 项任务出现状态变化，可设超时；超时 ≠ 失败 | 队长（成员也可查自己的） |
//! | `team_get_task` | 读某项任务的当前状态与已发布结果 | 全体 |
//! | `team_cancel_task` | 取消派给他人的一项任务 | 仅队长 |
//! | `team_list_members` | 读当前名册：职责、可用状态 | 全体 |
//! | `team_report` | 成员发布结论；**只有它能让任务进入 completed** | 仅成员 |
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
pub const WAIT: &str = "team_wait_tasks";
pub const GET_TASK: &str = "team_get_task";
pub const CANCEL: &str = "team_cancel_task";
pub const LIST_MEMBERS: &str = "team_list_members";
pub const REPORT: &str = "team_report";

/// 模型可能调到的全部团队工具名（含两边共用的）。
pub fn all_tool_names() -> [&'static str; 6] {
    [DELEGATE, WAIT, GET_TASK, CANCEL, LIST_MEMBERS, REPORT]
}

/// 是不是团队工具（`agent` 工具轮据此分流）。
pub fn is_team_tool(name: &str) -> bool {
    all_tool_names().contains(&name)
}

/// 队长工具名清单（装配 / 分发 / 测试共用）。
pub fn leader_tool_names() -> [&'static str; 5] {
    [DELEGATE, WAIT, GET_TASK, CANCEL, LIST_MEMBERS]
}

/// 成员工具名清单。
pub fn member_tool_names() -> [&'static str; 4] {
    [WAIT, GET_TASK, LIST_MEMBERS, REPORT]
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

/// 队长的五个工具定义。
pub fn leader_tool_defs() -> Vec<common::ToolDef> {
    vec![
        def_(
            DELEGATE,
            "Delegate a bounded task to a team member by id. Returns a task id immediately (asynchronous): the member works in its own session in parallel. Task text must be self-contained (goal, acceptance criteria, relevant files) — the member cannot see this conversation. Delegate independent tasks in one turn, then use team_wait_tasks.\n\n`scope` names the deliverable this task belongs to (e.g. \"login-fix\"). Every task for the SAME deliverable must reuse the SAME scope: acceptance failures are counted per scope with a hard cap, so a re-assignment after a failed review belongs to the same scope. Omit it for one-off tasks (each task then has its own independent budget).",
            json!({
                "member": {"type": "string", "description": "Member id from team_list_members."},
                "task": {"type": "string", "description": "Self-contained task: goal, acceptance criteria, relevant files."},
                "scope": {"type": "string", "description": "Name of the deliverable this task belongs to. Reuse the same name when reassigning work for the same deliverable after a failed review; omit for one-off tasks."}
            }),
            &["member", "task"],
        ),
        def_(
            WAIT,
            "Wait for up to `limit` team tasks to change status, with a bounded timeout. A timeout is NOT a failure and does NOT cancel anything: tasks keep running and their results will arrive as public messages. Only tasks that changed since the call are returned.",
            json!({
                "task_ids": {"type": "array", "items": {"type": "string"}, "description": "Restrict to these task ids; omit for all tasks of this team."},
                "timeout_secs": {"type": "integer", "description": "Max seconds to wait (default 120, max 600)."},
                "limit": {"type": "integer", "description": "Max tasks to return (default 8)."}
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
        DELEGATE if !member => delegate(state, session_id, args),
        CANCEL if !member => cancel(state, session_id, args),
        REPORT if member => report(state, session_id, args),
        WAIT => json!({"ok": false, "error": "team_wait_tasks 必须经 wait_async 执行"}),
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
        "status": t.status,
        "task": t.task,
        "result": t.result,
        "error": t.error,
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

fn delegate(state: &SharedState, session_id: &str, args: &serde_json::Value) -> serde_json::Value {
    let member = match str_arg(args, "member") {
        Ok(m) => m.to_string(),
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let task = match str_arg(args, "task") {
        Ok(t) => t.to_string(),
        Err(e) => return json!({"ok": false, "error": e}),
    };
    // `scope` 可选：缺省 = 这张任务独立成链、不与别人共享返工预算。
    let scope = args
        .get("scope")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some((team_id, _)) = team_of(state, session_id) else {
        return json!({"ok": false, "error": "本会话没有绑定团队；用 team_list_members 确认"});
    };
    match runtime::delegate(state, session_id, &team_id, &member, &task, scope) {
        Ok(t) => json!({
            "ok": true,
            "task_id": t.id,
            "status": t.status,
            "member": t.member_id,
            "scope": t.scope_id,
            "note": "已受理，成员正在并行执行；用 team_wait_tasks 等结果，或先派下一项。"
        }),
        Err(e) => {
            let msg = format!("{e:#}");
            let full = e.chain().any(|c| c.is::<crate::db::TeamTaskFull>());
            // 返工预算用尽必须与「任务满了」「参数错了」区分开：它是**按规则拒绝**，
            // 模型该据此向用户交付阻塞，而不是换个措辞重试。
            let exhausted = e
                .chain()
                .find_map(|c| c.downcast_ref::<runtime::AcceptanceExhausted>());
            let mut out = json!({"ok": false, "error": msg, "task_limit_reached": full});
            if let Some(x) = exhausted {
                out["acceptance_exhausted"] = json!(true);
                out["scope"] = json!(x.scope);
                out["rounds"] = json!(x.rounds);
            }
            out
        }
    }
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

/// 有界等待：轮询任务状态，直到有变化 / 超时 / 取消。**超时不是失败**。
///
/// 用 `tokio::select!` 与取消信号竞速：用户点停止时立刻返回，不空等到超时。
///
/// # 两种「有新东西」必须都返回
///
/// 1. **相对调用时刻发生了变化**的任务（`before` 快照比对）；
/// 2. **还没被任何一轮读到的终态结论**（`delivered_at IS NULL`）。
///
/// 第 2 条是「队长本轮结束时到达的结论永久丢失」的修法核心：推送路径只对活跃 run 生效，
/// 队长不在活跃 run 里时结论只落库；若本工具只报「相对调用时刻变了」，那条早已完成的
/// 结论在快照里不算变化，于是它等满超时返回「这段时间内没有新变化」，
/// 模型据此判断「成员还没做完」，用户那边也永远看不到结果。
///
/// 返回里的 `elapsed_secs` / `pending` 让「等待本身」可见：调用方（前端工具行）
/// 能显示「已等 N 秒、仍有 M 项在执行」，而不是一段纯空白。
pub async fn wait_async(
    state: &SharedState,
    session_id: &str,
    member: bool,
    args: &serde_json::Value,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> serde_json::Value {
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(120)
        .clamp(1, 600);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(8)
        .clamp(1, 50) as usize;
    let only: Option<Vec<String>> = args.get("task_ids").and_then(|v| v.as_array()).map(|a| {
        a.iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    });
    let leader = match leader_session_of(state, session_id) {
        Some(l) => l,
        None => return json!({"ok": false, "error": "找不到队长会话"}),
    };
    let mine = |t: &crate::db::TeamTask| {
        only.as_ref().is_none_or(|o| o.contains(&t.id))
            && (!member || t.member_session_id.as_deref() == Some(session_id))
    };
    let snapshot = || -> Vec<crate::db::TeamTask> {
        state
            .db
            .list_team_tasks(&leader)
            .unwrap_or_default()
            .into_iter()
            .filter(mine)
            .collect()
    };
    // 未读的终态结论：与快照比对**并行**取（它们不算「变化」，必须单独判）。
    let undelivered = || -> Vec<crate::db::TeamTask> {
        state
            .db
            .undelivered_team_reports(&leader)
            .unwrap_or_default()
            .into_iter()
            .filter(mine)
            .collect()
    };
    let before: std::collections::BTreeMap<String, (String, Option<String>)> = snapshot()
        .into_iter()
        .map(|t| (t.id.clone(), (t.status.clone(), t.result.clone())))
        .collect();
    let started = tokio::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(timeout_secs);
    let mut cancelled = false;
    let mut changed: Vec<crate::db::TeamTask>;
    let mut fresh: Vec<crate::db::TeamTask>;
    loop {
        changed = snapshot()
            .into_iter()
            .filter(|t| {
                before
                    .get(&t.id)
                    .is_none_or(|b| b != &(t.status.clone(), t.result.clone()))
            })
            .collect();
        fresh = undelivered();
        if !changed.is_empty() || !fresh.is_empty() {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            changed.clear();
            fresh.clear();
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
                        changed = Vec::new();
                        fresh = Vec::new();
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
    if cancelled {
        return json!({
            "ok": true,
            "cancelled": true,
            "tasks": [],
            "elapsed_secs": elapsed_secs,
            "note": "等待被停止；任务未受影响",
        });
    }
    // 合并：未投递的终态结论排在前（它们本来就是「你已经错过的东西」）。
    let mut merged: Vec<crate::db::TeamTask> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for t in fresh.into_iter().chain(changed) {
        if seen.insert(t.id.clone()) {
            merged.push(t);
        }
    }
    let has_news = !merged.is_empty();
    let tasks: Vec<serde_json::Value> = merged.iter().take(limit).map(task_json).collect();
    // 读过的才标已投递：只标真正返回给模型的那些（被 limit 截掉的留到下次）。
    let delivered_ids: Vec<String> = merged
        .iter()
        .take(limit)
        .filter(|t| matches!(t.status.as_str(), "completed" | "failed" | "cancelled"))
        .map(|t| t.id.clone())
        .collect();
    if !delivered_ids.is_empty() {
        if let Err(e) = state.db.mark_team_reports_delivered(&delivered_ids) {
            tracing::warn!("标记成员结论已投递失败（下次会重复读到）: {e:#}");
        }
    }
    // 「仍在执行」的条数：给「等待中还有什么在跑」一个可读读数。
    let pending = snapshot()
        .into_iter()
        .filter(|t| matches!(t.status.as_str(), "queued" | "running"))
        .count();
    json!({
        "ok": true,
        "timed_out": !has_news,
        "tasks": tasks,
        "pending": pending,
        "elapsed_secs": elapsed_secs,
        "note": if has_news {
            ""
        } else {
            "这段时间内没有新变化。这不是失败，也没有取消任何任务；成员仍在执行。"
        },
    })
}

/// 按会话归属把团队工具追加进下发集合：队长 5 个、成员 4 个、非团队会话 0 个。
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
            .filter(|d| matches!(d.name.as_str(), WAIT | GET_TASK | LIST_MEMBERS))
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
