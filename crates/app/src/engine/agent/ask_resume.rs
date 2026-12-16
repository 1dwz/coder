//! 重启恢复：上一轮停在「等用户作答」上时**接着等**，而不是当作已结束继续执行。
//!
//! # 这个模块存在的理由（一次真实事故，2026-11-27）
//!
//! `ask_user_question` 挂起在进程内的提问注册表上等用户作答；而 `run_exec` 入口会先把
//! 「声明了调用却没有结果」的历史缺口补成「工具结果缺失：上次任务中断」占位
//! （`Db::backfill_dangling_tool_results`）。两件事叠在一起就出事：宿主重启（本项目
//! 自迭代构建时看门狗重启正是这种情形）后，那条**正在等用户回答**的调用被当成中断，
//! 模型拿到占位结果后按自己的假设继续执行——用户界面上问题卡片还在，后台已经在跑下一条
//! 命令，而那条命令可能正是他在犹豫要不要授权的那一个（删数据 / 写远端 / 花钱）。
//!
//! # 判据：历史，而不是标记
//!
//! **「是不是停在提问上」由历史决定**：最后一条 assistant 声明了 `ask_user_question`
//! 却没有任何 tool 结果行 = 那次提问没有结论。标记（[`crate::platform::db::BlockedAsk`]）只补
//! 「这次等待的截止时刻」这一项查不出来的事实，因此标记丢失不会让提问被误判成已回答——
//! 那两个方向的不对称是刻意的：误判成「没问过」只是让用户重新看到一张卡片（可回答），
//! 误判成「问过已答」会让任务在无人授权的情况下继续跑。
//!
//! # 与原路径同形
//!
//! 等待走 [`crate::engine::ask::resume_wait`]（与 `ask::execute` 同一实现：同一份注册表、同一份
//! 选项校验、同一份答案渲染），结果 JSON 走 [`crate::tools::results_to_json`]（与工具
//! 分发同一装配），落座走 [`crate::platform::db::Db::settle_dangling_round`]（与通用占位同一条
//! 插入与排序实现），事件同样是 `block_done` → `block_persisted`。因此「重启前作答」与
//! 「重启后作答」在模型、数据库、界面三处逐字同形。

use super::*;

