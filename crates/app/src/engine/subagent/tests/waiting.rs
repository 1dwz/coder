//! 有界等待：超时报进展读数而不是失败，终态才交付。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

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
        "超时不是失败（与 background_wait 同一语义）: {out}"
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

// ---------------------------------------------------------------- 等待

#[tokio::test]
async fn 等到终态就交付并带出结论() {
    let (state, parent, dir) = with_parent("sub-wait-done");
    let (child, run_id) = seed_active_child(&state, &parent, "马上好");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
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
            crate::platform::db::NewMessage {
                role: "tool",
                tool_name: Some(crate::engine::finish::TOOL_NAME),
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
    let row = listed["teammates"]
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
