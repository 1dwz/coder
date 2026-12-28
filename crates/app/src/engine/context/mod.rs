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

use crate::model::llm::ChatMessage;

// ---------------------------------------------------------------------------
// Token 估算（启发式）
// ---------------------------------------------------------------------------
//
// 实现在 [`crate::security::tokens`]（唯一实现）。本模块只重导出，保持既有调用点与文档里的
// `context::est_tokens` 口径不变——**但新代码应当直接写 `crate::model::llm::tokens::`**：
// 估算与压缩没有关系，住在这里曾让 `llm → context` 成为反向依赖。

pub use crate::model::llm::tokens::{est_tokens, est_total_tokens};

/// 微压缩（`microcompact`）：上下文将满时先把**旧工具结果**瘦身为占位（无 LLM 调用）。
///
/// 子模块：判据与实现见模块文档；调用点在 `engine/agent/run_loop.rs` 的
/// `needs_compaction` 分支里、LLM 摘要**之前**（先瘦身、仍超预算才摘要）。
pub mod microcompact;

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
///
/// # 为什么正文语言「跟随被压缩内容」而不是写死英文
///
/// 段名保留英文（结构可解析、跨语言一致），但**正文语言必须跟随对话**：本仓的
/// `AGENTS.md` / `.coder/rules/` / 记忆全是中文，绝大多数会话也是中文。旧版这一行写死的
/// 是 `Write concise English engineering prose`（照搬上游 pi / DeepSeek Harness 的默认
/// 交互语言），于是中文会话压缩后检查点变成英文——模型下一轮读到「中文历史 + 英文摘要」，
/// 会按摘要的语言继续写，用户看到的就是「任务突然开始说英文」。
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
- Write the checkpoint in the **same language as the conversation being compressed** (a Chinese conversation gets a Chinese checkpoint). Keep the section headings above in English so the structure stays parseable, and preserve exact file paths, commands, error strings, identifiers, numeric values, function signatures, and syntax fragments verbatim.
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
///         let resp = crate::model::llm::chat_with_retry(&client, &cfg, &input.messages, &input.tools).await?;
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
    pub tools: Vec<crate::model::llm::ToolSchema>,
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
        tools: &[crate::model::llm::ToolSchema],
    ) -> Self {
        let mut messages: Vec<ChatMessage> = Vec::with_capacity(region_messages.len() + 2);
        if let Some(s) = system {
            messages.push(s.clone());
        }
        messages.extend(region_messages.iter().cloned());
        messages.push(ChatMessage::text("user", SUMMARY_PROMPT.to_string()));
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
    ChatMessage::text("user", make_summary_message_text(summary))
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
    tools: &[crate::model::llm::ToolSchema],
    summarize: SummarizeFn,
) -> anyhow::Result<CompactionResult> {
    let tokens_before = est_total_tokens(messages);
    let (system, body) = split_system(messages);
    let system_offset = messages.len() - body.len(); // system 占用的条数（0 或 1）

    // 保留预算取「配置值」与「body 的一半」中**较小**的那个（2026-12 对抗审查第十五轮 P1）。
    //
    // 为何不能只用配置值：`keep_recent_tokens` 是**绝对**预算，而触发阀值是**相对**
    // context_window 的（`trigger_budget = max(w-16k, 0.85w)`）。在两者的交叉区间里，
    // 触发那一刻的 body 能整个装进 keep 预算 → `dropped_groups` 为空 → 在调用 LLM
    // **之前**就返回 `dropped_count = 0` → 调用方降级为硬裁。于是小窗口模型（实测
    // `0.85w - sys_est ≤ 20000`，即 w ≤ 约 65k）上 LLM 摘要是**死代码**：用户拿到的
    // 是每几轮一次、每次丢掉 6~12k token 的静默删除，而日志里一次「压缩完成」都没有。
    //
    // 取 body 的一半则变成本上下文自适应：构造上保证 `dropped_groups` 非空（body 只剩
    // 一组时是「真没有可摘的内容」，那时本来就只能硬裁），大窗口下仍是原来的 20k 语义。
    let body_tokens: u64 = body.iter().map(est_tokens).sum();
    // 极小 body 没有压缩价值（也没得压）：保留预算按 body 一半收紧后，
    // 一个 26 token 的 body 会把整个前缀（也就是全部内容）当成「可摘要」送进 LLM，
    // 摘要本身往往比原文大 → 缩小校验拒绝 → 白白一次请求，且手动压缩变成报错。
    // 低于这条线就按配置预算走（结果就是「无内容可压」）。
    const MIN_COMPACT_BODY_TOKENS: u64 = 2_000;
    let keep_budget = if body_tokens <= MIN_COMPACT_BODY_TOKENS {
        cfg.keep_recent_tokens
    } else {
        cfg.keep_recent_tokens.min(body_tokens / 2)
    };
    let (dropped_groups, kept_groups) = keep_recent_groups(body, keep_budget);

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
    if preliminary > keep_budget + cfg.reserve_tokens {
        let body_budget = keep_budget.saturating_sub(summary_tokens).max(1);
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
mod tests;
