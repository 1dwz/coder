//! `wait_teammate` 的有界等待与交付。
//!
//! 从 `subagent.rs` 按关心点切出（2026-12，单文件逼近 1200 行硬上限）。**只搬位置**；
//! 判据（`resolve_target` / 回注认领）仍在父模块，这里只做「等 → 认领 → 渲染」。
//!
//! # 结论一定在工具结果里
//!
//! 旧形态只回「交付成功」，正文还得让模型再猜一次（它还读到过回注消息、也可能没有）。
//! 现在的口径是：只要这一轮有内容，`output` 就是**全文**，`has_result` 说明有没有内容，
//! `delivered` 说明这一次有没有真的「交付」（认领成功）。
//!
//! `exactly-once` 只约束**交付**，不约束「能不能再读一遍」：`wait_teammate` 再把同一份
//! 内容给你一份（`already_delivered:true`、`delivered:false`）——重复一段正文的代价，
//! 远小于为「要不要重读」再猜一轮而丢掉结论。

use super::*;

/// 有界等待一个队友最新一轮的结论。
///
/// **超时不是失败**：它返回 `running: true` 与进展读数，控制权交回模型——与 `background_wait`
/// 同一语义（见 `.coder/memory/子代理分发.md`）。把它写成 `ok:false` 会诱导模型
/// 反复重试同一个等待，而真实的处置是「先做别的」。
pub async fn wait(state: &SharedState, parent_session: &str, args: &Value) -> Value {
    let target = args
        .get("teammate")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if target.is_empty() {
        return json!({
            "ok": false,
            "has_result": false,
            "error": "teammate 不能为空：给 request_teammate 返回的名字、子会话 id 或 run id",
        });
    }
    let (child, run_id) = match resolve_target(state, parent_session, target) {
        Ok(Some(x)) => x,
        Ok(None) => {
            // 目标存在但还没有任何 run：这是「空闲队友」，不是「找不到」。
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
            return json!({
                "ok": false,
                "has_result": false,
                "error": format!(
                    "没找到队友 {target}：它必须是由本会话申请的（别的会话的队友看不到）"
                ),
            });
        }
        Err(e) => {
            tracing::warn!(target, "解析队友目标失败: {e:#}");
            return json!({
                "ok": false,
                "has_result": false,
                "error": format!("读取队友失败: {e}"),
            });
        }
    };
    let timeout = requested_timeout(args);
    let deadline = Instant::now() + Duration::from_secs(timeout);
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
            return deliver(state, parent_session, &child, &run);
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
        tokio::time::sleep(Duration::from_millis(interval)).await;
        interval = (interval * 2).min(POLL_MAX_MS);
    }
}

/// 等到的终态：认领并交付。
///
/// 两个分支都**把正文带出来**——是否「已交付」是记账口径（exactly-once），
/// 与「能不能再读一遍」是两件事。
fn deliver(
    state: &SharedState,
    parent_session: &str,
    child: &Session,
    run: &crate::platform::db::Run,
) -> Value {
    let run_id = run.id.as_str();
    let status = run.status.as_str();
    // 先渲染再认领：认领失败（别的出口赢）时也要把同一份内容交出去，
    // 而渲染只依赖库里的结论，与认领先后无关。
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
    let text = render_result_text(
        child,
        run_id,
        status,
        summary.as_deref(),
        conclusion.as_deref(),
        run.error.as_deref(),
    );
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
        // 已被别的出口交付（回注成消息 / 更早的一次 wait）：内容照给，只是不外记一次交付。
        return json!({
            "ok": true,
            "has_result": has_result,
            "already_delivered": true,
            "delivered": false,
            "output": format!(
                "这份结论此前已交付过一次（回注成消息 / 被更早的一次 wait 取走）。\
                 以下是同一份内容，可直接使用。\n{text}"
            ),
            "teammate": {
                "name": child.title,
                "session_id": child.id,
                "run_id": run_id,
                "status": status,
            },
        });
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
