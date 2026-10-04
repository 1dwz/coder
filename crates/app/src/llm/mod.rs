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
    /// 思考参数的发送计划（由模型设置里的思考字段归一而来，唯一实现在
    /// [`crate::thinking::plan`]）。`level = None` 表示不发送任何思考参数 ——
    /// 保证「未配置思考」的请求体与历史版本逐字节一致。
    #[serde(default)]
    pub thinking: crate::thinking::Plan,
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
    /// 上游**服务器端**故障：HTTP 5xx，或 200 里内嵌的 `api_error` / `overloaded_error` 等
    /// 同类错误。文案不再写死「(5xx)」——两条来源都算上游服务错误，写死会对内嵌故障撒谎。
    #[error("上游服务错误: {0}")]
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

    /// 轮次循环拿到**终态**错误后该怎么办（`agent::try_recover` 的唯一判据）。
    ///
    /// 为什么必须分三档而不是「出错就压缩再试」：强制压缩失败会降级成**落库的硬裁剪**
    /// （把历史行标记 `superseded_by`，替换语义），于是「API key 填错」这种与上下文长度
    /// 毫无关系的故障，会在报错之前永久改掉这个会话的活动上下文——而重试必然还是同一个
    /// 401，什么也没换来。
    pub fn recovery(&self) -> Recovery {
        if matches!(self, LlmError::Overflow(_)) {
            return Recovery::Compact;
        }
        // 瞬时故障：原样再试一次有意义（`is_retryable` 就是这份集合的唯一定义）。
        if self.is_retryable() {
            return Recovery::RetryAsIs;
        }
        Recovery::GiveUp
    }
}

/// [`LlmError::recovery`] 的三档答案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// 上下文溢出：强制压缩后重试。
    Compact,
    /// 瞬时故障（网络/超时/限流/5xx）：**不压缩**，原样重试一次。
    RetryAsIs,
    /// 压缩与重试都改变不了结果（认证失败、响应解析失败、请求本身不合法）：直接如实报错。
    GiveUp,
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

/// 上游「服务器端故障」的错误标识。出现在 200 响应的内嵌错误对象里
/// （`type` / `code`，有些网关直接把这个词塞进 `message`），语义等同 HTTP 5xx：
/// 请求本身没问题，**原样再发一次就有意义**。
const TRANSIENT_UPSTREAM_CODES: [&str; 5] = [
    "api_error",
    "server_error",
    "internal_server_error",
    "service_unavailable",
    "overloaded_error",
];

fn is_transient_upstream_code(s: &str) -> bool {
    let t = s.trim().to_ascii_lowercase();
    !t.is_empty() && TRANSIENT_UPSTREAM_CODES.iter().any(|c| *c == t)
}

