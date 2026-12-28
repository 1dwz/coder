//! 微压缩（microcompact）：上下文将满时，先把**旧工具结果**瘦身为一行占位（无 LLM 调用）。
//!
//! 借鉴 QwenLM/qwen-code 的 `microcompactHistory`
//! （`packages/core/src/services/microcompaction/microcompact.ts`；
//!  见 `docs/research/qwen-code.md` §4 ②）：在付一次 LLM 摘要请求之前，先把早期的工具输出
//! 换成短占位。它是**读时投影**：只改内存里 `messages` 的 `content`，不写库、不改消息条数、
//! 不动 `tool_call_id` / `msg_ids` 的对齐——重启后从库重建、按同一判据重算，结果一致。
//!
//! # 判据
//!
//! - **只动可压缩工具的结果**（[`is_compactable`]）：与 qwen 的 `COMPACTABLE_TOOLS` 同口径，
//!   只动「取回来的背景数据」（`read_file` / `run_command` / `search_code` / `list_dir` /
//!   `ahk_diagnostics` / `locate_code` 与全部 MCP / 插件工具）。`finish_task`（结论卡）、
//!   `ask_user_question`（用户回答）、`use_skill` / `use_command`（指令正文）、`todo_write`
//!   这些**不是背景数据**，一律不动。
//! - **只动旧结果**：最近 [`KEEP_RECENT_TOOL_RESULTS`] 条 tool 结果及其之后的消息全部保护。
//! - **只动大输出**：`output` 字符数 ≥ [`MIN_PRUNE_CHARS`] 才值得换成占位。
//! - **幂等**：已带 `microcompacted: true` 的跳过；第二次调用 `pruned == 0`。
//! - **保守跳过**：`tool_call_id` 查不到工具名 / 正文不是 JSON 对象 / 不是 `output` 字段的
//!   一律不动（不认识就不删）。
//!
//! # 放在哪一步
//!
//! `engine/agent/run_loop.rs` 的 `needs_compaction` 分支里、**LLM 摘要之前**：先微压缩 →
//! 若估算已回到预算内就跳过摘要（省掉一次摘要请求，也避免把整段早期历史压成摘要）；
//! 仍超预算才走既有的摘要 / 硬裁流程。

use super::est_total_tokens;
use crate::model::llm::ChatMessage;
use std::collections::HashMap;

/// 保留最近的 tool 结果条数（这些及其之后的消息一律不动）。
pub const KEEP_RECENT_TOOL_RESULTS: usize = 3;
/// `output` 小于这个字符数不值得替换（占位本身也要 token）。
pub const MIN_PRUNE_CHARS: usize = 600;
/// 占位正文的固定记号（日志与测试按它定位）。
pub const PLACEHOLDER_MARKER: &str = "[微压缩占位]";

/// 结果可压缩（背景数据类）的工具名（**规范化后**的名字：小写、`-` 换成 `_`）。
///
/// 与 qwen 的 `COMPACTABLE_TOOLS` 同口径：只列「取回来的数据」。这张表用**字面量**而不是
/// 引用各模块的 `TOOL_NAME` 常量，是为了不让 `engine::context` 长出指向 `finish` / `ask` 等
/// 模块的反向依赖；名字漂移由测试 `名单与真实工具名常量一致` 把住（测试不进依赖图）。
const COMPACTABLE_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "search_code",
    "run_command",
    "ahk_diagnostics",
    "locate_code",
    // Tavily 网络检索：与 MCP 的 web 抓取同一类（大体积背景数据，可压缩）。
    // usage / feedback / keys_status 输出小且是「读数」而不是背景数据，不入表。
    "tavily_search",
    "tavily_extract",
    "tavily_crawl",
    "tavily_map",
    "tavily_research",
];

/// 该规范化工具名是否可压缩（背景数据类）。
///
/// MCP（`mcp__<server>__<tool>`）与插件（`ex__<plugin>__<tool>`）工具一律算——它们的结果
/// 形如 web 抓取 / 反编译 / 数据库查询，正是体积最大的一类背景数据（qwen 同样把
/// `web_fetch` / `web_search` / `read_mcp_resource` 列进可压缩集合）。
pub fn is_compactable(normalized: &str) -> bool {
    normalized.starts_with("mcp__")
        || normalized.starts_with("ex__")
        || COMPACTABLE_TOOLS.contains(&normalized)
}

