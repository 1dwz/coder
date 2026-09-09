//! 上下文窗口统计与压缩模块（Compaction）。
//!
//! 设计参考 pi（earendil-works/pi）的 compaction 机制：
//! - **阈值触发**：`contextTokens > contextWindow - reserveTokens`（默认预留 16384）时触发压缩；
//! - **切点算法**：从尾部按「消息组」回退累积，保留约 `keepRecentTokens`（默认 20000）的近期完整组；
//!   assistant(带 tool_calls) + 其后所有 tool 消息视为一组，绝不在组中间切开；
//! - **结构化摘要**：被裁掉的早期消息序列化为标注文本后交给 LLM，按固定六节结构生成摘要；
//! - **兜底**：摘要后仍超预算的极端情况退化为无 LLM 硬裁剪；summarize 失败返回 Err 由调用方降级。
//!
//! 本模块所有 token 数值均为启发式估算值（字符数/2 + 每条固定开销），非 provider 精确 usage。

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::llm::ChatMessage;

// ---------------------------------------------------------------------------
// Token 估算（启发式）
// ---------------------------------------------------------------------------

/// 粗略估算一条消息的 token 数。
///
/// **这是启发式估算，不是精确值**：中英混合按「字符数 / 2」计（约等于英文 4 字符/token、
/// 中文 1-2 字符/token 的折中），另加每条固定开销 4（角色名、消息分隔符等）；
/// tool_calls 的函数名与 JSON 参数字符串也计入字符数。
/// 与真实 tokenizer 相比存在 ±30% 级别误差，仅用于触发判断与统计展示。
pub fn est_tokens(m: &ChatMessage) -> u64 {
    let mut chars = 4u64; // 每条消息固定开销
    if let Some(c) = &m.content {
        chars += c.chars().count() as u64;
    }
    if let Some(calls) = &m.tool_calls {
        for c in calls {
            chars += (c.function.name.chars().count() + c.function.arguments.chars().count()) as u64;
        }
    }
    chars / 2
}

/// 估算一组消息的总 token 数（逐条 [`est_tokens`] 求和）。
pub fn est_total_tokens(messages: &[ChatMessage]) -> u64 {
    messages.iter().map(est_tokens).sum()
}

// ---------------------------------------------------------------------------
// 配置与统计
// ---------------------------------------------------------------------------

/// 压缩配置（键名与持久化格式对齐 pi 的 `compaction.*` 设置）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionConfig {
    /// 为 LLM 响应预留的 token 数（默认 16384，pi 同默认值）。
    #[serde(default = "default_reserve_tokens")]
    pub reserve_tokens: u64,
    /// 压缩时保留的近期消息 token 预算（默认 20000，pi 同默认值）。
    #[serde(default = "default_keep_recent_tokens")]
    pub keep_recent_tokens: u64,
    /// 是否启用自动压缩（默认 true）。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_reserve_tokens() -> u64 {
    16_384
}
fn default_keep_recent_tokens() -> u64 {
    20_000
}
fn default_enabled() -> bool {
    true
}

// 说明：无法用 derive(Default) 得到 pi 的非零默认值，这里手动实现 Default
// （字段级 serde default 与 Default 保持一致）。
impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            reserve_tokens: default_reserve_tokens(),
            keep_recent_tokens: default_keep_recent_tokens(),
            enabled: default_enabled(),
        }
    }
}

/// 上下文窗口实时统计快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextStats {
    /// 当前消息序列的估算总 token 数。
    pub total_tokens: u64,
    /// 上下文窗口大小；0 表示不限（模型未设置）。
    pub context_window: u64,
    /// 窗口占用比例 total/context_window；window=0 时恒为 0.0。
    pub used_ratio: f64,
    /// 是否已越过压缩触发阈值（基于默认 [`CompactionConfig`]；自定义配置请用 [`needs_compaction`]）。
    pub needs_compaction: bool,
}

/// 实时统计上下文占用（使用默认压缩配置判断 `needs_compaction`）。
///
/// `context_window == 0` 表示不限窗口：`used_ratio` 为 0.0、永不触发压缩。
/// 需要自定义 reserve_tokens 时请改用 [`stats_with_config`]。
pub fn stats(messages: &[ChatMessage], context_window: u64) -> ContextStats {
    stats_with_config(messages, context_window, &CompactionConfig::default())
}

