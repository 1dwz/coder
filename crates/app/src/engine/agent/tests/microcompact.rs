//! 微压缩的端到端护栏：假 LLM 连读 4 个大文件，上下文越过触发预算时**先微压缩**——
//! 回到预算内便不再付摘要请求；最旧的工具结果被换成占位，最近 3 条保持原样。
//!
//! 为什么要端到端：`microcompact` 的单元用例只证明纯函数对，证明不了「run_loop 的
//! `needs_compaction` 分支里真的先跑了它、跑完重新判定并跳过了摘要」——这三步任一缺失，
//! 纯函数单测照样全绿。
//!
//! 反向对照：
//! - 把 `run_loop` 里那两行 `microcompact(&mut messages)` 删掉 → 第 5 条请求里没有占位
//!   （而且因为仍超预算会去调摘要：stub 脚本被摘要请求吃掉，用例红）；
//! - 把 `microcompact` 里的保护线改成 `messages.len()` → 最近 3 条也被换掉，断言红。

use super::*;

/// 从一条请求体里按 `tool_call_id` 取 role=tool 消息的正文。
fn tool_content_of(req: &serde_json::Value, call_id: &str) -> String {
    req.get("messages")
        .and_then(|m| m.as_array())
        .and_then(|msgs| {
            msgs.iter().find(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("tool")
                    && m.get("tool_call_id").and_then(|v| v.as_str()) == Some(call_id)
            })
        })
        .and_then(|m| m.get("content").and_then(|c| c.as_str()))
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn 上下文触顶时先微压缩旧工具结果并跳过摘要() {
    let (state, base) = test_state("agent-microcompact-e2e");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    const BIG: usize = 200 * 1024;
    let big = "A".repeat(BIG);
    for i in 1..=4 {
        std::fs::write(dir.join(format!("big{i}.txt")), &big).unwrap();
    }
    let read = |id: &str, i: usize| {
        sse_tool_call_id(
            id,
            "read_file",
            serde_json::json!({ "path": format!("big{i}.txt") }),
        )
    };
    let stub = stub_llm(vec![
        read("call_1", 1),
        read("call_2", 2),
        read("call_3", 3),
        read("call_4", 4),
        sse_finish_task(None, "四个文件都读完了"),
    ])
    .await;
    let (sid, run_id) = session_with_run(&state, &dir, "读四个大文件");

    // 按真实 system 估算定窗口（与 run_loop 同一函数、同一 `est_tokens` 口径）：
    // 触发预算 = window - 16384（window 远大于 109k 时不会落到 0.85w 的地板）；
    // 窗口取在「3 份工具结果之后」与「4 份之后」的正中 → 只在第 4 次 read_file 之后触发。
    let (sys_text, _, _) =
        build_system_prompt(&dir.to_string_lossy(), &state, Some(&sid), None, &[]).await;
    let sys_est = crate::engine::context::est_tokens(&ChatMessage::text("system", sys_text));
    let per_tool = (BIG / 2) as u64;
    let window = sys_est + per_tool * 7 / 2 + 16_384;
    crate::config::settings::save_models(
        &state.db,
        &[crate::config::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: window,
            max_tokens: 0,
            vision: false,
            ..crate::config::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(
        reqs.len(),
        5,
        "4 次读 + 1 次收尾；微压缩后已回到预算内，不应出现摘要请求"
    );
    let marker = crate::engine::context::microcompact::PLACEHOLDER_MARKER;
    // 第 4 条请求（索引 3）时最旧的 call_1 结果还是满的
    assert!(
        !tool_content_of(&reqs[3], "call_1").contains(marker),
        "第 4 条请求时还没触发微压缩"
    );
    // 第 5 条请求（索引 4）：最旧的 call_1 变成占位；最近 3 条保持原样
    let c1 = tool_content_of(&reqs[4], "call_1");
    assert!(
        c1.contains(marker),
        "最旧的 call_1 应被换成微压缩占位: {}",
        &c1[..c1.len().min(200)]
    );
    assert!(
        !c1.contains(&"A".repeat(1000)),
        "占位后不得再带着原文的大段内容"
    );
    for id in ["call_2", "call_3", "call_4"] {
        let c = tool_content_of(&reqs[4], id);
        assert!(
            c.contains(&"A".repeat(1000)),
            "最近 3 条工具结果（{id}）必须原样保留"
        );
    }
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
