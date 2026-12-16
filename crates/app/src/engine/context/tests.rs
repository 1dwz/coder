//! `context` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
use crate::model::llm::{ToolCall, ToolCallFunction};

fn msg(role: &str, content: impl Into<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

fn tool_msg(id: &str, content: impl Into<String>) -> ChatMessage {
    ChatMessage {
        role: "tool".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: Some(id.into()),
        images: Vec::new(),
        reasoning: None,
    }
}

fn assistant_with_call(id: &str, name: &str, args: &str) -> ChatMessage {
    ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: Some(vec![ToolCall {
            id: id.into(),
            r#type: "function".into(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: args.into(),
            },
        }]),
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

/// 组完整性校验：任何 tool 消息的发起 assistant 必须在其前方保留；
/// 任何 assistant.tool_calls 的每条 tool 结果必须在其后方保留（否则整组都不该出现）。
fn assert_group_integrity(messages: &[ChatMessage]) {
    for (i, m) in messages.iter().enumerate() {
        if m.role == "tool" {
            let id = m.tool_call_id.as_deref().unwrap_or("");
            assert!(
                messages[..i].iter().any(|p| {
                    p.role == "assistant"
                        && p.tool_calls
                            .as_ref()
                            .is_some_and(|cs| cs.iter().any(|c| c.id == id))
                }),
                "tool 消息 (call_id={id}) 的发起 assistant 不在保留序列中"
            );
        }
        if let Some(calls) = &m.tool_calls {
            for c in calls {
                assert!(
                    messages[i..]
                        .iter()
                        .any(|t| t.role == "tool"
                            && t.tool_call_id.as_deref() == Some(c.id.as_str())),
                    "assistant 调用 {} 的 tool 结果缺失",
                    c.id
                );
            }
        }
    }
}

#[test]
fn test_needs_compaction_threshold() {
    let cfg = CompactionConfig {
        reserve_tokens: 200,
        keep_recent_tokens: 10_000,
        enabled: true,
    };
    // window=1000, reserve=200 → naive 预算 800，但 800 < 地板 850 → 取地板 850
    let budget = 850u64;
    // est = (4 + 1692) / 2 = 848 ≤ 850 → 不触发
    let below = vec![msg("user", "x".repeat(1692))];
    assert!(!needs_compaction(&below, 1000, &cfg));
    // est = (4 + 1696) / 2 = 850，恰好等于预算，严格大于才触发
    let exact = vec![msg("user", "x".repeat(1696))];
    assert!(!needs_compaction(&exact, 1000, &cfg));
    // est = (4 + 1700) / 2 = 852 > 850 → 触发
    let over = vec![msg("user", "x".repeat(1700))];
    assert!(needs_compaction(&over, 1000, &cfg));
    let _ = budget;
    // window=0 表示不限，永不触发
    assert!(!needs_compaction(&over, 0, &cfg));
    // enabled=false 关闭自动压缩
    let off = CompactionConfig {
        enabled: false,
        ..cfg.clone()
    };
    assert!(!needs_compaction(&over, 1000, &off));
}

/// 触发预算的溢出安全性：极端大窗口下不得 panic/回绕，且地板口径与 `w*85/100` 等价。
#[test]
fn 触发预算溢出安全且等价() {
    // 预留极大 → naive 塌缩，预算取地板：地板须与朴素式 w*85/100 完全一致
    let huge_reserve = CompactionConfig {
        reserve_tokens: u64::MAX,
        ..Default::default()
    };
    for w in [1000u64, 8192, 100_000, 2_000_000, 1_000_000_007] {
        assert_eq!(trigger_budget(w, &huge_reserve), w * 85 / 100, "w={w}");
    }
    // 常规窗口：地板小于 naive 时预算取 naive（需 w*15% ≥ reserve，即 naive ≥ 地板）
    let cfg = CompactionConfig::default();
    for w in [200_000u64, 2_000_000, 1_000_000_007] {
        assert_eq!(
            trigger_budget(w, &cfg),
            w.saturating_sub(cfg.reserve_tokens),
            "w={w} 应取 naive"
        );
    }
    // 极端大窗口：不得 panic（debug 下溢出会 panic）；结果等于朴素地板口径且 ≤ 窗口
    let b = trigger_budget(u64::MAX, &huge_reserve);
    assert_eq!(b, u64::MAX / 100 * 85 + (u64::MAX % 100) * 85 / 100);
    // 硬裁剪预算同样不溢出
    let (_m, _d) = trim_hard_report(
        &[msg("system", "s"), msg("user", "a"), msg("user", "b")],
        u64::MAX,
    );
}

/// 小窗口地板：预留超过窗口 15% 时，预算不得塌缩为 0（否则每轮空转触发）。
/// 回归护栏——旧实现 window=1000/reserve=16384 时预算为 0，任何非空内容都触发压缩。
#[test]
fn 小窗口触发预算不塌缩为零() {
    let cfg = CompactionConfig::default(); // reserve_tokens = 16384
                                           // 8K 窗口 + 16K 预留：naive 为 0，地板 = 8192*85% = 6963
    let w = 8192u64;
    // 远小于地板的内容绝不触发（旧实现会触发）
    let tiny = vec![msg("user", "hello")];
    assert!(
        !needs_compaction(&tiny, w, &cfg),
        "小窗口下少量内容不应触发压缩（预算塌缩回归）"
    );
    assert_eq!(trigger_budget(w, &cfg), w * 85 / 100);
    // 超过地板的庞大内容才触发
    let huge = vec![msg("user", "x".repeat((w * 2) as usize))];
    assert!(needs_compaction(&huge, w, &cfg));
}

#[test]
fn test_stats_needs_compaction_与_needs_compaction_一致() {
    // 单遍实现（stats_with_config）必须与独立判据 needs_compaction 逐例一致
    // window=1000/reserve=200 → 触发预算 = 地板 850（naive 800 < 850）
    let cases = [
        ("x".repeat(1596), 1000u64, true), // est 800 ≤ 850 不触发，但 enabled 语义见下
        ("x".repeat(2000), 1000, true),    // est 1002 > 850 触发
        ("x".repeat(2000), 0, true),       // window=0 永不触发
        ("x".repeat(10), 1000, true),      // 极小内容不触发
    ];
    // 逐例断言两处判据一致（不预设具体布尔，交给 needs_compaction 定夺）
    for (body, window, enabled) in cases {
        let cfg = CompactionConfig {
            reserve_tokens: 200,
            keep_recent_tokens: 10_000,
            enabled,
        };
        let m = vec![msg("user", body)];
        let s = stats_with_config(&m, window, &cfg);
        assert_eq!(
            s.needs_compaction,
            needs_compaction(&m, window, &cfg),
            "window={window} enabled={enabled} 两处判据应一致"
        );
        assert_eq!(s.total_tokens, est_total_tokens(&m));
    }
    // enabled=false：关闭自动压缩则永不触发
    let off = CompactionConfig {
        reserve_tokens: 200,
        keep_recent_tokens: 10_000,
        enabled: false,
    };
    let big = vec![msg("user", "x".repeat(100_000))];
    assert!(!stats_with_config(&big, 1000, &off).needs_compaction);
}

#[test]
fn test_stats_monotonic() {
    let cfg = CompactionConfig {
        reserve_tokens: 200,
        ..Default::default()
    };
    let m1 = msg("user", "a".repeat(200));
    let m2 = msg("assistant", "b".repeat(2000));
    let s1 = stats_with_config(std::slice::from_ref(&m1), 1000, &cfg);
    let s2 = stats_with_config(&[m1, m2], 1000, &cfg);
    // 每条消息至少 2 token，追加消息后统计严格单调递增
    assert!(s2.total_tokens > s1.total_tokens);
    assert!(s2.used_ratio > s1.used_ratio);
    assert!(!s1.needs_compaction);
    assert!(s2.needs_compaction);
    assert!((s2.used_ratio - (s2.total_tokens as f64) / 1000.0).abs() < 1e-9);
    // window=0：不限窗口，ratio=0 且不触发
    let s0 = stats_with_config(&[msg("user", "x".repeat(5000))], 0, &cfg);
    assert_eq!(s0.used_ratio, 0.0);
    assert!(!s0.needs_compaction);
}

#[tokio::test]
async fn test_compact_preserves_tool_groups() {
    // 体量设计（est_tokens）：user1≈206, asst1≈14, tool1≈202, 尾部合计≈40
    let messages = vec![
        msg("system", "你是编程助手"),
        msg("user", format!("请分析这段代码:{}", "x".repeat(400))),
        assistant_with_call("c1", "read_file", r#"{"path":"a.rs"}"#),
        tool_msg("c1", "y".repeat(400)),
        msg("user", "继续下一步"),
        assistant_with_call("c2", "edit_file", &"z".repeat(40)),
        tool_msg("c2", "done"),
        msg("user", "最后确认结果"),
    ];
    // keep_recent_tokens=100：尾部保留 user2、[asst2+tool2]、user3（≈40 ≤ 100），
    // [asst1+tool1] 超预算 → 与 user1 一起被摘要
    let cfg = CompactionConfig {
        keep_recent_tokens: 100,
        ..Default::default()
    };
    let summarize: SummarizeFn =
        Box::new(|_input: SummarizationInput| Box::pin(async { Ok("好的摘要".to_string()) }));

    let result = compact(&messages, &cfg, &[], summarize).await.unwrap();

    // 新序列 = [system, 摘要, user2, asst2, tool2, user3]
    assert_eq!(result.messages.len(), 6);
    assert_eq!(result.messages[0].role, "system");
    assert_eq!(result.messages[1].role, "user");
    assert!(result.messages[1]
        .content
        .as_deref()
        .unwrap_or("")
        .contains("<compacted-summary>"));
    assert!(result.messages[1]
        .content
        .as_deref()
        .unwrap_or("")
        .contains("好的摘要"));
    // 组完整性：保留序列中 tool 结果紧跟其 assistant
    assert_eq!(result.messages[3].role, "assistant");
    assert_eq!(result.messages[4].role, "tool");
    assert_eq!(result.messages[4].tool_call_id.as_deref(), Some("c2"));
    assert_group_integrity(&result.messages);
    // 被裁掉的是 user1 + asst1 + tool1 整组
    assert_eq!(result.dropped_count, 3);
    // 被替换范围 = 原始序列下标 [1, 3]（含首部 system 的偏移）
    assert_eq!(result.superseded_range, Some((1, 3)));
    assert!(result.tokens_after < result.tokens_before);
    assert_eq!(result.summary, "好的摘要");
}

#[tokio::test]
async fn test_summarization_input_replays_prefix_with_tools() {
    // 前缀复用关键不变量：[原 system, ...区域原样消息, 末尾指令]，且 tools 原样携带。
    let system = msg("system", "SYS-PROMPT");
    let region = vec![
        msg("user", "REGION-USER"),
        assistant_with_call("c1", "read", "{}"),
        tool_msg("c1", "REGION-TOOL"),
    ];
    let tools = vec![crate::model::llm::ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({"name": "read"}),
    }];
    let input = SummarizationInput::new(Some(&system), &region, &tools);
    assert_eq!(input.messages.len(), 5);
    assert_eq!(input.messages[0].content.as_deref(), Some("SYS-PROMPT"));
    assert_eq!(input.messages[1].content.as_deref(), Some("REGION-USER"));
    assert_eq!(input.messages[2].tool_calls.as_ref().unwrap()[0].id, "c1");
    assert_eq!(input.messages[3].tool_call_id.as_deref(), Some("c1"));
    assert_eq!(input.messages[4].role, "user");
    assert_eq!(input.messages[4].content.as_deref(), Some(SUMMARY_PROMPT));
    assert_eq!(input.tools.len(), 1);
    // 无 system 时不插入占位
    let input2 = SummarizationInput::new(None, &[msg("user", "u")], &[]);
    assert_eq!(input2.messages.len(), 2);
    assert_eq!(input2.messages[0].content.as_deref(), Some("u"));
}

/// **前缀复用不变量**（本模块最核心的一条）：
/// 压缩请求必须是最近一次对话请求的**真前缀扩展**——即
/// `input.messages[0..k] == original[0..k]`（k = system + 被压缩区域），
/// 只在末尾多一条压缩指令。只有这样，上游前缀缓存（KV cache）的已缓存 token 才全部命中；
/// 一旦把区域拍平成标注文本、或丢掉 system/tools，第一个 token 就分叉，整段缓存作废。
#[tokio::test]
async fn test_compact_request_is_true_prefix_extension() {
    let messages = vec![
        msg("system", "SYSTEM-PROMPT"),
        msg("user", "u1".repeat(300)),
        assistant_with_call("c1", "read", r#"{"path":"a.rs"}"#),
        tool_msg("c1", "r".repeat(300)),
        msg("user", "keep-tail"),
    ];
    let tools = vec![crate::model::llm::ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({"name": "read", "description": "d", "parameters": {}}),
    }];
    let cfg = CompactionConfig {
        keep_recent_tokens: 20, // 只保留最后一条 user，前面全部进入压缩区域
        ..Default::default()
    };

    // 用 channel 把 summarize 收到的输入捞出来做断言
    let (tx, rx) = tokio::sync::oneshot::channel::<SummarizationInput>();
    let tx = std::sync::Mutex::new(Some(tx));
    let summarize: SummarizeFn = Box::new(move |input: SummarizationInput| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(input);
        }
        Box::pin(async { Ok("简短摘要".to_string()) })
    });
    compact(&messages, &cfg, &tools, summarize).await.unwrap();
    let input = rx.await.expect("summarize 应收到输入");

    // 1) 工具 schema 原样携带（丢 tools 会让后续每个 token 失去对齐）
    assert_eq!(input.tools.len(), 1);
    assert_eq!(input.tools[0].function["name"], "read");
    // 2) 结构 = [system] + 被压缩区域原样 + [指令]
    assert_eq!(
        input.messages.len(),
        5,
        "应回放 system + u1 + asst + tool + 末尾指令"
    );
    assert_eq!(input.messages[0].content.as_deref(), Some("SYSTEM-PROMPT"));
    assert_eq!(
        input.messages[1].content.as_deref(),
        Some("u1".repeat(300).as_str())
    );
    assert_eq!(input.messages[2].tool_calls.as_ref().unwrap()[0].id, "c1");
    assert_eq!(input.messages[3].tool_call_id.as_deref(), Some("c1"));
    // 3) **真前缀**：逐字节等于原请求的同位置消息
    for (i, m) in input.messages.iter().take(4).enumerate() {
        assert_eq!(m.role, messages[i].role, "第 {i} 条 role 必须与原文一致");
        assert_eq!(
            m.content, messages[i].content,
            "第 {i} 条 content 必须逐字一致（任何改写都会让前缀缓存失效）"
        );
        assert_eq!(
            m.tool_call_id, messages[i].tool_call_id,
            "第 {i} 条 tool_call_id 必须一致"
        );
    }
    // 4) 指令只在末尾追加，不插到前面（插到开头就等于新建 system → 缓存零命中）
    let last = input.messages.last().unwrap();
    assert_eq!(last.role, "user");
    assert_eq!(last.content.as_deref(), Some(SUMMARY_PROMPT));
    assert!(!messages
        .iter()
        .any(|m| m.content.as_deref() == Some(SUMMARY_PROMPT)));
}