/// [`stats`] 的带配置版本：`needs_compaction` 按 `cfg` 计算。
pub fn stats_with_config(messages: &[ChatMessage], context_window: u64, cfg: &CompactionConfig) -> ContextStats {
    let total_tokens = est_total_tokens(messages);
    let used_ratio = if context_window == 0 {
        0.0
    } else {
        total_tokens as f64 / context_window as f64
    };
    ContextStats {
        total_tokens,
        context_window,
        used_ratio,
        needs_compaction: needs_compaction(messages, context_window, cfg),
    }
}

/// 压缩触发判断（对齐 pi：`contextTokens > contextWindow - reserveTokens`）。
///
/// 仅当 `context_window > 0` 且 `cfg.enabled` 时才可能触发；
/// 窗口不大于 reserve_tokens 时预算为 0，任何非空内容都会触发。
pub fn needs_compaction(messages: &[ChatMessage], context_window: u64, cfg: &CompactionConfig) -> bool {
    if context_window == 0 || !cfg.enabled {
        return false;
    }
    let budget = context_window.saturating_sub(cfg.reserve_tokens);
    est_total_tokens(messages) > budget
}

// ---------------------------------------------------------------------------
// 摘要提示词（pi 六节结构）
// ---------------------------------------------------------------------------

/// 摘要提示词常量：要求 LLM 按六节结构输出紧凑摘要。
pub const SUMMARY_PROMPT: &str = r#"你是编程助手会话的摘要器。请把下面的对话历史压缩成一份供后续 LLM 使用的结构化摘要，用 Markdown 输出，且只包含以下六节（某节无内容时保留标题、写"无"）：

## 原始任务与技术上下文
（用户最初要做什么、项目环境与语言/框架、关键技术约束）

## 已完成的操作与结果
（按时间顺序列出关键操作及其结果，合并同类项）

## 涉及的文件与关键代码
（读/写/改过的文件路径、关键函数与类型名、重要结论）

## 遇到的错误与修复
（出现的错误、原因、修复方式，避免后续重复踩坑）

## 当前状态
（进行到哪一步、还差什么、对话停在哪里）

## 下一步待办
（接下来应该做什么，按优先级排列）

要求：输出紧凑（一般不超过 800 字），必须原样保留关键命令、文件路径、函数名、参数与重要数值；不要寒暄，不要复述成对话格式。"#;

// ---------------------------------------------------------------------------
// 消息组切分（组完整性核心）
// ---------------------------------------------------------------------------

/// 将消息体切分为「消息组」：assistant(带 tool_calls) 与其后所有 tool 消息同组；
/// 连续 tool 消息归入其前最近的组；user/普通 assistant 消息各自成组。
fn split_groups(body: &[ChatMessage]) -> Vec<Vec<ChatMessage>> {
    let mut groups: Vec<Vec<ChatMessage>> = Vec::new();
    for m in body {
        if m.role == "tool" {
            match groups.last_mut() {
                Some(g) => g.push(m.clone()),
                // 畸形序列：tool 消息前面没有任何组，单独成组
                None => groups.push(vec![m.clone()]),
            }
        } else {
            groups.push(vec![m.clone()]);
        }
    }
    groups
}

/// 从尾部按组回退累积，保留 token 合计不超过 `keep_budget` 的近期完整组。
///
/// 返回 `(dropped_groups, kept_groups)`：前者是被裁掉、待摘要的早期组（保持原顺序），
/// 后者是保留的近期组（保持原顺序）。**最近一组无条件保留**——即使它自身就超过预算，
/// 以保证对话连续性（这也是硬裁剪的上界来源）。
fn keep_recent_groups(body: &[ChatMessage], keep_budget: u64) -> (Vec<Vec<ChatMessage>>, Vec<Vec<ChatMessage>>) {
    let mut groups = split_groups(body);
    let mut kept: Vec<Vec<ChatMessage>> = Vec::new();
    let mut used = 0u64;
    while let Some(g) = groups.pop() {
        let group_tokens: u64 = g.iter().map(est_tokens).sum();
        if kept.is_empty() {
            // 最近一组无条件保留
            used = group_tokens;
            kept.push(g);
            continue;
        }
        if used + group_tokens > keep_budget {
            groups.push(g); // 放回，归入 dropped
            break;
        }
        used += group_tokens;
        kept.push(g);
    }
    kept.reverse();
    (groups, kept)
}

