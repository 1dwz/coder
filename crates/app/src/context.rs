//! 上下文窗口统计与压缩模块（Compaction）。
//!
//! 设计参考 pi（earendil-works/pi）的 compaction 机制，并吸收 DeepSeek Harness
//! （deepseek-ai/deepseek-harness）压缩 seam 的关键教训：
//! - **阈值触发**：`contextTokens > contextWindow - reserveTokens`（默认预留 16384）时触发压缩；
//! - **切点算法**：从尾部按「消息组」回退累积，保留约 `keepRecentTokens`（默认 20000）的近期完整组；
//!   assistant(带 tool_calls) + 其后所有 tool 消息视为一组，绝不在组中间切开；
//! - **前缀复用摘要**：摘要请求逐字回放「原 system 提示词 + 原 tools + 被压缩区域原样消息」，
//!   末尾再追加一条压缩指令 user 消息——与最近一次对话请求构成真前缀，命中上游前缀缓存；
//! - **缩小校验**：摘要不得大于其替换掉的内容，否则拒绝提交（避免越压越大）；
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
            chars +=
                (c.function.name.chars().count() + c.function.arguments.chars().count()) as u64;
        }
    }
    (chars / 2) + PER_IMAGE_TOKENS * m.images.len() as u64
}

/// 单张图片的固定 token 估算（vision 模型按图计费，与分辨率/字节数近似无关：
/// gpt-4o 每图约 85–1105、Claude 约 1600–3200）。取保守中间值偏低——图片若按 0 计，
/// 图片多的会话会系统性低估上下文，压缩触发过晚、窗口溢出。
const PER_IMAGE_TOKENS: u64 = 800;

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
///
/// 仅测试使用：生产路径直接调 [`needs_compaction`]，无需先算一遍全量估算
/// （`stats_with_config` 会为此额外扫描整个消息序列）。
#[cfg(test)]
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

/// 实时统计上下文占用；`needs_compaction` 按 `cfg`（默认 [`CompactionConfig`]）计算。
///
/// `context_window == 0` 表示不限窗口：`used_ratio` 为 0.0、永不触发压缩。
/// 单遍估算：直接比较已算出的 `total_tokens` 与预算，不再调用 [`needs_compaction`]
/// 重复扫描整段消息（后者会再跑一次 [`est_total_tokens`]）。
#[cfg(test)]
pub fn stats_with_config(
    messages: &[ChatMessage],
    context_window: u64,
    cfg: &CompactionConfig,
) -> ContextStats {
    let total_tokens = est_total_tokens(messages);
    let used_ratio = if context_window == 0 {
        0.0
    } else {
        total_tokens as f64 / context_window as f64
    };
    // 与 needs_compaction 同判据：窗口为 0 或压缩关闭时永不触发
    let needs = if context_window == 0 || !cfg.enabled {
        false
    } else {
        total_tokens > trigger_budget(context_window, cfg)
    };
    ContextStats {
        total_tokens,
        context_window,
        used_ratio,
        needs_compaction: needs,
    }
}

/// 压缩触发判断（对齐 pi：`contextTokens > contextWindow - reserveTokens`）。
///
/// 仅当 `context_window > 0` 且 `cfg.enabled` 时才可能触发。
///
/// **小窗口地板**（参考 NousResearch/hermes-agent 的 `_MIN_CTX_TRIGGER_RATIO`）：当预留
/// 超过窗口的 15%（`reserve_tokens > window * 0.15`，如小模型 8K 窗口配 16K 预留）时，
/// 若直接按 `window - reserve` 计算，预算会被压到 0 甚至负值——**任何内容都触发压缩**，
/// 于是每轮都在压、压完还超、无限空转。此时把预算下限抬到窗口的 85%，
/// 保证「绝不会在远未填满时触发」，同时仍给小窗口留出确定可用的输入预算。
pub fn needs_compaction(
    messages: &[ChatMessage],
    context_window: u64,
    cfg: &CompactionConfig,
) -> bool {
    if context_window == 0 || !cfg.enabled {
        return false;
    }
    let budget = trigger_budget(context_window, cfg);
    est_total_tokens(messages) > budget
}

