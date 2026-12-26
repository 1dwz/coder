//! OpenAI 兼容 `chat/completions` 自研客户端（reqwest + 手写 SSE）。
//!
//! 不依赖第三方 SDK：直接构造 HTTP 请求、按 SSE 规范切分事件、宽松解析流式 chunk。
//! 之所以自研而非用 async-openai：本项目网关（deepseek 兼容层）会发非标准字段
//! （非结束 chunk 带 `finish_reason:""`、工具调用后续分片用空串而非省略），
//! 用宽松结构直接解析比适配 SDK 的严格类型更简单，代码量也更小。
//!
//! 对外契约（供 agent / context 复用，保持稳定）：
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

// 子模块：本模块只留对外数据类型、错误分类与装配。
// 导入是双侧 glob：子模块 `use super::*` 能看到父模块的私有绑定（它是后代），
// 所以公共 DTO 与 `reqwest` / `serde` 不必在每个子文件里各写一遍。
// 每个 glob 都不能省：子模块之间没有直接 use 关系，都靠父模块这条绑定互相看到。
mod chat;
mod http;
mod record;
mod reply;
mod stream;
/// 启发式 token 估算（`context` / `llm` / `agent` 共用的唯一实现）。
pub mod tokens;
mod util;

use self::chat::*;
// `pub(crate)`：`build_request_with` 的第二个返回值（「体里真的写了思考字段吗」）需要被
// 其它模块的用例直接断言——那是这条事实的唯一来源，不让它可见就只能在外面重列字段名。
pub(crate) use self::http::*;
pub use self::record::*;
use self::reply::*;
use self::stream::*;
use self::util::*;

// 对外（`crate::model::llm::X`）仍被引用的条目必须重新导出：`pub use` 要求条目本身是 `pub`。
pub use self::chat::chat_with_retry;
pub use self::chat::chat_with_retry_budget;
#[cfg(test)]
pub use self::chat::noop_retry_wait;
pub(crate) use self::chat::retry_step_secs;
pub use self::chat::RetryNotice;
pub use self::chat::MAX_RETRIES;
pub use self::http::build_client;
pub(crate) use self::http::forget_thinking_rejection;
pub use self::http::thinking_rejected_models;
#[cfg(test)]
pub(in crate::model::llm) use self::http::thinking_rejected_test_lock;
#[cfg(test)]
pub(in crate::model::llm) use self::http::{mark_thinking_rejected, MAX_THINKING_REJECTIONS};
pub use self::record::last_llm_call;
#[cfg(test)]
pub use self::record::llm_record_lock;
pub use self::record::CallMode;
pub use self::stream::chat_stream_with_retry_notified;
pub use self::stream::fold_stream_into;
pub use self::stream::StreamEvent;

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
    /// assistant 消息的**思考原文**（上游的 `reasoning_content` / `reasoning`）。
    ///
    /// 只在**历史回传**时有意义：DeepSeek 思考模式要求把此前每一轮的思考随请求送回，
    /// 缺了它、且该轮带 `tool_calls` 时上游直接 400
    /// 「The `reasoning_content` in the thinking mode must be passed back to the API」。
    /// 是否真的写进请求体由 [`crate::model::thinking::replays_reasoning`] 判定（见
    /// [`http::message_to_json`]），这里只负责把事实带到 llm 层。
    ///
    /// 与 `db::Message::reasoning` 是同一份数据的两种载体：那是持久化（刷新后前端渲染
    /// 思考块），这是本轮请求的历史回放。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

