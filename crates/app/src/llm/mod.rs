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

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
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

/// 可重试：Network / Timeout / RateLimit / Server / Incomplete；
/// 不可重试：Overflow（上层走上下文压缩）、Auth、Parse、Upstream。
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("请求超时: {0}")]
    Timeout(String),
    #[error("网络错误: {0}")]
    Network(String),
    #[error("请求频率受限(429): {detail}")]
    RateLimit {
        /// 上游给出的建议等待时长（`Retry-After` 家族头，秒）；未提供则为 None。
        /// 重试循环用 `max(阶梯档位, retry_after)` 等待，避免在 provider 明确要求等待时
        /// 仍按阶梯的最短档重试而反复撞 429。
        retry_after: Option<u64>,
        detail: String,
    },
    #[error("认证失败(401/403): {0}")]
    Auth(String),
    #[error("上下文溢出: {0}")]
    Overflow(String),
    /// 上游**服务器端**故障：HTTP 5xx，或 200 里内嵌的 `api_error` / `overloaded_error` 等
    /// 同类错误。文案不写死「(5xx)」——两条来源都算上游服务错误，写死会对内嵌故障撒谎。
    ///
    /// 为什么它也要带 `retry_after`：503 / 529 常与 429 一起出现，且负载均衡与
    /// 网关同样会发 `Retry-After`（限流窗口）。旧实现只看状态码就把这个头丢掉了，
    /// 于是「上游说等 60s」变成「按阶梯等几秒再撞一次」。
    #[error("上游服务错误: {detail}")]
    Server {
        /// 上游建议的等待时长（`Retry-After` 家族头，秒）；未提供则为 None。
        retry_after: Option<u64>,
        detail: String,
    },
    /// 上游**流式响应不完整**：连接关闭时既没有 `finish_reason` 也没有 `[DONE]`，
    /// 说明这一轮的话没说完（连接被掐断、网关提前收尾、进程被杀）。
    ///
    /// 属于可重试，但单独成类（`Recovery::RetryIncomplete`）：它的配额与瞬时故障独立
    /// （见 `agent::compaction::RecoveryBudget`），而且**已收到半截正文**时由上层续写
    /// 而不是重发（见 `agent::STREAM_BREAK_HINT` 与 `agent::MAX_STREAM_CONTINUES`）。
    #[error("流式响应不完整: {0}")]
    Incomplete(String),
    #[error("解析响应失败: {0}")]
    Parse(String),
    #[error("上游返回错误: {0}")]
    Upstream(String),
}

impl LlmError {
    /// 这一轮是「**传到一半断掉**」而不是「上游拒绝 / 正常结束」。
    ///
    /// 判据决定调用方怎么补救：带输出的中途断流**不能重发本轮**（已送达前端的正文
    /// 会随重发再送一遍，前端按 `block_id` 追加 → 正文双写），只能接着续写；
    /// 什么都没收到时重发是零代价的。
    ///
    /// 覆盖四类：流式响应不完整（无 `finish_reason`/`[DONE]`）、传输层错误
    /// （连接被掐断时 reqwest 报的是这个，比干净 EOF 更常见）、空闲超时、
    /// 流中出现非 SSE 垃圾 / 半截 JSON。
    pub fn is_midstream_break(&self) -> bool {
        matches!(
            self,
            LlmError::Incomplete(_) | LlmError::Network(_) | LlmError::Timeout(_)
        )
    }

    /// 是否可自动重试。Overflow 不在此列：上层应先压缩再重试。
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            LlmError::Network(_)
                | LlmError::Timeout(_)
                | LlmError::RateLimit { .. }
                | LlmError::Server { .. }
                | LlmError::Incomplete(_)
        )
    }

    /// 上游建议的等待时长（仅可重试的上游响应可能携带：429 与 5xx）。
    ///
    /// 这是「上游让我们等多久」的**唯一出口**：重试循环、goal 排期都只读它，
    /// 不各自去解析响应头（两处各判一次必漂移）。
    pub fn retry_after(&self) -> Option<u64> {
        match self {
            LlmError::RateLimit { retry_after, .. } | LlmError::Server { retry_after, .. } => {
                *retry_after
            }
            _ => None,
        }
    }

    /// 错误的种类短名（进事件/前端展示用，不给模型看）。
    ///
    /// 取值与前端 `retryKindLabel` 一一对应；未识别的错误一律 `other`。
    pub fn kind(&self) -> &'static str {
        match self {
            LlmError::RateLimit { .. } => "rate_limit",
            LlmError::Server { .. } => "server",
            LlmError::Timeout(_) => "timeout",
            LlmError::Network(_) => "network",
            LlmError::Incomplete(_) => "incomplete",
            LlmError::Auth(_) => "auth",
            LlmError::Overflow(_) => "overflow",
            LlmError::Parse(_) => "parse",
            LlmError::Upstream(_) => "upstream",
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
        // 瞬时故障（含流式中断）：原样再试一次有意义（`is_retryable` 就是这份集合的唯一定义）。
        // 「带部分正文时该续写而不是重发」是**另一种**判断，由 `LlmError::is_midstream_break`
        // 单独表达 —— 两者轴不同，不合成一个枚举（否则 agent 那边要拆两遍）。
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
    /// 瞬时故障（网络/超时/限流/5xx/流式中断）：**不压缩**，原样重试一次。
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
        return LlmError::Server {
            // 200 内嵌错误拿不到响应头（分类发生在解析响应体时，响应已消费），
            // 因此不可能有上游建议的等待时长。
            retry_after: None,
            detail: format!("200 内嵌 {typ}/{code}: {msg}"),
        };
    }
    LlmError::Upstream(msg)
}

