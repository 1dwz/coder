//! 活跃待办提醒（active-todo-context）的端到端护栏：假 LLM 走真实 `run_exec`，
//! 验证「每 3 个工具轮注入一次」「队友工具当轮强制」「后台任务注入驱动的 run 强制」
//! 三条接线，以及提醒**不落库**（宿主临时消息）。
//!
//! 为什么要端到端而不是只测 `ActiveTodoStore`：`take` 的阈值单测证明不了
//! 「注入点在工具结果之后、下一轮请求真的带着它」「临时消息没有被写进 DB」——
//! run_loop 的接线删掉时纯函数单测照样全绿。
//!
//! 反向对照：
//! - 把 `run_loop` 里 `take_active_todo_reminder` 那一段删掉 → 第 1 条的提醒断言红；
//! - 把 `round_contains_teammate_tool` 从 `reminder_force` 里删掉 → 第 2 条红；
//! - 把 `run_injection_driven` 从 `reminder_force` 里删掉 → 第 3 条红。

use super::*;

const TODO_MARKER: &str = "The current task still has unfinished todo items:";

#[tokio::test]
async fn 活跃待办提醒每三轮注入一次且不落库() {
    let (state, base) = test_state("agent-active-todo-cadence");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    let read = |id: &str| sse_tool_call_id(id, "read_file", serde_json::json!({"path": "a.txt"}));
    let stub = stub_llm(vec![
        sse_tool_call_id(
            "call_todo",
            "todo_write",
            serde_json::json!({"todos":[{"id":"t1","content":"读文件","status":"in_progress"}]}),
        ),
        read("call_r1"),
        read("call_r2"),
        sse_finish_task(None, "完成"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "带着未完成待办干活");
    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(
        reqs.len(),
        4,
        "todo_write + 2 次 read_file + finish_task，共 4 条请求"
    );
    assert!(
        !stub.contents_of(1, "user").contains(TODO_MARKER),
        "todo_write 之后第 1 个工具轮不注入（计数 1）"
    );
    assert!(
        !stub.contents_of(2, "user").contains(TODO_MARKER),
        "第 2 个工具轮不注入（计数 2）"
    );
    let at_three = stub.contents_of(3, "user");
    assert!(
        at_three.contains(TODO_MARKER),
        "第 3 个工具轮边界的下一次请求必须带提醒: {at_three}"
    );
    assert!(
        at_three.contains("- [in_progress] 读文件"),
        "提醒必须列出未完成项: {at_three}"
    );

    // 不落库：历史 user 行里没有提醒正文（临时消息 `msg_ids` 记 None）。
    let persisted = state.db.list_messages(&sid).unwrap();
    assert!(
        persisted
            .iter()
            .all(|m| !m.content.as_deref().unwrap_or("").contains(TODO_MARKER)),
        "活跃待办提醒是宿主临时消息，不得落进消息历史"
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 上一批工具含队友工具时强制注入提醒() {
    let (state, base) = test_state("agent-active-todo-force");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    let stub = stub_llm(vec![
        sse_tool_call_id(
            "call_todo",
            "todo_write",
            serde_json::json!({"todos":[{"id":"t1","content":"派活","status":"pending"}]}),
        ),
        // 队友六工具之一（`list_teammates` 是同步只读的，测试里零外部依赖）。
        sse_tool_call_id("call_list", "list_teammates", serde_json::json!({})),
        sse_finish_task(None, "完成"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "含队友工具的轮次");
    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 3, "todo_write + list_teammates + finish_task");
    assert!(
        !stub.contents_of(1, "user").contains(TODO_MARKER),
        "todo_write 后第 1 个工具轮不注入"
    );
    assert!(
        stub.contents_of(2, "user").contains(TODO_MARKER),
        "上一批工具含队友工具 → 计数只有 2 也要强制注入"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 后台任务注入驱动的run强制注入提醒() {
    let (state, base) = test_state("agent-active-todo-injected-run");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
    let stub = stub_llm(vec![
        sse_tool_call_id("call_r1", "read_file", serde_json::json!({"path": "a.txt"})),
        sse_finish_task(None, "完成"),
    ])
    .await;
    point_at_stub(&state, &stub);

    // 会话 + 非默认标题（不触发首轮标题生成请求）。
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    state.db.rename_session(&session.id, "自动轮会话").unwrap();
    // 预先种一份未完成待办提醒（等价于上一轮 todo_write 留下的）。
    crate::engine::todo::refresh_active_todo_reminder(
        &state,
        &session.id,
        "writer-run",
        &[crate::engine::todo::TodoItem {
            id: "t1".into(),
            content: "未完成".into(),
            status: "pending".into(),
            blocked_by: None,
        }],
    );
    // 模拟 `background_inject::start_new_round`：起始 user 消息 kind = background_task，
    // run 的 user_message_id 指向它（dispatch 因此跳过插入普通 user 消息）。
    let msg = state
        .db
        .insert_message(
            &session.id,
            crate::platform::db::NewMessage {
                kind: Some(crate::platform::db::BACKGROUND_TASK_MESSAGE_KIND),
                ..crate::platform::db::NewMessage::user("后台任务结束")
            },
        )
        .unwrap();
    let run = state
        .db
        .create_run(&session.id, "后台任务结束", None)
        .unwrap();
    state.db.set_run_user_message(&run.id, msg.id).unwrap();
    spawn_run(state.clone(), run.id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 2, "read_file + finish_task");
    assert!(
        stub.contents_of(1, "user").contains(TODO_MARKER),
        "后台任务注入驱动的 run 在第 1 个工具轮边界就要强制注入提醒"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