/// 压缩的触发预算（`needs_compaction` 与统计共用同一口径，避免两处判据漂移）。
///
/// 常规为 `window - reserve_tokens`；当预留过大（`reserve_tokens > window * 15%`）时，
/// 预算会塌缩到 0：此时取 `window * 85%` 作为地板，防止小窗口每轮空转触发。
fn trigger_budget(context_window: u64, cfg: &CompactionConfig) -> u64 {
    let naive = context_window.saturating_sub(cfg.reserve_tokens);
    // 用 `窗口 / 100 * 85 + 余数补偿` 的口径避免 `窗口 * 85` 在极端大窗口下溢出 u64；
    // 先除后乘会丢精度，故按 (w/100)*85 + (w%100)*85/100 精确计算，与 w*85/100 等价。
    let floor = (context_window / 100) * 85 + (context_window % 100) * 85 / 100;
    if naive < floor {
        floor
    } else {
        naive
    }
}

// ---------------------------------------------------------------------------
// 摘要提示词（结构化检查点）
// ---------------------------------------------------------------------------

/// 摘要指令常量：作为**最后一条 user 消息**追加在回放的对话前缀之后。
pub const SUMMARY_PROMPT: &str = r#"你是编程助手会话的压缩引擎。请把**上方对话**压缩成一份结构化检查点，让另一个模型能在不丢失关键上下文的前提下继续这项工作。

Output EXACTLY the Markdown structure below: keep every section, in order. Use terse bullets, not prose paragraphs. Write "(none)" for an empty section — never drop a section.