/// 拆出首部 system 消息（若有）。
fn split_system(messages: &[ChatMessage]) -> (Option<ChatMessage>, &[ChatMessage]) {
    match messages.first() {
        Some(m) if m.role == "system" => (Some(m.clone()), &messages[1..]),
        _ => (None, messages),
    }
}

// ---------------------------------------------------------------------------
// 压缩（LLM 摘要 + 裁剪早期消息）
// ---------------------------------------------------------------------------

/// 异步摘要回调类型。
///
/// 选型说明：`impl AsyncFn` 目前（Rust 2021 stable）不可用为 trait object，
/// 泛型 `F: AsyncFnOnce` 会让调用方签名与存储变复杂；这里采用最简单可靠的方式——
/// 装箱的 `FnOnce(String) -> BoxFuture<'static, anyhow::Result<String>>`：
/// - 入参是拼接好 `SUMMARY_PROMPT` 的完整提示词文本；
/// - 返回 future 必须 `'static`（回调内部持有克隆出的 client/配置即可）；
/// - 返回 `Err` 时 [`compact`] 直接向上传播，由调用方决定降级（如改用 [`trim_hard`]）。
///
/// 用 LLM 实例化示例：
/// ```ignore
/// let client = reqwest_client.clone();
/// let cfg = llm_config.clone();
/// let summarize: SummarizeFn = Box::new(move |prompt| {
///     Box::pin(async move {
///         let msgs = [ChatMessage {
///             role: "user".into(),
///             content: Some(prompt),
///             tool_calls: None,
///             tool_call_id: None,
///         }];
///         let resp = crate::llm::chat(&client, &cfg, &msgs, &[]).await?;
///         resp.content.ok_or_else(|| anyhow::anyhow!("摘要响应为空"))
///     })
/// });
/// ```
pub type SummarizeFn = Box<dyn FnOnce(String) -> BoxFuture<'static, anyhow::Result<String>> + Send>;

/// 压缩结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionResult {
    /// 压缩后的新消息序列 = [原 system, 摘要消息, 保留的近期组]。
    pub messages: Vec<ChatMessage>,
    /// LLM 生成的摘要文本（不含 "[上下文压缩摘要]" 前缀），可用于持久化压缩条目。
    pub summary: String,
    /// 压缩前的估算总 token 数。
    pub tokens_before: u64,
    /// 压缩后的估算总 token 数。
    pub tokens_after: u64,
    /// 被裁掉（由摘要替代或硬裁剪丢弃）的原始消息条数。
    pub dropped_count: usize,
}

/// 序列化待摘要消息时，单条工具结果最多保留的字符数（pi 同款：read/bash 输出是膨胀主因）。
const TOOL_RESULT_SER_LIMIT: usize = 2000;

/// 截断字符串至最多 `max_chars` 个字符（按字符边界，避免切坏 UTF-8）。
fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 将消息序列化为「标注文本」（而非对话格式），防止摘要模型把它当成对话续写。
/// 工具结果内容截断至 [`TOOL_RESULT_SER_LIMIT`] 字符并标注截断量。
fn serialize_messages(messages: &[ChatMessage]) -> String {
    let mut out = String::new();
    for m in messages {
        match m.role.as_str() {
            "user" => {
                out.push_str("[User]\n");
                out.push_str(m.content.as_deref().unwrap_or(""));
            }
            "assistant" => {
                out.push_str("[Assistant]\n");
                if let Some(text) = m.content.as_deref() {
                    if !text.is_empty() {
                        out.push_str(text);
                        out.push('\n');
                    }
                }
                if let Some(calls) = &m.tool_calls {
                    out.push_str("[Assistant tool calls]\n");
                    for c in calls {
                        out.push_str(&format!("- {} 参数: {}\n", c.function.name, c.function.arguments));
                    }
                }
            }
            "tool" => {
                out.push_str(&format!(
                    "[Tool result (call_id={})]\n",
                    m.tool_call_id.as_deref().unwrap_or("")
                ));
                let content = m.content.as_deref().unwrap_or("");
                out.push_str(truncate_chars(content, TOOL_RESULT_SER_LIMIT));
                if content.chars().count() > TOOL_RESULT_SER_LIMIT {
                    out.push_str("\n…(已截断)");
                }
            }
            other => {
                out.push_str(&format!("[{other}]\n"));
                out.push_str(m.content.as_deref().unwrap_or(""));
            }
        }
        out.push_str("\n\n");
    }
    out
}

