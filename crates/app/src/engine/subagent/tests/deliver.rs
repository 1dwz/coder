//! 交付：exactly-once 认领、回注形态、维护轮自愈与删除回执。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

/// 从交付文本里取「（完整原文已落盘：<path>；…）」那一行的路径。
fn spilled_path(out: &str) -> Option<String> {
    let marker = "完整原文已落盘：";
    let start = out.find(marker)? + marker.len();
    let rest = &out[start..];
    let end = rest.find('；').unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// 回注前必须**先读结论再认领交付**（读库失败才不会留下已认领的空结论）。
///
/// 行为级故障注入（只让读失败而写入仍可用）在 SQLite 单连接测试里构造代价过高，
/// 这里按本仓既有源序判据钉住顺序；反向对照：把认领行移到 summary 读取之前 → 本用例红。
#[test]
fn 回注先读结论再认领交付() {
    let src = include_str!("../../subagent.rs");
    // needle 从 `subagent_summary(&child.id)` 改为带 `, run_id`（P0-1 窗口化后调用点必传 run id）：
    // 前缀不变，顺带钉住「回注路径读结论也走本轮窗口」。
    let read_at = src
        .find("subagent_summary(&child.id, run_id)")
        .expect("找不到读取队友结论正文的调用（改名后判据失联）");
    let claim_at = src
        .find("claim_subagent_delivery(run_id, \"inject\")")
        .expect("找不到回注认领调用（改名后判据失联）");
    assert!(
        read_at < claim_at,
        "必须先把 summary/conclusion 读出来再认领：读失败时认领会占位导致结论永久丢失"
    );
}

/// 申请队友未启动（无 run）时必须收回空子会话，不占满名册。
///
/// 反向对照：删掉 `drop_fresh_teammate` 的 `delete_session` → 会话仍在，本用例红。
#[test]
fn 未启动的队友会话必须收回() {
    let (state, parent, dir) = with_parent("sub-drop-fresh");
    let idle = super::super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert!(state.db.get_session(child).unwrap().is_some());
    super::super::drop_fresh_teammate(&state, child);
    assert!(
        state.db.get_session(child).unwrap().is_none(),
        "未启动的队友会话必须被收回"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 交付认领只有一次能成功() {
    let (state, parent, dir) = with_parent("sub-claim");
    let (_, run_id) = seed_active_child(&state, &parent, "认领用");
    assert!(
        state.db.claim_subagent_delivery(&run_id, "tool").unwrap(),
        "第一次认领必须成功"
    );
    assert!(
        !state.db.claim_subagent_delivery(&run_id, "inject").unwrap(),
        "第二次认领必须失败（否则同一份结论会交付两遍）"
    );
    // 别的 run 的认领不受影响（判据是 run id，不是全局开关）。
    let (_, other) = seed_active_child(&state, &parent, "另一个");
    assert!(state.db.claim_subagent_delivery(&other, "inject").unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 交付 exactly-once

#[tokio::test]
async fn 等过的子代理不再回注() {
    let (state, parent, dir) = with_parent("sub-inject-once");
    let (child, run_id) = seed_active_child(&state, &parent, "已经等过");
    state.db.finish_run_or_log(&run_id, "done", None);
    // 模拟 `wait_teammate` 先交付。
    assert!(state.db.claim_subagent_delivery(&run_id, "tool").unwrap());
    super::on_child_finished(&state, &child, &run_id, "done", None);
    // 父会话里不该多出回注消息：交付权已经被 wait 拿走了。
    let msgs = state.db.load_history(&parent).unwrap_or_default();
    let injected: Vec<_> = msgs
        .iter()
        .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
        .collect();
    assert!(
        injected.is_empty(),
        "已由 wait 交付的结论不得再回注: {} 条",
        injected.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 没人等过的子代理会回注一条带kind的消息() {
    let (state, parent, dir) = with_parent("sub-inject");
    let (child, run_id) = seed_active_child(&state, &parent, "回注用");
    // 结论正文：子会话最后一条 assistant 行。
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("这个子任务做完了，结论是 A"),
                ..Default::default()
            },
        )
        .expect("写子代理结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);
    super::on_child_finished(&state, &child, &run_id, "done", None);

    let msgs = state.db.load_history(&parent).unwrap_or_default();
    let injected: Vec<_> = msgs
        .iter()
        .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
        .collect();
    assert_eq!(injected.len(), 1, "必须回注恰好一条");
    let text = injected[0].content.clone().unwrap_or_default();
    assert!(text.contains("[队友结束]"), "文案要自证来源: {text}");
    assert!(
        text.contains("这个子任务做完了"),
        "回注必须带子代理的结论正文: {text}"
    );
    // 二次调用不得再回注（否则历史里出现两条一模一样的结论）。
    super::on_child_finished(&state, &child, &run_id, "done", None);
    let again = state.db.load_history(&parent).unwrap_or_default();
    assert_eq!(
        again
            .iter()
            .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
            .count(),
        1,
        "回注只能发生一次"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 普通会话结束不会回注() {
    let (state, parent, dir) = with_parent("sub-not-child");
    let run = state
        .runs
        .create_with_images(&parent, "普通任务", None)
        .expect("建任务失败");
    // 父会话本身不是子会话：即使调用回注入口也必须什么都不做。
    super::on_child_finished(&state, &parent, &run.id, "done", None);
    let msgs = state.db.load_history(&parent).unwrap_or_default();
    assert!(
        !msgs
            .iter()
            .any(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND)),
        "普通会话不得被当成子代理去回注"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **`wait_teammate` 直接交付的正文必须在工具结果里；已交付过的那一份默认不再重复正文**。
///
/// 守的失败模式：① 旧形态只回一句「已经交付过了（内容在那里）」——正文在别的消息里，
/// 模型于是要么去翻历史、要么当成没有结论，白等一轮还丢了结论的可用性；
/// ② 2026-12 复盘 P2-4：回注消息已带正文，`already_delivered` 分支再给一遍全文 →
/// 同一份内容在父上下文里占两份 token；
/// ③ 默认交付必须是**全文**（不截断）+ 超 4000 字附落盘路径（P0-2 修复，见后一个用例）。
///
/// 反向对照：把 `deliver` 里 claimed 分支的 `"output": text` 删掉（或改成一句
/// 「交付成功」）→ 第一条 `contains` 断言红；把 already_delivered 分支的默认内容改回全文
/// → 「默认不含末尾哨兵」断言红；把 `full=true` 分支改回预览 → 「显式重读给全文」断言红。
#[tokio::test]
async fn 交付的正文一定在工具结果里且已交付默认不重复正文() {
    let (state, parent, dir) = with_parent("sub-wait-body");
    let (child, run_id) = seed_active_child(&state, &parent, "带正文的");
    // 够长：直接交付给全文并触发落盘；末尾哨兵只出现在「正文级」的内容里（不是 120 字的一行摘要）。
    let long = format!(
        "开头哨兵甲甲甲甲甲\n乙{}\n结尾哨兵丙丙丙丙丙",
        "乙".repeat(SUMMARY_MAX_CHARS + 500)
    );
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some(long.as_str()),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let first = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(first["ok"], true, "跑完应交付: {first}");
    assert_eq!(first["delivered"], true, "第一次必须是真的交付: {first}");
    assert_eq!(
        first["has_result"], true,
        "有正文时 has_result 必须为真: {first}"
    );
    let text = first["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("乙乙乙"),
        "结论正文必须在 output 里（否则模型还得再猜一次）: {text}"
    );
    assert!(
        text.contains("结尾哨兵丙丙丙丙丙"),
        "默认交付必须是全文（含结尾），不得截断: {text}"
    );
    assert!(
        !text.contains("已截断"),
        "不得再出现截断标记（P0-2 已修）: {text}"
    );
    let path = spilled_path(text).expect("超长应附落盘路径");
    let saved = std::fs::read_to_string(&path).expect("落盘文件应可读");
    assert!(saved.contains(&long), "落盘文件内容必须是原文全文");
    let _ = std::fs::remove_file(&path);

    let again = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(
        again["already_delivered"], true,
        "二次等待应报已交付: {again}"
    );
    assert_eq!(
        again["delivered"], false,
        "already_delivered 这一支不得再记一次交付: {again}"
    );
    assert_eq!(again["has_result"], true, "内容仍在: {again}");
    let again_text = again["output"].as_str().unwrap_or_default();
    assert!(
        again_text.contains("此前已交付过一次"),
        "要如实说清它已经交付过（exactly-once 约束的是交付，不是阅读）: {again_text}"
    );
    assert!(
        !again_text.contains("结尾哨兵"),
        "正文已在上下文里，默认不再重复一份（2026-12 复盘 P2-4）: {again_text}"
    );
    assert!(
        again_text.chars().count() < SUMMARY_MAX_CHARS,
        "默认分支只有一行摘要与取全文方式，不该是四千字的正文: {}",
        again_text.chars().count()
    );
    assert!(
        again_text.contains(&format!("wait_teammate(teammate=\"{run_id}\", full=true)")),
        "要给出取全文的调用形状: {again_text}"
    );

    // `full=true` 是显式的「再读一遍」：照给全文，但不改交付记账。
    let full = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child, "full": true }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(full["already_delivered"], true, "仍是已交付: {full}");
    assert_eq!(full["delivered"], false, "重读不得再记一次交付: {full}");
    let fout = full["output"].as_str().unwrap_or_default();
    assert!(
        fout.contains("结尾哨兵"),
        "full=true 必须给全文: {}",
        fout.chars().count()
    );
    if let Some(p) = spilled_path(fout) {
        let _ = std::fs::remove_file(p);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `already_delivered` 且这一轮**没有正文 / 结论卡**时，默认预览要如实说没内容。
///
/// 守的失败模式：`already_delivered_preview` 的 `None` 分支（2026-12-31 新增）没有用例走到——
/// 把那一支删掉 / 写成空串，其余用例仍全绿，模型会拿到一句没有信息量的回执。
///
/// 反向对照：把 `None => out.push_str("这一轮没有正文结论…")` 改成空串 → 本用例 `contains` 红。
#[tokio::test]
async fn 已交付但没正文时预览如实说没内容() {
    let (state, parent, dir) = with_parent("sub-wait-empty-preview");
    let (child, run_id) = seed_active_child(&state, &parent, "没正文的");
    state.db.finish_run_or_log(&run_id, "done", None);
    // 模拟回注已经把它交付过（claim 由 inject 赢）。
    assert!(
        state.db.claim_subagent_delivery(&run_id, "inject").unwrap(),
        "夹具：模拟回注已认领"
    );

    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(out["already_delivered"], true, "应报已交付: {out}");
    assert_eq!(out["delivered"], false, "不得再记一次交付: {out}");
    assert_eq!(out["has_result"], false, "既没正文也没结论卡: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("没有正文结论"),
        "空结论也要如实说清（不是给一句没有信息量的回执）: {text}"
    );
    assert!(
        !text.contains("full=true"),
        "没正文时不出现取全文形状（那会诱导模型去调一个拿不到东西的工具）: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **长结论默认给全文（不截断），并附落盘路径；落盘文件内容 == 全文**。
///
/// 守的失败模式（2026-12 复盘 P0-2）：32,070 字的结论被静默砍到 4,000 字，模型无从
/// 知道后面还有，也没有任何正规入口拿全文（实际只能去读宿主私有 sqlite）。
///
/// 反向对照：把 `render_result_text` 恢复为按 `SUMMARY_MAX_CHARS` 截断 →
/// 「默认交付 = 全文（含结尾哨兵）」与「不出现已截断」断言红；删掉落盘引用行 →
/// `spilled_path` 拿不到路径、`落盘文件内容必须是原文全文` 断言红；把落盘内容改成截断后的
/// 文本 → `落盘文件内容必须是原文全文` 断言红。
#[tokio::test]
async fn 长结论默认给全文并落盘_full_只影响已交付重读() {
    let (state, parent, dir) = with_parent("sub-wait-full");
    let (child, run_id) = seed_active_child(&state, &parent, "长结论的");
    let tail = format!("乙{}", "乙".repeat(SUMMARY_MAX_CHARS + 500));
    let long = format!("开头哨兵甲甲甲甲甲{turn}{tail}", turn = "\n");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some(long.as_str()),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let first = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(first["delivered"], true, "首次交付应认领成功: {first}");
    let out = first["output"].as_str().unwrap_or_default();
    assert!(
        out.contains("开头哨兵") && out.contains(tail.as_str()),
        "默认交付必须是全文（头尾都在），实际长度 {}",
        out.chars().count()
    );
    assert!(!out.contains("已截断"), "结论不再截断: {out}");
    let path = spilled_path(out).expect("超过 4000 字必须附落盘路径");
    let saved = std::fs::read_to_string(&path).expect("落盘文件应可读");
    assert!(
        saved.contains(&long),
        "落盘文件内容必须 == 全文（不得是截断后的那一份）"
    );
    let _ = std::fs::remove_file(&path);

    // 已交付后的 full=true 是显式重读：照给全文。
    let full = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child, "full": true }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(full["already_delivered"], true, "仍是已交付: {full}");
    let fout = full["output"].as_str().unwrap_or_default();
    assert!(
        fout.contains("开头哨兵") && fout.contains(tail.as_str()),
        "full=true 必须给全文（含开头），实际长度 {}",
        fout.chars().count()
    );
    if let Some(p) = spilled_path(fout) {
        let _ = std::fs::remove_file(p);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **结论按 run 窗口取**：续接的第 2 轮若无产出，不得把第 1 轮的正文/结论卡当成本轮交付。
///
/// 守的失败模式（P0-1）：`last_tool_result` / `subagent_summary` 只按 session 取最后一条时，
/// `assign_task` 续接的第 2 轮若无产出（无正文无 finish），`wait_teammate` 会把第 1 轮的
/// 结论当成本轮交付（结论卡优先于正文，两个读数都要窗口）。
///
/// 反向对照：去掉 `platform/db/subagent.rs` 里 `last_tool_result` 与 `subagent_summary`
/// 的 run 窗口 WHERE（只按 session 取最后一条）→ `has_result == false` 断言红。
#[tokio::test]
async fn 续接轮无产出时不拿上一轮结论冒充本轮() {
    let (state, parent, dir) = with_parent("sub-wait-run-window");
    let (child, run1) = seed_active_child(&state, &parent, "续接过两轮");
    // 第 1 轮：assistant 正文 + 结论卡都写。
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第一轮结论正文甲"),
                ..Default::default()
            },
        )
        .expect("写第一轮正文失败");
    let card = json!({
        "status": "done",
        "blocks": [{ "t": "text", "v": "第一轮结论卡内容乙" }]
    })
    .to_string();
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_name: Some(crate::engine::finish::TOOL_NAME),
                tool_call_id: Some("call-1"),
                tool_result: Some(&card),
                ..Default::default()
            },
        )
        .expect("写第一轮结论卡失败");
    state.db.finish_run_or_log(&run1, "done", None);

    // 第 2 轮：无产出（无正文无 finish）终态。
    let run2 = state
        .runs
        .create_with_images(&child, "第二件事", None)
        .expect("建第二轮失败");
    state.db.finish_run_or_log(&run2.id, "done", None);

    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child }),
        &crate::tools::ToolContext::default(),
    )
    .await;
    assert_eq!(
        out["delivered"], true,
        "第 2 轮应正常交付（只是没内容）: {out}"
    );
    assert_eq!(
        out["has_result"], false,
        "第 2 轮无产出，has_result 必须为假: {out}"
    );
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        !text.contains("第一轮结论正文甲") && !text.contains("第一轮结论卡内容乙"),
        "上一轮的正文/结论卡不得当本轮交付: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 结论一定在工具结果里

#[test]
fn 交付标记按run存活与窗口回收() {
    let (state, parent, dir) = with_parent("sub-prune");
    let (_, run_id) = seed_active_child(&state, &parent, "标记用");
    assert!(state.db.claim_subagent_delivery(&run_id, "tool").unwrap());
    // 该 run 仍在跑（`finished_at` 为 NULL）：标记必须留着（否二次交付会成功）。
    assert_eq!(
        state.db.prune_subagent_delivery(24 * 3600).unwrap(),
        0,
        "活跃 run 的交付标记不得被清"
    );
    // 收尾之后（`finished_at` = 现在）：仍在保留窗口内。
    state.db.finish_run_or_log(&run_id, "done", None);
    assert_eq!(
        state.db.prune_subagent_delivery(24 * 3600).unwrap(),
        0,
        "窗口内的标记不得被清"
    );
    // 窗口为 0 时它立刻过期（模拟很久以前结束的那批）。
    assert!(
        state.db.prune_subagent_delivery(0).unwrap() >= 1,
        "过窗标记必须被回收（settings 不得无界增长）"
    );
    // 回收之后不代表可以再交付：run 本身已终态，两处出口都不会再被触发，
    // 但这条判据不能靠「不会再触发」——记清边界：窗口是 24h，重放只发生在分钟级。
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 标记回收

/// 终态但没有交付认领的子代理结论，由维护轮补交付——**且只补一次**。
///
/// 缺陷形态（2026-12 审计，静态可演示）：`on_child_finished` 只有一个调用点
/// （`agent::finalize_run`），而写终态的路径有六条。panic 兜底、首轮 user 消息落库失败、
/// 重启恢复的 `cancelled` / `interrupted`、无活跃 entry 的取消、`spawn_run` 回调未登记——
/// 这五条全部绕开它：子代理的结论**永远不会**回到派发者，也没有任何日志
/// （用户看到的是「子代理跑完了，父任务像没发生过」）。
///
/// 修法不是在那五条上各接一次（漏一处就再丢一次，而「漏了」不可观测），而是把判据放进库里：
/// 「终态 + 没有交付认领」就是一份待办清单，由维护轮凭它补齐（`subagent::heal_undelivered`）。
/// 本用例直接造出那五条路径留下的库状态（终态 + 无认领），再让维护轮跑一遍。
///
/// 反向对照（已跑过并实录）：初稿把反向对照写成「去掉查询里的 `NOT EXISTS … settings`」，
/// 实测**不会变红**——真正保证 only-once 的是 `on_child_finished` 里那次原子认领，
/// `NOT EXISTS` 只是减少重复扫描。所以本用例真正钉住的是「维持轮会把漏道的结论补上」，
/// 反向对照就是它的反面：把 `heal_undelivered` 里的 `on_child_finished` 调用（或维护轮里那一步）
/// 删掉 → 第一条断言拿到 0 且父会话没有任何回注消息。
#[tokio::test]
async fn 终态未回注的子代理由维护轮补交付且只交一次() {
    let (state, parent, dir) = with_parent("sub-heal-once");
    let (child, run_id) = seed_active_child(&state, &parent, "跑完了没人收");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("子任务做完了，结论是 B"),
                ..Default::default()
            },
        )
        .expect("写子代理结论失败");
    // 五条绕开回注的路径都只做到这一步：写终态、不调 `on_child_finished`。
    state.db.finish_run_or_log(&run_id, "done", None);

    assert_eq!(
        super::heal_undelivered(&state, 24 * 3600),
        1,
        "终态且无认领的子代理必须被补交付"
    );
    let msgs = state.db.load_history(&parent).unwrap_or_default();
    let injected: Vec<_> = msgs
        .iter()
        .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
        .collect();
    assert_eq!(injected.len(), 1, "必须补交付恰好一条");
    assert!(
        injected[0]
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("结论是 B"),
        "补交付必须带子代理的结论正文"
    );

    // 第二轮不得再交（认领已存在）：否则历史里两条一模一样的结论，用户无从判断哪条是真的。
    assert_eq!(
        super::heal_undelivered(&state, 24 * 3600),
        0,
        "已交付的结论不得再补一遍"
    );
    assert_eq!(
        state
            .db
            .load_history(&parent)
            .unwrap_or_default()
            .iter()
            .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
            .count(),
        1,
        "两轮维护之后仍只能有一条回注"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 维护轮自愈

/// 超过交付标记保留窗口的旧子代理**不再补交付**。
///
/// 为什么必须有这条：认领标记（`subagent_delivery:<run_id>`）过期会被
/// `prune_subagent_delivery_on` 删掉。若自愈的窗口比标记的保留窗口**更宽**，标记一删，
/// 自愈就会把同一条结论再交付一遍——历史里出现两条一模一样的结果，且没有任何报错。
/// 两个窗口必须同一个值（调用方都传 `boot::MAINTENANCE_KEEP_SECS`）。
///
/// 反向对照：把 `heal_undelivered` 的窗口调成比保留窗口宽（如 `keep_secs * 10`）
/// → 标记被回收后第一条断言拿到 1，而 30h 前的旧结论**不得**在这时复活。
#[tokio::test]
async fn 超过保留窗口的旧子代理不再补交付() {
    let (state, parent, dir) = with_parent("sub-heal-window");
    let (_child, run_id) = seed_active_child(&state, &parent, "很久以前跑完的");
    state.db.finish_run_or_log(&run_id, "done", None);
    // 把终态时间推回 30h 之前（保留窗口 24h 之外），模拟「标记已被回收」的那一刻。
    let old = crate::platform::clock::now_rfc3339_before_secs(30 * 3600);
    state
        .db
        .lock()
        .expect("取库锁失败")
        .execute(
            "UPDATE runs SET finished_at=?2 WHERE id=?1",
            rusqlite::params![run_id, old],
        )
        .expect("改终态时间失败");
    // 先前已交付过（认领标记在场），随后被回收。
    assert!(state.db.claim_subagent_delivery(&run_id, "inject").unwrap());
    state
        .db
        .prune_subagent_delivery(24 * 3600)
        .expect("标记回收失败");

    assert_eq!(
        super::heal_undelivered(&state, 24 * 3600),
        0,
        "保留窗口之外的旧结论不得补交付（否则标记回收后会重复交付）"
    );
    assert_eq!(
        state
            .db
            .load_history(&parent)
            .unwrap_or_default()
            .iter()
            .filter(|m| m.kind.as_deref() == Some(crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND))
            .count(),
        0,
        "旧结论一个字节也不该补进父会话"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **交付认领必须可撤销**：投递失败时若认领留在库里，自愈轮的判据
/// （`NOT EXISTS(settings 键)`）就再也看不到这条——结论永久丢失，而日志与读数都是成功。
///
/// 反向对照：把 `Db::release_subagent_delivery` 的 `DELETE` 去掉（或删掉
/// `on_child_finished` 里「投递失败就撤销」那段）→ 本用例第二、三条断言红。
#[tokio::test]
async fn 交付认领撤销后自愈能重新看到它() {
    let (state, parent, dir) = with_parent("sub-heal-rollback");
    let (_child, run_id) = seed_active_child(&state, &parent, "投递会失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    // 认领 → 自愈看不到（exactly-once 的那一半）
    assert!(
        state.db.claim_subagent_delivery(&run_id, "inject").unwrap(),
        "首次认领应成功"
    );
    assert_eq!(
        state
            .db
            .undelivered_subagent_runs(24 * 3600, 10)
            .unwrap()
            .len(),
        0,
        "已认领的条目不得再出现在待交付清单里"
    );

    // 撤销 → 自愈重新看到（这正是「投递失败」时必须做的事）
    state.db.release_subagent_delivery(&run_id).unwrap();
    assert_eq!(
        state
            .db
            .undelivered_subagent_runs(24 * 3600, 10)
            .unwrap()
            .len(),
        1,
        "撤销认领后必须重新可见，否则结论永久丢失"
    );
    assert_eq!(
        super::heal_undelivered(&state, 24 * 3600),
        1,
        "撤销后维护轮应能把结论补交付出去"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除队友：空闲直接删；正在跑默认拒绝，`force=true` 取消并删除。
#[tokio::test]
async fn 删除队友空闲直接删运行中要force() {
    let (state, parent, dir) = with_parent("team-dismiss");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let ok = super::dismiss(&state, &parent, 0, &json!({ "teammate": name }));
    assert_eq!(ok["ok"], true, "空闲队友应可删除: {ok}");
    assert_eq!(ok["deleted"], true);
    assert!(state.db.get_session(child).unwrap().is_none());

    let running = super::request(
        &state,
        &parent,
        0,
        &json!({ "role": "general-purpose", "task": "跑到一半" }),
    );
    let rname = running["teammate"]["name"].as_str().expect("缺 name");
    let rchild = running["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let rejected = super::dismiss(&state, &parent, 0, &json!({ "teammate": rname }));
    assert_eq!(rejected["ok"], false, "运行中默认不得删除: {rejected}");
    assert_eq!(rejected["busy"], true);
    assert!(state.db.get_session(rchild).unwrap().is_some());

    let forced = super::dismiss(
        &state,
        &parent,
        0,
        &json!({ "teammate": rname, "force": true }),
    );
    assert_eq!(forced["ok"], true, "force 应取消并删除: {forced}");
    assert!(
        state.db.get_session(rchild).unwrap().is_none(),
        "force 删除后会话必须不存在"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **删除队友的回执要带走删前最后一份结论**。
///
/// 守的失败模式：`dismiss_teammate` 删完只剩一句「历史不再存在」——那份结论（以及它
/// 是测的还是估的）从此不可达，而用户往往正是读完结论才决定删掉它。
///
/// 反向对照：把 `dismiss` 里 `last_result` 的渲染整段删掉（恒为 None）→ 第一、二条
/// `contains` 断言红。
#[tokio::test]
async fn 删除队友回执带回最后一份结论() {
    let (state, parent, dir) = with_parent("team-dismiss-last");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"].as_str().expect("缺 id");
    let run = state
        .runs
        .create_with_images(child, "最后一轮", None)
        .expect("建 run 失败");
    state
        .db
        .insert_message(
            child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("最后一份结论：D 已就位"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run.id, "done", None);

    let out = super::dismiss(&state, &parent, 0, &json!({ "teammate": name }));
    assert_eq!(out["ok"], true, "空闲队友应可删除: {out}");
    assert_eq!(out["has_result"], true, "它留下过结论: {out}");
    let last = out["last_result"].as_str().unwrap_or_default();
    assert!(
        last.contains("D 已就位"),
        "last_result 必须是删前最后一份结论: {last}"
    );
    let output = out["output"].as_str().unwrap_or_default();
    assert!(
        output.contains("历史已清") && output.contains("D 已就位"),
        "output 要说清「历史已清」并带上同一份内容: {output}"
    );
    assert!(
        state.db.get_session(child).unwrap().is_none(),
        "会话必须真的删掉了"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **删除空闲队友也终止其后台任务**。
///
/// 守的失败模式（P0-3）：`dismiss` 只在 `active`（有活跃 run）时 kill 后台任务，而
/// 后台任务生命周期独立于 run——空闲队友（没有 run 在跑）也可能挂着 `background_run` 任务；
/// 删掉会话后任务进程继续跑且再没有停止入口。
///
/// 反向对照：把 `kill_background_tasks_of_session` 移回 `if active { … }` 内 →
/// 本用例「删除空闲队友也必须终止其后台任务」断言红。
#[tokio::test]
async fn 删除空闲队友也终止其后台任务() {
    let (state, parent, dir) = with_parent("team-dismiss-idle-bgtask");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    assert_eq!(idle["ok"], true, "夹具：申请空闲队友: {idle}");
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let ctx = crate::tools::ToolContext::new(".", false).with_owner(child, "run-test");
    let r = state
        .tools
        .execute(
            "background_run",
            json!({ "command": "ping -n 60 127.0.0.1", "timeout_secs": 600 }),
            &ctx,
        )
        .await;
    assert_eq!(r["ok"], true, "后台任务应能启动: {r}");
    let task_id = r["output"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("任务 ID: "))
        .expect("应返回任务 ID")
        .trim()
        .to_string();
    let status_of = || -> String {
        let task = state.tools.tm_for_test().get(&task_id).expect("任务应存在");
        let inner = task.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status.clone()
    };
    assert_eq!(status_of(), "running", "夹具：任务应在跑");

    let out = super::dismiss(&state, &parent, 0, &json!({ "teammate": name }));
    assert_eq!(out["ok"], true, "空闲队友应可删除: {out}");
    assert_ne!(status_of(), "running", "删除空闲队友也必须终止其后台任务");
    assert!(
        state.db.get_session(child).unwrap().is_none(),
        "会话必须真的删掉了"
    );
    let _ = state.tools.kill_background_task(&task_id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 删除队友：带走最后一份结论

/// 没有任何正文与结论卡的队友：`has_result:false` 且文案说清它**没留下**结论。
///
/// 反向对照：把 `has_result` 写成恒 true（或恒 false 而不改文案）→ 第一条或第二条断言红。
#[test]
fn 删除没留下结论的队友要如实说没内容() {
    let (state, parent, dir) = with_parent("team-dismiss-empty");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let out = super::dismiss(&state, &parent, 0, &json!({ "teammate": name }));
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["has_result"], false, "它确实没留下任何结论: {out}");
    assert!(
        out["last_result"].is_null(),
        "没有内容时不许塞一个空串冒充结论: {out}"
    );
    assert!(
        out["output"]
            .as_str()
            .unwrap_or_default()
            .contains("没有留下任何结论"),
        "要如实说明（而不是给一份空结论让人以为是删坏了）: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