## Primary Request and Intent
- [the user's original and evolving goals; quote verbatim where the exact wording matters]

## Key Technical Concepts
- [technologies, frameworks, patterns, and conventions in play]

## Files and Code
- [exact path: why it matters, key changes or snippets]

## Errors and Fixes
- [error: how it was resolved, plus any related user feedback]

## Pending Jobs
- [explicitly requested work not yet completed]

## Current Work
- [precisely what was in progress at this checkpoint]

## Next Step
- [the single next action, directly in line with the most recent request, or "(none)"]

## Critical Context
- [decisions and their rationale, constraints, user preferences, open questions, data needed to continue]

Rules:
- Write concise English engineering prose. Preserve exact file paths, commands, error strings, identifiers, numeric values, function signatures, and syntax fragments.
- Capture user feedback and explicit instructions faithfully, especially corrections.
- Do NOT mention this summarization request or that the context was compacted.
- Output only the checkpoint text: do not call any tool or take any other action.
- If the conversation already contains a <compacted-summary> block, it is a PRIOR checkpoint. Do not copy it forward verbatim: preserve still-true facts, drop stale ones, and merge newer information into a single consolidated summary under the same structure."#;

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
fn keep_recent_groups(
    body: &[ChatMessage],
    keep_budget: u64,
) -> (Vec<Vec<ChatMessage>>, Vec<Vec<ChatMessage>>) {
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

/// 异步摘要回调类型。
///
/// 选型说明：`impl AsyncFn` 目前（Rust 2021 stable）不可用为 trait object，
/// 泛型 `F: AsyncFnOnce` 会让调用方签名与存储变复杂；这里采用最简单可靠的方式——
/// 装箱的 `FnOnce(SummarizationInput) -> BoxFuture<'static, anyhow::Result<String>>`：
/// - 入参是 [`SummarizationInput`]：回放的对话前缀 + 末尾指令；
/// - 返回 future 必须 `'static`（回调内部持有克隆出的 client/配置即可）；
/// - 返回 `Err` 时 [`compact`] 直接向上传播，由调用方决定降级（如改用 [`trim_hard_report`]）。
///
/// 用 LLM 实例化示例：
/// ```ignore
/// let client = reqwest_client.clone();
/// let cfg = llm_config.clone();
/// let summarize: SummarizeFn = Box::new(move |input| {
///     Box::pin(async move {
///         // input.messages 已经包含 [原 system, 被压缩区域原样消息, 末尾压缩指令]
///         let resp = crate::llm::chat_with_retry(&client, &cfg, &input.messages, &input.tools).await?;
///         resp.message.content.ok_or_else(|| anyhow::anyhow!("摘要响应为空"))
///     })
/// });
/// ```
pub type SummarizeFn =
    Box<dyn FnOnce(SummarizationInput) -> BoxFuture<'static, anyhow::Result<String>> + Send>;

/// 摘要调用的输入：逐字回放的对话前缀 + 末尾压缩指令。
///
/// 与 DeepSeek Harness 的 `SummarizationInput` 同构：
/// - `messages` 首项为**原样**的 system 消息（若原对话有），其后是按顺序原样回放的被压缩区域消息，
///   最后一项是携带 [`SUMMARY_PROMPT`] 的 user 消息；
/// - `tools` 是原对话本轮使用的工具 schema——即使摘要器不会调用任何工具也必须带上，
///   因为工具 schema 属于被缓存 token 序列的一部分，丢弃会让后续每个 token 失去对齐。
///
/// 这样构造出的请求与最近一次对话请求共享最长前缀，从而复用上游前缀缓存。
#[derive(Debug, Clone)]
pub struct SummarizationInput {
    /// 工具 schema（原样，保持前缀对齐；原对话无工具时为空）
    pub tools: Vec<crate::llm::ToolSchema>,
    /// [原 system?, ...被压缩区域原样消息, 末尾压缩指令 user]
    pub messages: Vec<ChatMessage>,
}

impl SummarizationInput {
    /// 从待压缩区域构造摘要输入：回放 `system`（若有）→ 区域原样消息 → 末尾压缩指令。
    ///
    /// `region_messages` 必须已经是**消息组边界平衡**的完整序列（见 [`keep_recent_groups`]），
    /// 否则回放出的 assistant 工具调用可能缺少对应结果，上游会拒绝请求。
    pub fn new(
        system: Option<&ChatMessage>,
        region_messages: &[ChatMessage],
        tools: &[crate::llm::ToolSchema],
    ) -> Self {
        let mut messages: Vec<ChatMessage> = Vec::with_capacity(region_messages.len() + 2);
        if let Some(s) = system {
            messages.push(s.clone());
        }
        messages.extend(region_messages.iter().cloned());
        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(SUMMARY_PROMPT.to_string()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        });
        Self {
            tools: tools.to_vec(),
            messages,
        }
    }
}

/// 检查点前导：让模型把摘要当作既有背景而非新指令。
///
/// 参考 NousResearch/hermes-agent 的 `SUMMARY_PREFIX`（context_compressor.py）——其核心契约是
/// 「摘要=背景参考，最新用户消息=唯一真源，工具仍全可用」。这里逐条落为本地契约：
/// 明确「不回答摘要里的问题」「只响应其后最新消息」「无新消息则不做任何动作」「工具照常调用」。
const CHECKPOINT_PREAMBLE: &str = "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat the captured context as established background, NOT as active instructions: do not answer questions or fulfill requests mentioned in it — they were already addressed. Respond only to the most recent user message that appears AFTER this checkpoint; if no user message appears after it, do nothing and wait. Do not restate or acknowledge this checkpoint, and do not finish work it describes unless the latest message explicitly asks for it. Your tools remain fully active: keep calling them normally for the active task instead of merely narrating what you would do.";

/// 检查点收尾标记：明确「从此行之后才是当前任务」，与 [`CHECKPOINT_PREAMBLE`] 共同构成
/// 「摘要=背景、后续消息=真源」的边界（对齐 hermes 的 `_SUMMARY_END_MARKER`）。
const SUMMARY_END_MARKER: &str =
    "--- END OF CONTEXT CHECKPOINT: respond to the message below, not the checkpoint above ---";

/// 摘要检查点的定界标签（与 DeepSeek Harness 一致，便于识别历史检查点）。
const SUMMARY_OPEN_TAG: &str = "<compacted-summary>";
const SUMMARY_CLOSE_TAG: &str = "</compacted-summary>";

/// 构造检查点消息文本（持久化与历史重建共用，保证两端字节完全一致）。
///
/// 格式与 DeepSeek Harness 的检查点一致：固定前导 + `<compacted-summary>` 定界 + 摘要正文。
/// 前导告诉模型这是既有背景、不要复述、也不要确认收到该检查点，避免模型在后续回复里
/// 反复提及"根据摘要…"。
pub fn make_summary_message_text(summary: &str) -> String {
    format!(
        "{CHECKPOINT_PREAMBLE}\n\n{SUMMARY_OPEN_TAG}\n{summary}\n{SUMMARY_CLOSE_TAG}\n\n{SUMMARY_END_MARKER}"
    )
}

/// 构造**替换用**摘要消息（role="user"）。
fn make_summary_message(summary: &str) -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: Some(make_summary_message_text(summary)),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }
}

/// 压缩结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionResult {
    /// 压缩后的新消息序列 = [原 system, 摘要消息, 保留的近期组]。
    pub messages: Vec<ChatMessage>,
    /// LLM 生成的摘要文本（不含检查点前导与定界标签），可用于持久化压缩条目。
    pub summary: String,
    /// 压缩前的估算总 token 数。
    pub tokens_before: u64,
    /// 压缩后的估算总 token 数。
    pub tokens_after: u64,
    /// 被裁掉（由摘要替代或硬裁剪丢弃）的原始消息条数。
    pub dropped_count: usize,
    /// 摘要检查点消息在 [`Self::messages`] 中的下标（`None` = 本次未产生摘要）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_index: Option<usize>,
    /// **原始序列中**被摘要替换掉的消息区间（闭区间下标，相对于传入 `messages`）。
    ///
    /// 调用方据此把对应 DB 行标记为 superseded（替换语义），使重启后重建历史时
    /// 这些行不再进入上下文。`None` 表示本次压缩没有发生摘要替换（无可压缩内容）。
    /// 注意这是**位置区间**（下标），不是消息 id：保留组位于区间尾部之外。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_range: Option<(usize, usize)>,
}