/// 构造摘要消息（role="user"，带固定前缀）。
fn make_summary_message(summary: &str) -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: Some(format!(
            "[上下文压缩摘要] 以下是对早期对话的结构化摘要，请基于它并结合后续消息继续任务：\n\n{summary}"
        )),
        tool_calls: None,
        tool_call_id: None,
    }
}

/// 自动压缩：裁掉早期消息、交给 LLM 生成结构化摘要、重建消息序列。
///
/// 流程（对齐 pi 五步）：
/// 1. 拆出首部 system（原样保留）；
/// 2. 从尾部按「消息组」回退累积，保留约 `cfg.keep_recent_tokens` 的近期完整组
///    （assistant+tool 组绝不从中间切开，最近一组无条件保留）；
/// 3. 被裁掉的早期消息序列化为标注文本，连同 [`SUMMARY_PROMPT`] 交给 `summarize` 回调；
/// 4. 新序列 = [原 system, 摘要消息(role="user", 前缀 "[上下文压缩摘要]"), 保留的近期组]；
/// 5. 极端情况兜底：摘要后仍超过 `keep_recent_tokens + reserve_tokens`（如摘要异常膨胀、
///    单个近期组巨大）时，对保留部分再执行一次无 LLM 硬裁剪，保证压缩有确定上界。
///
/// `summarize` 失败时返回 `Err`，由调用方决定降级（如改用 [`trim_hard`]）。
/// 没有任何可裁内容时原样返回（`summary` 为空串、`dropped_count` 为 0）。
pub async fn compact(messages: &[ChatMessage], cfg: &CompactionConfig, summarize: SummarizeFn) -> anyhow::Result<CompactionResult> {
    let tokens_before = est_total_tokens(messages);
    let (system, body) = split_system(messages);

    let (dropped_groups, kept_groups) = keep_recent_groups(body, cfg.keep_recent_tokens);

    if dropped_groups.is_empty() {
        // 无可压缩内容：原样返回
        return Ok(CompactionResult {
            messages: messages.to_vec(),
            summary: String::new(),
            tokens_before,
            tokens_after: tokens_before,
            dropped_count: 0,
        });
    }

    // 序列化被裁掉的早期消息并生成摘要
    let dropped: Vec<ChatMessage> = dropped_groups.iter().flatten().cloned().collect();
    let mut dropped_count = dropped.len();
    let serialized = serialize_messages(&dropped);
    let prompt = format!("{SUMMARY_PROMPT}\n\n--- 对话历史开始 ---\n{serialized}--- 对话历史结束 ---");
    let summary = summarize(prompt).await?;

    let sys_tokens = system.as_ref().map(est_tokens).unwrap_or(0);
    let summary_message = make_summary_message(&summary);
    let summary_tokens = est_tokens(&summary_message);
    let mut kept: Vec<ChatMessage> = kept_groups.into_iter().flatten().collect();

    // 极端情况兜底：退化为硬裁剪（保持组完整），预算上限 = keep_recent_tokens
    // （compact 不感知真实 context_window，以近期预算 + reserve 余量作为判定阈值）
    let preliminary = sys_tokens + summary_tokens + kept.iter().map(est_tokens).sum::<u64>();
    if preliminary > cfg.keep_recent_tokens + cfg.reserve_tokens {
        let body_budget = cfg.keep_recent_tokens.saturating_sub(summary_tokens).max(1);
        let (_, kept2) = keep_recent_groups(&kept, body_budget);
        dropped_count += kept.len() - kept2.iter().map(|g| g.len()).sum::<usize>();
        kept = kept2.into_iter().flatten().collect();
    }

    let mut new_messages: Vec<ChatMessage> = Vec::with_capacity(kept.len() + 2);
    if let Some(s) = system {
        new_messages.push(s);
    }
    new_messages.push(summary_message);
    new_messages.extend(kept);

    let tokens_after = est_total_tokens(&new_messages);
    tracing::info!(
        dropped_count,
        tokens_before,
        tokens_after,
        "上下文压缩完成"
    );

    Ok(CompactionResult {
        messages: new_messages,
        summary,
        tokens_before,
        tokens_after,
        dropped_count,
    })
}