impl ChatMessage {
    /// 一条**纯文本**消息：`content` 有值，其余字段全空。
    ///
    /// 全仓 40+ 处构造点里绝大多数都是这一种（系统提示、用户输入、上下文段、续跑提示、
    /// 工具结果摘要……），逐字段写满 8 行不但噪音大，还容易漏字段——例如漏了
    /// `images: Vec::new()` 就得靠编译器补，漏写 `reasoning: None` 则会带上别人的旧思考。
    /// 需要工具调用 / 图片 / 思考原文的那几处仍写完整字面量（那才是它们该显眼的地方）。
    pub fn text(role: &str, content: impl Into<String>) -> Self {
        Self {
            role: role.to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        }
    }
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
    /// [`crate::model::thinking::plan`]）。`level = None` 表示不发送任何思考参数 ——
    /// 保证「未配置思考」的请求体与历史版本逐字节一致。
    #[serde(default)]
    pub thinking: crate::model::thinking::Plan,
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
    /// 而不是重发（见 `agent::STREAM_BREAK_HINT`）。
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
    /// 这是「上游让我们等多久」的**唯一出口**：重试循环只读它，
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
///
/// 词表取自 rig-core 0.46 `error/retry.rs::OVERFLOW`（覆盖 pi 实测过的二十余家上游
/// 措辞），再并上本仓早期的 5 条宽口径词。
///
/// 为什么必须这么全：**误判成 `Upstream` 的代价是直接放弃**——`Upstream` 落在
/// `Recovery::GiveUp`，上层既不压缩上下文也不再重试。旧词表识别不了
/// `prompt is too long` / `input is too long for requested model` /
/// `reduce the length of the messages` / `exceeded model token limit` 这些真实文案。
const OVERFLOW_MARKERS: &[&str] = &[
    // 本仓早期的宽口径词（保持既有判定面，不要删）
    "context length",
    "maximum context",
    "context window",
    "context_window",
    // rig-core 词表
    "prompt is too long",
    "prompt too long",
    "prompt exceeds max length",
    "request_too_large",
    "input is too long for requested model",
    "exceeds the context window",
    "maximum context length",
    "maximum prompt length is",
    "reduce the length of the messages",
    "maximum allowed input length",
    "than the model's context length",
    "than the models context length",
    "greater than the context length",
    "exceeds the limit of ",
    "exceeds the available context size",
    "context window exceeds limit",
    "exceeded model token limit",
    "but the configured context size is",
    "model_context_window_exceeded",
    "exceeded context length",
    "exceeded max context length",
    "range of input length should be",
    "context_length_exceeded",
    "context length exceeded",
    "too many tokens",
    "token limit exceeded",
    // 「上下文满了，清一下再试」（2026-11-17 从**生产库**取证）。
    //
    // 实测原文（`runs.error` 里一条 406，外层被网关折成 400）：
    //   `qoder: chat failed (HTTP 406): code=406 message=Session blocked, Please clear
    //    context try again`
    // 这是**会话上下文满了**，处置是压缩后重试（`Recovery::Compact`），而当时它既不匹配
    // 任何溢出词、也不是 408/429/5xx，于是被判成终态 `Upstream`(`GiveUp`)：
    // 一次「清一下上下文就能继续」的故障被报成「LLM 调用失败」，任务当场结束，
    // 且模型/用户都看不出下一步该做什么。
    "clear context",
    "session blocked",
];

/// 与溢出措辞**重叠**的限流 / 宕机措辞（小写）。
///
/// 为什么必须反向排除：`too many tokens` 同时出现在限流正文里
/// （「too many tokens per minute」），而限流被误判成溢出会触发强制压缩 → 压缩失败
/// 降级成**落库的硬裁剪**（`superseded_by` 替换语义）——「等 60 秒就好」的一次抖动
/// 会因此永久改掉该会话的活动上下文，且重试必然还是同一个 429。
/// 判据与 rig-core `error/retry.rs::says_rate_limit` 一致。
fn says_rate_limit(text: &str) -> bool {
    text.starts_with("throttling error:")
        || text.starts_with("service unavailable:")
        || text.contains("rate limit")
        || text.contains("too many requests")
}

fn is_context_overflow(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    // 先排除限流/宕机：它们与溢出共用措辞，误归成溢出的后果见 [`says_rate_limit`]。
    if says_rate_limit(&lower) {
        return false;
    }
    OVERFLOW_MARKERS.iter().any(|m| lower.contains(m))
        || (lower.contains("input token count") && lower.contains("exceeds the maximum"))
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
/// ① 溢出关键词优先于一切 —— OpenAI 官方把溢出报成
///    `type: invalid_request_error` + 「This model's maximum context length is …」。
///    若 `invalid_request_error` 先判，这条会落进 `Upstream`(`GiveUp`)，而正确动作是
///    压缩上下文后重试；同时部分网关把溢出报成 `api_error`，判成 Server 也只会原地重试。
/// ② 网关折叠的上游瞬时状态（正文 `upstream http error [408]`）也要先于 type 判：这类网关
///    把所有上游失败都披成 `invalid_request_error`，先判 type 会把一次超时判成终态。
/// ③ `invalid_request_error`（已排除溢出与折叠状态的措辞）是请求本身不合法，重试必然还是同一个错；
/// ④ 限流措辞 → `RateLimit`（可重试）。它必须单独成档：溢出判定刚把
///    「too many tokens per minute」这类措辞排除出去，不能顺手把它丢进 `GiveUp`；
/// ⑤ 剩下的按 code 分瞬时/未知。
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
    // ① 溢出先判：`invalid_request_error` 是 OpenAI 报溢出时的标准 type，
    //    先判 type 会把「压缩一下就能救」的故障判成 GiveUp（见本函数文档的次序说明）。
    if is_context_overflow(&msg) {
        return LlmError::Overflow(msg);
    }
    // ② 网关折叠的上游状态要先于 `invalid_request_error` 判：这类网关把**所有**上游失败
    //    都披成 `invalid_request_error`，先判 type 会让「上游 408 超时」掉进 `Upstream`(`GiveUp`)，
    //    而正确动作是原样重试（与 `classify_http_error` 的同一分支保持同源）。
    //    拒绝档（401/403）同样在这里给可读文案，理由见 `embedded_denial_hint`。
    if let Some(e) = classify_folded(&msg) {
        return e;
    }
    if typ == "invalid_request_error" {
        return LlmError::Upstream(format!("内嵌请求错误: {msg}"));
    }
    // ③ 限流：溢出判定已把限流措辞排除在外，这里必须接住，否则它掉进 `Upstream`
    //    (`GiveUp`) —— 一次限流被当成终态故障，任务直接判死。
    //    等待建议可能写在正文里（OpenAI「try again in 1.5s」），一并取。
    if is_rate_limit_code(&typ)
        || is_rate_limit_code(&code)
        || says_rate_limit(&msg.to_ascii_lowercase())
    {
        return LlmError::RateLimit {
            retry_after: retry_after_from_body(&msg),
            detail: format!("200 内嵌 {typ}/{code}: {msg}"),
        };
    }
    if is_transient_upstream_code(&typ)
        || is_transient_upstream_code(&code)
        || is_transient_upstream_code(&msg)
    {
        return LlmError::Server {
            // 200 内嵌错误拿不到响应头（分类发生在解析响应体时，响应已消费），
            // 但正文里可能写着「try again in 1.5s」，那是唯一还能拿到的建议。
            retry_after: retry_after_from_body(&msg),
            detail: format!("200 内嵌 {typ}/{code}: {msg}"),
        };
    }
    LlmError::Upstream(msg)
}

/// 上游用 `type` / `code` 声明「命中限流」的取值。
///
/// 与 [`TRANSIENT_UPSTREAM_CODES`] 分开：限流可重试、等待时长另有含义（按上游建议等），
/// 而 5xx 是服务端故障。两者都还原样重试，但读数与等待策略不同，不该合成一档。
const RATE_LIMIT_CODES: [&str; 3] = ["rate_limit_error", "rate_limit_exceeded", "rate_limit"];

fn is_rate_limit_code(s: &str) -> bool {
    let t = s.trim().to_ascii_lowercase();
    !t.is_empty() && RATE_LIMIT_CODES.iter().any(|c| *c == t)
}

/// 正文里「网关折叠上游真实状态码」的标记前缀，形如 `upstream http error [408]: `。
const EMBEDDED_STATUS_MARKER: &str = "upstream http error [";

/// 从错误正文取出被网关折叠掉的上游真实状态码。
///
/// 为什么需要它：本地聚合网关（manifold）的既定口径是**不向客户端泄漏上游状态**，
/// 一律以 `400 + invalid_request_error` 回包，真实状态只留在正文的
/// `upstream http error [NNN]` 里。于是「上游 408 超时」到达本层时只剩 400 的形状，
/// 被 `classify_http_error` 判成 `Upstream`(`GiveUp`) → 一次退避重试都没有，任务当场判死。
///
/// 只认这个明确标记、且只认数字：正文里随便出现的数字不该被当成上游状态。
fn embedded_upstream_status(body: &str) -> Option<u16> {
    // 先转小写再找：标记本身是 ASCII，`to_ascii_lowercase` 不改字节长度，
    // 因此这里的下标可以安全地回切原文（也避免中文正文里按下标切片踩字符边界）。
    let lower = body.to_ascii_lowercase();
    let start = lower.find(EMBEDDED_STATUS_MARKER)? + EMBEDDED_STATUS_MARKER.len();
    let rest = &lower[start..];
    let end = rest.find(']')?;
    rest[..end].trim().parse::<u16>().ok()
}

/// 正文折叠的上游状态若属**瞬时**故障，还原成对应的可重试错误；否则 `None`。
///
/// 判定与 [`classify_http_error`] 的状态码档位同源：408 超时 / 418 上游模型服务故障 /
/// 429 限流 / 5xx 服务端故障都是「原样再发一次有意义」。真正的 400（参数非法、图片格式
/// 不支持）**必须留在 `Upstream`**：网关也可把上游的 400 折成外层 400，重试它只会得到
/// 同一个 400，而误判成可重试会把重试预算烧在一个不可能恢复的错误上。
fn embedded_transient_error(detail: &str) -> Option<LlmError> {
    let status = embedded_upstream_status(detail)?;
    // 正文里可能写着「try again in 1.5s」之类的建议（见 `retry_after_from_body`）。
    let retry_after = retry_after_from_body(detail);
    match status {
        429 => Some(LlmError::RateLimit {
            retry_after,
            detail: detail.to_string(),
        }),
        // 上游超时与服务端故障同一处置：原样重试。不归 `Timeout` 是因为后者还表达
        // 「传到一半断掉」（`is_midstream_break`），而这里一个字都还没收到。
        //
        // 418 不是标准用法，但**真实上游会用**（2026-11-17 生产取证，会话 `eb4912c4`）：
        //
        // ```text
        // upstream http error [418]: qoder: chat failed (HTTP 418): code=418
        //   message={"code":"provider_error","message":"Error in upstream response",
        //            "type":"provider_error","details":"<400> InternalError.Algo:
        //            An error occurred in model serving …"}
        // ```
        //
        // 它是**模型服务侧的一次故障**，不是「请求写错了」：同一会话 12 秒前刚用 203,697
        // tokens 成功，同一秒别的会话也在成功，只有那一条请求连吃两次 418（同一个
        // `request_id`）。当时它既不匹配溢出词、也不在 408/429/5xx 里，于是被判成终态
        // `Upstream`(`GiveUp`) —— 一次「再发一次就过去」的抖动把整个任务判死了。
        408 | 418 | 500..=599 => Some(LlmError::Server {
            retry_after,
            detail: detail.to_string(),
        }),
        _ => None,
    }
}

/// 折叠进正文的上游拒绝里，「额度/套餐」类措辞（小写匹配）。
///
/// 为什么必须与真正的鉴权失败分开：两者的正确动作相反——
/// key 失效要换 key，而额度/套餐不足需要压缩上下文、换模型或充值，换 key 毫无用处。
/// 报同一句「认证失败」只会把人引向错误的方向。
///
/// `pricingurl` 取自 qoder 的原文（`{"pricingUrl":"https://qoder.com.cn/pricing?..."}`），
/// 那是它让你去买套餐的那句话。
const QUOTA_MARKERS: &[&str] = &[
    "pricingurl",
    "quota",
    "insufficient",
    "balance",
    "billing",
    "credit",
];

/// 折叠的上游拒绝（401/403）→ 一句**人能直接照做**的话；认不出则 `None`（原样上报）。
///
/// 背景：折叠网关（manifold）把上游 403 统一折成外层 `400 + invalid_request_error`，
/// 于是 [`classify_http_error`] 的 `401 | 403 => Auth` 那一支**永远走不到**，错误会落成
/// `Upstream("400: {一地 JSON}")` —— 用户看到的是 359 字符的嵌套 JSON，真因（额度/套餐）
/// 埋在第 3 层。2026-11-17 生产库里的 `runs.error` 原文就是这样，操作者只能来问「为什么
/// 断了」。判据不放松（仍是 `GiveUp`，重试同一个请求不会恢复），只把**文案**改成可读。
fn embedded_denial_hint(detail: &str) -> Option<String> {
    let status = embedded_upstream_status(detail)?;
    if !matches!(status, 401 | 403) {
        return None;
    }
    let lower = detail.to_ascii_lowercase();
    let advice = if QUOTA_MARKERS.iter().any(|m| lower.contains(m)) {
        "上游额度/套餐不足（重试不会恢复；请检查上游计费、或压缩上下文 / 换用其它模型）"
    } else {
        "上游拒绝了本次请求（鉴权或参数问题，重试不会恢复）"
    };
    Some(format!(
        "上游以 {status} 拒绝：{advice}。上游原文＝{detail}"
    ))
}

/// 折叠进正文的上游状态的**唯一**分类入口（两条调用点共用，避免漂移）。
///
/// 两件事按优先级收敛在这里：
/// 1. 瞬时档（408/418/429/5xx）还原成可重试——见 [`embedded_transient_error`]；
/// 2. 拒绝档（401/403）给出可读原因——见 [`embedded_denial_hint`]。
///
/// 都认不出返回 `None`，由调用方原样上报（审计事实不丢）。
fn classify_folded(detail: &str) -> Option<LlmError> {
    embedded_transient_error(detail)
        .or_else(|| embedded_denial_hint(detail).map(LlmError::Upstream))
}

/// 按 HTTP 状态与响应体把上游错误分类为 `LlmError`。
/// 400 且命中溢出关键词 → Overflow；401/403 → Auth；429 → RateLimit；5xx → Server；其余 Upstream。
/// 另：正文里折叠了上游真实状态的故障即使外层是 400 也按**真实状态**处置——瞬时档
/// （`[408]` / `[418]` / `[429]` / `[5xx]`）还原成可重试，拒绝档（`[401]` / `[403]`）给出可读
/// 原因，见 [`classify_folded`]。
/// `retry_after` 为响应头里 `Retry-After` 家族的解析值（秒），4xx 与 5xx 都有意义：
/// 429 与 503 都会用它表达限流窗口，丢掉它就只能按阶梯盲等。
fn classify_http_error(status: u16, body: &str, retry_after: Option<u64>) -> LlmError {
    // 片段会经错误文本落库进持久化上下文：先脱敏，避免网关在错误页回显的
    // Authorization / API key 随错误消息进入 DB 与后续每轮 LLM 请求。
    let scrubbed = redact_secrets(body);
    let detail = format!("{status}: {}", truncate(&scrubbed, 500));
    match status {
        401 | 403 => LlmError::Auth(detail),
        429 => LlmError::RateLimit {
            retry_after,
            detail,
        },
        // 408 Request Timeout：上游没在时限内动手（排队/过载/晚高峰），与 5xx 同属瞬时。
        // 旧实现没有这一档，直连上游（不经折叠网关）时一次超时就判 `GiveUp`，任务当场死。
        // 不归 `Timeout` 是因为后者还表达「传到一半断掉」（`is_midstream_break`），
        // 而 HTTP 408 是一个完整的错误响应，一个字都没开始收。
        //
        // 418 同档（2026-11-17 生产取证，见 [`embedded_transient_error`] 的注释）：
        // 直连上游时它是**模型服务侧的一次故障**，原样再发一次就有意义。
        408 | 418 => LlmError::Server {
            retry_after,
            detail,
        },
        500..=599 => LlmError::Server {
            retry_after,
            detail,
        },
        // **判据必须用未加 `"{status}: "` 前缀的正文**：`says_rate_limit` 的
        // `starts_with("throttling error:")` / `"service unavailable:"` 在带前缀时失配，
        // 会让带这些措辞的 400 先命中溢出词表（`too many tokens`），误触发压缩乃至落库硬裁剪。
        400 if is_context_overflow(&scrubbed) => LlmError::Overflow(detail),
        // 限流措辞出现在 400 上（部分网关不用 429）：必须可重试，见
        // [`classify_inband_error`] 的次序说明。
        400 if says_rate_limit(&scrubbed.to_ascii_lowercase()) => LlmError::RateLimit {
            retry_after,
            detail,
        },
        // 网关把上游真实状态折进正文（见 [`classify_folded`]）：408/418/429/5xx 是
        // 「再发一次有意义」，必须还原成可重试档；401/403 则至少要让人看懂原因。
        // 否则一次上游超时就成了任务的终态死因，而一次额度拒绝只剩一地 JSON。
        _ => classify_folded(&detail).unwrap_or(LlmError::Upstream(detail)),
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

/// 把「数字 + 单位」折成秒（**向上取整**：提前一毫秒回去就会再撞一次）。
///
/// 单位白名单而不是「认不出就当秒」：`3000` 既可能指 3 秒也可能指 3000 秒，
/// 猜错就是白等或白撞。宁可不认，交给阶梯档位兜底。
///
/// 取自已验证的实现：rig-core `error/retry.rs::hinted_wait`（那里只有 `ms`/`s`，
/// 这里补上 `minutes`——真实上游确实会写「try again in 5 minutes」）。
fn wait_secs(amount: f64, unit: &str) -> Option<u64> {
    if !amount.is_finite() || amount < 0.0 {
        return None;
    }
    let millis = match unit {
        "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => amount,
        "s" | "sec" | "secs" | "second" | "seconds" => amount * 1_000.0,
        "m" | "min" | "mins" | "minute" | "minutes" => amount * 60_000.0,
        _ => return None,
    };
    Some((millis / 1_000.0).ceil() as u64)
}

/// 响应体里携带的「等多久再来」提示（秒）。
///
/// 这是头部之外的第二条来源，判据取自 rig-core `ErrorReport::retry_after`：
/// - Gemini：`{"retryDelay": "2s"}`；
/// - OpenAI：`Rate limit reached … Please try again in 1.5s.`
///
/// 为什么值得解析：这两家都把等待时长写在 **body** 里而不发 `Retry-After` 头，
/// 只读头部时它们的建议全部丢失，表现是「它说再等 20s，我们 3s 就撞回去」。
/// 头部有值时以头部为准（调用方负责 `or_else`），这里只负责「头部没说时别空手」。
pub(in crate::model::llm) fn retry_after_from_body(body: &str) -> Option<u64> {
    let lower = body.to_ascii_lowercase();
    ["retrydelay", "try again in ", "retry after "]
        .iter()
        .find_map(|marker| wait_after_marker(&lower, marker))
}

/// [`retry_after_from_body`] 的单标记内核：`marker` 之后紧跟「数字 + 单位」。
fn wait_after_marker(lower: &str, marker: &str) -> Option<u64> {
    let at = lower.find(marker)? + marker.len();
    // 两种真实形态：`"retryDelay":"2s"` 与 `retry after 30 seconds`——先剥分隔符。
    let rest = lower.get(at..)?.trim_start_matches([' ', ':', '"', '\'']);
    let num_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let amount: f64 = rest.get(..num_end)?.parse().ok()?;
    let unit = rest.get(num_end..)?.trim_start();
    let unit_end = unit
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(unit.len());
    wait_secs(amount, unit.get(..unit_end)?)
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
// 单元测试（纯函数，不依赖网络）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
