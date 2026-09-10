//! OpenAI 兼容 chat/completions 客户端（基于 async-openai 库，支持任意 baseUrl 中转）。
//!
//! 本模块是 coder 的 LLM 调用层，对外契约（类型与函数签名）保持稳定：
//! - 非流式调用 `chat` / `chat_full`（返回 message + usage + finish_reason）
//! - 流式调用 `chat_stream` / `chat_stream_with_retry`（SSE，经 mpsc 通道投递事件）
//! - 指数退避重试 `chat_with_retry`（仅对可重试错误）
//! - 错误分类 `LlmError`（含 `is_retryable()`，供上层区分重试 / 压缩恢复）
//! - 统一 HTTP 客户端构造 `build_client`（连接超时 10s，非流式整体 300s，流式不设整体超时）
//! - 调用日志与 usage 记账（每次调用 tracing::info，失败/重试 warn/error）
//!
//! 实现基于 [async-openai](https://github.com/64bit/async-openai)（0.42，reqwest 0.13 + rustls）：
//! - `Client<OpenAIConfig>` 用 `with_api_base` 指向任意 OpenAI 兼容中转；
//! - 非流式 `chat().create(...)` / 流式 `chat().create_stream(...)`；
//! - 流式 chunk 折叠为统一的 `StreamEvent` 序列（Delta*/ToolCallDelta* 交错
//!   → FinishReason → Usage(可选) → Done），与上层 `fold_stream_into` 契约一致。
//!
//! 事件流模型（对齐 pi 的统一事件序列）：
//! ```text
//! Delta*/ToolCallDelta* （交错，ToolCallDelta 按 index 区分不同工具调用）
//!   → FinishReason（"stop" / "tool_calls" / "length" ...）
//!   → Usage（可选，仅上游在流中返回 usage 时出现）
//!   → Done（对应 SSE "[DONE]"）
//! ```
//! 任何时刻都可能出现 `Err(LlmError)` 事件，出现后通道关闭，不再有后续事件。
//!
//! 兼容性说明（2026-09-10 切换 async-openai 时实测本机网关 127.0.0.1:3099）：
//! - 网关发送标准 OpenAI 流格式（`delta.tool_calls` 分片 + `finish_reason` + 末 chunk usage），
//!   与 async-openai 原生类型一致；
//! - 后续分片里 id/name 常为**空字符串**而非省略——折叠时保持「空串视为缺失」的防御
//!   （见 `fold_stream_into`），否则会清空已还原的工具名/ID；
//! - 旧版非标准格式（`choices[].message.tool_calls`、`delta.function_call`）在换库后不再
//!   解析（async-openai 只解析官方字段）；若未来新增上游使用这些格式需在适配层补兼容。

use std::time::{Duration, Instant};

use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionRequestAssistantMessage,
    ChatCompletionRequestAssistantMessageContent, ChatCompletionRequestMessage, ChatCompletionRequestSystemMessage,
    ChatCompletionRequestSystemMessageContent, ChatCompletionRequestToolMessage, ChatCompletionRequestToolMessageContent,
    ChatCompletionRequestUserMessage, ChatCompletionRequestUserMessageContent, ChatCompletionStreamOptions,
    ChatCompletionTool, ChatCompletionTools, CompletionUsage, CreateChatCompletionRequest,
    CreateChatCompletionResponse, FunctionCall, FunctionObject,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 基础数据类型（对外契约，保持稳定）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    /// JSON 字符串形式
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub r#type: String, // "function"
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSchema {
    pub r#type: String, // "function"
    pub function: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// 上下文窗口（tokens），0 = 未设置（不裁剪历史）
    pub context_window: u64,
    /// 最大输出 tokens，0 = 未设置（不传给上游）
    pub max_tokens: u64,
    /// 模型是否支持图片输入
    pub vision: bool,
}

/// 一次 LLM 调用的 token 用量（记账用）。
/// `prompt_tokens` / `total_tokens` 为上游原始值（缓存命中部分仍计入，占满上下文窗口）；
/// `cache_read_tokens` / `cache_write_tokens` 为缓存部分，前端展示「输入实收」时扣除。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    /// 命中缓存的输入 tokens（复用已缓存前缀，计费便宜）
    pub cache_read_tokens: u64,
    /// 新写入缓存的输入 tokens
    pub cache_write_tokens: u64,
}

impl TokenUsage {
    /// 输入实收 tokens = prompt_tokens - 缓存读 - 缓存写（对齐 octopus 的口径）。
    /// 缓存字段缺失或超过 prompt 时安全归零，不会下溢。
    pub fn prompt_tokens_billed(&self) -> u64 {
        self.prompt_tokens
            .saturating_sub(self.cache_read_tokens.saturating_add(self.cache_write_tokens))
    }
}

/// 非流式调用的完整返回：消息 + 用量 + 结束原因。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatReply {
    pub message: ChatMessage,
    pub usage: Option<TokenUsage>,
    pub finish_reason: Option<String>,
}

// ---------------------------------------------------------------------------
// 错误分类（保持原有语义）
// ---------------------------------------------------------------------------

/// LLM 调用错误分类：
/// - 可重试：Network / Timeout / RateLimit / Server
/// - 不可重试：Overflow（上层应走上下文压缩恢复）、Auth、Parse、Upstream
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("请求超时: {0}")]
    Timeout(String),
    #[error("网络错误: {0}")]
    Network(String),
    #[error("请求频率受限(429): {0}")]
    RateLimit(String),
    #[error("认证失败(401/403): {0}")]
    Auth(String),
    #[error("上下文溢出: {0}")]
    Overflow(String),
    #[error("上游服务错误(5xx): {0}")]
    Server(String),
    #[error("解析响应失败: {0}")]
    Parse(String),
    #[error("上游返回错误: {0}")]
    Upstream(String),
}