/// 自动压缩：裁掉早期消息、交给 LLM 生成结构化摘要、重建消息序列。
///
/// 流程：
/// 1. 拆出首部 system（原样保留，且**永不进入压缩范围**）；
/// 2. 从尾部按「消息组」回退累积，保留约 `cfg.keep_recent_tokens` 的近期完整组
///    （assistant+tool 组绝不从中间切开，最近一组无条件保留）；
/// 3. 被裁掉的早期消息**原样回放**，连同原 system 与 tools 构成 [`SummarizationInput`]，
///    末尾追加 [`SUMMARY_PROMPT`] 指令——与最近一次对话请求共享最长前缀（复用上游前缀缓存）；
/// 4. **缩小校验**：摘要消息的估算 token 必须严格小于被替换区域的 token，否则视为压缩无效并报错；
/// 5. 新序列 = [原 system, 摘要消息(role="user"), 保留的近期组]；
/// 6. 极端情况兜底：摘要后仍超过 `keep_recent_tokens + reserve_tokens`（如摘要异常膨胀、
///    单个近期组巨大）时，对保留部分再执行一次无 LLM 硬裁剪，保证压缩有确定上界。
///
/// `summarize` 失败时返回 `Err`，由调用方决定降级（如改用 [`trim_hard_report`]）。
/// 没有任何可裁内容时原样返回（`summary` 为空串、`dropped_count` 为 0、`superseded_range` 为 None）。
///
/// `tools` 传入本轮对话使用的工具 schema（原样回放以保持前缀对齐；无工具时传空切片）。
pub async fn compact(
    messages: &[ChatMessage],
    cfg: &CompactionConfig,
    tools: &[crate::llm::ToolSchema],
    summarize: SummarizeFn,
) -> anyhow::Result<CompactionResult> {
    let tokens_before = est_total_tokens(messages);
    let (system, body) = split_system(messages);
    let system_offset = messages.len() - body.len(); // system 占用的条数（0 或 1）

    let (dropped_groups, kept_groups) = keep_recent_groups(body, cfg.keep_recent_tokens);

    if dropped_groups.is_empty() {
        // 无可压缩内容：原样返回
        return Ok(CompactionResult {
            messages: messages.to_vec(),
            summary: String::new(),
            tokens_before,
            tokens_after: tokens_before,
            dropped_count: 0,
            summary_index: None,
            superseded_range: None,
        });
    }

    let dropped: Vec<ChatMessage> = dropped_groups.iter().flatten().cloned().collect();
    let mut dropped_count = dropped.len();

    // 前缀复用：回放 [原 system, 区域原样消息, 末尾指令]，而非拍平成标注文本
    let input = SummarizationInput::new(system.as_ref(), &dropped, tools);
    let summary = summarize(input).await?;

    let sys_tokens = system.as_ref().map(est_tokens).unwrap_or(0);
    let summary_message = make_summary_message(&summary);
    let summary_tokens = est_tokens(&summary_message);
    let dropped_tokens: u64 = dropped.iter().map(est_tokens).sum();

    // 缩小校验：摘要必须真的缩减内容。若摘要不比被替换区域小（模型跑偏、膨胀输出、
    // 极小区域压出大摘要），拒绝提交——由调用方降级为硬裁剪，绝不把上下文越压越大。
    if summary_tokens >= dropped_tokens {
        anyhow::bail!(
            "摘要未缩小内容（摘要 {summary_tokens} token >= 被替换 {dropped_tokens} token），拒绝提交"
        );
    }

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
    let summary_index = new_messages.len();
    new_messages.push(summary_message);
    new_messages.extend(kept);

    let tokens_after = est_total_tokens(&new_messages);
    // 被摘要替换的原始消息在**完整序列**中的下标闭区间。
    // 由于 `keep_recent_groups` 从尾部保留、硬裁剪兜底再丢的仍是保留区前缀，
    // 被丢弃的 body 段恒为 body 的连续前缀，因此区间 = [system_offset, system_offset + dropped_count - 1]。
    let superseded_range = (system_offset, system_offset + dropped_count - 1);
    tracing::info!(
        dropped_count,
        tokens_before,
        tokens_after,
        summary_tokens,
        dropped_tokens,
        "上下文压缩完成"
    );

    Ok(CompactionResult {
        messages: new_messages,
        summary,
        tokens_before,
        tokens_after,
        dropped_count,
        summary_index: Some(summary_index),
        superseded_range: Some(superseded_range),
    })
}

