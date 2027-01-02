//! 一次派活怎么落地：校验 → 定名 → 建/找子会话 → 建 run 并启动 → 组装回执。
//!
//! 与 `subagent.rs` 主体（工具入口与终态回执）分开，是因为这一段的改动理由是
//! 「派活流程」而不是「对外 API 面」。

use super::name::{is_auto_name, next_teammate_name, sanitize_alias};
use super::{CAN_SPAWN, MAX_ACTIVE_TEAMMATES, MAX_DEPTH, MAX_TASK_BYTES};
use serde_json::{json, Value};

use crate::platform::db::Session;
use crate::platform::state::SharedState;

/// 把 `start_task` 的 `SessionBusy` 回执补成与「先判忙」那条同样的形状。
///
/// 只在这一种回执上生效（`busy == true` 且带 `run_id`）：其它错误（会话被删、建 run 失败）
/// 里那个 id 未必是活跃 run，硬塞一个 `teammate` 会把「失败了」说成「它在跑」。
pub(super) fn fill_busy_teammate(
    state: &SharedState,
    child: &Session,
    role: &str,
    err: &mut Value,
) {
    if err.get("busy").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(run_id) = err
        .get("run_id")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    // DB 读不得把 `Err` 与 `Ok(None)` 塌成同一种结果（原 `frontend/gates/dbWriteDiscipline.test.mjs` 已删，当前无机械门禁）：
    // 读不到就如实缺 `status`，但日志里必须留下痕迹。
    let status = match state.db.get_run(&run_id) {
        Ok(r) => r.map(|r| r.status),
        Err(e) => {
            tracing::warn!(run = %run_id, "读 run 失败，忙回执里 status 只能缺省: {e:#}");
            None
        }
    };
    err["teammate"] = teammate_json(child, role, status.as_deref(), Some(&run_id));
}

/// 读队友最近一次任务的结果。
///
/// `Err` 与 `Ok(None)` 不得塌成同一种结果（当前无机械门禁）：两种调用方（忙回执 / 插话回执）
/// 都靠它区分「读失败」与「没有任务」，而回执里宁可缺字段，也不许把「读不到」写成「没在跑」。
pub(super) struct LatestRun {
    pub id: Option<String>,
    pub status: Option<String>,
    /// 读库失败（不是「没有任务」）：回执文案要能说清是读不到。
    pub read_failed: bool,
}

impl LatestRun {
    /// 回执文案里用的 `(run, 状态)` 两段：读库失败说成「状态未知（读库失败）」，
    /// 与「没有任务」分开说。
    pub(super) fn labels(&self) -> (String, String) {
        if self.read_failed {
            return ("?".to_string(), "状态未知（读库失败）".to_string());
        }
        (
            self.id.clone().unwrap_or_else(|| "?".to_string()),
            self.status
                .clone()
                .unwrap_or_else(|| "状态未知".to_string()),
        )
    }
}

/// 读队友最近一次任务的 `(run_id, status)`；读不到时如实缺省并告警。
pub(super) fn latest_run_of(state: &SharedState, child: &Session) -> LatestRun {
    match state.db.latest_run(&child.id) {
        Ok(Some(r)) => LatestRun {
            id: Some(r.id),
            status: Some(r.status),
            read_failed: false,
        },
        Ok(None) => LatestRun {
            id: None,
            status: None,
            read_failed: false,
        },
        Err(e) => {
            tracing::warn!(
                child = %child.id,
                "读队友最近一次任务失败，回执将缺 run_id/status: {e:#}"
            );
            LatestRun {
                id: None,
                status: None,
                read_failed: true,
            }
        }
    }
}

