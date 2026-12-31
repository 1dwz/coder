//! `wait_teammate` 的有界等待与交付。
//!
//! 从 `subagent.rs` 按关心点切出（2026-12，单文件逼近 1200 行硬上限）。**只搬位置**；
//! 判据（`resolve_target` / 回注认领）仍在父模块，这里只做「等 → 认领 → 渲染」。
//!
//! # 结论一定在工具结果里
//!
//! 旧形态只回「交付成功」，正文还得让模型再猜一次（它还读到过回注消息、也可能没有）。
//! 现在的口径是：这一轮由 `wait_teammate` 交付时 `output` 就是**全文**（超长截断并写明取法），
//! `has_result` 说明有没有内容，`delivered` 说明这一次有没有真的「交付」（认领成功）。
//!
//! `exactly-once` 只约束**交付**，不约束「能不能再读一遍」；但重读**默认不再重复正文**：
//! 认领已被别的出口拿走时（`already_delivered:true`、`delivered:false`）正文已在父会话
//! 上下文里（回注消息 / 更早一次 wait 的结果），再给一遍就是两份 token（2026-12 复盘 P2-4）。
//! 这一档默认只回一行摘要 + 总字数 + 取全文的调用形状；`full=true` 是显式重读，照给全文。

use super::*;
use crate::tools::ToolContext;

/// 有界等待一个队友最新一轮的结论（`teammate` 省略 / `any` / `*` 时等**任意一个**，见 [`wait_any`]）。
///
/// **超时不是失败**：它返回 `running: true` 与进展读数，控制权交回模型（见
/// `.coder/memory/子代理分发.md`）。把它写成 `ok:false` 会诱导模型
/// 反复重试同一个等待，而真实的处置是「先做别的」。
///
/// **运行中插入会立即打断等待**（7x24：等待须可打断）：`ctx.has_pending_insert()` 命中或
/// `ctx.insert_arrived()` 先于轮询醒来 → 返回 `ok:true, interrupted:true` 的进展读数
/// （不是失败，也不认领交付），把控制权交回轮边界去处理那条消息；队友自己继续跑。
pub async fn wait(
    state: &SharedState,
    parent_session: &str,
    args: &Value,
    ctx: &ToolContext,
) -> Value {
    let target = match args.get("teammate") {
        None => "",
        Some(Value::String(s)) => s.trim(),
        Some(other) => {
            // 类型不对**不得**静默当空串（那会变成「等任意一个」——等错了对象，
            // 回执却一切正常）。
            return json!({
                "ok": false,
                "has_result": false,
                "error": format!(
                    "teammate 必须是字符串（队友名字 / 子会话 id / 或某一轮的 run_id），\
                     省略 / 空串 / `any` / `*` 表示等任意一个；收到的是 {other}"
                ),
            });
        }
    };
    if target.is_empty() {
        return wait_any(state, parent_session, args, ctx).await;
    }
    // 非空先按**真名**解析：别名可以是 `any`（`[a-z0-9_-]` 里合法；`*` 不在允许字符集里，
    // 不可能作为别名），真有队友叫这名时按点名等它，不能被通配符抢走（否则等的是别人）。
    match resolve_target(state, parent_session, target) {
        Ok(Some((child, run_id))) => {
            wait_one(state, parent_session, child, run_id, args, ctx).await
        }
        Ok(None) => {
            // 目标存在但还没有任何 run：这是「空闲队友」，不是「找不到」。
            // **必须先于通配符分支**：一个空闲且叫 `any` 的队友也要按点名处理，
            // 否则会被「等任意一个」抢走（回执变成名册说明而不是「它空闲」）。
            if let Ok(Some(child)) = resolve_teammate(state, parent_session, target) {
                return json!({
                    "ok": false,
                    "has_result": false,
                    "output": format!(
                        "队友「{}」还没派过活（空闲，会话 {}）。用 assign_task 给它派一件。",
                        child.title, child.id
                    ),
                    "teammate": wait_teammate_json(&child, None, None),
                });
            }
            if matches!(target, "any" | "*") {
                return wait_any(state, parent_session, args, ctx).await;
            }
            json!({
                "ok": false,
                "has_result": false,
                "error": format!(
                    "没找到队友 {target}：它必须是由本会话申请的（别的会话的队友看不到）"
                ),
            })
        }
        Err(e) => {
            tracing::warn!(target, "解析队友目标失败: {e:#}");
            json!({
                "ok": false,
                "has_result": false,
                "error": format!("读取队友失败: {e}"),
            })
        }
    }
}

