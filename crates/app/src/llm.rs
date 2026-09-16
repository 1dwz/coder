//! OpenAI 兼容 `chat/completions` 自研客户端（reqwest + 手写 SSE）。
//!
//! 不依赖第三方 SDK：直接构造 HTTP 请求、按 SSE 规范切分事件、宽松解析流式 chunk。
//! 之所以自研而非用 async-openai：本项目网关（deepseek 兼容层）会发非标准字段
//! （非结束 chunk 带 `finish_reason:""`、工具调用后续分片用空串而非省略），
//! 用宽松结构直接解析比适配 SDK 的严格类型更简单，代码量也更小。
//!
//! 对外契约（供 agent / subagent / context 复用，保持稳定）：
//! - 类型：`ChatMessage` / `ToolCall` / `ToolCallFunction` / `ToolSchema` / `LlmConfig` /
//!   `ImagePart` / `TokenUsage` / `ChatReply` / `LlmError` / `StreamEvent`
//! - 调用：`chat_with_retry`（非流式）/ `chat_stream_with_retry`（流式，返回事件通道）
//! - 折叠：`fold_stream_into`（把事件流累积为最终消息）
//! - 构造：`build_client`（统一 reqwest 客户端）
//!
//! 事件流模型：`Delta` / `ToolCallDelta` 交错 → `FinishReason` → `Usage`（可选）→ `Done`。
//! 任何时刻可能出现 `Err(LlmError)`，出现后通道关闭。

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 对外数据类型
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
    /// 随消息附带的图片（仅 user 消息使用），以 base64 data URL 提交给多模态模型。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImagePart>,
}

/// 一张随消息发送的图片（base64 + MIME，不含 data URL 前缀）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImagePart {
    pub mime: String,
    pub data: String,
}

impl ImagePart {
    /// 组装成 OpenAI `image_url` 所需的 data URL。
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.data)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSchema {
    pub r#type: String, // "function"
    pub function: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmConfig {
    /// 网关根地址（不含 `/chat/completions`）
    pub base_url: String,
    /// 上游 API Key（`Authorization: Bearer <key>`）
    pub api_key: String,
    /// 模型名（请求体 `model` 字段）
    pub model: String,
    /// 上下文窗口（tokens），0 = 未设置（不裁剪历史）
    pub context_window: u64,
    /// 最大输出 tokens，0 = 未设置（不传给上游）
    pub max_tokens: u64,
    /// 模型是否支持图片输入
    pub vision: bool,
    /// 会话 id（随请求头发 `X-Session-Id`，空串表示不发）。上游中转按它做
    /// **会话粘性**：同一会话固定路由到同一渠道，前缀缓存才不会因换渠道而全部落空。
    #[serde(default)]
    pub session_id: String,
}

/// 一次 LLM 调用的 token 用量。
/// `prompt_tokens` / `total_tokens` 为上游原始值（含缓存命中部分）；缓存部分单列供前端扣除。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// 思考 token（reasoning 模型经顶层 `reasoning_tokens` 或
    /// `completion_tokens_details.reasoning_tokens` 返回）。缺失为 None；
    /// 序列化时省略，保持无 reasoning 路径与旧 payload 逐字节一致。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

impl TokenUsage {
    /// 输入实收 tokens = prompt_tokens - 缓存读 - 缓存写（缓存字段缺失/超限时安全归零）。
    pub fn prompt_tokens_billed(&self) -> u64 {
        self.prompt_tokens.saturating_sub(
            self.cache_read_tokens
                .saturating_add(self.cache_write_tokens),
        )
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
// 错误分类
// ---------------------------------------------------------------------------

/// 可重试：Network / Timeout / RateLimit / Server；
/// 不可重试：Overflow（上层走上下文压缩）、Auth、Parse、Upstream。
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("请求超时: {0}")]
    Timeout(String),
    #[error("网络错误: {0}")]
    Network(String),
    #[error("请求频率受限(429): {detail}")]
    RateLimit {
        /// 上游给出的建议等待时长（`Retry-After` 头，秒）；未提供则为 None。
        /// 重试循环用 `max(退避, retry_after)` 等待，避免在 provider 明确要求等待时
        /// 仍按固定 2s/4s/8s 重试而反复撞 429。
        retry_after: Option<u64>,
        detail: String,
    },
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
    /// 是否可自动重试。Overflow 不在此列：上层应先压缩再重试。
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            LlmError::Network(_)
                | LlmError::Timeout(_)
                | LlmError::RateLimit { .. }
                | LlmError::Server(_)
        )
    }

    /// 上游建议的等待时长（仅限流错误可能携带 `Retry-After`）。
    pub fn retry_after(&self) -> Option<u64> {
        match self {
            LlmError::RateLimit { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

/// 上下文溢出关键词（小写匹配，覆盖常见中转站措辞）。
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

/// 按 HTTP 状态与响应体把上游错误分类为 `LlmError`。
/// 400 且命中溢出关键词 → Overflow；401/403 → Auth；429 → RateLimit；5xx → Server；其余 Upstream。
/// `retry_after` 为 429 响应的 `Retry-After` 头解析值（秒），透传给限流错误。
fn classify_http_error(status: u16, body: &str, retry_after: Option<u64>) -> LlmError {
    // 片段会经错误文本落库进持久化上下文：先脱敏，避免网关在错误页回显的
    // Authorization / API key 随错误消息进入 DB 与后续每轮 LLM 请求。
    let detail = format!("{status}: {}", truncate(&redact_secrets(body), 500));
    match status {
        401 | 403 => LlmError::Auth(detail),
        429 => LlmError::RateLimit {
            retry_after,
            detail,
        },
        500..=599 => LlmError::Server(detail),
        400 if is_context_overflow(&detail) => LlmError::Overflow(detail),
        _ => LlmError::Upstream(detail),
    }
}

/// 解析 `Retry-After` 头：RFC 7231 允许「秒数」或「HTTP-date」。
/// 秒数直接返回；HTTP-date 换算为距 now 的秒数（过去时间返回 0）；无法解析返回 None。
fn parse_retry_after(v: &str, now_unix: u64) -> Option<u64> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    // 纯数字秒数（最常见）
    if let Ok(secs) = v.parse::<u64>() {
        return Some(secs);
    }
    // HTTP-date（如 "Wed, 21 Oct 2015 07:28:00 GMT"）
    let parsed = chrono::DateTime::parse_from_rfc2822(v)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(v))
        .ok()?;
    Some(parsed.timestamp().saturating_sub(now_unix as i64).max(0) as u64)
}

/// 传输层错误 → Timeout / Network。
fn classify_transport_error(e: &reqwest::Error) -> LlmError {
    if e.is_timeout() {
        LlmError::Timeout(e.to_string())
    } else {
        LlmError::Network(e.to_string())
    }
}

// ---------------------------------------------------------------------------
// HTTP 客户端
// ---------------------------------------------------------------------------

/// 连接超时（秒）
const CONNECT_TIMEOUT_SECS: u64 = 10;
/// 非流式请求整体超时（秒）
const REQUEST_TIMEOUT_SECS: u64 = 300;
/// 流式响应空闲超时（秒）：两次 chunk 之间的最大间隔。取 180s：推理模型在
/// 长思考阶段可能数十秒无 chunk，180s 足够宽容；同时保证上游挂起时 agent 循环
/// 不会永久卡在 rx.recv()（此前流式路径无任何总时长/空闲上限）。
const SSE_IDLE_TIMEOUT_SECS: u64 = 180;
/// SSE 事件通道容量。消费端（agent 循环）逐事件转发落库，秒级消费；64 足以吸收
/// 消费端单次 DB 写的抖动，满了即背压暂停 TCP 读，不需要更大缓冲。
const SSE_CHANNEL_CAPACITY: usize = 64;
/// 单个未完成 SSE 事件的字节上限（16 MiB）：超限判定上游异常并断流，
/// 防止不换行的畸形事件让缓冲区单调增长（内存有界）。
const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// 构建统一复用的 HTTP 客户端：连接超时 10s，不设整体超时（按请求类型另行控制）。
///
/// `build()` 只在 TLS 后端初始化失败或环境代理配置非法时返回 Err——这是启动期的
/// 配置错误，不是运行期错误。用 `expect` 会让 panic 现场远离真正的配置来源，
/// 故这里打印诊断后以非零码退出，让错误直接指向环境变量/代理设置。
pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .build()
        .unwrap_or_else(|e| {
            tracing::error!("构建 HTTP 客户端失败（请检查代理/TLS 环境变量）: {e}");
            std::process::exit(1);
        })
}