/// `assign_task(insert=true)`：把一段话并进队友**正在跑的那一轮**（不新建 run）。
///
/// 与普通派活的两个区别都是硬要求：
///
/// - **判据是内存里的活跃 entry**（`active_run_for_session`），不是库里那一行 `runs.status`：
///   输入要被消费，必须有主循环在轮边界排空 inbox；`pending` 的 run 没有 entry，
///   插进去没人读——而库里看起来「有活跃 run」，回执就会报成功。
/// - **不建新 run、不认领交付**：插话不改变这一轮的归属与终态，所以不碰
///   `claim_subagent_delivery`；结论仍然只从这一轮的终态出口交付。
///
/// `Ok(None)`（判活跃与落库之间那一轮刚好收尾）**必须如实报失败**：
/// 说成功、而内容没有被写入，是「错误压成成功」的典型形态。
pub(super) fn insert_to_running(
    state: &SharedState,
    child: &Session,
    role: &str,
    task: &str,
) -> Value {
    let latest = latest_run_of(state, child);
    let Some(run_id) = state.runs.active_run_for_session(&child.id) else {
        let teammate = teammate_json(child, role, latest.status.as_deref(), latest.id.as_deref());
        return json!({
            "ok": false,
            "inserted": false,
            "error": format!(
                "队友「{}」现在没有在跑的任务（{}），没有可插入的轮次。\
                 去掉 insert 直接派活，它会立刻开新的一轮并从自己的历史接上。",
                child.title,
                match (latest.id.as_deref(), latest.status.as_deref()) {
                    (Some(r), Some(s)) => format!("最近一轮 {r} 是 {s}"),
                    _ if latest.read_failed => "读不到最近一轮的状态（读库失败）".to_string(),
                    _ => "读不到最近一轮的状态".to_string(),
                }
            ),
            "run_id": latest.id,
            "teammate": teammate,
        });
    };
    match state.runs.request_input(&run_id, task, None, None) {
        Ok(Some(_)) => {
            tracing::info!(child = %child.id, run = %run_id, "已向队友当前轮插入一段话");
            json!({
                "ok": true,
                "inserted": true,
                "run_id": run_id,
                "output": format!(
                    "已插入队友「{}」正在跑的任务（run {run_id}）：它会在下一个轮次边界读到这段话\
                     （不会打断正在生成的模型输出；但队友若正阻塞在 background_wait / wait_teammate 的\
                     等待里，会立即结束那次等待、马上处理这段话）。这是补充信息/纠偏，不是新任务——\
                     要给它新活，等这一轮结束后再加 assign_task。",
                    child.title
                ),
                "teammate": teammate_json(child, role, latest.status.as_deref(), Some(&run_id)),
            })
        }
        Ok(None) => json!({
            "ok": false,
            "inserted": false,
            "run_id": run_id,
            "error": format!(
                "队友「{}」的任务在插入前刚好结束（run {run_id}），这段话没有被写入。\
                 去掉 insert 直接派活即可（新的一轮会带上它的历史）。",
                child.title
            ),
            "teammate": teammate_json(child, role, latest.status.as_deref(), Some(&run_id)),
        }),
        Err(e) => {
            tracing::warn!(run = %run_id, "向队友当前轮插入失败: {e:#}");
            json!({
                "ok": false,
                "inserted": false,
                "run_id": run_id,
                "error": format!(
                    "没能插入：{e}。待生效的插入有上限，满了就等它消费一轮再试，不要重发同一段。"
                ),
                "teammate": teammate_json(child, role, latest.status.as_deref(), Some(&run_id)),
            })
        }
    }
}

/// 取任务正文；`required` 为真时缺失/空串直接报错。
pub(super) fn task_arg(args: &Value, required: bool) -> Result<&str, Value> {
    let task = args
        .get("task")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if required && task.is_empty() {
        return Err(json!({ "ok": false, "error": "task 不能为空" }));
    }
    if task.len() > MAX_TASK_BYTES {
        return Err(json!({
            "ok": false,
            "error": format!(
                "task 超过 {MAX_TASK_BYTES} 字节（当前 {}）：请只写目标、范围、约束与完成判据，\
                 不要把整段对话贴进去",
                task.len()
            ),
        }));
    }
    Ok(task)
}

pub(super) fn depth_gate(depth: u8) -> Option<Value> {
    (depth >= MAX_DEPTH).then(|| {
        json!({
            "ok": false,
            "error": format!(
                "队友不能再申请或指挥队友（深度上限 {MAX_DEPTH}）。请自己把这件事做完，\
                 或者把要拆的活写进汇报里让派发者去拆。"
            ),
        })
    })
}