/// 规范化工具名：小写、`-` → `_`（模型常把 `read_file` 写成 `read-file` / `Read_File`）。
fn normalize_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('-', "_")
}

/// 一次微压缩的读数（`pruned == 0` 表示什么都没动）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MicrocompactStats {
    /// 被换成占位的工具结果条数。
    pub pruned: usize,
    /// 省下的字节数（替换前后 `content` 的长度差）。
    pub chars_saved: usize,
    /// 替换前的估算总 token。
    pub tokens_before: u64,
    /// 替换后的估算总 token。
    pub tokens_after: u64,
}

/// 占位正文。
fn placeholder_text(original_chars: usize, stored: Option<&str>) -> String {
    let mut s = format!(
        "{PLACEHOLDER_MARKER} 这条较早的工具结果原有 {original_chars} 字符，为腾出上下文已省略；\
         需要时重新调用该工具即可取回。"
    );
    if let Some(p) = stored {
        s.push_str(&format!("完整副本: {p}"));
    }
    s
}

/// 把**旧**工具结果瘦身为占位（无 LLM 调用、只改内存里的 `messages`）。
///
/// 不删除任何消息：`role` / `tool_call_id` / 顺序都不变，`messages` 与 `msg_ids` 的等长
/// 关系天然维持。没被改动的消息逐字节不变。
pub fn microcompact(messages: &mut [ChatMessage]) -> MicrocompactStats {
    let tokens_before = est_total_tokens(messages);

    // ① tool_call_id → 规范化工具名（`ChatMessage` 没存工具名，只能从前面 assistant 的
    //    tool_calls 里查）。
    let mut call_names: HashMap<String, String> = HashMap::new();
    for m in messages.iter() {
        if m.role != "assistant" {
            continue;
        }
        let Some(calls) = &m.tool_calls else {
            continue;
        };
        for c in calls {
            call_names.insert(c.id.clone(), normalize_name(&c.function.name));
        }
    }

    // ② 保护线：倒数第 `KEEP_RECENT_TOOL_RESULTS` 条 tool 消息及其之后全部不动；
    //    tool 消息不足这个数时保护线为 0（没有「旧结果」可动）。
    let mut seen_tools = 0usize;
    let mut protected_from = 0usize;
    for i in (0..messages.len()).rev() {
        if messages[i].role == "tool" {
            seen_tools += 1;
            if seen_tools == KEEP_RECENT_TOOL_RESULTS {
                protected_from = i;
                break;
            }
        }
    }

    // ③ 对保护线之前的 tool 消息做占位替换。
    let mut pruned = 0usize;
    let mut chars_saved = 0usize;
    for m in messages[..protected_from].iter_mut() {
        if m.role != "tool" {
            continue;
        }
        let Some(id) = m.tool_call_id.as_deref() else {
            continue;
        };
        let Some(name) = call_names.get(id) else {
            continue;
        };
        if !is_compactable(name) {
            continue;
        }
        let Some(text) = m.content.clone() else {
            continue;
        };
        let Ok(serde_json::Value::Object(mut obj)) =
            serde_json::from_str::<serde_json::Value>(&text)
        else {
            // 不是 JSON 对象（极少见：被裁剪过的结果文本等）→ 不认识就不动。
            continue;
        };
        if obj.get("microcompacted").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let Some(out) = obj.get("output").and_then(|v| v.as_str()) else {
            continue;
        };
        let original_chars = out.chars().count();
        if original_chars < MIN_PRUNE_CHARS {
            continue;
        }
        let stored = obj
            .get("stored")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        obj.insert(
            "output".into(),
            serde_json::Value::String(placeholder_text(original_chars, stored.as_deref())),
        );
        obj.insert("microcompacted".into(), serde_json::Value::Bool(true));
        let Ok(new_text) = serde_json::to_string(&serde_json::Value::Object(obj)) else {
            continue;
        };
        // 没真的变小就不动（防止占位比原文还长）。
        if new_text.len() >= text.len() {
            continue;
        }
        chars_saved += text.len() - new_text.len();
        m.content = Some(new_text);
        pruned += 1;
    }

    let tokens_after = est_total_tokens(messages);
    MicrocompactStats {
        pruned,
        chars_saved,
        tokens_before,
        tokens_after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::llm::{ToolCall, ToolCallFunction};

    fn asst_calls(pairs: &[(&str, &str)]) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(
                pairs
                    .iter()
                    .map(|(id, name)| ToolCall {
                        id: id.to_string(),
                        r#type: "function".into(),
                        function: ToolCallFunction {
                            name: name.to_string(),
                            arguments: "{}".into(),
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        }
    }

    fn tool_msg(id: &str, output: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(
                serde_json::json!({ "ok": true, "output": output, "duration_ms": 1 }).to_string(),
            ),
            tool_calls: None,
            tool_call_id: Some(id.to_string()),
            images: Vec::new(),
            reasoning: None,
        }
    }

    fn user_msg(text: &str) -> ChatMessage {
        ChatMessage::text("user", text.to_string())
    }

    /// 结构快照（`ChatMessage` 没有 `PartialEq`）：role / 正文 / call_id 三元组。
    fn snap(msgs: &[ChatMessage]) -> Vec<(String, Option<String>, Option<String>)> {
        msgs.iter()
            .map(|m| (m.role.clone(), m.content.clone(), m.tool_call_id.clone()))
            .collect()
    }

    /// 一条「assistant 调 read_file + 它的结果」的组合。
    fn read_round(call_id: &str, output: &str) -> Vec<ChatMessage> {
        vec![
            asst_calls(&[(call_id, "read_file")]),
            tool_msg(call_id, output),
        ]
    }

    /// 判据：只动保护线之外的旧 tool 结果；最近 `KEEP_RECENT_TOOL_RESULTS` 条及其之后的
    /// 消息逐字节不变；占位要带固定记号、原字符数，并保留 `stored` 路径。
    /// 改坏哪一处会红：把 `protected_from` 设成 `messages.len()`（全量可动）→ recent 断言红；
    /// 不改 `output` → 「旧结果已被替换」断言红。
    #[test]
    fn 旧工具结果瘦身为占位_近期区不动() {
        let big = "A".repeat(5_000);
        let mut messages = vec![user_msg("开始")];
        messages.extend(read_round("c1", &big));
        messages.extend(read_round("c2", &big));
        messages.extend(read_round("c3", &big));
        // 第 4 条：带 stored 路径
        messages.push(asst_calls(&[("c4", "read_file")]));
        messages.push(ChatMessage {
            role: "tool".into(),
            content: Some(
                serde_json::json!({"ok": true, "output": big, "stored": "/tmp/tool-9.txt"})
                    .to_string(),
            ),
            tool_calls: None,
            tool_call_id: Some("c4".into()),
            images: Vec::new(),
            reasoning: None,
        });
        let len_before = messages.len();
        let recent_before = snap(&messages[messages.len() - 6..]);

        let st = microcompact(&mut messages);

        assert_eq!(st.pruned, 1, "只有最旧那条（c1）可动，c2~c4 是最近 3 条");
        assert_eq!(messages.len(), len_before, "不删消息：条数不变");
        assert_eq!(
            snap(&messages[messages.len() - 6..]),
            recent_before,
            "最近 3 条 tool 结果及其之后的消息不得改动"
        );
        // 旧结果被换成了占位
        let c1: serde_json::Value =
            serde_json::from_str(messages[2].content.as_deref().unwrap()).unwrap();
        assert_eq!(c1["microcompacted"], serde_json::json!(true));
        let out = c1["output"].as_str().unwrap();
        assert!(out.contains(PLACEHOLDER_MARKER), "占位要带固定记号: {out}");
        assert!(out.contains("5000"), "占位要写明原字符数: {out}");
        assert_eq!(
            messages[2].tool_call_id.as_deref(),
            Some("c1"),
            "配对 id 不变"
        );
        assert!(
            st.chars_saved > 4000,
            "省下的字符数要如实: {}",
            st.chars_saved
        );
        assert!(st.tokens_after < st.tokens_before);
    }

    /// 判据：占位里保留 `stored` 路径（模型能凭它 read_file 回全文）。
    /// 改坏哪一处会红：删掉 `placeholder_text` 里的 stored 拼接 → 断言红。
    #[test]
    fn 占位保留stored路径() {
        let big = "B".repeat(3_000);
        let mut messages = vec![user_msg("x")];
        messages.push(asst_calls(&[("c1", "run_command")]));
        messages.push(ChatMessage {
            role: "tool".into(),
            content: Some(
                serde_json::json!({"ok": true, "output": big, "stored": "/tmp/out-7.txt"})
                    .to_string(),
            ),
            tool_calls: None,
            tool_call_id: Some("c1".into()),
            images: Vec::new(),
            reasoning: None,
        });
        messages.extend(read_round("c2", "小"));
        messages.extend(read_round("c3", "小"));
        messages.extend(read_round("c4", "小"));

        let st = microcompact(&mut messages);
        assert_eq!(st.pruned, 1);
        let v: serde_json::Value =
            serde_json::from_str(messages[2].content.as_deref().unwrap()).unwrap();
        assert!(
            v["output"].as_str().unwrap().contains("/tmp/out-7.txt"),
            "占位必须带上 stored 路径: {v}"
        );
    }

    /// 判据：幂等——第二次调用不再动任何东西。
    /// 改坏哪一处会红：删掉 `microcompacted == true` 的跳过 → 第二次把占位（或它的 output）
    /// 当成普通结果……占位 < MIN_PRUNE_CHARS 会挡住；所以这里用「占位仍 ≥ MIN_PRUNE_CHARS」的
    /// 情况测不到 —— 改以「二次调用 pruned == 0」+「内容逐字节不变」两问把住。
    #[test]
    fn 幂等_二次调用不再改动() {
        let big = "C".repeat(4_000);
        let mut messages = vec![user_msg("x")];
        messages.extend(read_round("c1", &big));
        messages.extend(read_round("c2", "小"));
        messages.extend(read_round("c3", "小"));
        messages.extend(read_round("c4", "小"));
        let st1 = microcompact(&mut messages);
        assert_eq!(st1.pruned, 1);
        let snapshot = snap(&messages);
        let st2 = microcompact(&mut messages);
        assert_eq!(st2.pruned, 0, "第二次调用不得再动");
        assert_eq!(snap(&messages), snapshot, "内容不得有任何变化");
    }

    /// 判据：不可压缩工具（finish_task / ask_user_question / use_skill / todo_write …）的
    /// 大结果一律不动——它们是结论、用户回答或指令正文，不是可省略的背景数据。
    /// 改坏哪一处会红：把 `is_compactable` 改成恒 true → 断言红。
    #[test]
    fn 不可压缩工具的结果不动() {
        let big = "D".repeat(4_000);
        let mut messages = vec![user_msg("x")];
        for (id, name) in [
            ("c1", "use_skill"),
            ("c2", "ask_user_question"),
            ("c3", "finish_task"),
        ] {
            messages.push(asst_calls(&[(id, name)]));
            messages.push(tool_msg(id, &big));
        }
        // 需要 ≥4 条 tool 才能让保护线落在最后 3 条上：再加一条普通 call（小结果）
        messages.extend(read_round("c4", "小"));
        let before: Vec<Option<String>> = messages.iter().map(|m| m.content.clone()).collect();
        let st = microcompact(&mut messages);
        assert_eq!(st.pruned, 0, "不可压缩工具的大结果不得被换掉");
        let after: Vec<Option<String>> = messages.iter().map(|m| m.content.clone()).collect();
        assert_eq!(after, before);
    }

    /// 判据：`is_compactable` 的名单口径（背景数据类可压缩，指令 / 交互 / 结论类不可）。
    /// 还核对名单里的字面量确实等于真实工具名常量（防名字漂移）。
    /// 改坏哪一处会红：把 `read_file` 从名单删掉 / 把 `finish_task` 加进名单 → 断言红。
    #[test]
    fn 可压缩名单与真实工具名常量一致() {
        for n in [
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "search_code",
            "run_command",
            "ahk_diagnostics",
            "locate_code",
        ] {
            assert!(is_compactable(n), "{n} 应可压缩");
        }
        for n in [
            "tavily_search",
            "tavily_extract",
            "tavily_crawl",
            "tavily_map",
            "tavily_research",
        ] {
            assert!(is_compactable(n), "{n} 是背景数据（同 MCP web 抓取）");
        }
        assert!(is_compactable("mcp__browser__navigate"), "MCP 工具可压缩");
        assert!(is_compactable("ex__plug__query"), "插件工具可压缩");
        for n in [
            crate::engine::finish::TOOL_NAME,
            crate::engine::ask::TOOL_NAME,
            crate::engine::todo::TOOL_NAME,
        ] {
            assert!(!is_compactable(&normalize_name(n)), "{n} 不得可压缩");
        }
        assert!(!is_compactable("use_skill"));
        assert!(!is_compactable("use_command"));
        assert!(!is_compactable("wait_teammate"));
        assert!(
            is_compactable(crate::engine::locate::TOOL_NAME),
            "locate_code 是数据类"
        );
        assert_eq!(crate::engine::locate::TOOL_NAME, "locate_code");
    }

    /// 判据：小输出（< `MIN_PRUNE_CHARS`）、非 JSON 正文、查不到工具名的结果都不动。
    /// 改坏哪一处会红：删掉 `original_chars < MIN_PRUNE_CHARS` 的跳过 → 小输出断言红。
    #[test]
    fn 小输出与非json与未知调用一律不动() {
        let mut messages = vec![user_msg("x")];
        messages.extend(read_round("c1", "太短了")); // 小输出
        messages.push(asst_calls(&[("c2", "read_file")]));
        messages.push(ChatMessage {
            role: "tool".into(),
            content: Some("非 JSON 的原始文本".repeat(100)), // 非 JSON
            tool_calls: None,
            tool_call_id: Some("c2".into()),
            images: Vec::new(),
            reasoning: None,
        });
        // 未知 call_id（没有对应的 assistant tool_calls）
        messages.push(tool_msg("ghost", &"E".repeat(4_000)));
        messages.extend(read_round("c3", "小"));
        messages.extend(read_round("c4", "小"));
        let before: Vec<Option<String>> = messages.iter().map(|m| m.content.clone()).collect();
        let st = microcompact(&mut messages);
        assert_eq!(st.pruned, 0);
        let after: Vec<Option<String>> = messages.iter().map(|m| m.content.clone()).collect();
        assert_eq!(after, before);
    }

    /// 判据（与 run_loop 的配合）：压缩将触发时先微压缩，常能回到预算内、跳过摘要。
    /// 改坏哪一处会红：把 `microcompact` 的替换逻辑改回 no-op → 「重新判定不再触发」断言红。
    #[test]
    fn 微压缩后往往不再触发硬性的压缩判定() {
        let big = "F".repeat(45_000); // 单条 ≈ 22.5k token
        let mut messages = vec![user_msg("x")];
        messages.extend(read_round("c1", &big));
        messages.extend(read_round("c2", &big));
        messages.extend(read_round("c3", &big));
        messages.extend(read_round("c4", &big));
        // 窗口取 100k：触发预算 = max(100k-16k, 85k) = 85k；总量 ≈ 90k → 触发
        let cfg = crate::engine::context::CompactionConfig::default();
        assert!(
            crate::engine::context::needs_compaction(&messages, 100_000, &cfg),
            "前置：微压缩前应触发压缩判定"
        );
        let st = microcompact(&mut messages);
        assert_eq!(st.pruned, 1);
        assert!(
            !crate::engine::context::needs_compaction(&messages, 100_000, &cfg),
            "微压缩后应回到预算内（于是跳过 LLM 摘要）: {} → {}",
            st.tokens_before,
            st.tokens_after
        );
    }
}