// ---------------------------------------------------------------------------
// 硬裁剪兜底（无 LLM）
// ---------------------------------------------------------------------------

/// 无 LLM 硬裁剪兜底：按上下文窗口直接丢弃早期消息，保持消息组完整。
///
/// 预算 = `context_window * 3/4`（与旧 `agent::trim_history` 一致，为输出留空间）；
/// system 原样保留，从尾部按组回退保留预算内的近期组，**最近一组无条件保留**
/// （因此极端情况下结果仍可能超出预算，这是保证对话连续性的必要代价）。
/// 与旧版差异：超预算的组直接丢弃（旧版会把最后一个超预算组也塞进来），
/// 结果是纯函数（返回新 Vec，不修改入参）；`context_window == 0` 或消息少于 3 条时原样返回。
pub fn trim_hard(messages: &[ChatMessage], context_window: u64) -> Vec<ChatMessage> {
    if context_window == 0 || messages.len() < 3 {
        return messages.to_vec();
    }
    let budget = context_window * 3 / 4;
    let (system, body) = split_system(messages);
    let sys_tokens = system.as_ref().map(est_tokens).unwrap_or(0);
    let (_, kept) = keep_recent_groups(body, budget.saturating_sub(sys_tokens));

    let mut out: Vec<ChatMessage> = Vec::with_capacity(kept.iter().map(|g| g.len()).sum::<usize>() + 1);
    if let Some(s) = system {
        out.push(s);
    }
    for g in kept {
        out.extend(g);
    }
    out
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ToolCall, ToolCallFunction};

    fn msg(role: &str, content: impl Into<String>) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    fn tool_msg(id: &str, content: impl Into<String>) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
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
                            && p
                                .tool_calls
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
                            .any(|t| t.role == "tool" && t.tool_call_id.as_deref() == Some(c.id.as_str())),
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
        // est = (4 + 1596) / 2 = 800，恰好等于预算 800，严格大于才触发
        let m = vec![msg("user", "x".repeat(1596))];
        assert!(!needs_compaction(&m, 1000, &cfg));
        // est = (4 + 1600) / 2 = 802 > 800 → 触发
        let m2 = vec![msg("user", "x".repeat(1600))];
        assert!(needs_compaction(&m2, 1000, &cfg));
        // window=0 表示不限，永不触发
        assert!(!needs_compaction(&m2, 0, &cfg));
        // enabled=false 关闭自动压缩
        let off = CompactionConfig {
            enabled: false,
            ..cfg.clone()
        };
        assert!(!needs_compaction(&m2, 1000, &off));
    }

    #[test]
    fn test_stats_monotonic() {
        let cfg = CompactionConfig {
            reserve_tokens: 200,
            ..Default::default()
        };
        let m1 = msg("user", "a".repeat(200));
        let m2 = msg("assistant", "b".repeat(2000));
        let s1 = stats_with_config(&[m1.clone()], 1000, &cfg);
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
        // 体量设计（est_tokens）：user1=202, asst1+tool1≈216, user2=3, asst2+tool2≈30, user3=3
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
        // keep_recent_tokens=100：尾部保留 user2、[asst2+tool2]、user3（36 ≤ 100），
        // [asst1+tool1] 超预算 → 与 user1 一起被摘要
        let cfg = CompactionConfig {
            keep_recent_tokens: 100,
            ..Default::default()
        };
        let summarize: SummarizeFn =
            Box::new(|_prompt: String| Box::pin(async { Ok("好的摘要".to_string()) }));

        let result = compact(&messages, &cfg, summarize).await.unwrap();

        // 新序列 = [system, 摘要, user2, asst2, tool2, user3]
        assert_eq!(result.messages.len(), 6);
        assert_eq!(result.messages[0].role, "system");
        assert_eq!(result.messages[1].role, "user");
        assert!(result.messages[1].content.as_deref().unwrap_or("").starts_with("[上下文压缩摘要]"));
        assert!(result.messages[1].content.as_deref().unwrap_or("").contains("好的摘要"));
        // 组完整性：保留序列中 tool 结果紧跟其 assistant
        assert_eq!(result.messages[3].role, "assistant");
        assert_eq!(result.messages[4].role, "tool");
        assert_eq!(result.messages[4].tool_call_id.as_deref(), Some("c2"));
        assert_group_integrity(&result.messages);
        // 被裁掉的是 user1 + asst1 + tool1 整组
        assert_eq!(result.dropped_count, 3);
        assert!(result.tokens_after < result.tokens_before);
        assert_eq!(result.summary, "好的摘要");
    }

    #[tokio::test]
    async fn test_compact_fallback_hard_trim() {
        // 单个近期组巨大：keep_recent_tokens=100 时最近一组 [asst+tool] 无条件保留，
        // 加上异常膨胀的摘要后 preliminary 远超 keep_recent_tokens + reserve → 触发硬裁剪兜底，
        // 兜底预算内只剩摘要 + 最近一组，其他早期组被硬丢（组完整性依然保证）。
        let messages = vec![
            msg("system", "sys"),
            msg("user", "u".repeat(500)),
            assistant_with_call("k1", "read_file", "{}"),
            tool_msg("k1", "r".repeat(500)),
            msg("user", "v".repeat(500)),
        ];
        let cfg = CompactionConfig {
            reserve_tokens: 0, // 使兜底阈值取 keep_recent_tokens 本身，便于触发
            keep_recent_tokens: 100,
            enabled: true,
        };
        let summarize: SummarizeFn = Box::new(|_p: String| {
            Box::pin(async { Ok("很长的摘要".repeat(200)) }) // 人为膨胀摘要
        });
        let result = compact(&messages, &cfg, summarize).await.unwrap();
        assert_group_integrity(&result.messages);
        // 最近一组（user 消息）必须幸存
        assert_eq!(result.messages.last().unwrap().role, "user");
        // 结果 = [system, 膨胀摘要, 最近一组]，中间的 user 与 [asst+tool] 组被硬裁丢弃
        assert_eq!(result.messages.len(), 3);
        assert!(!result.messages.iter().any(|m| m.role == "tool"));
        assert!(!result.messages.iter().any(|m| m.tool_calls.is_some()));
        // 被裁掉的 = 早期 user(1) + 兜底硬裁的 asst/tool(2) = 3 条
        assert_eq!(result.dropped_count, 3);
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
        let summarize: SummarizeFn =
            Box::new(|_p: String| Box::pin(async { Err(anyhow::anyhow!("LLM 不可用")) }));
        let r = compact(&messages, &cfg, summarize).await;
        assert!(r.is_err(), "summarize 失败时应向上返回 Err");
    }

    #[tokio::test]
    async fn test_compact_nothing_to_drop() {
        let messages = vec![msg("system", "s"), msg("user", "hello")];
        let cfg = CompactionConfig::default(); // keep_recent_tokens=20000 足够大
        let summarize: SummarizeFn =
            Box::new(|_p: String| Box::pin(async { Ok("不应被调用".to_string()) }));
        let result = compact(&messages, &cfg, summarize).await.unwrap();
        assert!(result.summary.is_empty());
        assert_eq!(result.dropped_count, 0);
        assert_eq!(result.messages.len(), 2);
        assert_eq!(result.tokens_before, result.tokens_after);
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
        let has_asst = trimmed.iter().any(|m| m.role == "assistant" && m.tool_calls.is_some());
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
        assert_eq!(t2.last().unwrap().content.as_deref().map(|c| c.len()), Some(4000));
    }

    #[test]
    fn test_serialize_messages_truncates_tool_results() {
        let messages = vec![
            msg("user", "任务"),
            assistant_with_call("c9", "bash", "dir"),
            tool_msg("c9", "z".repeat(5000)),
        ];
        let text = serialize_messages(&messages);
        assert!(text.contains("[User]"));
        assert!(text.contains("[Assistant tool calls]"));
        assert!(text.contains("bash 参数: dir"));
        assert!(text.contains("[Tool result (call_id=c9)]"));
        assert!(text.contains("…(已截断)"));
        // 工具结果正文被截断到 2000 字符左右，不会全量进入摘要提示词
        assert!(text.chars().count() < 5000);
    }
}