pub(super) fn active_cap(state: &SharedState, parent_session: &str) -> Option<Value> {
    // 先判**分组**合计（父会话自己那条 + 全部子会话）：这是真正的并发上界。
    //
    // 为什么要比下一层先判：`MAX_ACTIVE_TEAMMATES` 只看子会话，父会话自己那条不在其中，
    // 于是「父会话在跑 + 8 个队友在跑」= 9 条循环，而当时它的文案却说「最多 8 个队友」——
    // 用户看到的是「我只有 8 个怎么就被拒了」。分组判据把父会话自己也算进来，
    // 两者现在说同一件事（`Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP`）。
    match state.db.count_active_runs_in_group(parent_session) {
        Ok(n) if n >= crate::platform::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP => {
            return Some(json!({
                "ok": false,
                "error": format!(
                    "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）。先 wait_teammate 收掉一个，\
                     或者自己把这件事做完。",
                    crate::platform::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
                    n
                ),
            }))
        }
        Ok(_) => {}
        Err(e) => {
            // 与从前同一口径：读不到就按未超限继续（另一层判据仍在）。
            tracing::warn!(session = %parent_session, "统计分组活跃任务失败，按未超限继续: {e:#}");
        }
    }
    match state.db.count_active_children(parent_session) {
        Ok(n) if n >= MAX_ACTIVE_TEAMMATES => Some(json!({
            "ok": false,
            "error": format!(
                "同时最多 {MAX_ACTIVE_TEAMMATES} 个队友在跑（当前 {n}）。先 wait_teammate 收掉一个，\
                 或者自己把这件事做完。"
            ),
        })),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(session = %parent_session, "统计活跃队友失败，按未超限继续: {e:#}");
            None
        }
    }
}

/// 决定这个队友叫什么：给了别名就用别名，否则按角色发自动号。
///
/// 别名的三条理由（缺一条就会造出「名字指向别的东西」）：
/// - **净化后再校验**：只留 `[a-z0-9_-]`。别名是给模型和用户对暗号用的句柄，
///   带空格 / 中文 / 表情的名字在 `assign_task(teammate=…)` 里会被引号与分词吃掉。
/// - **长度 2..=24**：1 个字符无法区分任何东西；超过 24 会让 `list_teammates` 的一行错位。
/// - **拒绝自动号形状**（`<role>-0001`）：自动号不复用是「旧上下文里的 `coder-0001`
///   不会突然指向新队友」的唯一保证；允许手填这个形状就等于把这个保证交回给模型。
///
/// 重名不覆盖、不自动加后缀：报错并点名冲突的那个名字——「我以为派给 review-2、
/// 实际是 review」这种分叉不会有任何报错，只会在结论里体现出来。
pub(super) fn teammate_name(
    state: &SharedState,
    parent_session: &str,
    role: &str,
    args: &Value,
) -> Result<String, Value> {
    let raw = args
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if raw.is_empty() {
        return next_teammate_name(state, parent_session, role)
            .map_err(|e| json!({ "ok": false, "error": format!("分配队友编号失败: {e}") }));
    }
    let alias = sanitize_alias(raw);
    if alias.chars().count() < ALIAS_MIN || alias.chars().count() > ALIAS_MAX {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {raw:?} 清洗后是 {alias:?}，长度必须在 {ALIAS_MIN}..={ALIAS_MAX} 之间\
                 （只保留小写字母、数字、`_`、`-`）"
            ),
        }));
    }
    if is_auto_name(&alias) {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {alias} 看起来像自动号（`<角色>-0001`），这个形状被保留给自动编号：\
                 自动号删除后不复用，正是为了让旧上下文里的名字不会指向新队友。\
                 换一个别名，例如 `{alias}-a`。"
            ),
        }));
    }
    let existing = match state.db.subagent_children(parent_session) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %parent_session, "校验队友别名时读名册失败: {e:#}");
            return Err(json!({ "ok": false, "error": format!("读取队友名册失败: {e}") }));
        }
    };
    if let Some((dup, _)) = existing.iter().find(|(s, _)| s.title == alias) {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {alias} 已被队友 {}（会话 {}）占用：换一个，或者先用 dismiss_teammate 删掉它。",
                dup.title, dup.id
            ),
        }));
    }
    Ok(alias)
}

