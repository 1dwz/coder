//! 响应解析：JSON / 非 JSON 兼容 / SSE 文本三种形状折成 ChatReply
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

use super::*;
// ---------------------------------------------------------------------------
// 响应解析
// ---------------------------------------------------------------------------

/// 宽松响应结构：容忍非标准/缺失字段。
#[derive(Debug, Deserialize)]
pub(in crate::model::llm) struct RespBody {
    #[serde(default)]
    pub(in crate::model::llm) choices: Vec<RespChoice>,
    #[serde(default)]
    pub(in crate::model::llm) usage: Option<UsageRaw>,
    /// 网关在 **HTTP 200** 下回吐的错误对象。必须显式接住：`choices` 是 `#[serde(default)]`，
    /// 少了它就等于 `choices: []`，于是「上游失败」会被解析成「模型回了个空消息」。
    #[serde(default)]
    pub(in crate::model::llm) error: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub(in crate::model::llm) struct RespChoice {
    #[serde(default)]
    pub(in crate::model::llm) message: Option<RespMessage>,
    /// 旧版 text-completions 形状（`choices[].text`）。部分中转把 `/completions` 与
    /// `/chat/completions` 混用，正文就落在这个字段里；不解析就等于把内容丢掉。
    #[serde(default)]
    pub(in crate::model::llm) text: Option<String>,
    #[serde(default)]
    pub(in crate::model::llm) finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(in crate::model::llm) struct RespMessage {
    #[serde(default)]
    pub(in crate::model::llm) content: Option<String>,
    #[serde(default)]
    pub(in crate::model::llm) tool_calls: Option<Vec<RespToolCall>>,
    /// 思考原文。非流式响应同样会带它，且下一轮的历史回放要用
    /// （DeepSeek 思考模式对带 `tool_calls` 的一轮是硬要求）。
    /// 两个字段名互为同义：不同上游各用其一，只认一个会静默丢弃思考。
    #[serde(default)]
    pub(in crate::model::llm) reasoning_content: Option<String>,
    #[serde(default)]
    pub(in crate::model::llm) reasoning: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(in crate::model::llm) struct RespToolCall {
    #[serde(default)]
    pub(in crate::model::llm) id: Option<String>,
    #[serde(default, rename = "type")]
    pub(in crate::model::llm) typ: Option<String>,
    #[serde(default)]
    pub(in crate::model::llm) function: Option<RespFunction>,
}

#[derive(Debug, Deserialize)]
pub(in crate::model::llm) struct RespFunction {
    #[serde(default)]
    pub(in crate::model::llm) name: Option<String>,
    #[serde(default)]
    pub(in crate::model::llm) arguments: Option<String>,
}

/// 宽松 usage 结构（同时兼容 OpenAI / Anthropic / Mistral / DeepSeek 风格字段名）。
#[derive(Debug, Clone, Default, Deserialize)]
pub(in crate::model::llm) struct UsageRaw {
    #[serde(default)]
    pub(in crate::model::llm) prompt_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) completion_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) total_tokens: Option<u64>,
    // 直接给的缓存字段（部分网关在顶层提供）
    #[serde(default)]
    pub(in crate::model::llm) cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) cache_creation_tokens: Option<u64>,
    /// Mistral 的缓存命中数（顶层）。DeepSeek 早期叫 `prompt_cache_hit_tokens`。
    ///
    /// 不认这两个别名时，这两家的缓存命中会被当成**全价输入**计账——
    /// `prompt_tokens_billed()` 会把它们全算进去，前端展示的实收输入 tokens 偏大。
    #[serde(default)]
    pub(in crate::model::llm) num_cached_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) prompt_cache_hit_tokens: Option<u64>,
    /// DeepSeek 的缓存写数（顶层）。
    #[serde(default)]
    pub(in crate::model::llm) prompt_cache_miss_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) prompt_tokens_details: Option<PromptDetails>,
    #[serde(default)]
    pub(in crate::model::llm) completion_tokens_details: Option<PromptDetails>,
    // 部分网关把 reasoning 用量放顶层（与 completion_tokens 并列）
    #[serde(default)]
    pub(in crate::model::llm) reasoning_tokens: Option<u64>,
    // Anthropic 风格别名
    #[serde(default)]
    pub(in crate::model::llm) input_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(in crate::model::llm) struct PromptDetails {
    #[serde(default)]
    pub(in crate::model::llm) cached_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub(in crate::model::llm) reasoning_tokens: Option<u64>,
}