/// chat/completions 端点 URL（base_url 去尾斜杠 + 固定路径）。
fn endpoint(cfg: &LlmConfig) -> String {
    format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'))
}

/// 会话粘性请求头名。
///
/// 上游中转（如 octopus）用它把同一会话固定到同一渠道/账号；不发时中转只能按
/// 请求内容指纹推导会话，而内容前缀一变（裁剪历史、换模型、改 system）就换会话，
/// 于是换渠道 → 上游前缀缓存整段落空。
///
/// 取值即 `db::make_session_id` 的输出（32 字符，只含 `[0-9a-f-]`），天然是合法
/// HTTP header 值。
const HEADER_SESSION_ID: &str = "X-Session-Id";

/// 请求发出前统一装配请求头。
/// 空 `session_id` 表示「无会话上下文」（如标题生成），此时不发该头，
/// 保证单次调用的请求头与旧行为逐字节一致。
fn apply_headers(mut req: reqwest::RequestBuilder, cfg: &LlmConfig) -> reqwest::RequestBuilder {
    req = req.bearer_auth(&cfg.api_key);
    if !cfg.session_id.is_empty() {
        req = req.header(HEADER_SESSION_ID, &cfg.session_id);
    }
    req
}

// ---------------------------------------------------------------------------
// 请求构造（本层消息 → OpenAI 请求 JSON）
// ---------------------------------------------------------------------------

/// 把本层 ChatMessage 转为 OpenAI 请求消息对象；非法角色返回 None（跳过）。
fn message_to_json(m: &ChatMessage) -> Option<serde_json::Value> {
    let mut obj = serde_json::Map::new();
    obj.insert("role".into(), m.role.clone().into());
    match m.role.as_str() {
        "system" => {
            obj.insert(
                "content".into(),
                m.content.clone().unwrap_or_default().into(),
            );
        }
        "user" => {
            // 带图 → content 数组（text 块 + image_url 块）；无图 → 纯文本。
            let content = if m.images.is_empty() {
                m.content.clone().unwrap_or_default().into()
            } else {
                let mut parts: Vec<serde_json::Value> = Vec::new();
                if let Some(text) = m.content.as_ref().filter(|t| !t.is_empty()) {
                    parts.push(serde_json::json!({"type": "text", "text": text}));
                }
                for img in &m.images {
                    parts.push(serde_json::json!({
                        "type": "image_url",
                        "image_url": { "url": img.data_url() },
                    }));
                }
                serde_json::Value::Array(parts)
            };
            obj.insert("content".into(), content);
        }
        "assistant" => {
            if let Some(text) = &m.content {
                obj.insert("content".into(), text.clone().into());
            }
            if let Some(calls) = &m.tool_calls {
                let arr: Vec<serde_json::Value> = calls
                    .iter()
                    .filter(|c| !c.function.name.is_empty())
                    .map(|c| {
                        serde_json::json!({
                            "id": c.id,
                            "type": c.r#type,
                            "function": { "name": c.function.name, "arguments": c.function.arguments },
                        })
                    })
                    .collect();
                if !arr.is_empty() {
                    obj.insert("tool_calls".into(), serde_json::Value::Array(arr));
                }
            }
        }
        "tool" => {
            let Some(call_id) = m.tool_call_id.clone() else {
                tracing::warn!(
                    "tool 消息缺少 tool_call_id，已跳过（上游会拒绝无 id 的 tool 结果）"
                );
                return None;
            };
            obj.insert("role".into(), "tool".into());
            obj.insert(
                "content".into(),
                m.content.clone().unwrap_or_default().into(),
            );
            obj.insert("tool_call_id".into(), call_id.into());
        }
        other => {
            tracing::warn!(role = other, "转换消息时遇到未知 role，已跳过");
            return None;
        }
    }
    Some(serde_json::Value::Object(obj))
}

/// 组装请求体。使用 `max_tokens`（本网关 deepseek 兼容层只识别该字段）。
fn build_request(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
) -> serde_json::Value {
    let msgs: Vec<serde_json::Value> = messages.iter().filter_map(message_to_json).collect();
    let mut req = serde_json::json!({ "model": cfg.model, "messages": msgs });
    if !tools.is_empty() {
        req["tools"] = serde_json::to_value(tools).unwrap_or(serde_json::Value::Null);
    }
    if cfg.max_tokens > 0 {
        req["max_tokens"] = serde_json::json!(cfg.max_tokens);
    }
    if stream {
        req["stream"] = serde_json::json!(true);
        req["stream_options"] = serde_json::json!({ "include_usage": true });
    }
    req
}

/// 发起一次 chat/completions 请求（非流式），返回响应体文本；非 2xx 已分类为 Err。
async fn post_once(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    body: &serde_json::Value,
) -> Result<reqwest::Response, LlmError> {
    let resp = apply_headers(client.post(endpoint(cfg)), cfg)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(body)
        .send()
        .await
        .map_err(|e| classify_transport_error(&e))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    // 429 的 Retry-After 头在 text() 消费 body 前先取出（响应仍是完整的）
    let retry_after = parse_retry_after_header(&resp);
    let text = resp.text().await.unwrap_or_default();
    Err(classify_http_error(status.as_u16(), &text, retry_after))
}

/// 从响应头解析 `Retry-After`（秒）。非 429 响应通常没有该头，返回 None。
fn parse_retry_after_header(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            parse_retry_after(v, now)
        })
}

// ---------------------------------------------------------------------------
// 响应解析
// ---------------------------------------------------------------------------

/// 宽松响应结构：容忍非标准/缺失字段。
#[derive(Debug, Deserialize)]
struct RespBody {
    #[serde(default)]
    choices: Vec<RespChoice>,
    #[serde(default)]
    usage: Option<UsageRaw>,
}

#[derive(Debug, Deserialize)]
struct RespChoice {
    #[serde(default)]
    message: Option<RespMessage>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RespMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<RespToolCall>>,
}

#[derive(Debug, Deserialize)]
struct RespToolCall {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "type")]
    typ: Option<String>,
    #[serde(default)]
    function: Option<RespFunction>,
}

#[derive(Debug, Deserialize)]
struct RespFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// 宽松 usage 结构（同时兼容 OpenAI 与 Anthropic 风格字段名）。
#[derive(Debug, Clone, Default, Deserialize)]
struct UsageRaw {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
    // 直接给的缓存字段（部分网关在顶层提供）
    #[serde(default)]
    cache_read_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
    #[serde(default)]
    completion_tokens_details: Option<PromptDetails>,
    // 部分网关把 reasoning 用量放顶层（与 completion_tokens 并列）
    #[serde(default)]
    reasoning_tokens: Option<u64>,
    // Anthropic 风格别名
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

impl From<UsageRaw> for TokenUsage {
    fn from(u: UsageRaw) -> Self {
        // 缓存读：顶层 cache_read_tokens，或 prompt_tokens_details.cached_tokens
        let cache_read = u
            .cache_read_tokens
            .or(u
                .prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cached_tokens))
            .unwrap_or(0);
        // 缓存写：顶层 cache_creation_tokens，或 prompt_tokens_details.cache_write_tokens
        let cache_write = u
            .cache_creation_tokens
            .or(u
                .prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cache_write_tokens))
            .unwrap_or(0);
        let prompt = u.prompt_tokens.or(u.input_tokens).unwrap_or(0);
        let completion = u.completion_tokens.or(u.output_tokens).unwrap_or(0);
        let total = u.total_tokens.unwrap_or(0).max(prompt + completion);
        TokenUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: total,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            // 思考 token：顶层字段优先，否则取 completion_tokens_details.reasoning_tokens
            reasoning_tokens: u.reasoning_tokens.or(u
                .completion_tokens_details
                .as_ref()
                .and_then(|d| d.reasoning_tokens)),
        }
    }
}