#[tokio::test]
async fn test_compact_rejects_non_shrinking_summary() {
    // 缩小校验：摘要不小于被替换区域时拒绝提交（fail-closed，由调用方降级）
    let messages = vec![msg("system", "s"), msg("user", "u"), msg("user", "v")];
    let cfg = CompactionConfig {
        keep_recent_tokens: 1,
        ..Default::default()
    };
    let summarize: SummarizeFn =
        Box::new(|_i: SummarizationInput| Box::pin(async { Ok("x".repeat(10_000)) }));
    let r = compact(&messages, &cfg, &[], summarize).await;
    assert!(r.is_err(), "摘要未缩小时应报错而非提交");
}

#[tokio::test]
async fn test_compact_fallback_hard_trim() {
    // 单个近期组巨大：keep_recent_tokens=100 时最近一组 [user2] 无条件保留，
    // 摘要虽已缩小（过校验），但摘要 + 巨大尾部超过 keep_recent_tokens + reserve →
    // 触发硬裁剪兜底，兜底预算内只剩摘要 + 最近一组（组完整性依然保证）。
    let messages = vec![
        msg("system", "sys"),
        msg("user", "u".repeat(5000)),
        assistant_with_call("k1", "read_file", "{}"),
        tool_msg("k1", "r".repeat(5000)),
        msg("user", "v".repeat(5000)),
    ];
    let cfg = CompactionConfig {
        reserve_tokens: 0, // 使兜底阈值取 keep_recent_tokens 本身，便于触发
        keep_recent_tokens: 100,
        enabled: true,
    };
    let summarize: SummarizeFn =
        Box::new(|_p: SummarizationInput| Box::pin(async { Ok("短摘要".to_string()) }));
    let result = compact(&messages, &cfg, &[], summarize).await.unwrap();
    assert_group_integrity(&result.messages);
    // 最近一组（user 消息）必须幸存
    assert_eq!(result.messages.last().unwrap().role, "user");
    // 结果 = [system, 摘要, 最近一组]，中间的 user 与 [asst+tool] 组被硬裁丢弃
    assert_eq!(result.messages.len(), 3);
    assert!(!result.messages.iter().any(|m| m.role == "tool"));
    assert!(!result.messages.iter().any(|m| m.tool_calls.is_some()));
    // 被裁掉的 = 早期 user(1) + 兜底硬裁的 asst/tool(2) = 3 条
    assert_eq!(result.dropped_count, 3);
    assert_eq!(result.superseded_range, Some((1, 3)));
}