/// 单目标：等 `child` 的 `run_id` 那一轮到终态（拆出前 `wait` 的循环体，逻辑逐字未改）。
async fn wait_one(
    state: &SharedState,
    parent_session: &str,
    child: Session,
    run_id: String,
    args: &Value,
    ctx: &ToolContext,
) -> Value {
    let timeout = requested_timeout(args);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(timeout);
    let mut interval = POLL_START_MS;
    loop {
        let run = match state.db.get_run(&run_id) {
            Ok(Some(r)) => r,
            Ok(None) => {
                return json!({
                    "ok": false,
                    "has_result": false,
                    "error": format!("队友的任务 {run_id} 已不存在（会话可能被删了）"),
                })
            }
            Err(e) => {
                tracing::warn!(run = %run_id, "等待队友时读取任务失败: {e:#}");
                return json!({
                    "ok": false,
                    "has_result": false,
                    "error": format!("读取队友任务失败: {e}"),
                });
            }
        };
        if is_terminal(&run.status) {
            return deliver(state, parent_session, &child, &run, bool_arg(args, "full"));
        }
        // 用户在本轮运行中插入了一条消息：等待立即结束（不是失败，也不认领交付），
        // 把控制权交回轮边界去处理那条消息；队友自己继续跑。
        // **必须在终态判据之后**：恰在打断瞬间完成的结论优先交付，不能被插入吞掉。
        if ctx.has_pending_insert() {
            return json!({
                "ok": true,
                "has_result": false,
                "running": true,
                "interrupted": true,
                "waited_secs": started.elapsed().as_secs(),
                "output": format!(
                    "等待被插入的新消息打断（不是失败）：用户在你的等待期间插入了一条新消息，先处理它。\
                     队友「{}」还在跑（当前状态 {}）。稍后可再 wait_teammate(teammate=\"{}\") 收结论；\
                     或者先把本轮做完——它跑完会回注一条「队友交付」消息。",
                    child.title, run.status, run_id
                ),
                "teammate": wait_teammate_json(&child, Some(&run.status), Some(&run_id)),
            });
        }
        if Instant::now() >= deadline {
            return json!({
                "ok": true,
                "has_result": false,
                "running": true,
                "waited_secs": timeout,
                "output": format!(
                    "队友「{}」还在跑（已等 {timeout} 秒，当前状态 {}）。\
                     这不是失败：可以继续做别的，稍后再调 wait_teammate；\
                     或者先把本轮做完，它跑完会回注一条「队友交付」消息。",
                    child.title, run.status
                ),
                "teammate": wait_teammate_json(&child, Some(&run.status), Some(&run_id)),
            });
        }
        // 睡到下一轮轮询或插入到达：先到的那个把控制权交回循环顶（重新读库、先判终态）。
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(interval)) => {}
            _ = ctx.insert_arrived() => {}
        }
        interval = (interval * 2).min(POLL_MAX_MS);
    }
}