/// 在父子会话范围内解析队友：名字（`sessions.title`）或子会话 id。
pub(super) fn resolve_teammate(
    state: &SharedState,
    parent_session: &str,
    target: &str,
) -> anyhow::Result<Option<Session>> {
    if let Some(s) = state.db.get_session(target)? {
        return Ok((s.parent_session_id.as_deref() == Some(parent_session)).then_some(s));
    }
    let mut matches: Vec<Session> = state
        .db
        .subagent_children(parent_session)?
        .into_iter()
        .filter(|(s, _)| s.title == target)
        .map(|(s, _)| s)
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => anyhow::bail!("名字 `{target}` 对应多个队友（不应发生）"),
    }
}

/// 建 run 并启动；失败时返回可读的工具结果。
pub(super) fn start_task(
    state: &SharedState,
    child_session: &str,
    task: &str,
) -> Result<crate::platform::db::Run, Value> {
    let run = match state.runs.create_with_images(child_session, task, None) {
        Ok(r) => r,
        Err(e) => {
            if let Some(busy) = e.downcast_ref::<crate::platform::db::SessionBusy>() {
                return Err(json!({
                    "ok": false,
                    "busy": true,
                    "error": format!("队友正在跑（run {}），先 wait_teammate", busy.active_run_id),
                    "run_id": busy.active_run_id,
                }));
            }
            if e.downcast_ref::<crate::platform::db::SessionGone>()
                .is_some()
            {
                return Err(json!({ "ok": false, "error": "队友会话已被删除" }));
            }
            // 分组并发上限（父会话 + 子会话合计）：是本次派活的对象不合适，
            // 不是宿主故障。文案要给可执行出路，而不是「创建队友任务失败」这种无信息告警。
            if let Some(full) = e.downcast_ref::<crate::platform::db::ConcurrencyFull>() {
                return Err(json!({
                    "ok": false,
                    "error": format!(
                        "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）。先 wait_teammate 收掉一个，\
                         或自己把这件事做完，再派新的。",
                        full.limit, full.active
                    ),
                }));
            }
            tracing::error!(child = %child_session, "创建队友任务失败: {e:#}");
            return Err(json!({ "ok": false, "error": format!("创建队友任务失败: {e}") }));
        }
    };
    // 必须经 RunManager 的 spawn（带 panic 兜底）；裸 spawn 会让 panic 永久卡住该会话。
    if !state.runs.spawn_run(&run.id) {
        tracing::error!(run = %run.id, "run 启动回调未登记（装配不完整），队友未启动");
        return Err(json!({
            "ok": false,
            "error": "队友任务已入库但未能启动（宿主装配不完整，宿主日志有记录）：\
                      它会停在 pending，重启后的恢复调度会捡起它",
            "run_id": run.id,
        }));
    }
    Ok(run)
}

pub(super) fn teammate_json(
    child: &Session,
    role: &str,
    status: Option<&str>,
    run_id: Option<&str>,
) -> Value {
    json!({
        "name": child.title,
        "session_id": child.id,
        "role": role,
        "status": status,
        "run_id": run_id,
    })
}

/// 申请回执里的 `teammate`：公共形状 + `can_spawn`（见 [`CAN_SPAWN`]）。
///
/// **只有申请回执带它**：这个字段讲的是「这个队友能不能再带队」，而等结论 / 名册 /
/// 删除那些回执回答的是别的问题。把它撒到六个工具的同名对象上，就等于多出五处要
/// 同步的形状，而没有任何一个消费者会读它们。
pub(super) fn request_teammate_json(
    child: &Session,
    role: &str,
    status: Option<&str>,
    run_id: Option<&str>,
) -> Value {
    let mut t = teammate_json(child, role, status, run_id);
    t["can_spawn"] = json!(CAN_SPAWN);
    t
}

/// 别名（`request_teammate(name=…)`）的最小字符数。
///
/// `pub(super)`：`defs.rs` 的提示词正文用 `super::ALIAS_MIN` 拼长度区间，父模块经
/// `use dispatch::{ALIAS_MIN, ALIAS_MAX}` 转出去（只在子模块里用才是私有项）。
pub(super) const ALIAS_MIN: usize = 2;
/// 别名的最大字符数。
pub(super) const ALIAS_MAX: usize = 24;