/// 非流式响应体 → ChatReply。
fn parse_reply(body: &str) -> Result<ChatReply, LlmError> {
    let resp: RespBody =
        serde_json::from_str(body).map_err(|e| LlmError::Parse(format!("{e}: {body:.500}")))?;
    let choice = resp.choices.into_iter().next();
    let message = match choice.as_ref().and_then(|c| c.message.as_ref()) {
        Some(m) => ChatMessage {
            role: "assistant".into(),
            content: m.content.clone(),
            tool_calls: Some(convert_tool_calls(m.tool_calls.as_deref())),
            tool_call_id: None,
            images: Vec::new(),
        },
        None => ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        },
    };
    Ok(ChatReply {
        message,
        usage: resp.usage.map(Into::into),
        finish_reason: choice
            .and_then(|c| c.finish_reason)
            .filter(|s| !s.is_empty()),
    })
}

/// 把宽松工具调用数组转为本层 ToolCall（过滤无函数名的条目）。
fn convert_tool_calls(calls: Option<&[RespToolCall]>) -> Vec<ToolCall> {
    calls
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let f = c.function.as_ref()?;
            let name = f.name.clone().unwrap_or_default();
            if name.is_empty() {
                return None;
            }
            Some(ToolCall {
                id: c.id.clone().unwrap_or_default(),
                r#type: c.typ.clone().unwrap_or_else(|| "function".into()),
                function: ToolCallFunction {
                    name,
                    arguments: f.arguments.clone().unwrap_or_default(),
                },
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 非流式调用（含重试）
// ---------------------------------------------------------------------------

/// 非流式调用的完整版：返回 message + usage + finish_reason。
/// 用 tokio::time::timeout 附加 300s 整体超时。
pub async fn chat_full(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatReply, LlmError> {
    let started = Instant::now();
    let body = build_request(cfg, messages, tools, false);
    // 超时必须包住**整笔**请求（含 body 读取）：reqwest 0.13 客户端默认无 total timeout
    // （只有连接超时），若只包 `post_once`（内部到 `.send()` 返回为止），上游在返回
    // 响应头之后挂起不吐 body 时会无限等待——请求永远不返回、也不触发重试。
    let text = tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), async {
        let resp = post_once(client, cfg, &body).await?;
        resp.text().await.map_err(|e| classify_transport_error(&e))
    })
    .await
    .map_err(|_| {
        LlmError::Timeout(format!(
            "非流式请求（含响应读取）超过 {REQUEST_TIMEOUT_SECS}s 未完成"
        ))
    })??;
    let reply = parse_reply(&text)?;
    tracing::info!(
        model = %cfg.model,
        messages = messages.len(),
        est_tokens = crate::context::est_total_tokens(messages),
        elapsed_ms = started.elapsed().as_millis() as u64,
        finish_reason = reply.finish_reason.as_deref().unwrap_or("none"),
        prompt_tokens = reply.usage.map(|u| u.prompt_tokens).unwrap_or(0),
        completion_tokens = reply.usage.map(|u| u.completion_tokens).unwrap_or(0),
        "LLM 调用完成"
    );
    Ok(reply)
}

/// 带重试的非流式调用：指数退避 2s/4s/8s + ±20% 抖动，仅对 `is_retryable()` 错误重试。
pub async fn chat_with_retry(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatReply, LlmError> {
    retry_with_backoff("LLM 调用", cfg, || {
        chat_full(client, cfg, messages, tools)
    })
    .await
}

// ---------------------------------------------------------------------------
// 重试与退避
// ---------------------------------------------------------------------------

/// 最大重试次数（不含首次）
const MAX_RETRIES: u32 = 3;
/// 退避基准延迟（毫秒），指数 2^n：2s → 4s → 8s
const BASE_DELAY_MS: u64 = 2_000;

/// 计算第 attempt 次（0 起）重试前的退避时长：base * 2^attempt，附 ±20% 抖动。
/// 无 rand 依赖，用时钟纳秒做抖动源。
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

/// 决定一次重试前的等待时长：指数退避与上游 `Retry-After`（如有）取较大者。
/// `retry_after` 仅限流错误携带；其余错误为 None → 纯退避。
fn retry_delay(attempt: u32, retry_after: Option<u64>) -> Duration {
    let backoff = backoff_delay(attempt);
    match retry_after {
        Some(secs) => backoff.max(Duration::from_secs(secs)),
        None => backoff,
    }
}

/// 通用重试循环：可重试错误按退避重试，最多 `MAX_RETRIES` 次。
/// 供非流式与流式（连接建立阶段）复用。
async fn retry_with_backoff<T, F, Fut>(
    label: &str,
    cfg: &LlmConfig,
    mut call: F,
) -> Result<T, LlmError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, LlmError>>,
{
    let started = Instant::now();
    let mut attempts_done = 0u32;
    loop {
        match call().await {
            Ok(v) => {
                if attempts_done > 0 {
                    tracing::info!(attempts = attempts_done + 1, model = %cfg.model, elapsed_ms = started.elapsed().as_millis() as u64, "{label}重试成功");
                }
                return Ok(v);
            }
            Err(e) if e.is_retryable() && attempts_done < MAX_RETRIES => {
                let backoff = backoff_delay(attempts_done);
                let delay = retry_delay(attempts_done, e.retry_after());
                if delay > backoff {
                    tracing::warn!(
                        attempt = attempts_done + 1,
                        retry_after_secs = e.retry_after().unwrap_or(0),
                        "{label}收到 Retry-After，按上游建议等待"
                    );
                }
                tracing::warn!(
                    attempt = attempts_done + 1,
                    max_retries = MAX_RETRIES,
                    delay_ms = delay.as_millis() as u64,
                    error = %e,
                    "{label}失败，准备重试"
                );
                tokio::time::sleep(delay).await;
                attempts_done += 1;
            }
            Err(e) => {
                tracing::error!(attempts = attempts_done + 1, model = %cfg.model, error = %e, "{label}最终失败");
                return Err(e);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 流式调用
// ---------------------------------------------------------------------------

/// 流式事件。典型序列：`Delta`/`ToolCallDelta` 交错 → `FinishReason` → `Usage`（可选）→ `Done`。
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// 正文增量（delta.content）
    Delta { text: String },
    /// 思考增量（delta.reasoning_content）
    Reasoning { text: String },
    /// 工具调用增量：index 标识第几个调用；id/name 通常仅首片出现，
    /// arguments 为分片文本，消费方按 index 累积 arguments。
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    /// 结束原因（"stop" / "tool_calls" / "length" ...）
    FinishReason { reason: String },
    /// token 用量
    Usage(TokenUsage),
    /// 流结束（SSE "[DONE]" 或连接关闭）
    Done,
}

/// 流式事件通道类型。
pub type StreamReceiver = tokio::sync::mpsc::Receiver<Result<StreamEvent, LlmError>>;

/// 宽松流式 chunk：字段全部可空，兼容网关非标准行为。
#[derive(Debug, Default, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<UsageRaw>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    /// 思考内容（deepseek 等推理模型在此字段流式返回）。
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCall>>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamToolCall {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<StreamFunction>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// 把一个流式 chunk 转为 0..n 个本层事件。
fn chunk_to_events(chunk: StreamChunk) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for choice in &chunk.choices {
        if let Some(text) = non_empty(&choice.delta.content) {
            events.push(StreamEvent::Delta { text });
        }
        if let Some(text) = non_empty(&choice.delta.reasoning_content) {
            events.push(StreamEvent::Reasoning { text });
        }
        for tc in choice.delta.tool_calls.iter().flatten() {
            push_tool_delta(&mut events, tc);
        }
        if let Some(reason) = non_empty(&choice.finish_reason) {
            events.push(StreamEvent::FinishReason { reason });
        }
    }
    if let Some(u) = chunk.usage {
        events.push(StreamEvent::Usage(u.into()));
    }
    events
}

/// 单个工具调用分片 → `ToolCallDelta`（id/name 空串视为缺失）。
fn push_tool_delta(events: &mut Vec<StreamEvent>, tc: &StreamToolCall) {
    let f = tc.function.as_ref();
    events.push(StreamEvent::ToolCallDelta {
        index: tc.index.unwrap_or(0),
        id: non_empty(&tc.id),
        name: f.and_then(|f| non_empty(&f.name)),
        arguments_delta: f.and_then(|f| f.arguments.clone()).unwrap_or_default(),
    });
}

/// 克隆一个非空字符串；空串或 None 返回 None（空串必须视为缺失）。
fn non_empty(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

/// 发起流式调用（单次，不重试）。建立失败（含非 2xx）立即返回 Err；
/// 成功则在后台任务解析 SSE 并投递事件。
pub async fn chat_stream(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let body = build_request(cfg, messages, tools, true);
    let resp = apply_headers(client.post(endpoint(cfg)), cfg)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|e| classify_transport_error(&e))?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = parse_retry_after_header(&resp);
        let text = resp.text().await.unwrap_or_default();
        return Err(classify_http_error(status.as_u16(), &text, retry_after));
    }
    Ok(spawn_stream_reader(resp))
}

/// 带重试的流式调用：仅连接建立阶段（含非 2xx）失败时按退避重试。
/// 一旦进入事件投递阶段不再重试（已投递的部分事件无法回收，重发会重复内容）。
pub async fn chat_stream_with_retry(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let rx = retry_with_backoff("LLM 流式请求", cfg, || {
        chat_stream(client, cfg, messages, tools)
    })
    .await?;
    tracing::info!(
        model = %cfg.model,
        messages = messages.len(),
        est_tokens = crate::context::est_total_tokens(messages),
        "LLM 流式调用已建立（usage/finish_reason 见事件流）"
    );
    Ok(rx)
}

/// 后台任务：按 SSE 规范读响应体，把每个事件解析为 0..n 个 StreamEvent。
/// 消费方丢弃 receiver（取消）时关闭 tx，本任务退出并释放 HTTP 连接。
///
/// 空闲超时：上游保持 TCP 但不发数据（或只发 keep-alive 注释行）超过 [`SSE_IDLE_TIMEOUT_SECS`]
/// 时投递超时错误并停流，释放连接。非流式路径有 [`REQUEST_TIMEOUT_SECS`] 兑底，
/// 流式路径原本没有任何总时长/空闲上限——上游挂起会让 agent 循环永久卡在 rx.recv()。
fn spawn_stream_reader(resp: reqwest::Response) -> StreamReceiver {
    let (tx, rx) = tokio::sync::mpsc::channel(SSE_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::<u8>::new();
        // 已扫描到的分隔符起点：每次只从上次中断处继续找边界，避免每个 chunk 都从 0 重扫
        // （长流下原本是 O(n²)）。仅在消费（drain）后回退到剩余数据起点。
        let mut scanned = 0usize;
        // 无法解析的 data 行计数（用于「首次即上报、后续仅告警」的去重策略）
        let mut unparsed = 0u32;
        loop {
            let next = tokio::select! {
                biased;
                _ = tx.closed() => return,
                _ = tokio::time::sleep(Duration::from_secs(SSE_IDLE_TIMEOUT_SECS)) => {
                    // 空闲超时：投递错误并退出，释放连接。消费端把 Upstream 错误走
                    // 既有的「强制压缩后重试（仅一次）」恢复路径，不会无限重试。
                    let _ = tx
                        .send(Err(LlmError::Upstream(format!(
                            "流式响应空闲超过 {SSE_IDLE_TIMEOUT_SECS}s，判定上游挂起并断开"
                        ))))
                        .await;
                    return;
                }
                item = stream.next() => item,
            };
            match next {
                Some(Ok(bytes)) => {
                    buf.extend_from_slice(&bytes);
                    // 按空行切分完整 SSE 事件，逐条处理
                    while let Some(pos) = find_event_boundary(&buf, scanned) {
                        let raw: Vec<u8> = buf.drain(..pos).collect();
                        scanned = 0;
                        if !emit_sse_event(&tx, &raw, &mut unparsed).await {
                            return;
                        }
                    }
                    // 单个 SSE 事件过大：上游异常（不换行的超长行）会让 buf 单调增长。
                    // 超限即断流上报，防止内存被一条畸形事件顶穿。上限 16 MiB：正常
                    // chunk（几 KB）与巨型单步工具参数（几百 KB）都远够用。
                    if buf.len() > MAX_SSE_EVENT_BYTES {
                        let _ = tx
                            .send(Err(LlmError::Upstream(format!(
                            "单个 SSE 事件超过 {} MiB，判定上游异常并断开",
                            MAX_SSE_EVENT_BYTES / (1024 * 1024)
                        ))))
                            .await;
                        return;
                    }
                    // 未消费的尾部：下次从这个位置继续扫描（边界最多跨越 3 字节分隔符）
                    scanned = buf.len().saturating_sub(3);
                }
                Some(Err(e)) => {
                    let _ = tx.send(Err(classify_transport_error(&e))).await;
                    return;
                }
                None => {
                    // 连接就绪关闭：处理残留事件，再补 Done（若上游未发 [DONE]）
                    if !buf.is_empty() {
                        let raw = std::mem::take(&mut buf);
                        if !emit_sse_event(&tx, &raw, &mut unparsed).await {
                            return;
                        }
                    }
                    let _ = tx.send(Ok(StreamEvent::Done)).await;
                    return;
                }
            }
        }
    });
    rx
}

/// 找到缓冲区中一个完整 SSE 事件的结束位置（含分隔的空行）。
/// SSE 事件以 `\n\n` 或 `\r\n\r\n` 分隔；返回分隔符之后的下标。
///
/// `from` 为上次扫描的起点（调用方保证其之前的内容已确认不含完整分隔符），
/// 使长流的整体扫描成本为 O(n) 而非每 chunk 重扫的 O(n²)。
fn find_event_boundary(buf: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some(i + 2);
        }
        if i + 3 < buf.len() && &buf[i..i + 4] == b"\r\n\r\n" {
            return Some(i + 4);
        }
        i += 1;
    }
    None
}

/// 解析单个 SSE 事件原始块：拼接所有 `data:` 行，解析为事件并投递。
/// 返回 false 表示消费方已关闭，应停止。
///
/// `unparsed` 记录本流中「data 行不是合法 JSON」的累计次数。这类内容通常意味着上游/中间代理
/// 在 HTTP 200 下返回了非 SSE 正文（HTML 错误页、纯文本错误体），或流被截断成半截 JSON。
/// 旧实现对此**静默忽略**，最终 agent 收到空回复并以 done 收尾，用户毫无线索；
/// 现在把首次失败作为流错误上报，并累计计数供后续诊断/告警。
async fn emit_sse_event(
    tx: &tokio::sync::mpsc::Sender<Result<StreamEvent, LlmError>>,
    raw: &[u8],
    unparsed: &mut u32,
) -> bool {
    let text = String::from_utf8_lossy(raw);
    let mut data = String::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
    if data.is_empty() {
        return true; // 无 data 行（如注释/keep-alive），忽略
    }
    if data == "[DONE]" {
        let _ = tx.send(Ok(StreamEvent::Done)).await;
        return false;
    }
    match serde_json::from_str::<StreamChunk>(&data) {
        Ok(chunk) => {
            // SSE 内嵌错误对象（HTTP 200 但流中带 error）
            if let Some(err) = extract_stream_error(&data) {
                let _ = tx.send(Err(err)).await;
                return false;
            }
            for ev in chunk_to_events(chunk) {
                if tx.send(Ok(ev)).await.is_err() {
                    return false;
                }
            }
            true
        }
        Err(e) => {
            *unparsed += 1;
            // 只对首次失败上报错误，避免刷屏；同时给出片段帮助定位上游返回了什么。
            // 片段会经错误文本落库进持久化上下文：先脱敏（网关错误页可能回显请求头/密钥）。
            if *unparsed == 1 {
                let redacted = redact_secrets(data.trim());
                let snippet = truncate(&redacted, 200);
                let msg = format!(
                    "上游流式响应包含无法解析的数据（第 1 次）：{e}；片段: {snippet}\
                     \n常见原因：网关/代理在 200 下返回了非 SSE 正文（HTML 错误页/纯文本），或响应被截断。"
                );
                let _ = tx.send(Err(LlmError::Upstream(msg))).await;
                return false;
            }
            tracing::warn!(count = *unparsed, error = %e, "上游流式响应含无法解析的数据行（已忽略）");
            true
        }
    }
}

/// 从 SSE data JSON 中提取内嵌错误（`{"error": {...}}`）。
fn extract_stream_error(data: &str) -> Option<LlmError> {
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    let err = v.get("error")?;
    let msg = err
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("upstream stream error");
    let typ = err.get("type").and_then(|t| t.as_str()).unwrap_or("");
    Some(match typ {
        "invalid_request_error" => LlmError::Upstream(format!("内嵌请求错误: {msg}")),
        _ if is_context_overflow(msg) => LlmError::Overflow(msg.to_string()),
        _ => LlmError::Upstream(msg.to_string()),
    })
}

// ---------------------------------------------------------------------------
// 流事件折叠
// ---------------------------------------------------------------------------

/// 把流事件折叠进累积状态：`message` 累积正文与 tool_calls 分片，
/// `usage` / `finish_reason` 记录最新值。（`Reasoning` 不进正文，供上层单独处理。）
pub fn fold_stream_into(
    message: &mut ChatMessage,
    usage: &mut Option<TokenUsage>,
    finish_reason: &mut Option<String>,
    event: &StreamEvent,
) {
    match event {
        StreamEvent::Delta { text } => {
            message
                .content
                .get_or_insert_with(String::new)
                .push_str(text);
        }
        StreamEvent::Reasoning { .. } => {}
        StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments_delta,
        } => {
            let calls = message.tool_calls.get_or_insert_with(Vec::new);
            while calls.len() <= *index {
                calls.push(ToolCall {
                    id: String::new(),
                    r#type: "function".into(),
                    function: ToolCallFunction {
                        name: String::new(),
                        arguments: String::new(),
                    },
                });
            }
            let call = &mut calls[*index];
            // 旧版 function_call 不带 id，补一个稳定 id；后续分片提供真实 id 时仍会覆盖。
            if call.id.is_empty() {
                call.id = format!("call_{index}");
            }
            // 空串视为缺失：否则会用 "" 覆盖首片已还原的工具名/ID，导致分发报「未知工具」。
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

// ---------------------------------------------------------------------------
// 工具函数
// ---------------------------------------------------------------------------

/// 按字符数截断（不切断 UTF-8 多字节字符）。
/// 委托 [`crate::text::truncate_bytes`]：这是该功能在 `text.rs` 的唯一权威实现，
/// 本地副本是第四份重复（历史遗留，已收敛）。
fn truncate(s: &str, n: usize) -> &str {
    crate::text::truncate_bytes(s, n)
}

/// 脱敏错误正文片段中的敏感凭据。
///
/// 上游/网关的错误页可能回显请求头或密钥（`Authorization: Bearer …`、`sk-…`、`ghp_…`、
/// `token=…` 等）。错误文本会落库并注入后续每轮 LLM 请求，因此上报前必须清洗。
/// 只替换值部分，保留结构片段便于排障（看得出「有个 token 被回显了」）。
fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    // Authorization 头：只处理一次，避免「已替换结果再次命中更短 pattern」导致无限循环。
    // 按从长到短排列，长 scheme（bearer/basic/token）优先，最后才是裸 `authorization:`；
    // 每条 pattern 只处理**首个**出现（真实错误页最多回显一个头）。
    for pat in [
        "authorization: bearer ",
        "authorization: basic ",
        "authorization: token ",
        "authorization:",
    ] {
        let Some(pos) = out.to_ascii_lowercase().find(pat) else {
            continue;
        };
        let start = pos + pat.len();
        // 值终结于行尾/空白/引号
        let end = out[start..]
            .find(['\n', '\r', ' ', '"'])
            .map(|i| start + i)
            .unwrap_or(out.len());
        if end > start {
            out.replace_range(start..end, "[REDACTED]");
            break; // 已脱敏，不再尝试更短的 pattern（否则会再次命中同一位置）
        }
    }
    // 常见 API key 前缀：sk- / ghp_ / gho_ / xoxb- 等，后面跟的连续密钥字符。
    // 每次替换后 `search_from` 推到替换点**之后**（不会重复处理同一位置）。
    for prefix in ["sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-"] {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let Some(rel) = out[search_from..].find(prefix) else {
                break;
            };
            let at = search_from + rel;
            let val_start = at + prefix.len();
            let val_end = out[val_start..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .map(|i| val_start + i)
                .unwrap_or(out.len());
            // 仅在后面确实跟着密钥字符时才替换；否则把搜索起点推到**前缀之后**，
            // 避免原地反复命中同一处（死循环）。
            if val_end > val_start {
                out.replace_range(val_start..val_end, "[REDACTED]");
                search_from = val_start + "[REDACTED]".len();
            } else {
                search_from = val_start;
            }
        }
    }
    // 键值对形态（token=xxx / "api_key": "xxx"）
    for key in ["token", "api_key", "apikey", "secret"] {
        for sep in ["=", ": ", "\": "] {
            let pat = format!("{key}{sep}");
            let pat_lower = pat.to_ascii_lowercase();
            let mut search_from = 0usize;
            while search_from < out.len() {
                let lower = out.to_ascii_lowercase();
                let Some(rel) = lower[search_from..].find(&pat_lower) else {
                    break;
                };
                let at = search_from + rel + pat.len();
                let val_start = if out[at..].starts_with('"') { at + 1 } else { at };
                let val_end = out[val_start..]
                    .find(['"', '\n', '&', ' '])
                    .map(|i| val_start + i)
                    .unwrap_or(out.len());
                // 同前：无值则前进到**匹配末尾**，不得原地打转。
                if val_end > val_start {
                    out.replace_range(val_start..val_end, "[REDACTED]");
                    search_from = val_start + "[REDACTED]".len();
                } else {
                    search_from = at;
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 单元测试（纯函数，不依赖网络）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// 脱敏：错误正文片段中的 Authorization / API key / token 键值对必须被替换，
    /// 非敏感内容保持原样。片段会落库并注入后续每轮 LLM 请求，不得带密钥入库。
    #[test]
    fn 错误片段脱敏凭据() {
        let out = redact_secrets("Unauthorized. Authorization: Bearer sk-abc123DEF456\nPlease retry");
        assert!(!out.contains("sk-abc123DEF456"), "Bearer 值必须被脱敏: {out}");
        assert!(out.contains("[REDACTED]"), "应替换为占位符: {out}");
        assert!(out.contains("Please retry"), "非敏感正文保持原样: {out}");

        let out2 = redact_secrets("bad key sk-live-9z8y7x and normal words");
        assert!(!out2.contains("9z8y7x"), "sk- 前缀密钥必须被脱敏: {out2}");

        let out3 = redact_secrets(r#"{"token": "ghp_16charsXXXXXXXX", "ok":1}"#);
        assert!(!out3.contains("ghp_16charsXXXXXXXX"), "token 键值对必须被脱敏: {out3}");
        // 未命中敏感模式的普通文本原样保留
        let plain = "普通错误正文，无凭据";
        assert_eq!(redact_secrets(plain), plain);
    }

    /// 折叠一组流事件，返回累积消息（测试辅助）。
    fn fold_events(events: Vec<StreamEvent>) -> (ChatMessage, Option<TokenUsage>, Option<String>) {
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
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
            StreamEvent::Delta {
                text: "让我".into(),
            },
            StreamEvent::Reasoning {
                text: "思考中".into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("read_file".into()),
                arguments_delta: r#"{"path":""#.into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_delta: r#"a.rs"}"#.into(),
            },
            StreamEvent::FinishReason {
                reason: "tool_calls".into(),
            },
            StreamEvent::Usage(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                reasoning_tokens: None,
            }),
            StreamEvent::Done,
        ];
        let (msg, usage, finish_reason) = fold_events(events);
        // reasoning 不进正文
        assert_eq!(msg.content.as_deref(), Some("让我"));
        let calls = msg.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].function.name, "read_file");
        assert_eq!(calls[0].function.arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(usage.unwrap().total_tokens, 120);
    }

    /// 回归：后续分片里 id/name 为空串（网关常见）时，不得覆盖首片还原的真实值。
    #[test]
    fn 空字符串分片不覆盖已累积的工具名与id() {
        let events = vec![
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_abc".into()),
                name: Some("list_dir".into()),
                arguments_delta: r#"{"#.into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("".into()),
                name: Some("".into()),
                arguments_delta: r#""path": ""}"#.into(),
            },
            StreamEvent::FinishReason {
                reason: "tool_calls".into(),
            },
            StreamEvent::Done,
        ];
        let (msg, _usage, finish_reason) = fold_events(events);
        let calls = msg.tool_calls.unwrap();
        assert_eq!(calls[0].id, "call_abc");
        assert_eq!(calls[0].function.name, "list_dir");
        assert_eq!(calls[0].function.arguments, r#"{"path": ""}"#);
        assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn 流式chunk解析_content与reasoning与tool_delta() {
        let raw = r#"{"choices":[{"delta":{"content":"正文","reasoning_content":"思考"},"finish_reason":""},
            {"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"bash","arguments":"{}"}}]}}],
            "usage":{"prompt_tokens":5,"completion_tokens":7,"total_tokens":12,"prompt_tokens_details":{"cached_tokens":3}}}"#;
        let chunk: StreamChunk = serde_json::from_str(raw).unwrap();
        let events = chunk_to_events(chunk);
        assert!(events.contains(&StreamEvent::Delta {
            text: "正文".into()
        }));
        assert!(events.contains(&StreamEvent::Reasoning {
            text: "思考".into()
        }));
        assert!(events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolCallDelta { name: Some(n), .. } if n == "bash")));
        let usage = events
            .iter()
            .find_map(|e| match e {
                StreamEvent::Usage(u) => Some(*u),
                _ => None,
            })
            .unwrap();
        assert_eq!(usage.cache_read_tokens, 3);
    }

    #[test]
    fn 非流式响应解析() {
        let body = r#"{"choices":[{"message":{"content":"你好","tool_calls":[
            {"id":"c1","type":"function","function":{"name":"bash","arguments":"{}"}}]},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}}"#;
        let reply = parse_reply(body).unwrap();
        assert_eq!(reply.message.content.as_deref(), Some("你好"));
        let calls = reply.message.tool_calls.unwrap();
        assert_eq!(calls[0].function.name, "bash");
        assert_eq!(reply.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(reply.usage.unwrap().total_tokens, 12);
    }

    #[test]
    fn usage缺total时自动补全() {
        let u: TokenUsage = UsageRaw {
            prompt_tokens: Some(7),
            completion_tokens: Some(3),
            ..Default::default()
        }
        .into();
        assert_eq!(u.total_tokens, 10);
        assert_eq!(u.prompt_tokens_billed(), 7);
    }

    #[test]
    fn usage缓存字段解析() {
        let u: TokenUsage = UsageRaw {
            prompt_tokens: Some(100),
            completion_tokens: Some(5),
            prompt_tokens_details: Some(PromptDetails {
                cached_tokens: Some(80),
                cache_write_tokens: None,
                reasoning_tokens: None,
            }),
            ..Default::default()
        }
        .into();
        assert_eq!(u.cache_read_tokens, 80);
        assert_eq!(u.prompt_tokens_billed(), 20);
    }

    /// 回归护栏：reasoning 模型的思考 token 用量（深度求索式
    /// `completion_tokens_details.reasoning_tokens`，或顶层 `reasoning_tokens`）
    /// 必须被解析保留，不得丢弃；缺失时保持 None 且序列化省略。
    #[test]
    fn usage保留reasoning_tokens() {
        // 顶层字段优先
        let top: TokenUsage = UsageRaw {
            prompt_tokens: Some(100),
            completion_tokens: Some(50),
            reasoning_tokens: Some(30),
            ..Default::default()
        }
        .into();
        assert_eq!(top.reasoning_tokens, Some(30), "顶层 reasoning_tokens 丢失");

        // completion_tokens_details.reasoning_tokens 兜底
        let nested: TokenUsage = UsageRaw {
            prompt_tokens: Some(100),
            completion_tokens: Some(50),
            completion_tokens_details: Some(PromptDetails {
                cached_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: Some(18),
            }),
            ..Default::default()
        }
        .into();
        assert_eq!(
            nested.reasoning_tokens,
            Some(18),
            "completion_tokens_details.reasoning_tokens 丢失"
        );

        // 顶层优先于嵌套
        let both: TokenUsage = UsageRaw {
            reasoning_tokens: Some(30),
            completion_tokens_details: Some(PromptDetails {
                cached_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: Some(18),
            }),
            ..Default::default()
        }
        .into();
        assert_eq!(both.reasoning_tokens, Some(30));

        // 缺失 → None，且序列化不携带该字段（无 reasoning 路径与旧 payload 逐字节一致）
        let none: TokenUsage = UsageRaw {
            ..Default::default()
        }
        .into();
        assert_eq!(none.reasoning_tokens, None);
        let json = serde_json::to_string(&none).unwrap();
        assert!(
            !json.contains("reasoning_tokens"),
            "无 reasoning 时不应序列化该字段: {json}"
        );
        let present = serde_json::to_string(&top).unwrap();
        assert!(
            present.contains("reasoning_tokens"),
            "有 reasoning 时应序列化该字段: {present}"
        );
    }

    #[test]
    fn 错误可重试性分类() {
        assert!(LlmError::Network("x".into()).is_retryable());
        assert!(LlmError::Timeout("x".into()).is_retryable());
        assert!(LlmError::RateLimit {
            retry_after: None,
            detail: "x".into()
        }
        .is_retryable());
        assert!(LlmError::Server("x".into()).is_retryable());
        assert!(!LlmError::Overflow("x".into()).is_retryable());
        assert!(!LlmError::Auth("x".into()).is_retryable());
        assert!(!LlmError::Parse("x".into()).is_retryable());
        assert!(!LlmError::Upstream("x".into()).is_retryable());
    }

    /// `Retry-After` 解析：秒数 / HTTP-date / 非法值。
    #[test]
    fn retry_after解析() {
        assert_eq!(parse_retry_after("60", 0), Some(60));
        assert_eq!(parse_retry_after(" 120 ", 0), Some(120));
        // HTTP-date：未来时间 → 距 now 的秒数
        let now = 1_700_000_000u64;
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now),
            Some(0),
            "过去的日期应取 0"
        );
        // 非法 → None
        assert_eq!(parse_retry_after("abc", 0), None);
        assert_eq!(parse_retry_after("", 0), None);
        assert_eq!(parse_retry_after("-5", 0), None);
        // 未来日期：计算差值（近似断言 >0）
        let future = chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
        let future_secs = future.timestamp() as u64;
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT", now),
            Some(future_secs.saturating_sub(now))
        );
    }

    /// 重试等待 = max(指数退避, Retry-After)：上游明确要求等待时必须遵守，
    /// 否则固定 2s/4s/8s 会反复撞 429 耗尽重试。
    #[test]
    fn retry_delay_遵守RetryAfter() {
        // 无 Retry-After → 纯退避（≈ base*2^attempt）
        let d0 = retry_delay(0, None);
        assert!(
            d0 >= Duration::from_secs(1) && d0 <= Duration::from_secs(3),
            "第 0 次退避 ≈2s±20%: {d0:?}"
        );

        // Retry-After 大于退避 → 用 Retry-After
        let d = retry_delay(0, Some(60));
        assert_eq!(d, Duration::from_secs(60), "60s Retry-After 应覆盖 2s 退避");

        // Retry-After 小于退避（第 4 次退避 = 32s±20% ∈ [25.6s, 38.4s]，Retry-After=5s）→ 用退避。
        // backoff_delay 带抖动，两次调用值不同，故断言**区间**而非精确相等：
        // 结果必须落在退避带内且远大于 5s（即 Retry-After 未生效）。
        let d4 = retry_delay(4, Some(5));
        let ms4 = d4.as_millis();
        assert!(
            (25_000..=39_000).contains(&ms4),
            "第 4 次退避应在 [25.6s,38.4s] 带内: {d4:?}"
        );
        assert!(
            d4 > Duration::from_secs(5),
            "5s Retry-After 不应生效（退避更大）"
        );
    }

    #[test]
    fn http错误分类() {
        assert!(matches!(
            classify_http_error(429, "", Some(60)),
            LlmError::RateLimit {
                retry_after: Some(60),
                ..
            }
        ));
        assert!(matches!(
            classify_http_error(429, "", None),
            LlmError::RateLimit {
                retry_after: None,
                ..
            }
        ));
        assert!(matches!(
            classify_http_error(401, "", None),
            LlmError::Auth(_)
        ));
        assert!(matches!(
            classify_http_error(503, "", None),
            LlmError::Server(_)
        ));
        assert!(matches!(
            classify_http_error(400, "This model's maximum context length is 8192", None),
            LlmError::Overflow(_)
        ));
        assert!(matches!(
            classify_http_error(400, "invalid parameter", None),
            LlmError::Upstream(_)
        ));
    }

    #[test]
    fn 溢出识别() {
        assert!(is_context_overflow("maximum context length"));
        assert!(is_context_overflow("too many tokens"));
        assert!(!is_context_overflow("invalid parameter"));
    }

    #[test]
    fn 退避时长指数增长且带抖动() {
        let d0 = backoff_delay(0).as_millis();
        let d1 = backoff_delay(1).as_millis();
        let d2 = backoff_delay(2).as_millis();
        assert!((1600..=2400).contains(&d0), "d0={d0}");
        assert!((3200..=4800).contains(&d1), "d1={d1}");
        assert!((6400..=9600).contains(&d2), "d2={d2}");
    }

    #[test]
    fn 消息转换各角色() {
        // system
        let v = message_to_json(&ChatMessage {
            role: "system".into(),
            content: Some("你是助手".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        })
        .unwrap();
        assert_eq!(v["role"], "system");
        assert_eq!(v["content"], "你是助手");

        // user 纯文本
        let v = message_to_json(&ChatMessage {
            role: "user".into(),
            content: Some("hi".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        })
        .unwrap();
        assert_eq!(v["content"], "hi");

        // assistant with tool_calls
        let v = message_to_json(&ChatMessage {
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
            images: Vec::new(),
        })
        .unwrap();
        assert_eq!(v["tool_calls"][0]["function"]["name"], "read_file");

        // tool 有 id
        let v = message_to_json(&ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: Some("call_1".into()),
            images: Vec::new(),
        })
        .unwrap();
        assert_eq!(v["tool_call_id"], "call_1");

        // tool 无 id → None
        let v = message_to_json(&ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        });
        assert!(v.is_none());
    }

    /// 多模态：带图 user 消息 → content 数组（text 块 + image_url 块，data URL）。
    #[test]
    fn 带图user转多模态数组() {
        let v = message_to_json(&ChatMessage {
            role: "user".into(),
            content: Some("看这个".into()),
            tool_calls: None,
            tool_call_id: None,
            images: vec![ImagePart {
                mime: "image/png".into(),
                data: "aGVsbG8=".into(),
            }],
        })
        .unwrap();
        let parts = v["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["text"], "看这个");
        assert_eq!(
            parts[1]["image_url"]["url"],
            "data:image/png;base64,aGVsbG8="
        );
    }

    #[test]
    fn 请求构造流式与工具() {
        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1/".into(),
            api_key: "root".into(),
            model: "deepseek-v4-flash".into(),
            context_window: 300_000,
            max_tokens: 128_000,
            vision: false,
            session_id: String::new(),
        };
        assert_eq!(endpoint(&cfg), "http://127.0.0.1:3099/v1/chat/completions");
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("hi".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }];
        let tools = vec![ToolSchema {
            r#type: "function".into(),
            function: serde_json::json!({"name": "bash", "parameters": {"type": "object"}}),
        }];
        let req = build_request(&cfg, &messages, &tools, true);
        assert_eq!(req["model"], "deepseek-v4-flash");
        assert_eq!(req["stream"], true);
        assert_eq!(req["stream_options"]["include_usage"], true);
        assert_eq!(req["max_tokens"], 128_000);
        assert_eq!(req["tools"][0]["function"]["name"], "bash");
        // 非流式：无 stream 键
        let req2 = build_request(&cfg, &messages, &tools, false);
        assert!(req2.get("stream").is_none());
    }

    #[test]
    fn sse事件边界切分() {
        let buf = b"data: {\"a\":1}\n\ndata: {\"b\":2}\n\n";
        let pos = find_event_boundary(buf, 0).unwrap();
        assert_eq!(&buf[..pos], b"data: {\"a\":1}\n\n");
        // CRLF
        let buf = b"data: x\r\n\r\n";
        assert_eq!(find_event_boundary(buf, 0), Some(11));
    }

    /// 无法解析的 data 行必须上报（不再静默吞掉）。
    ///
    /// 上游/代理在 HTTP 200 下返回非 SSE 正文（HTML 错误页、纯文本）时，旧实现会一路忽略，
    /// 最终 agent 收到空回复并以 done 收尾、用户毫无线索。现在首次失败即作为流错误上报。
    #[tokio::test]
    async fn 非JSON的data行上报为流错误() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
        let mut unparsed = 0u32;

        // HTML 错误页（HTTP 200 但正文非 SSE）
        let raw = b"data: <html><body>502 Bad Gateway</body></html>\n\n";
        let keep = emit_sse_event(&tx, raw, &mut unparsed).await;
        assert_eq!(unparsed, 1, "应计入未解析次数");
        match rx.recv().await {
            Some(Err(LlmError::Upstream(msg))) => {
                assert!(msg.contains("无法解析"), "应说明无法解析: {msg}");
                assert!(msg.contains("502 Bad Gateway"), "应带片段便于定位: {msg}");
            }
            other => panic!("首次解析失败应上报 Upstream 错误，实际: {other:?}"),
        }
        // 首次解析失败即停流（返回 false）：流内容已不可信，继续读只会浪费时间
        assert!(!keep, "首次上报后应返回 false 停止读取");

        // 心跳/注释（无 data 行）不应计入
        let mut unparsed2 = 0u32;
        let (tx2, _rx2) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
        let keep2 = emit_sse_event(&tx2, b": keep-alive\n\n", &mut unparsed2).await;
        assert_eq!(unparsed2, 0, "无 data 行的注释不应计入未解析");
        assert!(keep2);
    }

    /// 合法的 chunk 与 [DONE] 行为不变（回归）。
    #[tokio::test]
    async fn 合法data行与DONE行为不变() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
        let mut unparsed = 0u32;
        let chunk = br#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":""}]}"#;
        let mut raw = chunk.to_vec();
        raw.extend_from_slice(b"\n\n");
        let keep = emit_sse_event(&tx, &raw, &mut unparsed).await;
        assert!(keep);
        assert_eq!(unparsed, 0, "合法 chunk 不应计入未解析");
        match rx.recv().await {
            Some(Ok(StreamEvent::Delta { text })) => assert_eq!(text, "hi"),
            other => panic!("应解析出 Delta，实际: {other:?}"),
        }
        // [DONE] → Done 事件且返回 false（停流）
        let mut unparsed3 = 0u32;
        let (tx3, mut rx3) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
        let keep3 = emit_sse_event(&tx3, b"data: [DONE]\n\n", &mut unparsed3).await;
        assert!(!keep3, "[DONE] 应返回 false 停止读取");
        assert!(matches!(rx3.recv().await, Some(Ok(StreamEvent::Done))));
    }

    /// 增量扫描（`from`）必须与「每次从 0 重扫」得到完全相同的边界序列，
    /// 且对任意 chunk 切分点都成立（模拟 SSE 网络分片）。
    #[test]
    fn sse增量扫描_等价于全量重扫() {
        let full = b"data: {\"a\":1}\n\ndata: {\"b\":2}\r\n\r\ndata: {\"c\":3}\n\n";
        // 参考实现：每次从头找
        let reference = |buf: &[u8], start: usize| -> Option<usize> {
            let mut i = start;
            while i + 1 < buf.len() {
                if buf[i] == b'\n' && buf[i + 1] == b'\n' {
                    return Some(i + 2);
                }
                if i + 3 < buf.len() && &buf[i..i + 4] == b"\r\n\r\n" {
                    return Some(i + 4);
                }
                i += 1;
            }
            None
        };
        // 模拟 reader：任意切分点喂入，增量扫描后应逐条切出相同事件
        for split in 1..full.len() {
            let mut buf: Vec<u8> = Vec::new();
            let mut scanned = 0usize;
            let mut events: Vec<Vec<u8>> = Vec::new();
            for chunk in [&full[..split], &full[split..]] {
                buf.extend_from_slice(chunk);
                while let Some(pos) = find_event_boundary(&buf, scanned) {
                    events.push(buf.drain(..pos).collect());
                    scanned = 0;
                }
                scanned = buf.len().saturating_sub(3);
            }
            // 参考：把整段一次性切分
            let mut ref_events: Vec<Vec<u8>> = Vec::new();
            let mut rest: &[u8] = full;
            while let Some(pos) = reference(rest, 0) {
                ref_events.push(rest[..pos].to_vec());
                rest = &rest[pos..];
            }
            assert_eq!(
                events, ref_events,
                "split={split} 增量扫描结果应与全量重扫一致"
            );
        }
    }

    /// 端到端验证（需本地网关 127.0.0.1:3099 在线）：deepseek-v4-pro 应在流式响应中
    /// 逐块返回 Reasoning 事件（reasoning_content），验证 llm 层正确解析思考通道。
    /// 运行：cargo test -p app -- --ignored reasoning
    #[tokio::test]
    #[ignore = "需要本地网关 + deepseek-v4-pro，手动运行"]
    async fn 端到端_真实网关reasoning事件() {
        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1".into(),
            api_key: "root".into(),
            model: "deepseek-v4-pro".into(),
            context_window: 300_000,
            max_tokens: 0,
            vision: false,
            session_id: String::new(),
        };
        let client = build_client();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("先仔细思考再回答：9.11 和 9.9 哪个大？".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }];
        let mut rx = chat_stream(&client, &cfg, &messages, &[]).await.unwrap();
        let (mut n_reason, mut n_content) = (0, 0);
        while let Some(ev) = rx.recv().await {
            match ev {
                Ok(StreamEvent::Reasoning { .. }) => n_reason += 1,
                Ok(StreamEvent::Delta { .. }) => n_content += 1,
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
        eprintln!("Reasoning 事件数={n_reason}，正文 Delta 事件数={n_content}");
        assert!(
            n_reason > 0,
            "deepseek-v4-pro 应产生 reasoning_content（Reasoning 事件）"
        );
    }

    /// 端到端验证（需本地网关 127.0.0.1:3099 在线）：非流式 + 流式正文两条路径。
    /// 运行：cargo test -p app -- --ignored 端到端_真实网关
    #[tokio::test]
    #[ignore = "需要本地网关 127.0.0.1:3099 在线，手动运行"]
    async fn 端到端_真实网关非流式与流式正文() {
        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1".into(),
            api_key: "root".into(),
            model: "deepseek-v4.1-flash".into(),
            context_window: 300_000,
            max_tokens: 0,
            vision: false,
            session_id: String::new(),
        };
        let client = build_client();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("只回答两个字：你好".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }];
        // 非流式
        let reply = chat_full(&client, &cfg, &messages, &[]).await.unwrap();
        eprintln!(
            "非流式 content={:?} usage={:?}",
            reply.message.content, reply.usage
        );
        assert!(reply
            .message
            .content
            .as_deref()
            .map(|c| !c.is_empty())
            .unwrap_or(false));
        // 流式正文
        let mut rx = chat_stream(&client, &cfg, &messages, &[]).await.unwrap();
        let mut msg = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        };
        let (mut u, mut fr) = (None, None);
        while let Some(ev) = rx.recv().await {
            match ev {
                Ok(ev) => fold_stream_into(&mut msg, &mut u, &mut fr, &ev),
                Err(e) => panic!("{e}"),
            }
        }
        eprintln!(
            "流式 content={:?} finish={:?} usage={:?}",
            msg.content, fr, u
        );
        assert!(msg
            .content
            .as_deref()
            .map(|c| !c.is_empty())
            .unwrap_or(false));
    }

    /// 端到端验证（需本地网关 127.0.0.1:3099 在线）：
    /// 真发一次流式工具调用，验证 SSE 解析与折叠全链路。
    /// 运行：cargo test -p app -- --ignored 流式端到端
    #[tokio::test]
    #[ignore = "需要本地网关 127.0.0.1:3099 在线，手动运行"]
    async fn 流式端到端_真实网关工具调用() {
        let cfg = LlmConfig {
            base_url: "http://127.0.0.1:3099/v1".into(),
            api_key: "root".into(),
            model: "deepseek-v4.1-flash".into(),
            context_window: 300_000,
            max_tokens: 0,
            vision: false,
            session_id: String::new(),
        };
        let client = build_client();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("用 get_weather 查一下北京天气，直接调用工具，不要多余的话。".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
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
            images: Vec::new(),
        };
        let (mut usage, mut finish_reason) = (None, None);
        let mut count = 0;
        while let Some(ev) = rx.recv().await {
            match ev {
                Ok(ev) => {
                    count += 1;
                    eprintln!("[{count}] {ev:?}");
                    fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
                }
                Err(e) => panic!("流错误: {e}"),
            }
        }
        assert!(count > 0, "未收到任何流事件");
        if let Some(calls) = message.tool_calls.as_ref() {
            for c in calls {
                assert!(!c.function.name.is_empty(), "工具名丢失: {c:?}");
            }
        }
        eprintln!(
            "折叠结果: content={:?} finish={:?} usage={:?}",
            message.content, finish_reason, usage
        );
    }

    /// 会话粘性请求头：真实 HTTP mock 网关，断言 coder **确实**发了 `X-Session-Id`。
    ///
    /// 上游中转（octopus 等）按该头做会话 → 渠道粘性；不发时只能按内容指纹推导会话，
    /// 内容前缀一变（裁剪历史 / 换模型 / 改 system）就换会话 → 换渠道 → 上游前缀缓存整段落空。
    /// 因此这条不是「加了个头」的装饰性断言：它守护的是「缓存不因内容漂移而失效」。
    #[tokio::test]
    async fn 会话id请求头随流式与非流式请求发出() {
        use axum::extract::State as AxumState;
        use axum::http::HeaderMap;
        use axum::response::{IntoResponse, Response};
        use axum::routing::post;
        use axum::Router;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct Seen {
            /// 每次请求收到的 `x-session-id`（缺失记空串），按到达顺序累积
            sessions: Arc<Mutex<Vec<String>>>,
            /// 是否收到 Authorization（bearer_auth 未被覆盖的旁证）
            authed: Arc<Mutex<Vec<bool>>>,
        }

        async fn handler(
            AxumState(seen): AxumState<Seen>,
            headers: HeaderMap,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> Response {
            seen.sessions.lock().unwrap().push(
                headers
                    .get("x-session-id")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string(),
            );
            seen.authed
                .lock()
                .unwrap()
                .push(headers.contains_key("authorization"));
            if body
                .get("stream")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                // 极简 SSE：一条正文增量 + finish_reason 首包收尾
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
                    .into_response()
            } else {
                axum::Json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
                }))
                .into_response()
            }
        }

        let seen = Seen {
            sessions: Arc::new(Mutex::new(Vec::new())),
            authed: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(handler))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = build_client();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("hi".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }];
        let base = |session: &str| LlmConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "root".into(),
            model: "m".into(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            session_id: session.into(),
        };

        // ① 流式：带 session → 必须发出
        let cfg = base("sess-stream-1");
        let mut rx = chat_stream(&client, &cfg, &messages, &[])
            .await
            .expect("建立流式请求");
        while let Some(ev) = rx.recv().await {
            if ev.is_err() {
                panic!("mock SSE 不应产生错误事件: {ev:?}");
            }
        }
        // ② 非流式：带 session → 必须发出
        chat_full(&client, &cfg, &messages, &[])
            .await
            .expect("非流式请求");
        // ③ 空 session（标题调用）→ 不得发出（保持与旧请求逐字节一致）
        let cfg_empty = base("");
        chat_full(&client, &cfg_empty, &messages, &[])
            .await
            .expect("空 session 非流式请求");

        server.abort();
        let got = seen.sessions.lock().unwrap().clone();
        assert_eq!(got.len(), 3, "mock 应收到 3 次请求: {got:?}");
        assert_eq!(got[0], "sess-stream-1", "流式请求必须带 X-Session-Id");
        assert_eq!(got[1], "sess-stream-1", "非流式请求必须带 X-Session-Id");
        assert_eq!(got[2], "", "空 session 不得发 X-Session-Id");
        assert!(
            seen.authed.lock().unwrap().iter().all(|b| *b),
            "三条请求都必须保留 Authorization（bearer_auth 不能被覆盖掉）"
        );
    }
}