/// 等**任意一个**队友：**等待期间**谁先到终态就立即交付谁。三种入口走这里：`teammate`
/// 省略/空串，或写了 `any` / `*` 且没有同名队友（见 [`wait`]）。
///
/// 为什么要有它（操作者 2026-12 反馈）：并行派了几个队友之后还要逐个点名等，而单目标
/// 「等到它结束」会被最慢的那个拖住——先跑完的那个结论明明可以立刻用上。这里的口径是
/// **任一终态立即返回**；超时与单目标同一语义（`running:true` 的进展读数，不是失败）。
///
/// **只有「本次等待开始之后完成」的终态才算新进展**（`finished_at >= started_at`，
/// 两边都与 `runs.finished_at` 同源：`clock::now_rfc3339`，字符串比较即时间比较）：
/// - 调用前早已结束的队友**不重复返回**——它的结论已由回注消息（或更早的一次 wait）承载；
///   要重读就点名 `wait_teammate(teammate=名字)`。判据放在 `deliver` **之前**：旧认领键
///   过了保留窗口被回收之后，也不能把一份早已交付过的旧结论重新认领成 `delivered:true`。
/// - 等待期间完成的**哪怕已被 `on_child_finished` 回注认领**（`already_delivered:true`）
///   也立即返回（默认一行摘要 + 取全文方式，`full=true` 给全文——语义是重读）——
///   先完成的那一个不会因为「它先被回注了」而被跳过。
///
/// 没有新终态、也没有活跃队友时快速返回 `ok:false` 并指路；有活跃就等到 deadline。
async fn wait_any(
    state: &SharedState,
    parent_session: &str,
    args: &Value,
    ctx: &ToolContext,
) -> Value {
    let timeout = requested_timeout(args);
    // 起点取在进入本函数时（= 本次等待开始）：只有这之后完成的终态才当新进展。
    let started_at = crate::platform::clock::now_rfc3339();
    let started = Instant::now();
    let deadline = started + Duration::from_secs(timeout);
    let mut interval = POLL_START_MS;
    loop {
        let children = match state.db.subagent_children(parent_session) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(session = %parent_session, "等待任意队友时读名册失败: {e:#}");
                return json!({
                    "ok": false,
                    "has_result": false,
                    "error": format!("读取队友名册失败: {e}"),
                });
            }
        };
        let mut terminal: Vec<(Session, crate::platform::db::Run)> = Vec::new();
        let mut active: Vec<(Session, String, String)> = Vec::new();
        for (child, brief) in children {
            let Some(b) = brief else { continue };
            if !is_terminal(&b.status) {
                active.push((child, b.id, b.status));
                continue;
            }
            match state.db.get_run(&b.id) {
                Ok(Some(run)) => terminal.push((child, run)),
                // 扫描与读取之间那一轮被删（会话被 dismiss）：跳过它，继续找别的。
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(run = %b.id, "等待任意队友时读取任务失败: {e:#}");
                    return json!({
                        "ok": false,
                        "has_result": false,
                        "error": format!("读取队友任务失败: {e}"),
                    });
                }
            }
        }
        // 终态候选按**完成得最新**优先（`None` 排在最后，稳定排序保留名册序）。
        terminal.sort_by(|a, b| b.1.finished_at.cmp(&a.1.finished_at));
        for (child, run) in &terminal {
            // 调用前就结束的：在 `deliver` **之前**跳过——连认领都不尝试（见本函数文档）。
            // `finished_at` 缺失（异常形态）不跳过：宁可给它一次交付也不漏。
            let stale = run
                .finished_at
                .as_deref()
                .is_some_and(|t| t < started_at.as_str());
            if stale {
                continue;
            }
            return deliver(state, parent_session, child, run, bool_arg(args, "full"));
        }
        if active.is_empty() {
            return json!({
                "ok": false,
                "has_result": false,
                "output": "没有在跑的队友（名册里的都空闲或已结束）：可用 list_teammates 看名册；\
                           已结束的可以按名字 wait_teammate(teammate=\"名字\") 重读结论。",
            });
        }
        // 同 `wait_one`：运行中插入立即结束等待（不认领交付，队友继续跑）；
        // 排在终态扫描与「没有活跃队友」快速返回之后（前者优先交付、后者没有可等的东西）。
        if ctx.has_pending_insert() {
            let names = active
                .iter()
                .map(|(c, _, st)| format!("「{}」（{st}）", c.title))
                .collect::<Vec<_>>()
                .join("、");
            return json!({
                "ok": true,
                "has_result": false,
                "running": true,
                "interrupted": true,
                "waited_secs": started.elapsed().as_secs(),
                "output": format!(
                    "等待被插入的新消息打断（不是失败）：用户在你的等待期间插入了一条新消息，先处理它。\
                     {names} 还在跑。稍后可再 wait_teammate 收结论；\
                     或者先把本轮做完——它们跑完会回注一条「队友交付」消息。"
                ),
                "teammates": active
                    .iter()
                    .map(|(c, run_id, status)| json!({
                        "name": c.title,
                        "session_id": c.id,
                        "run_id": run_id,
                        "status": status,
                    }))
                    .collect::<Vec<_>>(),
            });
        }
        if Instant::now() >= deadline {
            let names = active
                .iter()
                .map(|(c, _, st)| format!("「{}」（{st}）", c.title))
                .collect::<Vec<_>>()
                .join("、");
            return json!({
                "ok": true,
                "has_result": false,
                "running": true,
                "waited_secs": timeout,
                "output": format!(
                    "还在等任意一个队友完成（已等 {timeout} 秒）：{names} 还在跑。\
                     这不是失败：可以继续做别的，稍后再调 wait_teammate；\
                     或者先把本轮做完，谁跑完都会自动回注一条「队友交付」消息。"
                ),
                "teammates": active
                    .iter()
                    .map(|(c, run_id, status)| json!({
                        "name": c.title,
                        "session_id": c.id,
                        "run_id": run_id,
                        "status": status,
                    }))
                    .collect::<Vec<_>>(),
            });
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(interval)) => {}
            _ = ctx.insert_arrived() => {}
        }
        interval = (interval * 2).min(POLL_MAX_MS);
    }
}