#[tokio::test]
async fn test_compact_summarize_failure_returns_err() {
    let messages = vec![
        msg("system", "s"),
        msg("user", "u".repeat(4000)),
        msg("assistant", "a"),
    ];
    let cfg = CompactionConfig {
        keep_recent_tokens: 50,
        ..Default::default()
    };
    let summarize: SummarizeFn = Box::new(|_p: SummarizationInput| {
        Box::pin(async { Err(anyhow::anyhow!("LLM 不可用")) })
    });
    let r = compact(&messages, &cfg, &[], summarize).await;
    assert!(r.is_err(), "summarize 失败时应向上返回 Err");
}

#[tokio::test]
async fn test_compact_nothing_to_drop() {
    let messages = vec![msg("system", "s"), msg("user", "hello")];
    let cfg = CompactionConfig::default(); // keep_recent_tokens=20000 足够大
    let summarize: SummarizeFn =
        Box::new(|_p: SummarizationInput| Box::pin(async { Ok("不应被调用".to_string()) }));
    let result = compact(&messages, &cfg, &[], summarize).await.unwrap();
    assert!(result.summary.is_empty());
    assert_eq!(result.dropped_count, 0);
    assert_eq!(result.superseded_range, None);
    assert_eq!(result.messages.len(), 2);
    assert_eq!(result.tokens_before, result.tokens_after);
}