impl LlmError {
    /// 是否可自动重试（Network/Timeout/RateLimit/Server）。
    /// Overflow 不在此列：上层应触发上下文压缩后重试，而非盲目重发同样报文。
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            LlmError::Network(_) | LlmError::Timeout(_) | LlmError::RateLimit(_) | LlmError::Server(_)
        )
    }
}

/// 上下文溢出关键词（小写匹配；覆盖常见中转站的报错措辞）。
const OVERFLOW_MARKERS: [&str; 5] = [
    "context length",
    "maximum context",
    "context window",
    "context_window",
    "too many tokens",
];

fn is_context_overflow(body: &str) -> bool {
    let lower = body.to_lowercase();
    OVERFLOW_MARKERS.iter().any(|m| lower.contains(m))
}

/// 把 async-openai 错误映射为本层分类。
/// - 网络/超时（reqwest 传输层）→ Timeout/Network
/// - 429 → RateLimit；401/403 → Auth；5xx → Server
/// - 400 且命中溢出关键词 → Overflow（供上层触发压缩恢复）
/// - 其余 → Upstream
fn map_openai_error(e: async_openai::error::OpenAIError) -> LlmError {
    use async_openai::error::OpenAIError;
    let msg = e.to_string();
    match e {
        OpenAIError::Reqwest(e) => {
            if e.is_timeout() {
                LlmError::Timeout(msg)
            } else {
                LlmError::Network(msg)
            }
        }
        OpenAIError::StreamError(_) => LlmError::Parse(msg),
        OpenAIError::JSONDeserialize(..) => LlmError::Parse(msg),
        OpenAIError::InvalidArgument(s) => LlmError::Upstream(format!("无效参数: {s}")),
        OpenAIError::ApiError(resp) => {
            let status = resp.status_code;
            let detail = format!(
                "{status}: {}",
                truncate(&resp.api_error.to_string(), 500)
            );
            match status.as_u16() {
                401 | 403 => LlmError::Auth(detail),
                429 => LlmError::RateLimit(detail),
                500..=599 => LlmError::Server(detail),
                400 if is_context_overflow(&detail) => LlmError::Overflow(detail),
                _ => LlmError::Upstream(detail),
            }
        }
        OpenAIError::FileReadError(e) => LlmError::Network(format!("文件读取失败: {e}")),
        OpenAIError::FileSaveError(e) => LlmError::Network(format!("文件保存失败: {e}")),
    }
}

// ---------------------------------------------------------------------------
// HTTP 客户端与 OpenAI 客户端构造
// ---------------------------------------------------------------------------

/// 连接超时（秒）
const CONNECT_TIMEOUT_SECS: u64 = 10;
/// 非流式请求整体超时（秒）；流式请求不设整体超时
const REQUEST_TIMEOUT_SECS: u64 = 300;

/// 构建统一使用的 HTTP 客户端：连接超时 10s，不设整体超时。
/// 整体超时按请求类型区分：非流式在每次请求上附加 300s（见 `chat_full`），
/// 流式请求则不设整体超时（SSE 长连接，靠 idle 读超时之外的手段兜底）。
/// 返回 reqwest::Client 以复用 async-openai 的 `Client::build(http_client, config)`。
pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .build()
        .expect("构建 HTTP 客户端失败")
}

/// 构建 async-openai 客户端（指向任意 OpenAI 兼容 baseUrl，如 `http://127.0.0.1:3099/v1`）。
pub fn build_openai_client(
    http: &reqwest::Client,
    cfg: &LlmConfig,
) -> async_openai::Client<async_openai::config::OpenAIConfig> {
    let config = async_openai::config::OpenAIConfig::new()
        .with_api_base(cfg.base_url.trim_end_matches('/').to_string())
        .with_api_key(cfg.api_key.clone());
    async_openai::Client::build(http.clone(), config)
}

// ---------------------------------------------------------------------------
// 消息与请求转换（ChatMessage ↔ async-openai 类型）
// ---------------------------------------------------------------------------

/// 把本层 ChatMessage 转换为 async-openai 的请求消息（serde tagged enum）。
/// 支持 role: system/user/assistant/tool；其余角色跳过（调用方保证合法）。
fn to_openai_message(m: &ChatMessage) -> Option<ChatCompletionRequestMessage> {
    match m.role.as_str() {
        "system" => Some(ChatCompletionRequestMessage::System(
            ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(
                    m.content.clone().unwrap_or_default(),
                ),
                name: None,
            },
        )),
        "user" => Some(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(
                    m.content.clone().unwrap_or_default(),
                ),
                name: None,
            },
        )),
        "assistant" => {
            let tool_calls = m.tool_calls.as_ref().map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| {
                        if c.function.name.is_empty() {
                            return None;
                        }
                        Some(async_openai::types::chat::ChatCompletionMessageToolCalls::Function(
                            ChatCompletionMessageToolCall {
                                id: c.id.clone(),
                                function: FunctionCall {
                                    name: c.function.name.clone(),
                                    arguments: c.function.arguments.clone(),
                                },
                            },
                        ))
                    })
                    .collect::<Vec<_>>()
            });
            let content = m
                .content
                .clone()
                .map(ChatCompletionRequestAssistantMessageContent::Text);
            Some(ChatCompletionRequestMessage::Assistant(
                ChatCompletionRequestAssistantMessage {
                    content,
                    refusal: None,
                    name: None,
                    audio: None,
                    tool_calls,
                    // deprecated：旧版 function_call 字段，保持 None 使序列化时不发送该键
                    #[allow(deprecated)]
                    function_call: None,
                },
            ))
        }
        "tool" => {
            let Some(call_id) = m.tool_call_id.clone() else {
                tracing::warn!("tool 消息缺少 tool_call_id，已跳过该消息（上游会拒绝无 id 的 tool 结果）");
                return None;
            };
            Some(ChatCompletionRequestMessage::Tool(
                ChatCompletionRequestToolMessage {
                    content: ChatCompletionRequestToolMessageContent::Text(
                        m.content.clone().unwrap_or_default(),
                    ),
                    tool_call_id: call_id,
                },
            ))
        }
        other => {
            tracing::warn!(role = other, "转换消息时遇到未知 role，已跳过");
            None
        }
    }
}