/// 重启恢复入口：本会话若停在一次未作答的提问上，就在**重建上下文之前**接着等。
///
/// 返回 `true` = 已等出一条真实结果（回答 / 拒答 / 超时），调用方照常继续；
/// `false` = 没有挂起的提问，或提问无法恢复（参数损坏 / 注册表满 / 任务被取消）——
/// 调用方走原来的「中断补占位」路径，与本次修复之前的行为一致。
pub(super) async fn resume_pending_ask(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
) -> bool {
    let run_id = sink.run_id();
    let dangling = match state.db.dangling_tool_calls(session_id) {
        Ok(v) => v,
        Err(e) => {
            // 读不出来就按原路径恢复：宁可让这条调用被记成中断，也不能卡在启动阶段。
            tracing::error!(run = %run_id, "读取悬空工具调用失败，按原路径恢复: {e:#}");
            return false;
        }
    };
    // 只认**最后一条**悬空提问：更早的提问若还悬空，说明那一轮本身就有问题，
    // 交给通用补占位（`backfill_dangling_tool_results`）如实记成中断。
    let ask_call: Option<&crate::platform::db::DanglingCall> = dangling
        .iter()
        .rev()
        .find(|c| canonical_tool_name(&c.tool_name) == crate::engine::ask::TOOL_NAME);
    let Some(call) = ask_call else {
        return false;
    };
    // 问题清单来自历史里那次调用的参数——与用户看到的卡片同源。
    // 参数损坏时**不能凭空造一份问题**：如实记录，让这条调用走中断补占位。
    let args: serde_json::Value = match serde_json::from_str(&call.args) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                run = %run_id,
                call_id = %call.call_id,
                "挂起提问的参数无法解析，按中断恢复: {e:#}"
            );
            return false;
        }
    };
    let questions = match crate::engine::ask::parse_questions(&args) {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!(
                run = %run_id,
                call_id = %call.call_id,
                "挂起提问的参数不再合法，按中断恢复: {}",
                e.message()
            );
            return false;
        }
    };
    let timeout = remaining_timeout(state, run_id);
    let handle = crate::engine::ask::AskHandle {
        registry: std::sync::Arc::clone(state.tools.ask_registry()),
        run_id: run_id.to_string(),
        call_id: call.call_id.clone(),
    };
    tracing::info!(
        run = %run_id,
        call_id = %call.call_id,
        timeout_secs = timeout.as_secs(),
        "宿主重启时该任务正停在提问上：继续等待作答（不当作已结束继续执行）"
    );
    // 与 `execute_tool_round` 同一条协作式取消：用户在等待期间点停止要能立刻生效。
    let resp = tokio::select! {
        biased;
        _ = sink.cancelled_changed() => {
            tracing::info!(run = %run_id, "任务被取消，停止续等提问");
            return false;
        }
        r = crate::engine::ask::resume_wait(&handle, questions, timeout) => r,
    };
    let ok = resp.ok;
    // 结果与工具分发**同一装配**（`results_to_json`）：形状分叉会让模型读得懂一种、
    // 读不懂另一种，而这里是它唯一还能看到那次提问的地方。
    let result_text = serde_json::to_string_pretty(&crate::tools::results_to_json(
        resp,
        crate::engine::ask::TOOL_NAME,
    ))
    .unwrap_or_default();
    let row = state.db.settle_dangling_round(
        session_id,
        call.assistant_row_id,
        &call.call_id,
        &result_text,
        INTERRUPT_REASON,
    );
    let tool_msg_id = match row {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(
                run = %run_id,
                call_id = %call.call_id,
                "提问结果落库失败（本次以中断占位恢复）: {e:#}"
            );
            return false;
        }
    };
    // 提问已有结论：标记必须清掉，否则下一次重启会再等一遍。
    if let Err(e) = state.db.clear_blocked_ask(run_id) {
        tracing::warn!(
            run = %run_id,
            "清理挂起提问标记失败（终态与周期维护会兜底）: {e:#}"
        );
    }
    // 事件顺序与 `persist_tool_results` 一致：先 `block_done`（内容已说完），
    // 再 `block_persisted`（已成历史行）。缺前者，界面上的提问卡会一直停在「运行中」。
    let block_id = tool_block_id(run_id, &call.call_id);
    let _ = sink.emit(&ChatEvent::BlockDone {
        block_id: block_id.clone(),
        block_type: "tool".into(),
        status: if ok { "done".into() } else { "error".into() },
        data: serde_json::json!({
            "call_id": call.call_id,
            "tool": crate::engine::ask::TOOL_NAME,
            "result": result_text,
            "elapsed_ms": 0,
        }),
        error: None,
    });
    if let Some(id) = tool_msg_id {
        emit_block_persisted(sink, id, &[block_id]);
    }
    tracing::info!(
        run = %run_id,
        call_id = %call.call_id,
        answered = ok,
        "重启后的提问已有结论，继续执行"
    );
    true
}

/// 这次等待还剩多少时间。
///
/// 标记里记着截止时刻时按它算——**跨重启不重置计时**，否则每重启一次就把时限往后推，
/// 一个反复重启的宿主会让提问永远等不到超时。标记缺失 / 记不下截止时刻时按当前设置项的
/// 完整时限重新计时（这是「标记只是截止时刻载体」的直接后果，不是遗漏）。
fn remaining_timeout(state: &SharedState, run_id: &str) -> std::time::Duration {
    let full = std::time::Duration::from_secs(crate::engine::ask::setting_ask_timeout(&state.db));
    let marker = match state.db.blocked_ask(run_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(run = %run_id, "读取挂起提问标记失败，按完整时限续等: {e:#}");
            None
        }
    };
    let Some(marker) = marker else {
        return full;
    };
    if marker.deadline_unix == 0 {
        return full;
    }
    // 已经过了截止时刻 → 剩 0 秒：立刻走「超时」那一档，模型拿到的说明与正常超时
    // 逐字相同（`ask::timeout_message`），而不是一句「结果缺失」。
    std::time::Duration::from_secs(
        marker
            .deadline_unix
            .saturating_sub(crate::platform::clock::unix_secs()),
    )
}