/// 等到的终态：认领并交付。
///
/// **认领成功**（`delivered:true`）：`output` 带正文；`full=false` 时超 [`SUMMARY_MAX_CHARS`]
/// 截断，但会写清全文怎么取（2026-12 复盘 P0-2：32,070 字的结论被静默砍到 4,000 字，
/// 模型只能去读宿主私有库）；`full=true` 不截断。
///
/// **认领失败**（`already_delivered:true`、`delivered:false`）：正文已在父会话上下文里
/// （回注消息 / 更早一次 wait 的结果），默认只回一行摘要 + 总字数 + 取全文的调用形状，
/// **不再重复正文**（2026-12 复盘 P2-4：回注消息 + 这里的全文 = 长文双倍 token）。
/// `full=true` 是显式的「再读一遍」，照给全文。
fn deliver(
    state: &SharedState,
    parent_session: &str,
    child: &Session,
    run: &crate::platform::db::Run,
    full: bool,
) -> Value {
    let run_id = run.id.as_str();
    let status = run.status.as_str();
    let summary = state.db.subagent_summary(&child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "读取队友结论失败: {e:#}");
        None
    });
    let conclusion = child_conclusion(state, &child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "读取队友结论卡失败，回退正文: {e:#}");
        None
    });
    let has_result = conclusion
        .as_deref()
        .map(str::trim)
        .is_some_and(|t| !t.is_empty())
        || summary
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty());
    // 交付正文（结论卡优先，与 `render_result_text` 同口径）：总字数与「已交付过」那一档的
    // 一行摘要都取它。
    let body = conclusion
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or_else(|| summary.as_deref().map(str::trim).filter(|t| !t.is_empty()));
    let total_chars = body.map(|t| t.chars().count()).unwrap_or(0);
    // 先读结论再认领（与 `on_child_finished` 同序）：认领前就要拿到正文与摘要。
    let claimed = match state.db.claim_subagent_delivery(run_id, "tool") {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(run = %run_id, "认领队友交付失败: {e:#}");
            return json!({
                "ok": false,
                "has_result": has_result,
                "error": format!("认领队友结论失败: {e}"),
            });
        }
    };
    if !claimed {
        // 已被别的出口交付（回注成消息 / 更早的一次 wait）：正文已在父会话上下文里。
        // 默认**不再重复正文**（2026-12 复盘 P2-4：回注消息 + 这里的全文 = 长文双倍 token），
        // 只给一行摘要 + 总字数 + 取全文的调用形状；`full=true` 是显式「再读一遍」，照给全文。
        let text = if full {
            format!(
                "这份结论此前已交付过一次（回注成消息 / 被更早的一次 wait 取走）。以下是全文：\n{}",
                render_result_text(
                    child,
                    run_id,
                    status,
                    summary.as_deref(),
                    conclusion.as_deref(),
                    run.error.as_deref(),
                    true,
                )
            )
        } else {
            already_delivered_preview(body, total_chars, run_id)
        };
        return json!({
            "ok": true,
            "has_result": has_result,
            "already_delivered": true,
            "delivered": false,
            "output": text,
            "teammate": {
                "name": child.title,
                "session_id": child.id,
                "run_id": run_id,
                "status": status,
            },
        });
    }
    let mut text = render_result_text(
        child,
        run_id,
        status,
        summary.as_deref(),
        conclusion.as_deref(),
        run.error.as_deref(),
        full,
    );
    if !full && total_chars > SUMMARY_MAX_CHARS {
        text.push_str(&format!(
            "（全文共 {total_chars} 字，上面只给了前 {SUMMARY_MAX_CHARS} 字；\
             取全文：wait_teammate(teammate=\"{run_id}\", full=true)）\n",
        ));
    }
    tracing::info!(
        parent = %parent_session,
        child = %child.id,
        run = %run_id,
        status,
        "队友结论已由 wait_teammate 交付"
    );
    json!({
        "ok": status == "done",
        "has_result": has_result,
        "delivered": true,
        "output": text,
        "teammate": {
            "name": child.title,
            "session_id": child.id,
            "run_id": run_id,
            "status": status,
        },
    })
}

