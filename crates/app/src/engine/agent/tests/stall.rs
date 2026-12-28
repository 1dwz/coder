//! 重复工具调用守卫（`stall_guard`）的端到端护栏：假 LLM 反复用同一参数调 `read_file`，
//! 真实 `run_exec` 走到阈值后注入提醒、再走到停止阈值则如实以 error 收尾。
//!
//! 为什么要端到端而不是只测纯函数：`observe_round` 只证明摘要与阈值对，证明不了
//! 「工具结果真的落进了 `messages`、按 `tool_call_id` 配对得上（`duration_ms` 摘掉了）、
//! 提醒真的作为临时 user 消息进了下一次请求」——这三处任一错位，纯函数单测照样全绿。
//!
//! 反向对照：
//! - 把 `run_loop` 里调用 `observe_round` 的那一段删掉 → 第 5 条请求里没有提醒；
//! - 把 `result_digest` 里的 `m.remove("duration_ms")` 删掉 → 每次摘要都不同，永不触发。

use super::*;

#[tokio::test]
async fn 连续重复同一调用且结果不变时注入提醒() {
    let (state, base) = test_state("agent-stall-warn");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    // 5 次相同的 read_file + 收尾：
    // 第 1 次是新证据（streak=0）；第 2~4 次凑满 WARN_AFTER（=3）→ 第 4 次执行后注入提醒，
    // 它在第 5 条请求的 messages 里才看得见；第 5 次仍是重复（streak=4）；随后 finish_task 收尾。
    let read = |id: &str| sse_tool_call_id(id, "read_file", serde_json::json!({"path": "a.txt"}));
    let stub = stub_llm(vec![
        read("call_1"),
        read("call_2"),
        read("call_3"),
        read("call_4"),
        read("call_5"),
        sse_finish_task(None, "完成"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "反复读同一个文件");
    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 6, "5 次工具轮 + 1 次收尾，不应有额外请求");
    assert!(
        !stub
            .contents_of(3, "user")
            .contains(stall_guard::STALL_MARKER),
        "第 4 条请求时 streak 才刚满 3，提醒还没注入"
    );
    assert!(
        stub.contents_of(4, "user")
            .contains(stall_guard::STALL_MARKER),
        "第 5 条请求必须带上提醒（宿主临时 user 消息，不落库）"
    );
    // 提醒只注入一次：第 6 条请求里仍是同一条，不是两条。
    assert_eq!(
        stub.contents_of(5, "user")
            .matches(stall_guard::STALL_MARKER)
            .count(),
        1,
        "提醒在一次连续段里只注入一次"
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 持续重复到停止阈值后如实以错误收尾() {
    let (state, base) = test_state("agent-stall-stop");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    // 7 次相同 read_file：第 4 次执行后提醒（streak=3），第 7 次执行后 streak=6 = STOP_AFTER
    // → emit error 并以 None 收尾（runs.status=error，原因写进 runs.error）。
    let read = |id: &str| sse_tool_call_id(id, "read_file", serde_json::json!({"path": "a.txt"}));
    let stub = stub_llm(vec![
        read("call_1"),
        read("call_2"),
        read("call_3"),
        read("call_4"),
        read("call_5"),
        read("call_6"),
        read("call_7"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "卡在同一个调用上");
    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    assert_eq!(
        stub.requests().len(),
        7,
        "第 7 次执行后停止，不再发第 8 条请求"
    );
    let run = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        run.status, "error",
        "停止必须以 error 收尾，不得伪装成 done"
    );
    let err = run.error.unwrap_or_default();
    assert!(
        err.contains("重复相同的工具调用") && err.contains("read_file"),
        "runs.error 必须说清是哪一类停止、点名重复的工具: {err}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