/// `keep_recent_groups` 边界：空 body / 预算恰好 / 预算 0 / 单组超大 / 组完整。
#[test]
fn keep_recent_groups_边界() {
    // 空 body → 两边都空
    let (d, k) = keep_recent_groups(&[], 1000);
    assert!(d.is_empty() && k.is_empty(), "空 body 应返回空");

    // 多条消息（不同大小），预算恰好等于前两组之和 → 前两组保留、其余丢弃
    let body = vec![
        msg("user", "a".repeat(100)), // ~52 tokens
        msg("user", "b".repeat(100)), // ~52 tokens
        msg("user", "c".repeat(50)),  // ~27 tokens（最近一组无条件保留）
        msg("user", "d".repeat(50)),  // ~27 tokens
    ];
    // budget=104：从尾部回退，c(27)+d(27)=54 ≤ 104 保留；再加 b(52)=106 > 104 停
    let (dropped, kept) = keep_recent_groups(&body, 104);
    let kept_ids: Vec<usize> = kept
        .iter()
        .flatten()
        .map(|m| m.content.as_deref().unwrap().len())
        .collect();
    assert_eq!(
        kept_ids,
        vec![50, 50],
        "预算从尾部回退，最近两组保留: {kept_ids:?}"
    );
    let dropped_ids: Vec<usize> = dropped
        .iter()
        .flatten()
        .map(|m| m.content.as_deref().unwrap().len())
        .collect();
    assert_eq!(
        dropped_ids,
        vec![100, 100],
        "最早两组被丢弃: {dropped_ids:?}"
    );
    // 不变量：dropped + kept 顺序拼接 = 原 body
    let mut concat = dropped_ids.clone();
    concat.extend(kept_ids.iter().copied());
    let orig: Vec<usize> = body
        .iter()
        .map(|m| m.content.as_deref().unwrap().len())
        .collect();
    assert_eq!(
        concat, orig,
        "dropped+kept 必须还原原序列（dropped 是连续前缀）"
    );

    // 预算 0：仅最近一组无条件保留
    let (_dropped0, kept0) = keep_recent_groups(&body, 0);
    assert_eq!(kept0.len(), 1, "预算 0 只保留最近一组");
    assert_eq!(kept0[0][0].content.as_deref().map(str::len), Some(50));

    // 单组超大：最近一组自身超预算仍保留（对话连续性），其余全丢
    let giant = vec![
        msg("user", "x".repeat(1000)),
        msg("user", "y".repeat(100_000)), // ~50k tokens >> 1000 预算
    ];
    let (dropped_g, kept_g) = keep_recent_groups(&giant, 1000);
    assert_eq!(kept_g.len(), 1, "超大最近组也应保留");
    assert_eq!(kept_g[0].len(), 1);
    assert_eq!(
        kept_g[0][0].content.as_deref().map(|c| c.len()),
        Some(100_000)
    );
    assert_eq!(dropped_g.len(), 1, "其余组被丢弃");
}