impl From<UsageRaw> for TokenUsage {
    fn from(u: UsageRaw) -> Self {
        // 缓存读：顶层 cache_read_tokens → prompt_tokens_details.cached_tokens →
        // Mistral num_cached_tokens → DeepSeek prompt_cache_hit_tokens。
        //
        // 回退顺序按「谁更算权威」而不是「谁先写」：越靠前越是 OpenAI 原生语义，
        // 靠后的两家别名只是同一个事实的不同叫法。
        let cache_read = u
            .cache_read_tokens
            .or(u
                .prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cached_tokens))
            .or(u.num_cached_tokens)
            .or(u.prompt_cache_hit_tokens)
            .unwrap_or(0);
        // 缓存写：顶层 cache_creation_tokens → prompt_tokens_details.cache_write_tokens
        // → DeepSeek prompt_cache_miss_tokens。
        //
        // DeepSeek 的「miss」就是「按全价计的新写」：它的语义与 Anthropic 的
        // cache_creation 一致（都是「这次没命中，要重新处理」），故归同一字段。
        let cache_write = u
            .cache_creation_tokens
            .or(u
                .prompt_tokens_details
                .as_ref()
                .and_then(|d| d.cache_write_tokens))
            .or(u.prompt_cache_miss_tokens)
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
pub(in crate::model::llm) fn parse_reply(body: &str) -> Result<ChatReply, LlmError> {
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
pub(in crate::model::llm) fn reply_from_body(
    resp: RespBody,
    raw: &str,
) -> Result<ChatReply, LlmError> {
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
            // 非流式响应里的思考也要带出来：下一轮的历史回放要靠它
            // （两个字段名互为同义，取非空的那个）。空白归一为 None，
            // 与 `NewMessage::with_reasoning` 同口径。
            reasoning: m
                .reasoning_content
                .as_deref()
                .or(m.reasoning.as_deref())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string),
        },
        None => ChatMessage {
            role: "assistant".into(),
            content: legacy_text,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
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
pub(in crate::model::llm) fn looks_like_interstitial_error(text: &str) -> bool {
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
pub(in crate::model::llm) fn usable_plain_text(text: &str) -> Option<String> {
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
            message: ChatMessage::text("assistant", text),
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
pub(in crate::model::llm) fn looks_like_sse(body: &str) -> bool {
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
pub(in crate::model::llm) fn data_line_at(buf: &[u8], from: usize) -> bool {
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
///
/// **解析得出来不等于说完了**：这里与流式读线程共用同一条收尾判据
/// （[`StreamProgress::finished`] = 收到 `[DONE]` 或 `finish_reason`）。少了它，
/// 被切断的半截 SSE 会被当成完整回答落库——压缩会因此存下一个半截检查点，
/// 而下一次请求就带着这段不完整的历史走，且没有任何一处报错。
fn reply_from_sse_text(body: &str) -> Result<ChatReply, LlmError> {
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    };
    let mut progress = StreamProgress::default();
    let mut usage = None;
    let mut finish_reason = None;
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
            progress.saw_any_sse = true;
            progress.saw_done = true;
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
        progress.saw_any_sse = true;
        for ev in chunk_to_events(chunk) {
            if matches!(ev, StreamEvent::FinishReason { .. }) {
                progress.saw_finish = true;
            }
            fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
        }
    }
    if !progress.saw_any_sse {
        return Err(LlmError::Server {
            retry_after: None,
            detail: format!(
                "200 响应是 SSE 但没有一条可解析的 data 行（{unparsed} 条无效）: {}",
                truncate(&redact_secrets(body), 300)
            ),
        });
    }
    if !progress.finished() {
        // 半截正文确实存在（甚至可能很长），但上游从没说过「这一轮完了」：
        // 判成 `Incomplete`（可重试）而不是直接交出去。
        return Err(LlmError::Incomplete(format!(
            "SSE 正文没有结束信号（既无 [DONE] 也无 finish_reason），已收到的 {} 字正文不计入答复",
            message
                .content
                .as_deref()
                .map(|c| c.chars().count())
                .unwrap_or(0)
        )));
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