/// 把本层 ToolSchema 转换为 async-openai 的 tools 条目。
fn to_openai_tool(schema: &ToolSchema) -> ChatCompletionTools {
    let name = schema
        .function
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let description = schema
        .function
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let parameters = schema.function.get("parameters").cloned();
    ChatCompletionTools::Function(ChatCompletionTool {
        function: FunctionObject {
            name,
            description,
            parameters,
            strict: None,
        },
    })
}

/// 组装请求体（流式时附带 stream/stream_options）。
/// 使用 deprecated 的 `max_tokens` 字段（0.42 推荐 max_completion_tokens），
/// 但本网关（deepseek 兼容层）实测只识别前者，换后有兼容风险，故保留。
#[allow(deprecated)]
fn build_request(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
) -> Result<CreateChatCompletionRequest, LlmError> {
    let msgs: Vec<ChatCompletionRequestMessage> =
        messages.iter().filter_map(to_openai_message).collect();
    let openai_tools: Vec<ChatCompletionTools> = tools.iter().map(to_openai_tool).collect();
    let mut request = CreateChatCompletionRequest {
        model: cfg.model.clone(),
        messages: msgs,
        tools: (!openai_tools.is_empty()).then_some(openai_tools),
        ..Default::default()
    };
    if cfg.max_tokens > 0 {
        let mt = cfg.max_tokens.min(u32::MAX as u64) as u32;
        request.max_tokens = Some(mt);
    }
    if stream {
        request.stream = Some(true);
        request.stream_options = Some(ChatCompletionStreamOptions {
            include_usage: Some(true),
            include_obfuscation: None,
        });
    }
    Ok(request)
}

// ---------------------------------------------------------------------------
// 非流式调用
// ---------------------------------------------------------------------------

/// 调用 OpenAI 兼容接口（非流式），返回 assistant 消息（兼容旧签名）。
pub async fn chat(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatMessage, LlmError> {
    let reply = chat_full(client, cfg, messages, tools).await?;
    Ok(reply.message)
}

/// 非流式调用的完整版：返回 message + usage + finish_reason。
/// 每次调用记录 tracing::info 日志（模型、消息数、估算 tokens、耗时、finish_reason、usage）。
/// async-openai 无 per-request 超时，这里用 tokio::time::timeout 恢复原 reqwest 300s 语义。
pub async fn chat_full(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatReply, LlmError> {
    let started = Instant::now();
    let request = build_request(cfg, messages, tools, false)?;
    let openai = build_openai_client(client, cfg);
    let resp: CreateChatCompletionResponse = tokio::time::timeout(
        Duration::from_secs(REQUEST_TIMEOUT_SECS),
        openai.chat().create(request),
    )
    .await
    .map_err(|_| LlmError::Timeout(format!("非流式请求超过 {REQUEST_TIMEOUT_SECS}s 未完成")))?
    .map_err(map_openai_error)?;
    let reply = reply_from_response(resp);
    tracing::info!(
        model = %cfg.model,
        messages = messages.len(),
        est_tokens = estimate_tokens(messages),
        elapsed_ms = started.elapsed().as_millis() as u64,
        finish_reason = reply.finish_reason.as_deref().unwrap_or("none"),
        prompt_tokens = reply.usage.map(|u| u.prompt_tokens).unwrap_or(0),
        completion_tokens = reply.usage.map(|u| u.completion_tokens).unwrap_or(0),
        "LLM 调用完成"
    );
    Ok(reply)
}

/// 把 async-openai 非流式响应转为本层 ChatReply。
fn reply_from_response(resp: CreateChatCompletionResponse) -> ChatReply {
    let choice = resp.choices.into_iter().next();
    let message = choice
        .as_ref()
        .map(|c| ChatMessage {
            role: "assistant".into(),
            content: c.message.content.clone(),
            tool_calls: c
                .message
                .tool_calls
                .as_ref()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|c| match c {
                            async_openai::types::chat::ChatCompletionMessageToolCalls::Function(f) => {
                                Some(ToolCall {
                                    id: f.id.clone(),
                                    r#type: "function".into(),
                                    function: ToolCallFunction {
                                        name: f.function.name.clone(),
                                        arguments: f.function.arguments.clone(),
                                    },
                                })
                            }
                            _ => None,
                        })
                        .collect()
                })
                .filter(|calls: &Vec<ToolCall>| !calls.is_empty()),
            tool_call_id: None,
        })
        .unwrap_or_else(|| ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
        });
    ChatReply {
        message,
        usage: resp.usage.map(Into::into),
        finish_reason: choice
            .as_ref()
            .and_then(|c| c.finish_reason.as_ref())
            .map(finish_reason_str),
    }
}

/// 把 async-openai 的 finish_reason 枚举转为 snake_case 字符串。
/// 流式路径用宽松结构（字符串直取），仅非流式响应在此转换。
fn finish_reason_str(r: &async_openai::types::chat::FinishReason) -> String {
    match r {
        async_openai::types::chat::FinishReason::Stop => "stop".into(),
        async_openai::types::chat::FinishReason::Length => "length".into(),
        async_openai::types::chat::FinishReason::ToolCalls => "tool_calls".into(),
        async_openai::types::chat::FinishReason::ContentFilter => "content_filter".into(),
        async_openai::types::chat::FinishReason::FunctionCall => "function_call".into(),
    }
}

