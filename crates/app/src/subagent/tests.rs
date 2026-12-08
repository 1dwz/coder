//! 子代理模块的判据：上限、深度、认领 exactly-once、有界等待、回注形态。
//!
//! 取向（见 `.coder/memory/验证方法与工作区卫生.md`）：每条用例都先手算
//! 「改坏之后输出在哪个输入上不同」，算不出差异的断言不写。

use serde_json::json;

use crate::state::SharedState;
use crate::test_support;

/// 造一个父会话（返回 `(state, 父会话 id, 临时目录)`）。
fn with_parent(tag: &str) -> (SharedState, String, std::path::PathBuf) {
    let (state, dir) = test_support::state(tag);
    let parent = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建父会话失败");
    (state, parent.id, dir)
}

/// 手工造一个「正在跑」的子代理（不启动执行器，`pending` 即算活跃）。
fn seed_active_child(state: &SharedState, parent: &str, name: &str) -> (String, String) {
    let cwd = state
        .db
        .get_session(parent)
        .unwrap()
        .expect("父会话应存在")
        .cwd;
    let child = state
        .db
        .create_subagent_session(parent, &cwd, name)
        .expect("建子会话失败");
    let run = state
        .runs
        .create_with_images(&child.id, "子任务正文", None)
        .expect("建子任务失败");
    (child.id, run.id)
}

// ---------------------------------------------------------------- 上限与闸门