/// 工具调用组完整性与 dropped 前缀不变量：任何预算下 tool 都与调用它的 assistant 同生共死。
#[test]
fn keep_recent_groups_工具组不被切开() {
    let body = vec![
        msg("user", "u".repeat(200)), // ~102 tokens
        assistant_with_call("c1", "read", "{}"),
        tool_msg("c1", "r".repeat(1000)), // ~504 tokens → [asst+tool] ≈ 508
        msg("user", "v".repeat(500)),     // ~252 tokens
    ];
    for budget in [0u64, 100, 300, 600, 2000] {
        let (dropped, kept) = keep_recent_groups(&body, budget);
        let all: Vec<&ChatMessage> = dropped
            .iter()
            .flatten()
            .chain(kept.iter().flatten())
            .collect();
        assert_eq!(all.len(), body.len(), "budget={budget} 不丢消息");
        // 组完整性：c1 的 assistant 与 tool 必须在同一边（同 dropped 或同 kept）
        let has_asst = |side: &[Vec<ChatMessage>]| {
            side.iter()
                .flatten()
                .any(|m| m.role == "assistant" && m.tool_calls.is_some())
        };
        let has_tool = |side: &[Vec<ChatMessage>]| side.iter().flatten().any(|m| m.role == "tool");
        for (side_name, side) in [("dropped", &dropped), ("kept", &kept)] {
            assert_eq!(
                has_asst(side),
                has_tool(side),
                "budget={budget} {side_name} 中 assistant(tool_calls) 与 tool 必须同侧"
            );
        }
        // dropped 必须是 body 连续前缀：dropped 全部出现在 body 开头
        let dropped_count: usize = dropped.iter().map(|g| g.len()).sum();
        for (i, m) in dropped.iter().flatten().enumerate() {
            assert_eq!(
                m.role, body[i].role,
                "budget={budget} dropped 应为前缀（位置 {i}）"
            );
        }
        let _ = dropped_count;
    }
}

