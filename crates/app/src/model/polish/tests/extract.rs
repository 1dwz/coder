//! 产物提取（工具参数优先 / 弱模型宽容）的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

/// 产物工具的参数就是结果：这是「类似 finish 的一个工具」这条设计的全部要点。
/// 反向对照：把 `extract_output` 改回只读 `content` → 本用例红（正文是空串）。
#[test]
fn 产物优先取工具参数而不是正文() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            // 正文为空：真实网关在 tool_calls 形态下 content 就是 ""。
            content: Some(String::new()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: TOOL_NAME.into(),
                    arguments: serde_json::json!({ "instruction": "把 A 改成 B" }).to_string(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B");
    assert!(via_tool, "必须报明这是工具路径（降级要说得出区别）");
}

/// 上游忽略 `tool_choice` 直接回正文时必须兑底——否则那个模型上功能完全不可用。
/// 反向对照：删掉 `extract_output` 里的正文回落 → 本用例红。
#[test]
fn 上游忽略强制工具时从正文兑底() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some("优化后的指令：\n把 A 改成 B".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("stop".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(clean_output(&text), "把 A 改成 B", "降级路径仍要剥前言");
    assert!(
        !via_tool,
        "降级必须报 false（它是「上游不守约定」的现场证据）"
    );
}

/// 参数是坏 JSON 且**取不出任何可用正文**时不得整单失败：退回正文。
///
/// 注意这里的参数刻意是「连宽容提取都取不出东西」的形态（`{"foo": "…`）：
/// 而「被截断但 instruction 正文完整」这一类已被宽容提取救回（见
/// `参数被截断时仍取出已写好的正文`）——旧用例恰好把这两种当成同一种。
#[test]
fn 工具参数是坏json时退回正文() {
    let reply = reply_with_tool(TOOL_NAME, "{\"foo\": \"被截断", "正文里的结果");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "正文里的结果");
    assert!(!via_tool);
}

/// 只认自己的工具名：别的工具（模型自己编的 / 网关注入的）不得被当成产物。
#[test]
fn 只认产物工具的参数() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some("正文".into()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: "some_other_tool".into(),
                    arguments: serde_json::json!({ "instruction": "不该被采用" }).to_string(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "正文");
    assert!(!via_tool);
}

/// 参数被**截断**（max_tokens / 网关体积限制）时仍要把已写好的正文取出来。
///
/// 这是弱模型上「提取失败」的第一大成因：整份 JSON 不合法，但正文本身是完整的。
/// 反向对照：把 `instruction_from_arguments` 的 `text_from_raw_key` 分支删掉 → 本用例红
/// （退回正文是空串，`finish` 会报「模型没有返回任何内容」）。
#[test]
fn 参数被截断时仍取出已写好的正文() {
    let reply = reply_with_tool(TOOL_NAME, r#"{"instruction": "把 A 改成 B"#, "");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(clean_output(&text), "把 A 改成 B");
    assert!(via_tool, "必须仍算工具路径（它确实是工具参数）");
}

/// 键名不合契约（`text` / `content` / `optimized_instruction`）也算产物。
///
/// 小参数模型拿到 `{instruction: string}` 的 schema 后换键名的比例实测很高——它们交的是
/// 正确内容，旧实现却当成「没有产物」。
#[test]
fn 键名不合契约时也取得到正文() {
    for args in [
        r#"{"text": "把 A 改成 B"}"#,
        r#"{"content": "把 A 改成 B"}"#,
        r#"{"optimized_instruction": "把 A 改成 B"}"#,
    ] {
        let reply = reply_with_tool(TOOL_NAME, args, "");
        let (text, via_tool) = extract_output(&reply);
        assert_eq!(clean_output(&text), "把 A 改成 B", "参数: {args}");
        assert!(via_tool);
    }
}

/// 模型把**纯正文**直接写进 arguments（根本不写 JSON）时也要认。
#[test]
fn 参数是纯正文时当作产物() {
    let reply = reply_with_tool(TOOL_NAME, "把 A 改成 B，验收：跑 cargo test", "");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B，验收：跑 cargo test");
    assert!(via_tool);
}

/// JSON 被包在代码围栏 / 说明文字里（模型爱这么写）时也要能解析。
#[test]
fn 围栏或夹带说明的json也能解析() {
    for args in [
        "```json\n{\"instruction\": \"把 A 改成 B\"}\n```",
        "好的，结果如下：{\"instruction\": \"把 A 改成 B\"}",
        "\"把 A 改成 B\"",
    ] {
        let reply = reply_with_tool(TOOL_NAME, args, "");
        let (text, _) = extract_output(&reply);
        assert_eq!(clean_output(&text), "把 A 改成 B", "参数: {args}");
    }
}

/// 模型不调工具、却把 `{"instruction": …}` 写进正文时，取正文里的那段而不是把 JSON 壳回填。
#[test]
fn 正文里是json时取出instruction() {
    let reply = reply_with_tool("some_other_tool", "{}", r#"{"instruction": "把 A 改成 B"}"#);
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B");
    assert!(!via_tool, "它没调我们的工具，降级必须如实报");
}