/// 「已交付过」那一档的默认回执（`full=false`）：一行摘要 + 总字数 + 取全文的调用形状。
///
/// 为什么不给正文：正文已在父会话上下文里（回注消息 / 更早一次 wait 的结果），再给一遍
/// 就是同一份内容在上下文里占两份 token（2026-12 复盘 P2-4）。要显式重读走 `full=true`
/// （见 [`deliver`]）。
fn already_delivered_preview(body: Option<&str>, total_chars: usize, run_id: &str) -> String {
    let mut out = String::from(
        "这份结论此前已交付过一次（回注成消息 / 被更早的一次 wait 取走），\
         正文已在你的上下文里，这里不再重复。\n",
    );
    match body {
        Some(t) => {
            let one_line =
                super::report::clip_chars(&super::report::fold_one_line(t), LIST_SUMMARY_MAX_CHARS);
            out.push_str(&format!(
                "结论摘要: {one_line}\n全文共 {total_chars} 字；要全文：\
                 wait_teammate(teammate=\"{run_id}\", full=true)\n"
            ));
        }
        None => out.push_str("这一轮没有正文结论（既没写正文、也没留下结论卡）。\n"),
    }
    out
}

/// `wait_teammate` 回执里的 `teammate`：**恰好四个键**（`name` / `session_id` / `run_id` /
/// `status`），与契约逐字一致。
///
/// 不复用 [`teammate_json`]（那个多一个 `role`）：返回形状是前端与文档一起读的东西，
/// 多一个键不会有报错，只会让「以哪边为准」变成一次猜测。要 role 的地方（忙回执）
/// 显式用带 role 的那一个。
fn wait_teammate_json(child: &Session, status: Option<&str>, run_id: Option<&str>) -> Value {
    json!({
        "name": child.title,
        "session_id": child.id,
        "run_id": run_id,
        "status": status,
    })
}

/// 读取 `timeout_secs`：非数字/0 走缺省，超过上限即夹到上限（不报错——夹上限是保护，
/// 而「多要了几秒」不值得占用一轮工具调用去纠正）。
fn requested_timeout(args: &Value) -> u64 {
    let raw = args.get("timeout_secs").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    });
    match raw {
        Some(n) if n > 0 => n.min(WAIT_MAX_SECS),
        _ => WAIT_DEFAULT_SECS,
    }
}

/// 终态取值与 `runs.status` 同一集合（见 `.coder/memory/agent-任务生命周期.md`）。
pub(crate) fn is_terminal(status: &str) -> bool {
    matches!(status, "done" | "error" | "cancelled" | "interrupted")
}