/// 带重试的非流式调用：max_retries=3、base_delay_ms=2000，
/// 指数退避（2s/4s/8s）+ ±20% 随机抖动；仅对 `is_retryable()` 的错误重试。
pub async fn chat_with_retry(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatReply, LlmError> {
    let mut attempts_done = 0u32;
    loop {
        match chat_full(client, cfg, messages, tools).await {
            Ok(reply) => {
                if attempts_done > 0 {
                    tracing::info!(attempts = attempts_done + 1, model = %cfg.model, "LLM 重试成功");
                }
                return Ok(reply);
            }
            Err(e) if e.is_retryable() && attempts_done < MAX_RETRIES => {
                let delay = backoff_delay(attempts_done);
                tracing::warn!(
                    attempt = attempts_done + 1,
                    max_retries = MAX_RETRIES,
                    delay_ms = delay.as_millis() as u64,
                    error = %e,
                    "LLM 调用失败，准备重试"
                );
                tokio::time::sleep(delay).await;
                attempts_done += 1;
            }
            Err(e) => {
                tracing::error!(
                    attempts = attempts_done + 1,
                    model = %cfg.model,
                    error = %e,
                    "LLM 调用最终失败"
                );
                return Err(e);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 重试参数与退避
// ---------------------------------------------------------------------------

/// 最大重试次数（不含首次调用）
const MAX_RETRIES: u32 = 3;
/// 退避基准延迟（毫秒），指数 2^n：2s → 4s → 8s
const BASE_DELAY_MS: u64 = 2_000;

/// 计算第 attempt 次（0 起）重试前的退避时长：base * 2^attempt，附 ±20% 随机抖动。
/// 无 rand 依赖，用时钟纳秒做抖动源（对退避而言足够随机）。
fn backoff_delay(attempt: u32) -> Duration {
    let base = BASE_DELAY_MS.saturating_mul(1u64 << attempt.min(16));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as i64)
        .unwrap_or(0);
    let pct = nanos % 41 - 20; // -20..=20
    let ms = ((base as i64) * (100 + pct) / 100).max(1);
    Duration::from_millis(ms as u64)
}

/// 粗略估算一轮消息的 token 数（字符数/2 + 每条固定开销），仅用于日志。
fn estimate_tokens(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .map(|m| {
            let mut chars = 4u64;
            if let Some(c) = &m.content {
                chars += c.chars().count() as u64;
            }
            if let Some(calls) = &m.tool_calls {
                for c in calls {
                    chars += (c.function.name.len() + c.function.arguments.len()) as u64;
                }
            }
            chars / 2
        })
        .sum()
}

// ---------------------------------------------------------------------------
// 流式调用（SSE，经 mpsc 通道投递事件）
// ---------------------------------------------------------------------------

/// 流式事件。典型序列（对齐 pi 的统一事件模型）：
/// `Delta`/`ToolCallDelta` 交错 → `FinishReason` → `Usage`（可选）→ `Done`；
/// 任何时刻可能出现 `Err(LlmError)` 事件，其后通道关闭。
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// 文本增量（delta.content）
    Delta { text: String },
    /// 工具调用增量：index 标识第几个调用（OpenAI 分片格式），
    /// id / name 只在首个分片出现（也可能为 None），arguments 为分片参数文本，
    /// 消费方需按 index 累积 arguments 分片还原完整 JSON。
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    /// 结束原因（"stop" / "tool_calls" / "length" ...）
    FinishReason { reason: String },
    /// token 用量（任何 chunk 中出现即捕获）
    Usage(TokenUsage),
    /// 流结束（SSE "[DONE]"）
    Done,
}

/// SSE 解析后的流式事件通道类型。
pub type StreamReceiver = tokio::sync::mpsc::Receiver<Result<StreamEvent, LlmError>>;

// ---------------------------------------------------------------------------
// 宽松流式 chunk 结构（byot 自定义响应类型）
// ---------------------------------------------------------------------------
//
// 背景：async-openai 默认流 chunk 的 `finish_reason` 是严格枚举，反序列化时
// 拒绝未知/空串值（如本地网关在非结束 chunk 发 `"finish_reason":""`，
// 标准 OpenAI 是省略该字段）。为兼容此类真实网关行为，定义下述宽松结构：
// - `finish_reason` 用 `Option<String>`，空串/任意串都能解析，折叠时过滤空串；
// - `tool_calls` 的 id/name 为 Option，空串由上层过滤；
// - 兼容旧版非标准格式 `choices[].message.tool_calls` 与 `delta.function_call`
//   （部分中转站仍发这些格式，llm.rs 旧版曾为此提供容错）。

/// byot 流式 chunk：顶层与 OpenAI 官方结构一致，字段全部可空容忍。
#[derive(Debug, Clone, serde::Deserialize)]
struct LooseStreamChunk {
    #[serde(default)]
    choices: Vec<LooseChoice>,
    #[serde(default)]
    usage: Option<CompletionUsage>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct LooseChoice {
    #[serde(default)]
    delta: LooseDelta,
    /// 非标准但常见的兼容格式：完整工具调用放在 choice.message（非 delta）。
    #[serde(default)]
    message: Option<LooseMessage>,
    /// 宽松字符串：容忍 "" / 未知值；"tool_calls"/"stop"/"length" 由上层识别。
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LooseDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<LooseToolCall>>,
    /// 兼容旧版 OpenAI function_call 流式格式。
    #[serde(default)]
    function_call: Option<LooseFunctionCall>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LooseMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<LooseToolCall>>,
    #[serde(default)]
    function_call: Option<LooseFunctionCall>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LooseToolCall {
    /// 分片序号；个别实现缺失时按数组位置兜底
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<LooseFunction>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LooseFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LooseFunctionCall {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// 把一个宽松 chunk 转为 0..n 个本层事件（先 content/tool_calls 增量，再 finish_reason，最后 usage）。
/// 非标准 `message` 字段与 `delta.function_call` 统一折叠到 standard 事件流。
fn chunk_to_events(chunk: LooseStreamChunk) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for choice in &chunk.choices {
        // 1) delta 内容增量
        if let Some(text) = &choice.delta.content {
            if !text.is_empty() {
                events.push(StreamEvent::Delta { text: text.clone() });
            }
        }
        if let Some(tool_calls) = &choice.delta.tool_calls {
            for tc in tool_calls {
                events.push(StreamEvent::ToolCallDelta {
                    index: tc.index.unwrap_or(0),
                    id: tc.id.clone().filter(|s| !s.is_empty()),
                    name: tc
                        .function
                        .as_ref()
                        .and_then(|f| f.name.clone())
                        .filter(|s| !s.is_empty()),
                    arguments_delta: tc
                        .function
                        .as_ref()
                        .and_then(|f| f.arguments.clone())
                        .unwrap_or_default(),
                });
            }
        }
        // 兼容旧版 delta.function_call
        if let Some(fc) = &choice.delta.function_call {
            events.push(StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: fc.name.clone().filter(|s| !s.is_empty()),
                arguments_delta: fc.arguments.clone().unwrap_or_default(),
            });
        }
        // 2) 非标准 choices[].message.*（完整工具调用放在 message 而非 delta）
        if let Some(message) = &choice.message {
            if let Some(text) = &message.content {
                if !text.is_empty() {
                    events.push(StreamEvent::Delta { text: text.clone() });
                }
            }
            if let Some(tool_calls) = &message.tool_calls {
                for tc in tool_calls {
                    events.push(StreamEvent::ToolCallDelta {
                        index: tc.index.unwrap_or(0),
                        id: tc.id.clone().filter(|s| !s.is_empty()),
                        name: tc
                            .function
                            .as_ref()
                            .and_then(|f| f.name.clone())
                            .filter(|s| !s.is_empty()),
                        arguments_delta: tc
                            .function
                            .as_ref()
                            .and_then(|f| f.arguments.clone())
                            .unwrap_or_default(),
                    });
                }
            }
            if let Some(fc) = &message.function_call {
                events.push(StreamEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: fc.name.clone().filter(|s| !s.is_empty()),
                    arguments_delta: fc.arguments.clone().unwrap_or_default(),
                });
            }
        }
        // 3) finish_reason：宽松字符串，过滤空串
        if let Some(reason) = &choice.finish_reason {
            if !reason.is_empty() {
                events.push(StreamEvent::FinishReason { reason: reason.clone() });
            }
        }
    }
    if let Some(usage) = chunk.usage {
        events.push(StreamEvent::Usage(usage.into()));
    }
    events
}

/// 发起流式调用（单次，不重试）。
/// 立即返回 `Err` 表示建立请求即失败（含非 2xx 状态，已分类）；
/// 成功则返回事件通道，SSE 在后台任务中解析并投递事件。
/// 流式请求不设整体超时。
///
/// 使用 async-openai 的 byot 接口：传输/SSE/重试由库负责，
/// 响应类型用宽松自定义结构 `LooseStreamChunk`（见下），
/// 兼容本地网关的非标准行为（如非结束 chunk 发 `finish_reason: ""`）。
pub async fn chat_stream(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let request = build_request(cfg, messages, tools, true)?;
    let openai = build_openai_client(client, cfg);
    let stream = openai
        .chat()
        .create_stream_byot::<CreateChatCompletionRequest, LooseStreamChunk>(request)
        .await
        .map_err(map_openai_error)?;
    Ok(spawn_stream_reader(stream))
}

/// 带重试的流式调用：连接阶段（含非 2xx 状态）失败且可重试时，
/// 按 2s/4s/8s 指数退避 + ±20% 抖动重试，重试期间 tracing::warn 记录。
/// 注意：一旦进入事件投递阶段（2xx 已建立）不再自动重试——
/// 中途出错的部分事件已投递给消费方，重发会导致重复内容，错误原样透传由上层决策。
pub async fn chat_stream_with_retry(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let started = Instant::now();
    let mut attempts_done = 0u32;
    loop {
        match chat_stream(client, cfg, messages, tools).await {
            Ok(rx) => {
                if attempts_done > 0 {
                    tracing::info!(
                        attempts = attempts_done + 1,
                        model = %cfg.model,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "LLM 流式请求重试成功"
                    );
                }
                tracing::info!(
                    model = %cfg.model,
                    messages = messages.len(),
                    est_tokens = estimate_tokens(messages),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "LLM 流式调用已建立（usage/finish_reason 见事件流）"
                );
                return Ok(rx);
            }
            Err(e) if e.is_retryable() && attempts_done < MAX_RETRIES => {
                let delay = backoff_delay(attempts_done);
                tracing::warn!(
                    attempt = attempts_done + 1,
                    max_retries = MAX_RETRIES,
                    delay_ms = delay.as_millis() as u64,
                    error = %e,
                    "LLM 流式请求失败，准备重试"
                );
                tokio::time::sleep(delay).await;
                attempts_done += 1;
            }
            Err(e) => {
                tracing::error!(
                    attempts = attempts_done + 1,
                    model = %cfg.model,
                    error = %e,
                    "LLM 流式请求最终失败"
                );
                return Err(e);
            }
        }
    }
}

/// 启动后台任务消费 async-openai 流并向 mpsc 通道投递事件。
/// 每个 chunk 转为一个或多个 StreamEvent；读到 `Err` 或通道关闭即退出。
fn spawn_stream_reader(
    stream: async_openai::types::stream::StreamResponse<LooseStreamChunk>,
) -> StreamReceiver {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        use futures_util::StreamExt;
        let mut stream = stream;
        loop {
            // 当上层丢弃 StreamReceiver（停止按钮/任务取消）时，关闭 tx 使本任务
            // 立即退出；退出 async-openai stream 会释放 reqwest response，真正中止 HTTP 请求。
            let next = tokio::select! {
                biased;
                _ = tx.closed() => return,
                item = stream.next() => item,
            };
            match next {
                Some(Ok(chunk)) => {
                    for ev in chunk_to_events(chunk) {
                        if tx.send(Ok(ev)).await.is_err() {
                            return; // 消费方已关闭，停止解析
                        }
                    }
                }
                Some(Err(e)) => {
                    let _ = tx.send(Err(map_openai_error(e))).await;
                    return;
                }
                None => {
                    let _ = tx.send(Ok(StreamEvent::Done)).await;
                    return;
                }
            }
        }
    });
    rx
}

// ---------------------------------------------------------------------------
// 流事件折叠
// ---------------------------------------------------------------------------

/// 把流事件折叠进累积状态：`message` 累积文本与 tool_calls 分片，
/// `usage` / `finish_reason` 记录最新值。供集成方在流式/非流式场景复用。
///
/// 典型用法：
/// ```text
/// let mut message = ChatMessage { role: "assistant".into(), content: None, tool_calls: None, tool_call_id: None };
/// let mut usage = None;
/// let mut finish_reason = None;
/// while let Some(ev) = rx.recv().await {
///     match ev { Ok(ev) => fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev), Err(e) => break }
/// }
/// ```
pub fn fold_stream_into(
    message: &mut ChatMessage,
    usage: &mut Option<TokenUsage>,
    finish_reason: &mut Option<String>,
    event: &StreamEvent,
) {
    match event {
        StreamEvent::Delta { text } => {
            message.content.get_or_insert_with(String::new).push_str(text);
        }
        StreamEvent::ToolCallDelta { index, id, name, arguments_delta } => {
            let calls = message.tool_calls.get_or_insert_with(Vec::new);
            while calls.len() <= *index {
                calls.push(ToolCall {
                    id: String::new(),
                    r#type: "function".into(),
                    function: ToolCallFunction { name: String::new(), arguments: String::new() },
                });
            }
            let call = &mut calls[*index];
            // 旧版 function_call 不带 id，补一个稳定 id；若后续分片提供真实 id，仍会覆盖它。
            if call.id.is_empty() {
                call.id = format!("call_{index}");
            }
            // 非首片分片里 id/name 常为省略；部分上游（网关）会显式发空字符串 "" 而非省略。
            // 空串必须视为缺失：否则会把首个分片已还原的工具名/ID 清空，导致工具分发时
            // name 为空报「未知工具」，工具永远调不起来。只有非空值才覆盖累积结果。
            // （chunk_to_events 已把空串过滤为 None，此处逻辑作为双保险保留）
            if let Some(i) = id {
                if !i.is_empty() {
                    call.id = i.clone();
                }
            }
            if let Some(n) = name {
                if !n.is_empty() {
                    call.function.name = n.clone();
                }
            }
            call.function.arguments.push_str(arguments_delta);
        }
        StreamEvent::Usage(u) => *usage = Some(*u),
        StreamEvent::FinishReason { reason } => *finish_reason = Some(reason.clone()),
        StreamEvent::Done => {}
    }
}

/// 便捷封装：消费整个事件通道，折叠为最终 `ChatReply`（message + usage + finish_reason）。
/// 遇到 `Err(LlmError)` 即提前返回该错误（此前已折叠的部分内容丢弃）。
pub async fn collect_stream(mut rx: StreamReceiver) -> Result<ChatReply, LlmError> {
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
    };
    let mut usage = None;
    let mut finish_reason = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(ev) => fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev),
            Err(e) => return Err(e),
        }
    }
    Ok(ChatReply { message, usage, finish_reason })
}