/// 分类上游**在 200 之下内嵌返回**的错误对象（`{"error":{...}}` 或 `{"error":"文本"}`）。
///
/// 流式与非流式共用这一份判据：两条路径对同一个上游故障给出不同结论，就会出现
/// 「对话会退避重试、而摘要调用直接把任务判死」这种无法解释的差异。
///
/// 顺序是有意义的：
/// ① `invalid_request_error` 是请求本身不合法（重试必然还是同一个错）；
/// ② 溢出关键词优先于内嵌 code —— 部分网关把溢出也报成 `api_error`，
///    判成 Server 就只会原地重试，判成 Overflow 上层才会去压缩上下文；
/// ③ 剩下的按 code 分瞬时/未知。
fn classify_inband_error(err: &serde_json::Value) -> LlmError {
    let field = |k: &str| -> String {
        err.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let (typ, code, msg) = match err {
        serde_json::Value::String(s) => (String::new(), String::new(), s.clone()),
        _ => (field("type"), field("code"), field("message")),
    };
    // 与 classify_http_error 同一要求：错误片段会经 `to_string()` 落库并注入后续每轮请求，
    // 而网关的错误正文常常原样回显请求头 —— 不脱敏就等于把密钥写进持久化上下文。
    let (typ, code, msg) = (
        redact_secrets(&typ),
        redact_secrets(&code),
        redact_secrets(&msg),
    );
    let msg = if msg.is_empty() {
        "upstream error".to_string()
    } else {
        msg
    };
    if typ == "invalid_request_error" {
        return LlmError::Upstream(format!("内嵌请求错误: {msg}"));
    }
    if is_context_overflow(&msg) {
        return LlmError::Overflow(msg);
    }
    if is_transient_upstream_code(&typ)
        || is_transient_upstream_code(&code)
        || is_transient_upstream_code(&msg)
    {
        return LlmError::Server(format!("200 内嵌 {typ}/{code}: {msg}"));
    }
    LlmError::Upstream(msg)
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
///
/// 思考参数按 `cfg.thinking` 写入（见 [`apply_thinking`]）；`level = None`（跟随上游）时
/// **一个键都不写**，保证「未配置思考」的请求体与历史版本逐字节一致。
///
/// 生产路径走 [`build_request_with`]（它要按「降级记忆」覆盖计划），因此本函数
/// 只在测试里用：它代表「不做任何覆盖」的那份请求体。
#[cfg(test)]
fn build_request(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
) -> serde_json::Value {
    build_request_with(cfg, messages, tools, stream, &cfg.thinking)
}

/// 与 [`build_request`] 同，但思考计划可覆盖。
///
/// 存在理由只有一个：上游拒绝思考参数时的降级重试（见 [`post_chat_request`]）。
/// 降级走同一条组装路径，避免「降级后的请求体」与「正常请求体」出现两处实现而漂移。
fn build_request_with(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
    thinking: &crate::thinking::Plan,
) -> serde_json::Value {
    let msgs: Vec<serde_json::Value> = messages.iter().filter_map(message_to_json).collect();
    let mut req = serde_json::json!({ "model": cfg.model, "messages": msgs });
    if !tools.is_empty() {
        req["tools"] = serde_json::to_value(tools).unwrap_or(serde_json::Value::Null);
    }
    if cfg.max_tokens > 0 {
        req["max_tokens"] = serde_json::json!(cfg.max_tokens);
    }
    apply_thinking(&mut req, thinking);
    if stream {
        req["stream"] = serde_json::json!(true);
        req["stream_options"] = serde_json::json!({ "include_usage": true });
    }
    req
}

/// 按 [`crate::thinking::Plan`] 把思考参数写进请求体。
///
/// 每种格式的写法取自 pi `openai-completions.ts::buildParams` 的对应分支。两处容易写错：
///
/// - **关闭思考不等于「什么都不写」**。有些上游需要一个显式的关闭值
///   （OpenRouter 的 `reasoning.effort = "none"`、DeepSeek / z.ai 的 `thinking.type = "disabled"`），
///   不写就等于「跟随上游默认」—— 开关看起来毫无反应。而 OpenAI 原生格式的关闭值只在
///   用户显式写了 `off=值` 时才发：凭空发 `reasoning_effort: "off"` 对多数上游是非法值，
///   反而会把请求打挂。
/// - **认不得的字段不要发**。发一个会被静默忽略的字段，只会让人以为它生效了。
///   预算字段尤其如此，所以本函数一个预算字段都不写（旧玩法，见 [`crate::thinking`]）。
fn apply_thinking(req: &mut serde_json::Value, plan: &crate::thinking::Plan) {
    use crate::thinking::{Format, Level};
    // 未指定等级（`Plan::follow`）= 不发送任何思考参数：这是「未配置思考的请求体与历史版本
    // 逐字节一致」的机械保证，不靠各分支自己记得检查。
    let Some(level) = plan.level else {
        return;
    };
    let on = level != Level::Off;
    let value = plan.on_value().to_string();
    let off_value = plan.off_value().to_string();
    match plan.format {
        Format::Auto | Format::Openai => {
            if !plan.effort {
                return;
            }
            if on {
                req["reasoning_effort"] = serde_json::json!(value);
            } else if !off_value.is_empty() {
                req["reasoning_effort"] = serde_json::json!(off_value);
            }
        }
        Format::Openrouter => {
            let effort = if on {
                value
            } else if off_value.is_empty() {
                "none".to_string()
            } else {
                off_value
            };
            req["reasoning"] = serde_json::json!({ "effort": effort });
        }
        Format::Deepseek => {
            // 关闭形态**无条件发**：这个格式有公认的关闭写法，而「不发」等于跟随上游默认
            // （推理模型默认就思考），等于关不掉。
            req["thinking"] =
                serde_json::json!({ "type": if on { "enabled" } else { "disabled" } });
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::Together => {
            req["reasoning"] = serde_json::json!({ "enabled": on });
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::Zai => {
            req["thinking"] = if on {
                serde_json::json!({ "type": "enabled", "clear_thinking": false })
            } else {
                serde_json::json!({ "type": "disabled" })
            };
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::Qwen => {
            req["enable_thinking"] = serde_json::json!(on);
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::StringThinking => {
            if on {
                req["thinking"] = serde_json::json!(value);
            } else if !off_value.is_empty() {
                req["thinking"] = serde_json::json!(off_value);
            }
        }
        Format::ChatTemplate => {
            req["chat_template_kwargs"] =
                serde_json::json!({ "enable_thinking": on, "preserve_thinking": true });
        }
    }
}

/// 发送一次 chat/completions 请求（流式/非流式共用），返回成功响应。
///
/// # 思考参数被拒时的降级
///
/// 思考参数是我们**可选新增**的字段，异构网关可能对未知字段直接 400/422
/// （本机网关忽略未知字段，但那是它的宽容，不能当作所有上游的保证）。
/// 若因它导致整个请求失败，用户看到的会是「以前能用，开了思考就全挂」——不可接受。
///
/// 因此：**带思考参数收到 400/422 时，去掉思考参数再发一次**（只降一次）。
/// - 第二次成功 → 本次调用正常进行，思考配置不生效，日志留痕；
/// - 第二次仍失败 → 返回**第二次**的错误（真实的失败原因，不拿第一次的 400 顶替）；
/// - 本来就没有思考参数（`level = None`）→ 不做任何额外请求，行为与历史完全一致。
///
/// **被拒一次即记住**（[`mark_thinking_rejected`]）：同一个模型 + 同一组思考参数被 400/422
/// 拒绝是**确定性**的，没必要每个请求都先白撞一次上游（流式路径还要多建一条连接）。
/// 保存模型设置时按名字清掉记忆（[`forget_thinking_rejection`]）：用户改了配置就该重新给一次机会。
async fn post_chat_request(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
) -> Result<reqwest::Response, LlmError> {
    let accept = if stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    // 已被上游拒绝过思考参数的模型：直接按「不发送思考参数」构造，不再每个请求先白撞一次 4xx。
    let plan = if cfg.thinking.is_follow() || thinking_rejected(&cfg.model) {
        crate::thinking::Plan::follow()
    } else {
        cfg.thinking.clone()
    };
    let body = build_request_with(cfg, messages, tools, stream, &plan);
    match post_raw(client, cfg, &body, accept).await {
        Ok(resp) => Ok(resp),
        Err((status, err)) => {
            let rejected_thinking = matches!(status, 400 | 422) && plan.emits_request_fields();
            if !rejected_thinking {
                return Err(err);
            }
            mark_thinking_rejected(&cfg.model);
            tracing::warn!(
                model = %cfg.model,
                status,
                thinking = ?plan,
                "上游拒绝请求（可能是思考参数不被支持），去掉思考参数后重试一次"
            );
            let retry_body = build_request_with(
                cfg,
                messages,
                tools,
                stream,
                &crate::thinking::Plan::follow(),
            );
            post_raw(client, cfg, &retry_body, accept)
                .await
                .map_err(|(_, second)| second)
        }
    }
}

/// 曾被上游 4xx 拒绝过思考参数的模型名（FIFO，硬上限 [`MAX_THINKING_REJECTIONS`]）。
///
/// 降级本身是「先撞一次 400 再重发」；对**每次请求都带思考参数**的配置来说，这意味着
/// 每个请求都要白打一次上游。确定性拒绝记住一次即可，之后直接按「不发送思考参数」构造请求。
///
/// 有界性：FIFO + 硬上限，不随时间增长（`.coder/rules/7x24服务器标准.md`）。
static THINKING_REJECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 降级记忆的容量：模型列表通常只有几个，64 足够容纳「多套配置来回切」的场景，
/// 又不会因为模型名频繁变化（每次改配置换一个名字）而无限增长。
const MAX_THINKING_REJECTIONS: usize = 64;

/// 该模型的上游是否已确认拒绝思考参数。
fn thinking_rejected(model: &str) -> bool {
    THINKING_REJECTED
        .lock()
        .map(|g| g.iter().any(|m| m == model))
        .unwrap_or(false)
}

/// 记住「该模型的上游不接受思考参数」。已存在则不动（避免重复项挤掉别人）；
/// 满员时淘汰最早的。
fn mark_thinking_rejected(model: &str) {
    let Ok(mut guard) = THINKING_REJECTED.lock() else {
        return;
    };
    if guard.iter().any(|m| m == model) {
        return;
    }
    if guard.len() >= MAX_THINKING_REJECTIONS {
        guard.remove(0);
    }
    guard.push(model.to_string());
}

/// 忘掉某模型的降级记忆。保存模型设置时调用：用户改了思考配置就该重新给一次机会。
pub(crate) fn forget_thinking_rejection(model: &str) {
    if let Ok(mut guard) = THINKING_REJECTED.lock() {
        guard.retain(|m| m != model);
    }
}

/// 正在被降级的模型名清单，供 `GET /api/settings` 如实展示。
///
/// 「失效必须可见」：降级是静默的（任务照常成功），不展示出来用户就永远不知道
/// 自己设的思考等级其实一个字段都没发出去。
pub fn thinking_rejected_models() -> Vec<String> {
    THINKING_REJECTED
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 发送一次请求并做非 2xx 分类；`Err` 里带上 HTTP 状态码（供降级判定使用）。
async fn post_raw(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    body: &serde_json::Value,
    accept: &str,
) -> Result<reqwest::Response, (u16, LlmError)> {
    let resp = apply_headers(client.post(endpoint(cfg)), cfg)
        .header("Content-Type", "application/json")
        .header("Accept", accept)
        .json(body)
        .send()
        .await
        .map_err(|e| (0, classify_transport_error(&e)))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    // 429 的 Retry-After 头在 text() 消费 body 前先取出（响应仍是完整的）
    let retry_after = parse_retry_after_header(&resp);
    let code = status.as_u16();
    let text = resp.text().await.unwrap_or_default();
    Err((code, classify_http_error(code, &text, retry_after)))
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
    /// 网关在 **HTTP 200** 下回吐的错误对象。必须显式接住：`choices` 是 `#[serde(default)]`，
    /// 少了它就等于 `choices: []`，于是「上游失败」会被解析成「模型回了个空消息」。
    #[serde(default)]
    error: Option<serde_json::Value>,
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
///
/// 两条「什么都没拿到」的路径都必须报错，不能返回空消息：
/// - 带 `error`：网关在 200 下回内嵌错误（分类见 [`classify_inband_error`]）；
/// - 既无 `error` 也无 `choices`：上游没履行协议，按 5xx 同档处理（值得重试一次，
///   但绝不能当成「模型回了空」——那会让任务静默结束，用户看不到任何失败痕迹）。
fn parse_reply(body: &str) -> Result<ChatReply, LlmError> {
    let resp: RespBody =
        serde_json::from_str(body).map_err(|e| LlmError::Parse(format!("{e}: {body:.500}")))?;
    if let Some(err) = resp.error.as_ref() {
        return Err(classify_inband_error(err));
    }
    if resp.choices.is_empty() {
        return Err(LlmError::Server(format!(
            "200 响应既没有 choices 也没有 error 字段: {}",
            truncate(&redact_secrets(body), 300)
        )));
    }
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
    // 超时必须包住**整笔**请求（含 body 读取）：reqwest 0.13 客户端默认无 total timeout
    // （只有连接超时），若只包发送（内部到 `.send()` 返回为止），上游在返回
    // 响应头之后挂起不吐 body 时会无限等待——请求永远不返回、也不触发重试。
    let text = tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), async {
        let resp = post_chat_request(client, cfg, messages, tools, false).await?;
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
    retry_with_backoff("LLM 调用", CallMode::Chat, cfg, || {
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

// ---------------------------------------------------------------------------
// 最近一次 LLM 调用（被动观察，不做主动探测）
// ---------------------------------------------------------------------------

/// 这次调用走到哪一步算「结束」：
/// - `chat`：非流式请求，返回即拿到完整正文；
/// - `stream_setup`：流式请求的**建立阶段**（到首包之前）。流中的失败发生在返回通道里、
///   不经过这里，所以建立成功**不等于**整轮成功 —— 读数必须能区分，否则「最近一次调用：成功」
///   会在上游只撑到一半时撒谎。
#[derive(Debug, Clone, Copy)]
pub enum CallMode {
    Chat,
    StreamSetup,
}

impl CallMode {
    /// 进入 JSON 的稳定字面量（前端按值映射文案，未知值走中性兜底）。
    pub fn as_str(&self) -> &'static str {
        match self {
            CallMode::Chat => "chat",
            CallMode::StreamSetup => "stream_setup",
        }
    }
}

/// 写进健康读数与界面的「最近一次**已结束**的 LLM 调用」：一次成功返回，
/// 或退避重试用尽后的最终失败（中间的重试不记录，否则健康页会随退避闪烁）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LastLlmCall {
    /// Unix 毫秒
    pub at_unix_ms: u64,
    pub ok: bool,
    /// 见 [`CallMode`]
    pub mode: &'static str,
    pub model: String,
    /// 实际发出的请求次数（1 = 一次就成功，或一次就判死）
    pub attempts: u32,
    /// 最终失败的错误文本（入库前已脱敏 + 截断）
    pub error: Option<String>,
}

/// 错误文本的显示上限：健康页一行放不下，而完整原因在 run 的 `status.error` 里看得到。
const LAST_ERROR_MAX_CHARS: usize = 180;

static LAST_LLM_CALL: std::sync::Mutex<Option<LastLlmCall>> = std::sync::Mutex::new(None);

/// `LAST_LLM_CALL` 是**进程级**读数，而 cargo 默认多线程跑用例：
/// 任何写入或断言它的测试都必须先拿这把锁，否则两条用例会互相盖掉对方的读数
/// （表现为与产品代码无关的偶发失败）。用 tokio 的异步锁：测试体要跨 `await` 持有，
/// 标准库锁的 guard 跨 await 会被 clippy 判定为隐患（同 `health::INTEGRITY_TEST_LOCK`）。
#[cfg(test)]
pub(crate) static LLM_RECORD_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) async fn llm_record_lock() -> tokio::sync::MutexGuard<'static, ()> {
    LLM_RECORD_TEST_LOCK.lock().await
}

pub(crate) fn record_llm_call(
    mode: CallMode,
    model: &str,
    ok: bool,
    attempts: u32,
    error: Option<&LlmError>,
) {
    let at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let entry = LastLlmCall {
        at_unix_ms,
        ok,
        mode: mode.as_str(),
        model: model.to_string(),
        attempts,
        error: error
            .map(|e| truncate(&redact_secrets(&e.to_string()), LAST_ERROR_MAX_CHARS).to_string()),
    };
    if let Ok(mut g) = LAST_LLM_CALL.lock() {
        *g = Some(entry);
    }
}

/// 供 `/api/health` 读取。`None` = 本次进程还没发起过 LLM 调用，
/// 前端必须显示成「—」而不是「成功」或「失败」：没数据不是好消息也不是坏消息。
pub fn last_llm_call() -> Option<LastLlmCall> {
    LAST_LLM_CALL.lock().ok().and_then(|g| g.clone())
}

/// 通用重试循环：可重试错误按退避重试，最多 `MAX_RETRIES` 次。
/// 供非流式与流式（连接建立阶段）复用。两条路径都在此记录「最近一次调用」，
/// 但含义由 `mode` 区分 —— 见 [`CallMode`]。
async fn retry_with_backoff<T, F, Fut>(
    label: &str,
    mode: CallMode,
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
                record_llm_call(mode, &cfg.model, true, attempts_done + 1, None);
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
                record_llm_call(mode, &cfg.model, false, attempts_done + 1, Some(&e));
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
    /// 思考增量（`delta.reasoning_content` 或 `delta.reasoning`，两者同义）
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
    /// 思考内容（另一些模型/网关用这个字段名，例如 glm 系）。
    ///
    /// 必须并列解析：只认 `reasoning_content` 时，用 `reasoning` 返回思考的上游
    /// 会被**静默丢弃**——前端思考块永远为空，用户看到的是「思考配置没反应」。
    #[serde(default)]
    reasoning: Option<String>,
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

/// 克隆一个非空字符串；空串或 None 返回 None（空串必须视为缺失）。
fn non_empty(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

/// 把一个流式 chunk 转为 0..n 个本层事件。
fn chunk_to_events(chunk: StreamChunk) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for choice in &chunk.choices {
        if let Some(text) = non_empty(&choice.delta.content) {
            events.push(StreamEvent::Delta { text });
        }
        // 两个字段名互为同义（不同上游各用其一），并列解析——只认一个时，
        // 用另一个的上游会被静默丢弃，用户看到的是「思考配置没反应」。
        if let Some(text) = non_empty(&choice.delta.reasoning_content)
            .or_else(|| non_empty(&choice.delta.reasoning))
        {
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

/// 发起流式调用（单次，不重试）。建立失败（含非 2xx）立即返回 Err；
/// 成功则在后台任务解析 SSE 并投递事件。
///
/// 发送（含「思考参数被拒 → 去掉后重试一次」的降级）收在 `post_chat_request`。
pub async fn chat_stream(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let resp = post_chat_request(client, cfg, messages, tools, true).await?;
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
    let rx = retry_with_backoff("LLM 流式请求", CallMode::StreamSetup, cfg, || {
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
    Some(classify_inband_error(err))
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
                let val_start = if out[at..].starts_with('"') {
                    at + 1
                } else {
                    at
                };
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
mod tests;