#[test]
fn test_trim_hard_keeps_groups() {
    let messages = vec![
        msg("system", "sys prompt"),
        msg("user", "u".repeat(2000)), // ~1002 tokens
        assistant_with_call("t1", "read", "{}"),
        tool_msg("t1", "r".repeat(2000)), // ~1002 tokens
        msg("user", "v".repeat(200)),     // ~102 tokens
    ];
    // window=1000 → 预算 750；system(7) + user2(102) 保留，
    // [asst+tool] 组(~1007) 超预算整组裁掉
    let trimmed = trim_hard(&messages, 1000);
    assert_eq!(trimmed.len(), 2);
    assert_eq!(trimmed[0].role, "system");
    assert_eq!(trimmed.last().unwrap().role, "user");
    assert_group_integrity(&trimmed);
    // 组完整性：assistant(t1) 与 tool(t1) 同生共死
    let has_asst = trimmed
        .iter()
        .any(|m| m.role == "assistant" && m.tool_calls.is_some());
    let has_tool = trimmed.iter().any(|m| m.role == "tool");
    assert_eq!(has_asst, has_tool);
    assert!(est_total_tokens(&trimmed) < est_total_tokens(&messages));
    // window=0 原样返回
    assert_eq!(trim_hard(&messages, 0).len(), 5);
    // 最近一组即使自身超预算也必须保留（保证对话连续性）
    let big_last = vec![
        msg("system", "s"),
        msg("user", "a".repeat(100)),
        msg("user", "w".repeat(4000)), // ~2002 tokens > 预算
    ];
    let t2 = trim_hard(&big_last, 1000);
    assert_eq!(t2.len(), 2);
    assert_eq!(
        t2.last().unwrap().content.as_deref().map(|c| c.len()),
        Some(4000)
    );
}