// ---------------------------------------------------------------------------
// usage 转换
// ---------------------------------------------------------------------------

impl From<CompletionUsage> for TokenUsage {
    fn from(u: CompletionUsage) -> Self {
        // 缓存读：OpenAI cached_tokens（prompt_tokens_details.cached_tokens）
        let cache_read = u
            .prompt_tokens_details
            .as_ref()
            .and_then(|d| d.cached_tokens)
            .unwrap_or(0) as u64;
        // 缓存写：OpenAI prompt_tokens_details.cache_write_tokens
        let cache_write = u
            .prompt_tokens_details
            .as_ref()
            .and_then(|d| d.cache_write_tokens)
            .unwrap_or(0)
            .max(0) as u64;
        let total = if u.total_tokens > 0 {
            u.total_tokens as u64
        } else {
            u.prompt_tokens as u64 + u.completion_tokens as u64
        };
        TokenUsage {
            prompt_tokens: u.prompt_tokens as u64,
            completion_tokens: u.completion_tokens as u64,
            total_tokens: total,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
        }
    }
}

// ---------------------------------------------------------------------------
// 工具函数
// ---------------------------------------------------------------------------

/// 按字符数截断（不切断 UTF-8 多字节字符）。
fn truncate(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

// ---------------------------------------------------------------------------
// 单元测试（纯函数，不依赖网络）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use async_openai::types::chat::{ChatCompletionMessageToolCalls, PromptTokensDetails};

    /// 折叠一组流事件，返回累积消息（测试辅助）。
    fn fold_events(events: Vec<StreamEvent>) -> (ChatMessage, Option<TokenUsage>, Option<String>) {
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
        };
        let mut usage = None;
        let mut finish_reason = None;
        for ev in events {
            fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
        }
        (message, usage, finish_reason)
    }

    #[test]
    fn 折叠还原完整消息与用量() {
        let events = vec![
            StreamEvent::Delta { text: "让我".into() },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("read_file".into()),
                arguments_delta: r#"{"path":""#.into(), // = {"path":"  （引号分两片拼）
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_delta: r#"a.rs"}"#.into(), // = a.rs"}
            },
            StreamEvent::FinishReason { reason: "tool_calls".into() },
            StreamEvent::Usage(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
            StreamEvent::Done,
        ];
        let (msg, usage, finish_reason) = fold_events(events);
        assert_eq!(msg.content.as_deref(), Some("让我"));
        let calls = msg.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].function.name, "read_file");
        assert_eq!(calls[0].function.arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(usage.unwrap().total_tokens, 120);
    }

    /// 回归：部分上游（网关）在工具调用的后续分片里用**空字符串**而不是省略
    /// 来表示缺失的 id/name（如 sensenova 经 octopus 网关的流式响应）。
    /// 空串必须视为缺失——否则会用 "" 覆盖首个分片已还原的工具名/ID，
    /// 最终 name 为空导致分发报「未知工具: 」，工具永远无法调用。
    #[test]
    fn 空字符串分片不覆盖已累积的工具名与id() {
        let events = vec![
            // 首片：携带真实 id/name
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_abc".into()),
                name: Some("list_dir".into()),
                arguments_delta: r#"{"#.into(),
            },
            // 后续分片：id/name 为空字符串（网关常见行为），arguments 续传
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("".into()),
                name: Some("".into()),
                arguments_delta: r#""path": ""}"#.into(),
            },
            StreamEvent::FinishReason { reason: "tool_calls".into() },
            StreamEvent::Done,
        ];
        let (msg, _usage, finish_reason) = fold_events(events);
        let calls = msg.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        // name/id 必须保留首片还原的真实值，不被空串覆盖
        assert_eq!(calls[0].id, "call_abc");
        assert_eq!(calls[0].function.name, "list_dir");
        // arguments 两个分片拼接完整
        assert_eq!(calls[0].function.arguments, r#"{"path": ""}"#);
        assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn usage缺total时自动补全() {
        let u = CompletionUsage {
            prompt_tokens: 7,
            completion_tokens: 3,
            total_tokens: 0,
            prompt_tokens_details: None,
            completion_tokens_details: None,
        };
        let t: TokenUsage = u.into();
        assert_eq!(t.prompt_tokens, 7);
        assert_eq!(t.completion_tokens, 3);
        assert_eq!(t.total_tokens, 10);
        assert_eq!(t.cache_read_tokens, 0);
        assert_eq!(t.prompt_tokens_billed(), 7);
    }

    #[test]
    fn usage缓存字段解析() {
        // OpenAI 风格：prompt_tokens_details.cached_tokens
        let u = CompletionUsage {
            prompt_tokens: 100,
            completion_tokens: 5,
            total_tokens: 105,
            prompt_tokens_details: Some(PromptTokensDetails {
                audio_tokens: None,
                cached_tokens: Some(80),
                text_tokens: None,
                image_tokens: None,
                cache_write_tokens: None,
            }),
            completion_tokens_details: None,
        };
        let t: TokenUsage = u.into();
        assert_eq!(t.prompt_tokens, 100);
        assert_eq!(t.cache_read_tokens, 80);
        // 输入实收 = 100 - 80 = 20
        assert_eq!(t.prompt_tokens_billed(), 20);
    }

    #[test]
    fn 错误可重试性分类() {
        assert!(LlmError::Network("x".into()).is_retryable());
        assert!(LlmError::Timeout("x".into()).is_retryable());
        assert!(LlmError::RateLimit("x".into()).is_retryable());
        assert!(LlmError::Server("x".into()).is_retryable());
        assert!(!LlmError::Overflow("x".into()).is_retryable());
        assert!(!LlmError::Auth("x".into()).is_retryable());
        assert!(!LlmError::Parse("x".into()).is_retryable());
        assert!(!LlmError::Upstream("x".into()).is_retryable());
    }

    #[test]
    fn 溢出识别() {
        assert!(is_context_overflow("This model's maximum context length is 8192 tokens"));
        assert!(is_context_overflow("please reduce the context length"));
        assert!(is_context_overflow("too many tokens in prompt"));
        assert!(!is_context_overflow("invalid parameter"));
    }

    #[test]
    fn 退避时长指数增长且带抖动() {
        let d0 = backoff_delay(0);
        let d1 = backoff_delay(1);
        let d2 = backoff_delay(2);
        // 2s/4s/8s 基准 ±20%
        assert!(d0.as_millis() >= 1600 && d0.as_millis() <= 2400, "d0={d0:?}");
        assert!(d1.as_millis() >= 3200 && d1.as_millis() <= 4800, "d1={d1:?}");
        assert!(d2.as_millis() >= 6400 && d2.as_millis() <= 9600, "d2={d2:?}");
    }

    #[test]
    fn 消息转换_各角色() {
        // system
        let m = to_openai_message(&ChatMessage {
            role: "system".into(),
            content: Some("你是助手".into()),
            tool_calls: None,
            tool_call_id: None,
        });
        assert!(matches!(m, Some(ChatCompletionRequestMessage::System(_))));

        // user
        let m = to_openai_message(&ChatMessage {
            role: "user".into(),
            content: Some("你好".into()),
            tool_calls: None,
            tool_call_id: None,
        });
        assert!(matches!(m, Some(ChatCompletionRequestMessage::User(_))));

        // assistant with tool_calls
        let m = to_openai_message(&ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![ToolCall {
                id: "call_1".into(),
                r#type: "function".into(),
                function: ToolCallFunction {
                    name: "read_file".into(),
                    arguments: r#"{"path":"a.rs"}"#.into(),
                },
            }]),
            tool_call_id: None,
        });
        match m {
            Some(ChatCompletionRequestMessage::Assistant(a)) => {
                let calls = a.tool_calls.unwrap();
                assert_eq!(calls.len(), 1);
                match &calls[0] {
                    ChatCompletionMessageToolCalls::Function(f) => {
                        assert_eq!(f.id, "call_1");
                        assert_eq!(f.function.name, "read_file");
                    }
                    _ => panic!("应为 Function 工具调用"),
                }
            }
            other => panic!("应转换为 Assistant 消息: {other:?}"),
        }

        // tool
        let m = to_openai_message(&ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: Some("call_1".into()),
        });
        assert!(matches!(m, Some(ChatCompletionRequestMessage::Tool(_))));

        // tool 无 call_id → None（上游会拒绝无 id 的 tool 结果）
        let m = to_openai_message(&ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: None,
        });
        assert!(m.is_none());
    }

    #[test]
    fn 工具schema转换() {
        let schema = ToolSchema {
            r#type: "function".into(),
            function: serde_json::json!({
                "name": "read_file",
                "description": "读取文件",
                "parameters": {"type": "object", "properties": {}},
            }),
        };
        let t = to_openai_tool(&schema);
        match t {
            ChatCompletionTools::Function(f) => {
                assert_eq!(f.function.name, "read_file");
                assert_eq!(f.function.description.as_deref(), Some("读取文件"));
                assert!(f.function.parameters.is_some());
            }
            other => panic!("应转换为 Function 工具: {other:?}"),
        }
    }

    #[test]
    fn 请求构造_流式与工具() {        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1".into(),
            api_key: "root".into(),
            model: "deepseek-v4-flash".into(),
            context_window: 300_000,
            max_tokens: 128_000,
            vision: false,
        };
        let messages = vec![
            ChatMessage {
                role: "user".into(),
                content: Some("hi".into()),
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "assistant".into(),
                content: None,
                tool_calls: Some(vec![ToolCall {
                    id: "c1".into(),
                    r#type: "function".into(),
                    function: ToolCallFunction {
                        name: "bash".into(),
                        arguments: "{}".into(),
                    },
                }]),
                tool_call_id: None,
            },
            ChatMessage {
                role: "tool".into(),
                content: Some("done".into()),
                tool_calls: None,
                tool_call_id: Some("c1".into()),
            },
        ];
        let tools = vec![ToolSchema {
            r#type: "function".into(),
            function: serde_json::json!({"name": "bash", "parameters": {"type": "object"}}),
        }];
        let req = build_request(&cfg, &messages, &tools, true).unwrap();
        assert_eq!(req.model, "deepseek-v4-flash");
        assert_eq!(req.stream, Some(true));
        assert_eq!(req.stream_options.as_ref().unwrap().include_usage, Some(true));
        assert_eq!(req.max_tokens, Some(128_000));
        assert_eq!(req.messages.len(), 3);
        assert_eq!(req.tools.as_ref().unwrap().len(), 1);
        // 非流式：stream 保持 None，max_tokens 仍生效
        let req2 = build_request(&cfg, &messages, &tools, false).unwrap();
        assert_eq!(req2.stream, None);
        assert_eq!(req2.max_tokens, Some(128_000));
    }

    /// 端到端验证（需本地网关 127.0.0.1:3099 在线）：
    /// 用 async-openai 实现发起流式工具调用，验证 chunk→事件→折叠全链路，
    /// 重点：空串分片不覆盖已累积 name/id。运行：cargo test -- --ignored 流式端到端
    #[tokio::test]
    #[ignore = "需要本地网关 127.0.0.1:3099 在线，手动运行"]
    async fn 流式端到端_真实网关工具调用() {
        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1".into(),
            api_key: "root".into(),
            model: "deepseek-v4-flash".into(),
            context_window: 300_000,
            max_tokens: 128_000,
            vision: false,
        };
        let client = build_client();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("用 get_weather 查一下北京天气，直接调用工具，不要多余的话。".into()),
            tool_calls: None,
            tool_call_id: None,
        }];
        let tools = vec![ToolSchema {
            r#type: "function".into(),
            function: serde_json::json!({
                "name": "get_weather",
                "description": "查询城市天气",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]},
            }),
        }];

        let mut rx = chat_stream(&client, &cfg, &messages, &tools).await.unwrap();
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
        };
        let mut usage = None;
        let mut finish_reason = None;
        let mut event_count = 0;
        while let Some(ev) = rx.recv().await {
            match ev {
                Ok(ev) => {
                    event_count += 1;
                    eprintln!("[{event_count}] {ev:?}");
                    fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
                }
                Err(e) => panic!("流错误: {e}"),
            }
        }
        assert!(event_count > 0, "未收到任何流事件");
        let calls = message.tool_calls.as_ref().expect("未收到 tool_calls");
        for c in calls {
            assert!(!c.id.is_empty(), "工具调用 id 为空（空串分片防御失效）: {c:?}");
            assert!(!c.function.name.is_empty(), "工具调用 name 为空（空串分片防御失效）: {c:?}");
            assert!(!c.function.arguments.is_empty(), "工具调用 arguments 为空: {c:?}");
        }
        eprintln!("折叠结果: content={:?} finish={:?} usage={:?}", message.content, finish_reason, usage);
    }
}