/// 按 HTTP 状态与响应体把上游错误分类为 `LlmError`。
/// 400 且命中溢出关键词 → Overflow；401/403 → Auth；429 → RateLimit；5xx → Server；其余 Upstream。
/// `retry_after` 为响应头里 `Retry-After` 家族的解析值（秒），4xx 与 5xx 都有意义：
/// 429 与 503 都会用它表达限流窗口，丢掉它就只能按阶梯盲等。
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
        500..=599 => LlmError::Server {
            retry_after,
            detail,
        },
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
    // 限流头要在 text() 消费 body 前先取出（响应头与正文是两处独立信息）。
    // 4xx 与 5xx 都可能带它：429/503 都会用 `Retry-After` 表达“多久后再来”。
    let retry_after = retry_after_from_headers(resp.headers());
    let code = status.as_u16();
    let text = resp.text().await.unwrap_or_default();
    Err((code, classify_http_error(code, &text, retry_after)))
}

/// 从响应头取「上游建议的等待秒数」。
///
/// 三条来源，按**最早到期**取一个：
/// - `Retry-After`（标准头；秒数或 HTTP-date）—— 取值范围最广，优先信任；
/// - `x-ratelimit-reset-after`（OpenAI/Anthropic 风格的相对秒数）；
/// - `x-ratelimit-reset`（**epoch 秒**，很多网关用这个）。
///
/// 为什么取最早到期而不是最大值：这三个头描述的是**同一个限流窗口**的不同口径，
/// 取最大值等于把窗口当两倍长，白白多等；取最早那个才是“可以试了”。
/// 真正需要保守的地方由阶梯档位（[`RETRY_DELAYS_SECS`]）与
/// [`retry_delay`] 的 `max` 承担，不靠这里多发。
///
/// 为什么自己算而不是只认 `Retry-After`：实测中转站普遍只发 `x-ratelimit-*`，
/// 只认标准头时这些上游的建议全部丢失，表现是「它说等 60s，我们 3s 就撞回去」。
fn retry_after_from_headers(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    retry_after_from_headers_at(headers, now)
}