/// **压缩后的消息序列必须以至少一条保留消息结尾**——检查点是倒数第二条（或更前）。
///
/// # 为什么这条是不变量（2026-11-24 写）
///
/// 检查点正文里有一句 `SUMMARY_END_MARKER`：
/// 「respond to the message below, not the checkpoint above」——它**假设**下面还有消息。
/// 若某次压缩把全部内容都摘要了（`kept` 为空），模型就会收到「回应下面那条」而下面
/// 什么都没有，行为不可预期（实测里模型会复述检查点或空转）。
///
/// 由 `keep_recent_groups` 保证：它**无条件保留最近一组**（见那里的 `if kept.is_empty()`），
/// 硬裁剪路径也走同一个函数。所以 `kept` 恒非空是结构性质，不是巧合。
///
/// 判据用纯函数直接验证，不需要真起 LLM。
///
/// 反向对照：把 `keep_recent_groups` 里那段「无条件保留最近一组」删掉 →
/// 预算为 0 时 `kept` 变空，本用例红。
#[test]
fn 保留组永远非空哪怕预算为零() {
    use crate::model::llm::ChatMessage;
    let m = |role: &str, text: &str| ChatMessage {
        role: role.into(),
        content: Some(text.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    };
    let body = vec![
        m("user", "第一条"),
        m("assistant", "第二条"),
        m("user", "第三条"),
    ];
    // 预算 0：任何一组都放不下，但最近一组必须留下。
    let (dropped, kept) = keep_recent_groups(&body, 0);
    assert!(
        !kept.is_empty(),
        "预算为 0 时 kept 不能为空——检查点的「respond to the message below」会落空"
    );
    assert!(
        !dropped.is_empty(),
        "预算为 0 时至少前面的组要被摘要，否则压缩什么都不做"
    );
    // 保留的必须是**最后**一组。
    let last = kept.last().unwrap().last().unwrap();
    assert_eq!(
        last.content.as_deref(),
        Some("第三条"),
        "无条件保留的是「最近一组」，不是任意一组"
    );
}

/// 小窗口模型下**必须仍然生成摘要**，不能悄悄退化成硬裁剪（2026-12 对抗审查第十五轮 P1）。
///
/// 守的失败模式：保留预算 `keep_recent_tokens` 是**绝对值**（默认 20000），而触发阈值
/// 是**相对** `context_window` 的（`max(w-16k, 0.85w)`）。在两者的交叉区间里，触发那一刻
/// 的 body 整个装得进保留预算 → `dropped_groups` 为空 → 在调用 LLM **之前**就返回
/// `dropped_count = 0` → 调用方降级成硬裁剪。于是 `w ≤ 约 65k` 的模型上 LLM 摘要是
/// **死代码**：用户每几轮被静默删掉几 k token 的历史，日志里一次「压缩完成」都没有。
///
/// 构造：body 合计远小于默认的 20000（约 240 token），旧行为下一组都不丢。
/// 断言三条：真的调用了 summarize、`dropped_count > 0`、摘要进了新序列。
///
/// 反向对照：把 `keep_budget` 改回 `cfg.keep_recent_tokens`（不看 body）→ 第一条断言红
/// （summarize 根本没被调用，`result.summary` 是空串）。
#[tokio::test]
async fn 小窗口下body装进保留预算时仍要生成摘要() {
    let messages = vec![
        msg("system", "你是编程助手"),
        msg("user", format!("第一段:{}", "x".repeat(12000))),
        assistant_with_call("c1", "read_file", r#"{"path":"a.rs"}"#),
        tool_msg("c1", "y".repeat(12000)),
        msg("user", "继续下一步"),
        msg("user", "最后确认结果"),
    ];
    let body_tokens: u64 = messages.iter().skip(1).map(est_tokens).sum();
    assert!(
        body_tokens > 2_000 && body_tokens < CompactionConfig::default().keep_recent_tokens,
        "前置条件：body({body_tokens}) 必须落在「大于可压下限、小于默认保留预算」那个区间，\
         否则本用例测不到交叉区间（这是小窗口模型真正踩雷的地方）"
    );

    // 用**默认**配置（keep_recent_tokens = 20000）——正是小窗口模型踩雷的那份配置
    let cfg = CompactionConfig::default();
    let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = called.clone();
    let summarize: SummarizeFn = Box::new(move |_input: SummarizationInput| {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok("小窗口摘要".to_string()) })
    });

    let result = compact(&messages, &cfg, &[], summarize).await.unwrap();

    assert!(
        called.load(std::sync::atomic::Ordering::SeqCst),
        "body 装得进保留预算时也必须真的去摘要——否则这个窗口尺寸上摘要分支是死代码"
    );
    assert!(
        result.dropped_count > 0,
        "必须真的压缩掉一些消息，实际 dropped_count=0（等于退化成硬裁剪）"
    );
    assert_eq!(result.summary, "小窗口摘要");
    assert_group_integrity(&result.messages);
}