#[tokio::test]
async fn 子代理不能再派子代理() {
    let (state, parent, dir) = with_parent("sub-depth");
    let out = super::request(
        &state,
        &parent,
        super::MAX_DEPTH,
        &json!({"task": "干点活"}),
    );
    assert_eq!(out["ok"], false, "深度到顶必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_DEPTH.to_string()),
        "拒绝文案要点出上限值（模型据此改做法）: {msg}"
    );
    // 反证：同一份参数在深度 0 下**不会**因为深度被拒（可能因别的原因失败，
    // 但错误文案里不得再出现深度上限那句话）。
    let ok_depth = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert!(
        !ok_depth["error"]
            .as_str()
            .unwrap_or_default()
            .contains("深度上限"),
        "深度 0 不该被深度闸门拦下: {ok_depth}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 并发上限按正在跑的子代理数裁() {
    let (state, parent, dir) = with_parent("sub-concurrency");
    for i in 0..super::MAX_ACTIVE_TEAMMATES {
        seed_active_child(&state, &parent, &format!("子{i}"));
    }
    assert_eq!(
        state.db.count_active_children(&parent).unwrap(),
        super::MAX_ACTIVE_TEAMMATES,
        "夹具没造够活跃子代理，后面的断言就是空转"
    );
    let out = super::request(&state, &parent, 0, &json!({"task": "再来一个"}));
    assert_eq!(out["ok"], false, "已达上限必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_ACTIVE_TEAMMATES.to_string()),
        "文案要点出上限值: {msg}"
    );
    // 上限只数「正在跑」：把一个子代理收尾，闸门立刻放行（否则跑完的会永久占位）。
    let (_, run_id) = seed_active_child(&state, &parent, "要收尾的");
    state.db.finish_run_or_log(&run_id, "done", None);
    assert_eq!(
        state.db.count_active_children(&parent).unwrap(),
        super::MAX_ACTIVE_TEAMMATES,
        "收尾一个之后活跃数应回落到上限（夹具里一共 MAX+1 个）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 任务正文必须自包含且有上限() {
    let (state, parent, dir) = with_parent("sub-task");
    // request 的 task 可选：空 task 只建一个空闲队友，不算错误。
    let idle = super::request(&state, &parent, 0, &json!({ "task": "   " }));
    assert_eq!(idle["ok"], true, "空 task 应只建空闲队友: {idle}");
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    // 真正派活时必须给正文。
    let empty = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "   " }),
    );
    assert_eq!(empty["ok"], false, "空任务必须拒绝: {empty}");
    let huge = super::request(
        &state,
        &parent,
        0,
        &json!({ "task": "x".repeat(super::MAX_TASK_BYTES + 1) }),
    );
    assert_eq!(huge["ok"], false, "超长任务必须拒绝: {huge}");
    let msg = huge["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_TASK_BYTES.to_string()),
        "文案要点出字节上限: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 派发会真的建出子会话与任务并走spawn_run() {
    let (state, parent, dir) = with_parent("sub-dispatch");
    let out = super::request(&state, &parent, 0, &json!({"task": "核对一下构建脚本"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    // 子会话必须回指派发者（否则右栏与回注都找不到它）。
    let s = state.db.get_session(child).unwrap().expect("子会话应存在");
    assert_eq!(s.parent_session_id.as_deref(), Some(parent.as_str()));
    // 任务必须真的落在库里（不是只在返回值里）。
    let run = state.db.get_run(run_id).unwrap().expect("子任务应存在");
    assert_eq!(run.session_id, child);
    assert!(
        matches!(run.status.as_str(), "pending" | "running" | "done"),
        "任务状态应是 pending/running/done 之一: {}",
        run.status
    );
    // 收尾：本次派发真的启动了执行器（mock 分支），不等它跑完就取消，
    // 免得它在测试结束时还在写库。
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 交付 exactly-once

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
        .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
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
            crate::db::NewMessage {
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
        .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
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
            .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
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
            .any(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND)),
        "普通会话不得被当成子代理去回注"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 等待

#[tokio::test]
async fn 等待超时返回进展读数而不是失败() {
    let (state, parent, dir) = with_parent("sub-wait-timeout");
    let (child, run_id) = seed_active_child(&state, &parent, "跑不完的");
    let started = std::time::Instant::now();
    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child, "timeout_secs": 1 }),
    )
    .await;
    let took = started.elapsed();
    assert_eq!(
        out["ok"], true,
        "超时不是失败（与 wait_task 同一语义）: {out}"
    );
    assert_eq!(out["running"], true, "必须报「还在跑」: {out}");
    assert!(
        took >= std::time::Duration::from_secs(1),
        "必须真的等满 1 秒，实际 {took:?}"
    );
    assert!(
        took < std::time::Duration::from_secs(30),
        "等待必须有界，实际 {took:?}"
    );
    // 超时那次**不认领**：结论仍属未交付，回注路径还能用它。
    assert!(
        state.db.claim_subagent_delivery(&run_id, "tool").unwrap(),
        "超时不得提前认领交付权"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 等到终态就交付并带出结论() {
    let (state, parent, dir) = with_parent("sub-wait-done");
    let (child, run_id) = seed_active_child(&state, &parent, "马上好");
    state
        .db
        .insert_message(
            &child,
            crate::db::NewMessage {
                role: "assistant",
                content: Some("结论：B 没问题"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);
    let out = super::wait(&state, &parent, &json!({ "teammate": run_id })).await;
    assert_eq!(out["ok"], true, "跑完应交付: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(text.contains("结论：B 没问题"), "要带出结论正文: {text}");
    assert_eq!(out["teammate"]["status"], "done");
    // 再等一次：如实说「已经交付过」，而不是再给一份（否则模型会当成两件事）。
    let again = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    assert_eq!(
        again["already_delivered"], true,
        "二次等待应报已交付: {again}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 只能等本会话派出的子代理() {
    let (state, parent, dir) = with_parent("sub-wait-scope");
    let other = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建另一个会话失败");
    let (child, run_id) = seed_active_child(&state, &other.id, "别人的子代理");
    state.db.finish_run_or_log(&run_id, "done", None);
    let out = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    assert_eq!(out["ok"], false, "跨会话必须看不到: {out}");
    let by_run = super::wait(&state, &parent, &json!({ "teammate": run_id })).await;
    assert_eq!(by_run["ok"], false, "按 run id 同样看不到: {by_run}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 只交结论卡的子代理也把结论带回来() {
    // 真实形态（2026-12 实测）：子代理建完文件直接 `finish_task`，不写 assistant 正文。
    // 此时父代理拿到的必须是**结论卡里的内容**，而不是一句「没有正文结论」——
    // 那份交付物明明就在库里，搬不过去等于让父代理再自己核一遍（实测它真那么做了）。
    let (state, parent, dir) = with_parent("sub-finish-only");
    let (child, run_id) = seed_active_child(&state, &parent, "只交卡");
    let card = json!({
        "status": "done",
        "blocks": [
            { "t": "text", "v": "a.txt 已建好，内容是 hello" },
            { "t": "checks", "items": [{ "label": "read_file", "value": "hello", "ok": true }] },
            { "t": "files", "items": [{ "path": "a.txt", "add": 1, "del": 0 }] },
            // 未知块类型：必须被跳过，而不是让整份结论消失
            { "t": "future_block", "v": "不该出现" }
        ]
    });
    let card_text = card.to_string();
    state
        .db
        .insert_message(
            &child,
            crate::db::NewMessage {
                role: "tool",
                tool_name: Some(crate::finish::TOOL_NAME),
                tool_call_id: Some("call-1"),
                tool_result: Some(&card_text),
                ..Default::default()
            },
        )
        .expect("写结论卡失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let out = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("a.txt 已建好"),
        "结论卡正文必须被带回来: {text}"
    );
    assert!(
        text.contains("read_file"),
        "验证行要带上（父代理据此判断要不要自己再核一遍）: {text}"
    );
    assert!(
        text.contains("+1"),
        "改动块要带出改了哪个文件多少行: {text}"
    );
    assert!(
        !text.contains("future_block"),
        "未知块类型要被跳过，不得原样漏进交付: {text}"
    );
    // 面板读数同样走这条链：子代理只交结论卡时，右栏也要有结论（不是空白）
    let listed = super::list(&state, &parent).expect("清单读取失败");
    let row = listed["subagents"]
        .as_array()
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or_default();
    assert!(
        row["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("a.txt 已建好"),
        "面板的结论也要来自结论卡: {row}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 服务端读数

#[test]
fn 清单由服务端算且只给终态的结论() {
    let (state, parent, dir) = with_parent("sub-list");
    let (running_child, _running_run) = seed_active_child(&state, &parent, "在跑的");
    let (done_child, done_run) = seed_active_child(&state, &parent, "跑完的");
    state
        .db
        .insert_message(
            &running_child,
            crate::db::NewMessage {
                role: "assistant",
                content: Some("过程稿不该被当成结论"),
                ..Default::default()
            },
        )
        .expect("写过程稿失败");
    state
        .db
        .insert_message(
            &done_child,
            crate::db::NewMessage {
                role: "assistant",
                content: Some("终态结论"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&done_run, "done", None);

    let v = super::list(&state, &parent).expect("清单读取失败");
    assert_eq!(v["active"], 1, "活跃数必须按 services 端事实算: {v}");
    let rows = v["subagents"].as_array().expect("缺 subagents");
    assert_eq!(rows.len(), 2, "两条都要列出（含在跑的）: {v}");
    let running = rows
        .iter()
        .find(|r| r["session_id"] == running_child.as_str())
        .expect("在跑的那条应在清单里");
    assert_eq!(running["status"], "pending");
    assert!(
        running["summary"].is_null(),
        "还在跑时不得把过程稿当结论: {running}"
    );
    let done = rows
        .iter()
        .find(|r| r["session_id"] == done_child.as_str())
        .expect("跑完的那条应在清单里");
    assert_eq!(done["status"], "done");
    assert_eq!(done["summary"], "终态结论");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 标记回收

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

#[test]
fn 派发必须走登记回调而不是裸spawn() {
    // 结构判据（不是行为测试）：跑一次真实派发要起执行器与 LLM，秒级到分钟级；
    // 而「有没有裸 spawn」一旦被改回来不会有任何编译错误——只有真出事时才发现。
    // 见 `.coder/memory/验证方法与工作区卫生.md`「不是所有改动都值得写行为测试」。
    //
    // 反向对照：把 `dispatch` 里那行 `state.runs.spawn_run(&run.id)` 换成
    // `tokio::spawn(async {})` → 本用例红。
    let src = include_str!("../subagent.rs");
    assert!(
        !src.contains("tokio::spawn("),
        "子代理派发不得裸 spawn：panic 后 finalize 不会执行，子会话的 \
         idx_runs_one_active 会永久拦住它后续的每一次派发"
    );
    assert!(
        src.contains("state.runs.spawn_run(&run.id)"),
        "派发必须经 `RunManager::spawn_run`（登记的实现就是 agent::spawn_run，带 panic 兜底）"
    );
}

/// 删父会话必须连带删掉它的子代理会话。
///
/// 为什么（7x24 的资源有界）：子代理会话不进侧栏，用户**没有单独的删除入口**；
/// 父会话删掉后它们会变成「既看不见也删不掉」的孤儿——库只涨不缩，且没有任何界面
/// 读数会提示。反向对照：把 `delete_session` 里那个 children 循环删掉 → 本用例红。
#[test]
fn 删父会话一并删掉子代理会话() {
    let (state, parent, dir) = with_parent("sub-del-cascade");
    let (child, _run) = seed_active_child(&state, &parent, "跟着父会话走");
    state.db.delete_session(&parent).expect("删父会话失败");
    assert!(state.db.get_session(&parent).unwrap().is_none());
    assert!(
        state.db.get_session(&child).unwrap().is_none(),
        "子代理会话不得变成孤儿（它不在侧栏，用户删不掉它）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理会话**不挂提问通道**。
///
/// 结构判据（跑真实工具轮要起执行器，成本远大于这条不变量）：子代理的问题卡片落在
/// **它自己的**会话里，而那个会话不进侧栏——用户在主视图看不到，只会挂到超时。
/// 修法是执行期不给 `AskHandle`（`ask::execute` 的 `None` 分支当场如实拒绝）。
///
/// 反向对照（已实测）：把 `tool_round.rs` 里 `if subagent_depth == 0 { … }` 的包裹去掉
/// → 第一处 `expect` 就红（找不到深度闸门）。
#[test]
fn 子代理会话不挂提问通道() {
    let src = include_str!("../agent/tool_round.rs");
    let guard = src
        .find("if subagent_depth == 0 {")
        .expect("找不到深度闸门：提问通道必须只给主会话");
    let ask = src
        .find(".with_ask(")
        .expect("找不到 with_ask 调用点——本判据需要跟着实现更新");
    assert!(
        guard < ask,
        "提问通道必须包在深度闸门里：子代理会话拿不到 AskHandle，否则它的问题会挂到超时"
    );
}

#[test]
fn 派发者会话不存在时不回注也不建会话() {
    let (state, parent, dir) = with_parent("sub-parent-gone");
    let (child, run_id) = seed_active_child(&state, &parent, "孤儿");
    state.db.finish_run_or_log(&run_id, "done", None);
    state.db.delete_session(&parent).unwrap();
    super::on_child_finished(&state, &child, &run_id, "done", None);
    assert!(
        state.db.get_session(&parent).unwrap().is_none(),
        "回注不得把被删的父会话重建出来"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 维护轮自愈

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
            crate::db::NewMessage {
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
        .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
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
            .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
            .count(),
        1,
        "两轮维护之后仍只能有一条回注"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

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
    let old = crate::clock::now_rfc3339_before_secs(30 * 3600);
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
            .filter(|m| m.kind.as_deref() == Some(crate::db::SUBAGENT_RESULT_MESSAGE_KIND))
            .count(),
        0,
        "旧结论一个字节也不该补进父会话"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 派发指定角色

/// 派发可以指定角色：子会话的 `effective` 必须是它。
///
/// 守的失败模式：`role` 参数写进了工具定义、却没人读——计划里写了、描述里写了，
/// 实际影响为零，而调用方以为派给了审查员。
///
/// 反向对照：把 `dispatch` 里那段 `session_roles::set` 删掉 → 本用例红
/// （`effective` 会回落到全局默认 `coder`）。
#[tokio::test]
async fn 派发可指定角色且真的钉在子会话上() {
    let (state, parent, dir) = with_parent("sub-role");
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "审一下这段代码的边界处理", "role": "reviewer"}),
    );
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        crate::session_roles::effective(&state.db, child),
        "reviewer",
        "`effective` 是「子代理实际用谁」的唯一判据"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知角色必须 `ok:false` 并**列出可选项**，不许静默回落到默认。
///
/// 回落是这里最坏的形态：「我派给了 reviewer，实际是 coder」，两边都看不出异常。
/// 反向对照：把 `dispatch` 里的 `exists` 校验删掉（直接采用传入 id）→ 本用例红。
#[tokio::test]
async fn 派发未知角色报错并列出可选() {
    let (state, parent, dir) = with_parent("sub-role-bad");
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "nope"}),
    );
    assert_eq!(out["ok"], false, "未知角色必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(msg.contains("nope"), "错误要点名用户给的那个 id: {msg}");
    assert!(
        msg.contains("reviewer") && msg.contains("coder"),
        "错误里必须列出可选 id（模型据此改正，否则只能盲猜）: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 不指定角色 = 内置默认（`coder`），**并钉住**（不是「跟随全局默认」）。
///
/// 为什么是内置默认而不是继承父会话角色：入口角色只有通用执行者与编排者，
/// 继承会让「编排者派出的子代理也自以为在编排」，而 `MAX_DEPTH` 只拦得住第二轮。
///
/// 反向对照（实测）：把 `bind` 整段删掉（不写绑定）→ 本用例红。
/// 用例特意先把**全局默认**改成 `orchestrator`：不钉住时子代理会跟着变成 orchestrator，
/// 差异因此可见——这也是本用例存在的理由（固定值断言本身在两种实现下都可能绿）。
#[tokio::test]
async fn 派发不指定角色就是内置默认() {
    let (state, parent, dir) = with_parent("sub-role-default");
    crate::roles::select(&state.db, "orchestrator").expect("设为编排者失败");
    let out = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        crate::session_roles::effective(&state.db, child),
        crate::roles::DEFAULT_ID,
        "缺省角色必须是内置默认，且不能被全局默认带走"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理会话的 `<capabilities>` **不含**「可派发的角色」：它不能再派（深度上限 1）。
///
/// 列了会怎样：模型以为自己能再拆一层，于是把活推给下一个子代理，而那一步必然失败
/// （`depth >= MAX_DEPTH`）——白付一份 token 换一次错误。
///
/// 反向对照：把 `capabilities_text` 里的 `can_dispatch` 判据删掉 → 本用例红。
#[tokio::test]
async fn 子代理会话不列可派发的角色() {
    let (state, parent, dir) = with_parent("sub-role-cap");
    let out = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let cwd = state.db.get_session(&parent).unwrap().unwrap().cwd;
    // 主会话：这一段必须在（否则模型不知道有角色可派）。
    let parent_caps =
        crate::agent::capabilities_text(&cwd, state.as_ref(), Some(&parent), "").await;
    assert!(
        parent_caps.contains("可派发的角色"),
        "主会话必须看到可派发的角色清单: {parent_caps}"
    );
    let child_caps = crate::agent::capabilities_text(&cwd, state.as_ref(), Some(child), "").await;
    assert!(
        !child_caps.contains("可派发的角色"),
        "子代理不能再派，不该为这份清单付费: {child_caps}"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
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

// ---------------------------------------------------------------- 队友生命周期

/// 申请队友自动生成 `coder-0001` / `coder-0002`，按角色分别编号；删除后序号不复用。
///
/// 反向对照：把 `next_teammate_name` 改成「现有最大号 + 1」→ 删除 `coder-0001` 后
/// 新申请会再次得到 `coder-0001`，第三条断言红。
#[test]
fn 队友自动编号按角色单调且删除后不复用() {
    let (state, parent, dir) = with_parent("team-name");
    let a = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    assert_eq!(a["teammate"]["name"], "coder-0001", "第一个 Coder: {a}");
    let b = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    assert_eq!(b["teammate"]["name"], "coder-0002", "第二个 Coder: {b}");
    let r = super::request(&state, &parent, 0, &json!({ "role": "reviewer" }));
    assert_eq!(r["teammate"]["name"], "reviewer-0001", "角色各自编号: {r}");

    let first = a["teammate"]["session_id"].as_str().expect("缺 session_id");
    let dismissed = super::dismiss(&state, &parent, 0, &json!({ "teammate": "coder-0001" }));
    assert_eq!(dismissed["ok"], true, "空闲队友应可删除: {dismissed}");
    assert!(
        state.db.get_session(first).unwrap().is_none(),
        "会话应被删除"
    );

    let c = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    assert_eq!(
        c["teammate"]["name"], "coder-0003",
        "删除后不得复用序号（旧上下文里的 coder-0001 不能指向新队友）: {c}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 续接在**同一个子会话**里建新 run：历史保留，新指令只追加，不新建队友。
#[tokio::test]
async fn 续接在同一子会话里承接历史() {
    let (state, parent, dir) = with_parent("team-continue");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");

    // 模拟第一轮：任务、结论都落库，run 终态。
    let run1 = state
        .runs
        .create_with_images(child, "第一轮任务", None)
        .expect("建第一轮失败");
    state
        .db
        .insert_message(
            child,
            crate::db::NewMessage {
                role: "user",
                content: Some("第一轮任务"),
                ..Default::default()
            },
        )
        .unwrap();
    state
        .db
        .insert_message(
            child,
            crate::db::NewMessage {
                role: "assistant",
                content: Some("第一轮结论：A 已修好"),
                ..Default::default()
            },
        )
        .unwrap();
    state.db.finish_run_or_log(&run1.id, "done", None);

    let out = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "把 A 再加一个回归测试" }),
    );
    assert_eq!(out["ok"], true, "续接应成功: {out}");
    let child2 = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(child2, child, "续接必须落在同一个子会话，而不是新建一个");
    let run2 = state
        .db
        .get_run(out["teammate"]["run_id"].as_str().expect("缺 run_id"))
        .unwrap()
        .expect("第二轮 run 应存在");
    assert_eq!(run2.user_content, "把 A 再加一个回归测试");
    assert_ne!(run2.id, run1.id, "续接必须是新 run");

    let history = state.db.load_history(child).unwrap();
    let text: Vec<&str> = history
        .iter()
        .filter_map(|m| m.content.as_deref())
        .collect();
    assert!(text.contains(&"第一轮任务"), "历史缺第一轮任务: {text:?}");
    assert!(
        text.contains(&"第一轮结论：A 已修好"),
        "续接必须承接第一轮结论: {text:?}"
    );
    assert_eq!(
        crate::session_roles::effective(&state.db, child),
        "coder",
        "续接不能改变角色绑定"
    );
    state.runs.request_cancel(&run2.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 队友忙时续接必须拒绝并返回当前 run_id；空闲后同一队友可继续派活。
#[tokio::test]
async fn 忙队友拒绝派活且返回run_id() {
    let (state, parent, dir) = with_parent("team-busy");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let run = state
        .runs
        .create_with_images(child, "占着", None)
        .expect("建活跃 run 失败");

    let busy = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "再来一件" }),
    );
    assert_eq!(busy["ok"], false, "忙时必须拒绝: {busy}");
    assert_eq!(busy["busy"], true, "要区分「忙」与「失败」: {busy}");
    assert_eq!(busy["run_id"], run.id, "要返回当前 run_id: {busy}");

    state.db.finish_run_or_log(&run.id, "done", None);
    let ok = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "再来一件" }),
    );
    assert_eq!(ok["ok"], true, "空闲后应可派活: {ok}");
    let new_run = ok["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(new_run);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除队友：空闲直接删；正在跑默认拒绝，`force=true` 取消并删除。
#[tokio::test]
async fn 删除队友空闲直接删运行中要force() {
    let (state, parent, dir) = with_parent("team-dismiss");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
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
        &json!({ "role": "coder", "task": "跑到一半" }),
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

/// 名册上限 16：第 17 个申请被拒，并提示先删除。
#[test]
fn 队友名册上限按总数裁() {
    let (state, parent, dir) = with_parent("team-roster-cap");
    for i in 0..super::MAX_TEAMMATES {
        let out = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
        assert_eq!(out["ok"], true, "第 {i} 个应成功: {out}");
    }
    assert_eq!(
        state.db.count_children(&parent).unwrap(),
        super::MAX_TEAMMATES,
        "夹具没造满名册"
    );
    let out = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    assert_eq!(out["ok"], false, "超过名册上限必须拒绝: {out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap_or_default()
            .contains(&super::MAX_TEAMMATES.to_string()),
        "文案要点出上限: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 名册返回名字、角色与上限；空闲队友的 status 为 null。
#[test]
fn 名册返回名字角色与上限() {
    let (state, parent, dir) = with_parent("team-list");
    let a = super::request(&state, &parent, 0, &json!({ "role": "coder" }));
    let name = a["teammate"]["name"].as_str().expect("缺 name");
    let _ = super::request(&state, &parent, 0, &json!({ "role": "reviewer" }));
    let v = super::list(&state, &parent).expect("名册读取失败");
    let rows = v["subagents"].as_array().expect("缺 subagents");
    assert_eq!(rows.len(), 2, "{v}");
    assert_eq!(v["active"], 0, "空闲不占活跃数: {v}");
    let coder = rows
        .iter()
        .find(|r| r["name"] == name)
        .expect("缺 coder 行");
    assert_eq!(coder["role"], "coder");
    assert!(
        coder["status"].is_null(),
        "空闲队友 status 应为 null: {coder}"
    );
    assert_eq!(v["limits"]["max_active"], super::MAX_ACTIVE_TEAMMATES);
    assert_eq!(v["limits"]["max_teammates"], super::MAX_TEAMMATES);
    let _ = std::fs::remove_dir_all(&dir);
}