/// [`retry_after_from_headers`] 的纯函数内核（`now` 显式传入，可单测）。
fn retry_after_from_headers_at(headers: &reqwest::header::HeaderMap, now_unix: u64) -> Option<u64> {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut candidates: Vec<u64> = Vec::new();
    // ① 标准头：秒数或 HTTP-date
    if let Some(v) = text("retry-after").and_then(|v| parse_retry_after(v, now_unix)) {
        candidates.push(v);
    }
    // ② 相对秒数（可能带小数，取整向上去：提前一秒回去就会再撞一次）
    if let Some(v) = text("x-ratelimit-reset-after").and_then(|v| v.parse::<f64>().ok()) {
        if v.is_finite() && v >= 0.0 {
            candidates.push(v.ceil() as u64);
        }
    }
    // ③ epoch 秒（已经是绝对时间，换算成“还剩几秒”）
    if let Some(v) = text("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()) {
        candidates.push(v.saturating_sub(now_unix));
    }
    candidates.into_iter().min()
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
    /// 旧版 text-completions 形状（`choices[].text`）。部分中转把 `/completions` 与
    /// `/chat/completions` 混用，正文就落在这个字段里；不解析就等于把内容丢掉。
    #[serde(default)]
    text: Option<String>,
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
///
/// 不是 JSON 时**不直接判死**：走上兼容阶梯（见 [`compat_reply_from_non_json`]）。
/// 异构中转在 200 下返回纯文本 / SSE 正文 / 网关错误页都是真实存在的行为，
/// 一律回 `Parse` 会让一次本可恢复的请求变成「任务失败」。
fn parse_reply(body: &str) -> Result<ChatReply, LlmError> {
    match serde_json::from_str::<RespBody>(body) {
        Ok(resp) => {
            // 结构体形状能解出来**不代表解对了**：所有字段都是 `#[serde(default)]`，
            // 所以 `{"data":{choices…}}` 这种套了一层的信封会「成功」解成 `choices: []`。
            // 因此先看它到底拿到了内容没，没拿到时再试一次拆信封（顺序不能颠倒：
            // 直接解出的真回复必须优先，拆信封只用来救「空壳成功」）。
            if resp.choices.is_empty() && resp.error.is_none() {
                if let Some(reply) = reply_from_envelope(body) {
                    return Ok(reply);
                }
            }
            reply_from_body(resp, body)
        }
        Err(json_err) => compat_reply_from_non_json(body, json_err),
    }
}

/// 已成功解析出结构体形状时的归一（两条入口共用：直接解析与拆信封后重试）。
fn reply_from_body(resp: RespBody, raw: &str) -> Result<ChatReply, LlmError> {
    if let Some(err) = resp.error.as_ref() {
        return Err(classify_inband_error(err));
    }
    if resp.choices.is_empty() {
        return Err(LlmError::Server {
            // 响应体分类路径拿不到响应头（见 `classify_inband_error` 的同一条理由）。
            retry_after: None,
            detail: format!(
                "200 响应既没有 choices 也没有 error 字段: {}",
                truncate(&redact_secrets(raw), 300)
            ),
        });
    }
    let choice = resp.choices.into_iter().next();
    // 正文来源二选一：`message.content`（chat 形状）优先，缺失时回落 `choices[].text`
    // （text-completions 形状）。只看前者时，把旧形状的网关会返回「空回复」。
    let legacy_text = choice.as_ref().and_then(|c| c.text.clone());
    let message = match choice.as_ref().and_then(|c| c.message.as_ref()) {
        Some(m) => ChatMessage {
            role: "assistant".into(),
            content: m.content.clone().or(legacy_text),
            tool_calls: Some(convert_tool_calls(m.tool_calls.as_deref())),
            tool_call_id: None,
            images: Vec::new(),
        },
        None => ChatMessage {
            role: "assistant".into(),
            content: legacy_text,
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

/// 网关/代理在 HTTP 200 下回的**错误页**特征（小写子串匹配）。
///
/// 只在「正文既不是 JSON 也不是 SSE」时使用，因此不会误伤正常答复；
/// 长度上限（[`INTERSTITIAL_MAX_CHARS`]）进一步把误判面收到「短提示文本」上——
/// 真正的模型答复几乎不会只有几十个字符且恰好命中这些网关措辞。
const INTERSTITIAL_MARKERS: [&str; 14] = [
    "<html",
    "<!doctype",
    "<head",
    "<body",
    "</html",
    "<center",
    "bad gateway",
    "gateway time-out",
    "gateway timeout",
    "service unavailable",
    "temporarily unavailable",
    "no healthy upstream",
    "upstream connect error",
    "cloudflare",
];

/// 错误页判定的长度上限：超过此长度的文本一律当正文（避免把长答复误判成错误页）。
const INTERSTITIAL_MAX_CHARS: usize = 400;

/// 这段文本是否像网关/代理的错误页（而非模型答复）。
fn looks_like_interstitial_error(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > INTERSTITIAL_MAX_CHARS {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    INTERSTITIAL_MARKERS.iter().any(|m| lower.contains(m))
}

/// 正文是否可作为「纯文本答复」使用：非空、不含 NUL/控制字符噪声。
///
/// 上游把 JSON 协议换成了裸文本（网关直通某个不守协议的后端）时，这段文本就是
/// 模型真正的回答——直接当 content 用，比回一个「解析失败」让任务判死有价值得多。
fn usable_plain_text(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    // 可打印率下限（0.8）：二进制/乱码（压缩体、被截断的 UTF-8 块）不得当正文。
    let total = t.chars().count().max(1);
    let printable = t
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .count();
    if printable * 10 < total * 8 {
        return None;
    }
    Some(t.to_string())
}

/// 非 JSON 正文的**兼容阶梯**（非流式；流式侧由 [`fallback_events_from_non_sse`] 复用同一套判据）。
///
/// 顺序即优先级：
/// ① **SSE 正文**——网关忽略了 `stream:false`（或路径混用），回了一整段 SSE；按事件折叠出回复。
/// ② **信封形状**（`{"data":{choices…}}` / `{"result":…}`）——拆一层后重试结构解析。
/// ③ **错误页**——按瞬时故障报（`Server`），让 `chat_with_retry` 退避重试而不是判死。
/// ④ **纯文本正文**——当 content 用（这才是「200 + 非 JSON」最可能的真相）。
/// ⑤ 都不成立 → `Parse`（重试也没用的垃圾正文）。
fn compat_reply_from_non_json(
    body: &str,
    json_err: serde_json::Error,
) -> Result<ChatReply, LlmError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        // 空体不是「模型回了空」：它是一条没有内容的 200，重发有意义。
        return Err(LlmError::Server {
            retry_after: None,
            detail: "200 响应体为空".into(),
        });
    }
    if looks_like_sse(trimmed) {
        return reply_from_sse_text(trimmed);
    }
    if let Some(reply) = reply_from_envelope(trimmed) {
        return Ok(reply);
    }
    if looks_like_interstitial_error(trimmed) {
        return Err(LlmError::Server {
            retry_after: None,
            detail: format!(
                "200 响应不是 JSON（疑似网关/代理错误页，已按瞬时故障重试）: {}",
                truncate(&redact_secrets(trimmed), 300)
            ),
        });
    }
    if let Some(text) = usable_plain_text(trimmed) {
        return Ok(ChatReply {
            message: ChatMessage {
                role: "assistant".into(),
                content: Some(text),
                tool_calls: None,
                tool_call_id: None,
                images: Vec::new(),
            },
            usage: None,
            // 没有协议层结束原因：留空（上层按「有正文」处理）
            finish_reason: None,
        });
    }
    Err(LlmError::Parse(format!(
        "{json_err}: 200 响应既不是 JSON 也不是可读文本: {}",
        truncate(&redact_secrets(trimmed), 300)
    )))
}

/// ② 信封形状：`{"data": {choices…}}` / `{"result": …}` / `{"response": …}`。
///
/// 只在**内层是对象**时尝试拆一层；拆完仍解析不出结构体就返回 None（交给后面的阶梯）。
fn reply_from_envelope(body: &str) -> Option<ChatReply> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    for key in ["data", "result", "response"] {
        let Some(inner) = v.get(key) else { continue };
        if !inner.is_object() {
            continue;
        }
        if let Ok(resp) = serde_json::from_value::<RespBody>(inner.clone()) {
            if !resp.choices.is_empty() {
                return reply_from_body(resp, body).ok();
            }
        }
    }
    None
}

/// 正文是否是 SSE（存在行首 `data:` 行）。
fn looks_like_sse(body: &str) -> bool {
    body.lines()
        .any(|l| l.trim_end_matches('\r').starts_with("data:"))
}

/// 原始字节里是否存在**行首** `data:`（不转字符串：正文可能是任意字节）。
///
/// `from` = 上次扫描结束时的 `buf.len()`（调用方保证其之前的**起始位置**已扫过），
/// 每次从返回值往前回退 `NEEDLE.len()-1` 字节重扫，以覆盖被切到两次读取之间的目标串。
/// 行首判据直接对 `buf` 取前一个字节（不回退到切片外，因此不会漏判也不会越界）：
/// 判据是「行首」而不是「出现过 data:」——JSON 正文里完全可能出现
/// `"content":"data:xxx"` 这类子串，那不代表它是 SSE。
fn data_line_at(buf: &[u8], from: usize) -> bool {
    const NEEDLE: &[u8] = b"data:";
    let mut i = from.saturating_sub(NEEDLE.len() - 1);
    while i + NEEDLE.len() <= buf.len() {
        if &buf[i..i + NEEDLE.len()] == NEEDLE {
            // 行首：文件开头，或前一个字节是换行（CRLF 的前一个是 `\n`，同样命中）
            if i == 0 || buf[i - 1] == b'\n' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// ① SSE 正文：按 `data:` 行折叠出一条完整回复（`[DONE]` 与内嵌 error 同样处理）。
///
/// 上游无视 `stream:false`（或路径混用）时会把整轮 SSE 一次性回给我们，
/// 这段正文**就是**答复——把它当成「解析失败」会白丢一次已经成功的上游调用。
///
/// 一条一行都解析不出 → 报可重试的上游故障（而不是拖去当纯文本正文用：
/// 半截 JSON 当正文会送进上下文，比报错坏得多）。
fn reply_from_sse_text(body: &str) -> Result<ChatReply, LlmError> {
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let mut usage = None;
    let mut finish_reason = None;
    let mut parsed_any = false;
    let mut unparsed = 0u32;
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("data:") else {
            continue;
        };
        let data = rest.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            parsed_any = true;
            continue;
        }
        if let Some(err) = extract_stream_error(data) {
            // 内嵌错误先判：否则会被当成「没有 choices 的 chunk」静默丢掉，
            // 最终表现为「任务成功、正文为空」。
            return Err(err);
        }
        let Ok(chunk) = serde_json::from_str::<StreamChunk>(data) else {
            unparsed += 1;
            continue;
        };
        parsed_any = true;
        for ev in chunk_to_events(chunk) {
            fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
        }
    }
    if !parsed_any {
        return Err(LlmError::Server {
            retry_after: None,
            detail: format!(
                "200 响应是 SSE 但没有一条可解析的 data 行（{unparsed} 条无效）: {}",
                truncate(&redact_secrets(body), 300)
            ),
        });
    }
    Ok(ChatReply {
        message,
        usage,
        finish_reason,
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

/// 一次重试即将开始的通知（给上层转成 UI 事件/日志；llm 层不依赖前端）。
///
/// 为什么由 llm 抛出而不是 agent 自己算：重试发生在**一次调用内部**，调用方
/// 只看到「调用失败」或「调用成功」——它不知道中间重试了几次、等了多久。
/// 要把它展示出来，消息必须从发生的地方出来。
#[derive(Debug, Clone)]
pub struct RetryNotice {
    /// 即将进行的是第几次重试（1 起，共 [`MAX_RETRIES`] 次）
    pub attempt: u32,
    /// 重试次数上限（= [`MAX_RETRIES`]）
    pub max_attempts: u32,
    /// 本次将要等待的秒数（已含阶梯与上游建议取大、并封顶）
    pub delay_secs: u64,
    /// 错误种类短名，见 [`LlmError::kind`]
    pub kind: &'static str,
    /// 脱敏后的错误摘要（给日志/界面一行用）
    pub message: String,
}

/// 重试通知的回调（同步、可跨 `.await` 持有）。
///
/// 为什么不返回 `Future`：调用点只有一个 `sink.emit`（写一条 DB 事件 + 广播），
/// 它是同步的；做成异步会让闭包变成 `async` trait 对象，徒增一层复杂度。
/// 真要异步时调用方自己 `tokio::spawn`（但那时就得自己保证不堵住重试循环）。
pub type RetryNotify<'a> = &'a (dyn Fn(&RetryNotice) + Send + Sync);

/// 带重试的非流式调用：指数退避 2s/4s/8s + ±20% 抖动，仅对 `is_retryable()` 错误重试。
pub async fn chat_with_retry(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<ChatReply, LlmError> {
    chat_with_retry_notified(client, cfg, messages, tools, None).await
}

/// [`chat_with_retry`] 的带通知版本：`notify` 在每次重试即将开始前被调一次。
pub async fn chat_with_retry_notified(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    notify: Option<RetryNotify<'_>>,
) -> Result<ChatReply, LlmError> {
    retry_with_backoff("LLM 调用", CallMode::Chat, cfg, notify, || {
        chat_full(client, cfg, messages, tools)
    })
    .await
}

// ---------------------------------------------------------------------------
// 重试与退避
// ---------------------------------------------------------------------------

/// 重试等待的**固定阶梯**（秒）。
///
/// 为什么不是指数退避（旧实现是 2s/4s/8s + ±20% 抖动，最多 3 次）：
/// 限流（429）与上游过载（503）的真实恢复时间不是「每档翻倍」的形状，而是
/// 「秒级抖动 + 整分钟配额窗口」两段。阶梯用 3/5/10 吸收前者、用 60/120/300
/// 等过后者——每一次等待都落在用户能预期的值上，也让「等待序列」可被逐档断言。
///
/// **表长即重试次数**（6 次重试 / 最多 7 次请求），次数与档位只有这一处定义。
pub const RETRY_DELAYS_SECS: [u64; 6] = [3, 5, 10, 60, 120, 300];

/// 单次等待上限（秒）：上游 `Retry-After` 要求更久时也最多等这么久。
///
/// 为什么必须有上界：等待发生在 agent 循环的 `select!` 里，「停止」按钮要能在
/// 有限时间内生效；同时让「一次调用最坏耗时」可估算（6 次重试的等待合计 500s）。
pub const MAX_RETRY_WAIT_SECS: u64 = 300;

/// 最大重试次数（不含首次）= 阶梯表长。
pub const MAX_RETRIES: u32 = RETRY_DELAYS_SECS.len() as u32;

/// 第 `attempt` 次（0 起）重试前的阶梯档位。
///
/// 越界一律取最后一档：调用方本就用 `attempts_done < MAX_RETRIES` 挡住，这里再
/// 兜一次是为了让「档位越界」退化成「等最久的一档」而不是下标 panic 落到生产路径。
///
/// `pub(crate)`：goal 轮的「到点再试」也读它（见 `goal::retry_backoff_secs`）——
/// 两个层级必须等一样久，否则同一件事在两个界面上说两套时间。
pub(crate) fn retry_step_secs(attempt: u32) -> u64 {
    let last = RETRY_DELAYS_SECS.len() - 1;
    RETRY_DELAYS_SECS[(attempt as usize).min(last)]
}

/// 决定一次重试前的等待时长：阶梯档位与上游建议（`Retry-After` 家族，如有）取较大者，
/// 再受 [`MAX_RETRY_WAIT_SECS`] 封顶。
///
/// `retry_after` 只由可重试的上游错误携带（429 与 5xx）；其余错误为 None → 纯阶梯。
fn retry_delay(attempt: u32, retry_after: Option<u64>) -> Duration {
    let step = retry_step_secs(attempt);
    let secs = retry_after.unwrap_or(0).max(step).min(MAX_RETRY_WAIT_SECS);
    Duration::from_secs(secs)
}

// ---------------------------------------------------------------------------
// 重试等待的实现（可替换）
// ---------------------------------------------------------------------------

/// 重试等待的实现。默认 [`tokio::time::sleep`]；测试可替换为立即返回。
///
/// 为什么等待必须留在**调用处**、而不是 spawn 一个延时任务：重试循环被
/// `agent::stream_round` 的 `select!` 包着，用户按「停止」时 `cancelled_changed()`
/// 当场赢得竞速、等待被丢弃。换成后台任务 + 轮询标志的话，「停止」最长要等满
/// [`MAX_RETRY_WAIT_SECS`]（300s）才生效。
pub type RetryWaitFn = fn(Duration) -> BoxFuture<'static, ()>;

fn default_retry_wait(d: Duration) -> BoxFuture<'static, ()> {
    Box::pin(tokio::time::sleep(d))
}

static RETRY_WAIT: OnceLock<RetryWaitFn> = OnceLock::new();

/// 测试用：把重试等待换成立即返回（幂等），并**记录**每次被请求的等待秒数。
///
/// 为什么需要它：真重试循环的用例（mock 网关 + 真 `chat_with_retry`）现在
/// 第一档就是 3s，不替换的话每条用例白等 3s 起、慢到会被 `cargo test` 的超时/
/// 耐心耗掉；而「等待多久」已由 [`retry_delay`] 的纯函数用例逐档钉住。
///
/// 为什么要记录：光把等待换成立即返回就只能断言「重试了几次」，而
/// 「5xx 带来的 `Retry-After` 真的被用上了」这条（旧实现把它丢掉了）必须
/// 在**真重试循环**里看得见，否则两个方向都是假绿。
#[cfg(test)]
pub(crate) fn noop_retry_wait() {
    fn noop(d: Duration) -> BoxFuture<'static, ()> {
        // 按线程分别记：cargo 并行跑用例，每条 tokio 测试各在自己的线程上
        // （默认 current_thread 运行时），共用一个 Vec 会互相踩掉。
        if let Ok(mut g) = RECORDED_RETRY_WAITS.lock() {
            g.push((std::thread::current().id(), d.as_secs()));
        }
        Box::pin(std::future::ready(()))
    }
    let _ = RETRY_WAIT.set(noop);
}

/// `#[cfg(test)] noop_retry_wait` 的记录簿：(线程 id, 等待秒数)。
#[cfg(test)]
static RECORDED_RETRY_WAITS: std::sync::Mutex<Vec<(std::thread::ThreadId, u64)>> =
    std::sync::Mutex::new(Vec::new());

/// 取出**本线程**记录到的等待秒数序列（读后清空）。
#[cfg(test)]
pub(crate) fn take_recorded_retry_waits() -> Vec<u64> {
    let me = std::thread::current().id();
    let Ok(mut g) = RECORDED_RETRY_WAITS.lock() else {
        return Vec::new();
    };
    let (mine, rest): (Vec<_>, Vec<_>) = g.drain(..).partition(|(t, _)| *t == me);
    *g = rest;
    mine.into_iter().map(|(_, s)| s).collect()
}

fn retry_wait(d: Duration) -> BoxFuture<'static, ()> {
    match RETRY_WAIT.get() {
        Some(f) => f(d),
        None => default_retry_wait(d),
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

/// 通用重试循环：可重试错误按 [`RETRY_DELAYS_SECS`] 阶梯等待，最多 [`MAX_RETRIES`] 次。
/// 供非流式与流式（连接建立阶段）复用。两条路径都在此记录「最近一次调用」，
/// 但含义由 `mode` 区分 —— 见 [`CallMode`]。
async fn retry_with_backoff<T, F, Fut>(
    label: &str,
    mode: CallMode,
    cfg: &LlmConfig,
    notify: Option<RetryNotify<'_>>,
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
                let step = retry_step_secs(attempts_done);
                let delay = retry_delay(attempts_done, e.retry_after());
                if delay.as_secs() > step {
                    tracing::warn!(
                        attempt = attempts_done + 1,
                        retry_after_secs = e.retry_after().unwrap_or(0),
                        step_secs = step,
                        "{label}收到 Retry-After，按上游建议等待（已受单次上限封顶）"
                    );
                }
                tracing::warn!(
                    attempt = attempts_done + 1,
                    max_retries = MAX_RETRIES,
                    delay_ms = delay.as_millis() as u64,
                    error = %e,
                    "{label}失败，准备重试"
                );
                // 通知在**等待之前**发：界面要能看到倒计时，而不是等完了才知道。
                if let Some(f) = notify {
                    f(&RetryNotice {
                        attempt: attempts_done + 1,
                        max_attempts: MAX_RETRIES,
                        delay_secs: delay.as_secs(),
                        kind: e.kind(),
                        message: truncate(&redact_secrets(&e.to_string()), LAST_ERROR_MAX_CHARS)
                            .to_string(),
                    });
                }
                retry_wait(delay).await;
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
    /// 流结束（SSE `[DONE]` / 上游给了 `finish_reason` 后正常收尾）。
    Done,
}

/// [DONE] / finish_reason / 断流三者兼有的收尾判定状态。
///
/// 为什么不只看 `[DONE]`：大量网关**不发** `[DONE]`，只发 `finish_reason`。
/// 只看其中一个信号会把正常结束误判成断流 → 每次请求都白重试一轮。
#[derive(Debug, Default)]
struct StreamProgress {
    /// 收到过任何一条能解析的 `data:` 行（判据：本次响应到底是不是 SSE）。
    /// 全程为假 ⇒ 上游回了非 SSE 正文，走兼容阶梯。
    saw_any_sse: bool,
    /// 收到过正文 / 工具调用 / 思考增量（续写提示据此判断「有没有半截正文」）。
    saw_content: bool,
    /// 收到过 `finish_reason`。
    saw_finish: bool,
    /// 收到过 `[DONE]`。
    saw_done: bool,
}

impl StreamProgress {
    /// 上游是否给过协议层结束信号。不给就说明这一轮的话没说完。
    fn finished(&self) -> bool {
        self.saw_finish || self.saw_done
    }
}

/// 流式事件通道类型。
///
/// 元素仍是 `Result<StreamEvent, LlmError>`（消费端不必区分「通道关闭」的两种含义）：
/// 正常结束一定伴随 `Ok(StreamEvent::Done)`；**没说清就结束**的，读取端会先投递
/// `Err(LlmError::Incomplete)` 再关闭通道。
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

/// 带重试的流式调用：仅连接建立阶段（含非 2xx）失败时按阶梯重试。
/// 一旦进入事件投递阶段不再重试（已投递的部分事件无法回收，重发会重复内容）。
///
/// `notify` 在每次重试即将开始时被调一次（同步）：agent 用它发 `retry` 事件，
/// 让界面在等待期看得见「第 n/6 次，Xs 后重试」。不需要展示时传 `None`。
pub async fn chat_stream_with_retry_notified(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    notify: Option<RetryNotify<'_>>,
) -> Result<StreamReceiver, LlmError> {
    let rx = retry_with_backoff(
        "LLM 流式请求",
        CallMode::StreamSetup,
        cfg,
        notify,
        || chat_stream(client, cfg, messages, tools),
    )
    .await?;
    tracing::info!(
        model = %cfg.model,
        messages = messages.len(),
        est_tokens = crate::context::est_total_tokens(messages),
        "LLM 流式调用已建立（usage/finish_reason 见事件流）"
    );
    Ok(rx)
}

/// 上游在流式请求下回了**非 SSE 的 JSON**（完整 chat 回复体）时的兼容处理。
///
/// 常见的真实行为：网关无视 `stream:true` 直接回一个完整的 `{"choices":[…]}`。
/// 旧实现会把它当成「SSE 里没有 data 行」静默丢掉（或报一句无信息量的「无法解析」），
/// 而那段 JSON 里就是完整答案——用户看到的是「任务莫名结束、没有正文」。
/// 这里把它拆成等价的事件序列喂给消费端，与真流式的下半程完全一致。
fn fallback_events_from_non_sse(buf: &[u8]) -> Option<Vec<StreamEvent>> {
    let raw = String::from_utf8_lossy(buf);
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // ① 完整 JSON 回复体（可选地包在 SSE 的 `data: ` 前缀里）
    let json_text = text.strip_prefix("data:").map(str::trim).unwrap_or(text);
    if let Ok(resp) = serde_json::from_str::<RespBody>(json_text) {
        match reply_from_body(resp, json_text) {
            Ok(reply) => {
                return Some(reply_to_events(&reply, "stream:true 但上游回了非流式 JSON"));
            }
            Err(e) => {
                // 内嵌错误：按分类上报（不拆成事件），让重试/报错走既有链路。
                tracing::warn!("流式请求收到非流式 JSON 且内含错误: {e}");
                return None;
            }
        }
    }
    // ② 纯文本正文（网关直通了一个不守协议的后端）
    if let Some(t) = usable_plain_text(text) {
        if looks_like_interstitial_error(&t) {
            return None; // 错误页：交给上层按瞬时故障重试
        }
        tracing::warn!(
            bytes = t.len(),
            "流式响应不是 SSE 也不是 JSON，按纯文本正文处理（上游未遵守协议）"
        );
        return Some(vec![StreamEvent::Delta { text: t }]);
    }
    None
}

/// 把一条完整回复展开为事件序列（兼容路径用）。
///
/// 事件顺序与真流式一致（正文 → 工具调用 → finish_reason → usage → Done），
/// 因此下游折叠逻辑（`fold_stream_into` / agent 的流消费）一行都不用改。
fn reply_to_events(reply: &ChatReply, why: &str) -> Vec<StreamEvent> {
    tracing::warn!(reason = why, "流式请求收到非流式响应，已当作完整答案是接纳");
    let mut events = Vec::new();
    if let Some(text) = reply.message.content.as_ref().filter(|t| !t.is_empty()) {
        events.push(StreamEvent::Delta { text: text.clone() });
    }
    for (i, call) in reply.message.tool_calls.iter().flatten().enumerate() {
        events.push(StreamEvent::ToolCallDelta {
            index: i,
            id: Some(call.id.clone()),
            name: Some(call.function.name.clone()),
            arguments_delta: call.function.arguments.clone(),
        });
    }
    if let Some(reason) = reply.finish_reason.clone() {
        events.push(StreamEvent::FinishReason { reason });
    }
    if let Some(u) = reply.usage {
        events.push(StreamEvent::Usage(u));
    }
    events.push(StreamEvent::Done);
    events
}

/// 后台任务：按 SSE 规范读响应体，把每个事件解析为 0..n 个 StreamEvent。
/// 消费方丢弃 receiver（取消）时关闭 tx，本任务退出并释放 HTTP 连接。
///
/// 空闲超时：上游保持 TCP 但不发数据（或只发 keep-alive 注释行）超过 [`SSE_IDLE_TIMEOUT_SECS`]
/// 时投递超时错误并停流，释放连接。非流式路径有 [`REQUEST_TIMEOUT_SECS`] 兑底，
/// 流式路径原本没有任何总时长/空闲上限——上游挂起会让 agent 循环永久卡在 rx.recv()。
///
/// 收尾语义（本函数最容易错的一处）：连接关闭**不等于**上游说完了。
/// 只有拿到协议层结束信号（`finish_reason` / `[DONE]`）才算说完；否则先投递
/// `Err(LlmError::Incomplete)`，由 agent 决定「重发 / 续写」。
/// 旧实现无条件补一个 `Done`，于是半截正文被当成「模型说完了」写进历史。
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
        // 收尾证据（finish_reason / [DONE]）：它才是「上游说完了」的判据。
        let mut progress = StreamProgress::default();
        // 是否已确认本次响应是 SSE。
        //
        // 为何不能直接按空行切：非 SSE 的正文（完整 JSON、纯文本）**自己也可能含空行**，
        // 那样切出的碎块既不是事件、又已不是原正文了——兼容阶梯就拿不到可解析的整段。
        // 因此**先确认是 SSE 再按事件切**：真实 SSE 的首包就是 `data:`，判一次即成立；
        // 未确认前整个正文原样累计（上限仍是 [`MAX_SSE_EVENT_BYTES`]）。
        let mut sse_confirmed = false;
        // 上述确认的扫描游标（只扫新增字节，避免大正文下 O(n²)）
        let mut hint_scanned = 0usize;
        loop {
            let next = tokio::select! {
                biased;
                _ = tx.closed() => return,
                _ = tokio::time::sleep(Duration::from_secs(SSE_IDLE_TIMEOUT_SECS)) => {
                    // 空闲超时：投递错误并退出，释放连接。消费端把 Incomplete 错误走
                    // 「重发或续写」的恢复路径，不会无限重试。
                    let _ = tx
                        .send(Err(LlmError::Incomplete(format!(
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
                    if !sse_confirmed && data_line_at(&buf, hint_scanned) {
                        // 首次确认：从头扫一遍（首个事件边界可能早已到达）
                        sse_confirmed = true;
                        scanned = 0;
                    } else if !sse_confirmed {
                        hint_scanned = buf.len();
                    }
                    if sse_confirmed {
                        // 按空行切分完整 SSE 事件，逐条处理
                        while let Some(pos) = find_event_boundary(&buf, scanned) {
                            let raw: Vec<u8> = buf.drain(..pos).collect();
                            scanned = 0;
                            match emit_sse_event(&tx, &raw, &mut unparsed, &mut progress).await {
                                EmitOutcome::Stop => return,
                                EmitOutcome::Continue => {}
                            }
                        }
                    }
                    // 单个 SSE 事件过大：上游异常（不换行的超长行）会让 buf 单调增长。
                    // 超限即断流上报，防止内存被一条畸形事件顶穿。上限 16 MiB：正常
                    // chunk（几 KB）与巨型单步工具参数（几百 KB）都远够用。
                    if buf.len() > MAX_SSE_EVENT_BYTES {
                        let _ = tx
                            .send(Err(LlmError::Incomplete(format!(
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
                    // 连接就绪关闭或读尽。三种情况必须分开（旧实现一律补 Done，正是断流被当成功的根源）：
                    // ① 确实是 SSE（含未处理尾部）：先按事件处理，再看有没有结束信号；
                    // ② 全程没出现过任何 SSE 结构（非 SSE 正文）：走兼容阶梯；
                    // ③ 既不是 SSE、兼容阶梯也接不下：按「不完整」上抛（可重试）。
                    let tail = std::mem::take(&mut buf);
                    if !tail.is_empty()
                        && (sse_confirmed || looks_like_sse(&String::from_utf8_lossy(&tail)))
                    {
                        for piece in split_tail_events(&tail) {
                            match emit_sse_event(&tx, &piece, &mut unparsed, &mut progress).await {
                                EmitOutcome::Stop => return,
                                EmitOutcome::Continue => {}
                            }
                        }
                    } else if !progress.saw_any_sse {
                        // 整段响应里一条 data 行都没有：上游回了非 SSE 正文。
                        // 兼容阶梯拆出的事件已含完整语义（正文 / 工具调用 / 结束信号 / Done），
                        // 直接下发即可——此刻就要 return，无需再维护 progress。
                        if let Some(events) = fallback_events_from_non_sse(&tail) {
                            if !events.is_empty() {
                                for ev in events {
                                    let _ = tx.send(Ok(ev)).await;
                                }
                                tracing::info!(
                                    "流式响应不是 SSE：已按完整响应拆成事件下发（上游未遵守协议）"
                                );
                                return;
                            }
                        }
                    }
                    // 走到这里仍没有结束信号时，上抛「不完整」而不是假装 Done。
                    // 这是本模块最重要的一条：把断流变成**可重试的具名错误**，
                    // 而不是一个会让半截正文落库成功的 Done。
                    if progress.finished() {
                        let _ = tx.send(Ok(StreamEvent::Done)).await;
                    } else {
                        let detail = if progress.saw_content {
                            "上游在未给出结束信号（finish_reason / [DONE]）前断开，已收到部分输出"
                        } else {
                            "上游在未给出结束信号（finish_reason / [DONE]）前断开，没有任何输出"
                        };
                        let _ = tx.send(Err(LlmError::Incomplete(detail.into()))).await;
                    }
                    return;
                }
            }
        }
    });
    rx
}

/// 把连接关闭时残留的尾部拆成 0..n 个完整事件块。
///
/// 上游在最后一个事件后没补空行（或补了半个）时，尾部是一个**没有分隔符**的事件。
/// 旧实现把它整块喂给 `emit_sse_event`（能解析就行），但尾部若是「多个事件粘在一起、
/// 最后一个没换行」就会只处理第一个。按分隔符拆开、最后一块原样收下即可两者兼顾。
fn split_tail_events(tail: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = tail.to_vec();
    let mut scanned = 0usize;
    while let Some(pos) = find_event_boundary(&buf, scanned) {
        out.push(buf.drain(..pos).collect());
        scanned = 0;
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

/// [`emit_sse_event`] 的处理结果（比 bool 更难读错）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmitOutcome {
    /// 继续读流
    Continue,
    /// 已收到结束信号（`[DONE]`）或消费方已关闭：停止读流
    Stop,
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
    progress: &mut StreamProgress,
) -> EmitOutcome {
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
        return EmitOutcome::Continue; // 无 data 行（如注释/keep-alive），忽略
    }
    progress.saw_any_sse = true;
    if data == "[DONE]" {
        progress.saw_done = true;
        let _ = tx.send(Ok(StreamEvent::Done)).await;
        return EmitOutcome::Stop;
    }
    match serde_json::from_str::<StreamChunk>(&data) {
        Ok(chunk) => {
            // SSE 内嵌错误对象（HTTP 200 但流中带 error）
            if let Some(err) = extract_stream_error(&data) {
                let _ = tx.send(Err(err)).await;
                return EmitOutcome::Stop;
            }
            // 结束信号与内容标记先落进 progress：消费端据此判断「本轮完了没」。
            let events = chunk_to_events(chunk);
            for ev in &events {
                match ev {
                    StreamEvent::Delta { .. }
                    | StreamEvent::ToolCallDelta { .. }
                    | StreamEvent::Reasoning { .. } => progress.saw_content = true,
                    StreamEvent::FinishReason { .. } => progress.saw_finish = true,
                    _ => {}
                }
            }
            if events.is_empty() {
                return EmitOutcome::Continue;
            }
            for ev in events {
                if tx.send(Ok(ev)).await.is_err() {
                    return EmitOutcome::Stop;
                }
            }
            EmitOutcome::Continue
        }
        Err(e) => {
            *unparsed += 1;
            // 只对首次失败上报错误，避免刷屏；同时给出片段帮助定位上游返回了什么。
            // 片段会经错误文本落库进持久化上下文：先脱敏（网关错误页可能回显请求头/密钥）。
            if *unparsed == 1 {
                let redacted = redact_secrets(data.trim());
                let snippet = truncate(&redacted, 200);
                // 半截 JSON 也是**断流**（传输被切断）而不是「上游换了个协议」：
                // 判成 Incomplete 才能让上层按传输层故障补救而不是直接判死。
                let msg = format!(
                    "上游流式响应包含无法解析的数据（第 1 次）：{e}；片段: {snippet}\
                     \n常见原因：网关/代理在 200 下返回了非 SSE 正文（HTML 错误页/纯文本），或响应被截断。"
                );
                let kind = if progress.saw_any_sse {
                    LlmError::Incomplete(msg)
                } else {
                    LlmError::Upstream(msg)
                };
                let _ = tx.send(Err(kind)).await;
                return EmitOutcome::Stop;
            }
            tracing::warn!(count = *unparsed, error = %e, "上游流式响应含无法解析的数据行（已忽略）");
            EmitOutcome::Continue
        }
    }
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