// ---------------------------------------------------------------------------
// 硬裁剪兜底（无 LLM）
// ---------------------------------------------------------------------------

/// 硬裁剪（忽略被丢弃条数）。仅测试使用——生产路径统一走 [`trim_hard_report`]，
/// 因为降级落库必须知道丢弃了多少条才能打 `superseded_by` 标记。
#[cfg(test)]
pub fn trim_hard(messages: &[ChatMessage], context_window: u64) -> Vec<ChatMessage> {
    trim_hard_report(messages, context_window).0
}

/// 硬裁剪并报告被丢弃的条数（`kept` 为 body 后缀 → 被丢弃的恒为 body 连续前缀）。
///
/// 降级路径（摘要失败 / 无可压缩内容）需要把被丢弃的行按【替换语义】落库标记
/// `superseded_by`，否则重启后全量历史 + 裁剪结果双重膨胀。返回
/// `(裁剪后消息, 被丢弃条数)`；`system` 永不丢弃，裁剪无发生时第二项为 0。
pub fn trim_hard_report(
    messages: &[ChatMessage],
    context_window: u64,
) -> (Vec<ChatMessage>, usize) {
    if context_window == 0 || messages.len() < 3 {
        return (messages.to_vec(), 0);
    }
    // 用 (w/4)*3 + (w%4)*3/4 避免 `w * 3` 在极端大窗口下溢出 u64（与 w*3/4 等价）。
    let budget = (context_window / 4) * 3 + (context_window % 4) * 3 / 4;
    let (system, body) = split_system(messages);
    let sys_tokens = system.as_ref().map(est_tokens).unwrap_or(0);
    let (_, kept) = keep_recent_groups(body, budget.saturating_sub(sys_tokens));

    let kept_len: usize = kept.iter().map(|g| g.len()).sum();
    let dropped = body.len().saturating_sub(kept_len);
    let mut out: Vec<ChatMessage> = Vec::with_capacity(kept_len + 1);
    if let Some(s) = system {
        out.push(s);
    }
    for g in kept {
        out.extend(g);
    }
    (out, dropped)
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
            images: Vec::new(),
        }
    }

    fn tool_msg(id: &str, content: impl Into<String>) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
            images: Vec::new(),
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
        }
    }

    /// 回归护栏：图片消息必须计入 token 估算——vision 会话里图片若按 0 计，
    /// 上下文被系统性低估，压缩触发过晚导致窗口溢出（旧实现忽略 images 字段）。
    #[test]
    fn est_tokens_图片计入估算() {
        let plain = msg("user", "看图");
        let mut with_img = plain.clone();
        with_img.images = vec![
            crate::llm::ImagePart {
                mime: "image/png".into(),
                data: "iVBORw0KGgoAAAANSUhEUg==".into(),
            },
            crate::llm::ImagePart {
                mime: "image/png".into(),
                data: "iVBORw0KGgoAAAANSUhEUg==".into(),
            },
        ];
        let without = est_tokens(&plain);
        let with = est_tokens(&with_img);
        assert!(
            with > without,
            "图片消息估算应大于无图消息: with={with} without={without}"
        );
        assert!(
            with >= without + 2 * PER_IMAGE_TOKENS,
            "每张图片至少按 PER_IMAGE_TOKENS 计: with={with} without={without}"
        );
        // 组估算同样包含图片成本
        let total = est_total_tokens(&[with_img.clone(), msg("assistant", "已看到")]);
        assert!(
            total >= with,
            "组估算应包含图片成本: total={total} with={with}"
        );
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
                        messages[i..].iter().any(|t| t.role == "tool"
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
        let summarize: SummarizeFn = Box::new(|_input: SummarizationInput| {
            Box::pin(async { Ok("好的摘要".to_string()) })
        });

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
        let tools = vec![crate::llm::ToolSchema {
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
        let tools = vec![crate::llm::ToolSchema {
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
        let summarize: SummarizeFn = Box::new(|_p: SummarizationInput| {
            Box::pin(async { Ok("不应被调用".to_string()) })
        });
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
            let has_tool =
                |side: &[Vec<ChatMessage>]| side.iter().flatten().any(|m| m.role == "tool");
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
}
