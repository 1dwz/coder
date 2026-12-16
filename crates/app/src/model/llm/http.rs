//! HTTP 客户端与请求构造：把本层消息折成 OpenAI 请求并发出去
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

use super::*;
// ---------------------------------------------------------------------------
// HTTP 客户端
// ---------------------------------------------------------------------------

/// 连接超时（秒）
const CONNECT_TIMEOUT_SECS: u64 = 10;
/// 非流式请求整体超时（秒）
pub(in crate::model::llm) const REQUEST_TIMEOUT_SECS: u64 = 300;
/// 流式响应空闲超时（秒）：两次 chunk 之间的最大间隔。取 180s：推理模型在
/// 长思考阶段可能数十秒无 chunk，180s 足够宽容；同时保证上游挂起时 agent 循环
/// 不会永久卡在 rx.recv()（此前流式路径无任何总时长/空闲上限）。
pub(in crate::model::llm) const SSE_IDLE_TIMEOUT_SECS: u64 = 180;
/// SSE 事件通道容量。消费端（agent 循环）逐事件转发落库，秒级消费；64 足以吸收
/// 消费端单次 DB 写的抖动，满了即背压暂停 TCP 读，不需要更大缓冲。
pub(in crate::model::llm) const SSE_CHANNEL_CAPACITY: usize = 64;
/// 单个未完成 SSE 事件的字节上限（16 MiB）：超限判定上游异常并断流，
/// 防止不换行的畸形事件让缓冲区单调增长（内存有界）。
pub(in crate::model::llm) const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;
/// 一次**非流式**响应体的字节上限（32 MiB，是 16 MiB 事件上限的两倍，
/// 足够装下一份完整的长回复）。
///
/// 为何必须有：`REQUEST_TIMEOUT_SECS` 只管时间，不管字节——上游（或它前面的
/// Cloudflare / Nginx）回一页错误 HTML、或无视 `stream:false` 把无限 SSE 流水倒
/// 过来时，`resp.text()` 会在 300 秒里无上限累积，**单次畸形响应就能把常驻进程顶死**。
/// 流式路径早就有事件上限，非流式这条路没有对应约束，是「内存有界」的缺口。
pub(in crate::model::llm) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// 错误响应体只用来提取原因，读这么多就够：不设上限同样会被病态错误页顶死。
/// 超限**不报错、只截断**（错就在这里，别再拿「读不全」把真原因遮住）。
const MAX_ERROR_BODY_BYTES: usize = 256 * 1024;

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

/// 读取**成功**响应的正文，字节数超 [`MAX_RESPONSE_BYTES`] 即报可重试的上游故障。
///
/// 三条与 `resp.text()` 的差别，都是有意的：
/// - 有字节上限（`Content-Length` 先说超了就直接拒，不等读完；没这个头时边读边计）。
///   不能只信 `Content-Length`：**chunked 响应根本没有这个头**，而危险的正是一类。
/// - 超限报 `Server`（可重试）而不是 `Parse`：这是上游/代理的行为，重试一次很可能就好。
/// - 解码按 UTF-8 lossy（与 `reqwest::Response::text()` 在同一缺省字符集下的行为一致）；
///   少量网关声明 `charset=gbk` 时会得到替换字符——那种响应本来就构不成一个合法回复。
pub(in crate::model::llm) async fn read_text_capped(
    resp: reqwest::Response,
) -> Result<String, LlmError> {
    read_text_capped_with(resp, MAX_RESPONSE_BYTES).await
}

/// [`read_text_capped`] 的内核（上限显式传入，因此可以用几十字节的上限做真实用例：
/// 拿 32 MiB 真数据跑只能证「内存没爆」，不能证「超限被判成可重试故障」）。
pub(in crate::model::llm) async fn read_text_capped_with(
    mut resp: reqwest::Response,
    cap: usize,
) -> Result<String, LlmError> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(too_large(len, cap));
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(c)) => {
                let total = buf.len() + c.len();
                if total > cap {
                    return Err(too_large(total as u64, cap));
                }
                buf.extend_from_slice(&c);
            }
            Ok(None) => break,
            Err(e) => return Err(classify_transport_error(&e)),
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 读**错误**响应的正文用于提取原因：最多 [`MAX_ERROR_BODY_BYTES`]，超了截断。
async fn read_error_text(resp: reqwest::Response) -> String {
    read_error_text_with(resp, MAX_ERROR_BODY_BYTES).await
}

/// [`read_error_text`] 的内核（上限可注入，理由同 [`read_text_capped_with`]）。
pub(in crate::model::llm) async fn read_error_text_with(
    mut resp: reqwest::Response,
    cap: usize,
) -> String {
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < cap {
        match resp.chunk().await {
            Ok(Some(c)) => {
                let room = cap - buf.len();
                buf.extend_from_slice(&c[..c.len().min(room)]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// 响应体超上限的统一错误（`Server` = 可重试：上游/代理的异常行为，不是我们的请求有问题）。
fn too_large(bytes: u64, cap: usize) -> LlmError {
    LlmError::Server {
        retry_after: None,
        detail: format!(
            "上游响应体超过 {} MiB 上限（已读/声明 {bytes} 字节）——疑为错误页或无视 stream:false 的无限流",
            cap / (1024 * 1024)
        ),
    }
}

/// chat/completions 端点 URL（base_url 去尾斜杠 + 固定路径）。
pub(in crate::model::llm) fn endpoint(cfg: &LlmConfig) -> String {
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
pub(in crate::model::llm) const HEADER_SESSION_ID: &str = "X-Session-Id";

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

/// 只有图片、没有文字时补的一句**宿主说明**。
///
/// 为何必须有：本仓允许「空正文 + 有图」（`routes::chat::validate_input`），于是请求体
/// 里就只有一个 `image_url` 块。上游/网关对它的反应两种都见过：把图折成一句 `[图片]`
/// 标签（模型以为这是一条空消息，回「你要我做什么」），或直接 400（要求 content 至少一个
/// text 块）——而用户点「发送」时确实没有可写的话，这不是用户的错。
///
/// 措辞只说**事实**（这张图没配文字），不替用户编任何指令：模型该做的是看图，
/// 而不是读一句我们替用户写的需求。
pub(in crate::model::llm) const IMAGE_ONLY_HINT: &str = "（这条消息只有图片，没有文字）";

/// 把本层 ChatMessage 转为 OpenAI 请求消息对象；非法角色返回 None（跳过）。
///
/// `replay_reasoning` 决定是否把历史 assistant 消息的思考写回 `reasoning_content`。
/// 由 [`build_request_with`] 按 [`crate::model::thinking::replays_reasoning`] 传入：
/// 只有 DeepSeek 系上游要求/接受它，其余上游把别家的思考当噪声读进上下文。
pub(in crate::model::llm) fn message_to_json(
    m: &ChatMessage,
    replay_reasoning: bool,
) -> Option<serde_json::Value> {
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
                // 纯图片消息也要有 text 块：见 [`IMAGE_ONLY_HINT`]。
                // 判据用 `trim()` 而不是 `is_empty()`：只剩空白的正文在模型看来同样是「空消息」，
                // 而它会让 `text` 块里只有几个空格（既占位又什么都没说）。
                let text = m.content.as_deref().unwrap_or("");
                parts.push(serde_json::json!({
                    "type": "text",
                    "text": if text.trim().is_empty() { IMAGE_ONLY_HINT } else { text },
                }));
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
            let has_content = m.content.as_deref().is_some_and(|t| !t.trim().is_empty());
            if let Some(text) = &m.content {
                obj.insert("content".into(), text.clone().into());
            }
            let mut has_calls = false;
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
                has_calls = !arr.is_empty();
                if has_calls {
                    obj.insert("tool_calls".into(), serde_json::Value::Array(arr));
                }
            }
            if replay_reasoning {
                // DeepSeek 思考模式的硬要求：此前每一轮的思考必须原样送回，
                // 「带 tool_calls 却没带 reasoning_content」的一轮会让整份请求 400。
                // 真有思考就回传原文；没有思考（模型没吐、或那一轮是本地注入的
                // 上下文工具对）时给一个空格占位。
                //
                // 判据是「键在不在」——2026-11-06 对真上游逐种形状实测：键缺失 400，
                // `""` 与 `" "` 都是 200。用空格而不是空串，是为了与 manifold 给
                // 跨协议路径补的占位写法保持一致（同一个上游，两种写法都认）。
                //
                // 只对 assistant 生效（其余角色的思考不属于协议）。
                let thought = m
                    .reasoning
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if has_calls {
                            " ".to_string()
                        } else {
                            String::new()
                        }
                    });
                // 无工具调用且无思考的纯正文轮不写这个键：DeepSeek 对它不作要求，
                // 而凭空多加一个字段会改变存量会话的请求体（前缀缓存会整段落空）。
                if !thought.is_empty() {
                    obj.insert("reasoning_content".into(), thought.into());
                }
            }
            // **只有思考、没有正文也没有工具调用的轮**：DB 重建出来就是这种形状
            // （`run_loop` 对「正文与思考都为空才不落库」，思考-only 那轮 content 存 NULL）。
            // 上游对此的答复是 400「Invalid assistant message: content or tool_calls
            // must be set」——这不是思考回传的问题，与上游是不是 DeepSeek 无关，
            // 因此不受 `replay_reasoning` 约束，一律补一个空串保住这份历史。
            //
            // 补空串而不是丢掉这一条：丢掉会让紧邻的 user 消息连成两条，而模型原本
            // 「想过一轮」的事实也一起消失（那是它自己的上下文）。
            if !has_content && !has_calls && obj.get("content").is_none() {
                obj.insert("content".into(), String::new().into());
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
pub(in crate::model::llm) fn build_request(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
) -> serde_json::Value {
    build_request_with(cfg, messages, tools, stream, &cfg.thinking, None).0
}

/// 把「必须调用某个具名工具」写成请求体的 `tool_choice`。
///
/// 只在 `tools` 非空时发：`tool_choice` 指向一个没在 `tools` 里声明的函数，上游的
/// 行为不受保证（有的直接 400，有的静默忽略而回正文——后者更难查）。
///
/// 为什么是**具名**而不是 `"required"`：`required` 让模型自己挑一个工具，辅助调用
/// 只有一个工具时它与具名等价，但具名对异构网关更好支持（本机网关两者实测都接受，
/// 见 `.coder/memory/llm-响应与重试.md` 的读数），且语义上是「必须交这份产物」
/// 而不是「必须做点什么」。
pub(in crate::model::llm) fn forced_tool_choice(name: &str) -> serde_json::Value {
    serde_json::json!({ "type": "function", "function": { "name": name } })
}

/// 与 [`build_request`] 同，但思考计划可覆盖。
///
/// 返回 `(请求体, 真的写了思考字段吗)`。第二个值直接来自 [`apply_thinking`] 的返回值，
/// 供 400/422 降级分支判断「这次的 400 到底该不该算作「思考参数被拒」」——
/// 判据必须是**体里有没有字段**，不能是「计划里有等级」（见 `apply_thinking` 的文档）。
pub(crate) fn build_request_with(
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
    thinking: &crate::model::thinking::Plan,
    tool_choice: Option<&str>,
) -> (serde_json::Value, bool) {
    // 历史思考是否回传，与「这一轮发什么思考参数」是**两条独立的轴**：
    // 前者由上游是不是 DeepSeek 系决定（见 `thinking::replays_reasoning`），
    // 后者是用户设的等级。必须读 `cfg.thinking`（配置原件）而不是形参 `thinking`：
    // 降级重发时后者已被换成 `Plan::follow()`，但思考回传不能跟着一起关掉——
    // 那个 400 正是「历史缺思考」造成的，关掉参数只会让同一个 400 再出现一次
    // （2026-11-06 实测）。读配置原件还保住了 `thinking_format = deepseek` 的显式声明。
    let replay_reasoning =
        crate::model::thinking::replays_reasoning(cfg.thinking.format, &cfg.base_url, &cfg.model);
    let mut msgs: Vec<serde_json::Value> = messages
        .iter()
        .filter_map(|m| message_to_json(m, replay_reasoning))
        .collect();
    // **发往上游的最后一道 token 闸**：整份消息（正文 / 思考 / 工具参数）里的真实 token 一律换成
    // 虚拟标识。前面的漏斗（内置工具、工具轮）已经遮蔽过，但报错文案、hook 反馈、压缩摘要、
    // 历史会话里仍可能漏出真实值——那是唯一的出口，也是「真实 token 绝不进上下文」的机械保证。
    // 换的是**已序列化的消息**而不是 `ChatMessage`：一处覆盖全部字段，不会漏掉后来新增的键。
    crate::security::tokens::scrub_json_slice(&mut msgs);
    let mut req = serde_json::json!({ "model": cfg.model, "messages": msgs });
    if !tools.is_empty() {
        req["tools"] = serde_json::to_value(tools).unwrap_or(serde_json::Value::Null);
        // `Some("")` 视为没指定：空函数名不是合法的 tool_choice，发出去只会换来 400。
        if let Some(name) = tool_choice.filter(|n| !n.is_empty()) {
            req["tool_choice"] = forced_tool_choice(name);
        }
    }
    if cfg.max_tokens > 0 {
        req["max_tokens"] = serde_json::json!(cfg.max_tokens);
    }
    let wrote_thinking = apply_thinking(&mut req, thinking);
    if stream {
        req["stream"] = serde_json::json!(true);
        req["stream_options"] = serde_json::json!({ "include_usage": true });
    }
    (req, wrote_thinking)
}

/// 按 [`crate::model::thinking::Plan`] 把思考参数写进请求体。
///
/// 返回值的语义是**「这次真的写进请求体了吗」**，不是「计划里有等级吗」——两者不等价：
/// `Format::Auto | Openai` 的 `Off` 档在没写 `off=值` 时一个字段都不写，
/// `Format::StringThinking` 的 `Off` 档同理，`effort = false` 时也不写。
/// 上游回 400 时靠这个返回值判断「该不该把模型记进思考降级名单」，判错一次就会让
/// 该模型的思考参数从此静默失效（直到用户去设置页保存模型），所以判据必须是这里的事实，
/// 而不是调用方自己重列一遍字段名。
///
/// 每种格式的写法取自 pi `openai-completions.ts::buildParams` 的对应分支。两处容易写错：
///
/// - **关闭思考不等于「什么都不写」**。有些上游需要一个显式的关闭值
///   （OpenRouter 的 `reasoning.effort = "none"`、DeepSeek / z.ai 的 `thinking.type = "disabled"`），
///   不写就等于「跟随上游默认」—— 开关看起来毫无反应。而 OpenAI 原生格式的关闭值只在
///   用户显式写了 `off=值` 时才发：凭空发 `reasoning_effort: "off"` 对多数上游是非法值，
///   反而会把请求打挂。
/// - **认不得的字段不要发**。发一个会被静默忽略的字段，只会让人以为它生效了。
///   预算字段尤其如此，所以本函数一个预算字段都不写（旧玩法，见 [`crate::model::thinking`]）。
fn apply_thinking(req: &mut serde_json::Value, plan: &crate::model::thinking::Plan) -> bool {
    use crate::model::thinking::{Format, Level};
    // 未指定等级（`Plan::follow`）= 不发送任何思考参数：这是「未配置思考的请求体与历史版本
    // 逐字节一致」的机械保证，不靠各分支自己记得检查。
    let Some(level) = plan.level else {
        return false;
    };
    let on = level != Level::Off;
    let value = plan.on_value().to_string();
    let off_value = plan.off_value().to_string();
    // 逐分支置位：字段名与「发没发」只有这一处事实源，调用方不再有第二份键名清单。
    let mut wrote = false;
    match plan.format {
        Format::Auto | Format::Openai => {
            if !plan.effort {
                return false;
            }
            if on {
                req["reasoning_effort"] = serde_json::json!(value);
                wrote = true;
            } else if !off_value.is_empty() {
                req["reasoning_effort"] = serde_json::json!(off_value);
                wrote = true;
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
            wrote = true;
        }
        Format::Deepseek => {
            // 关闭形态**无条件发**：这个格式有公认的关闭写法，而「不发」等于跟随上游默认
            // （推理模型默认就思考），等于关不掉。
            req["thinking"] =
                serde_json::json!({ "type": if on { "enabled" } else { "disabled" } });
            wrote = true;
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::Together => {
            req["reasoning"] = serde_json::json!({ "enabled": on });
            wrote = true;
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
            wrote = true;
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::Qwen => {
            req["enable_thinking"] = serde_json::json!(on);
            wrote = true;
            if on && plan.effort {
                req["reasoning_effort"] = serde_json::json!(value);
            }
        }
        Format::StringThinking => {
            if on {
                req["thinking"] = serde_json::json!(value);
                wrote = true;
            } else if !off_value.is_empty() {
                req["thinking"] = serde_json::json!(off_value);
                wrote = true;
            }
        }
        Format::ChatTemplate => {
            req["chat_template_kwargs"] =
                serde_json::json!({ "enable_thinking": on, "preserve_thinking": true });
            wrote = true;
        }
    }
    wrote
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
pub(in crate::model::llm) async fn post_chat_request(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    stream: bool,
    forced: Option<&str>,
) -> Result<reqwest::Response, LlmError> {
    let accept = if stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    // 已被上游拒绝过思考参数的模型：直接按「不发送思考参数」构造，不再每个请求先白撞一次 4xx。
    let plan = if cfg.thinking.is_follow() || thinking_rejected(&cfg.model) {
        crate::model::thinking::Plan::follow()
    } else {
        cfg.thinking.clone()
    };
    let (body, emitted_thinking) = build_request_with(cfg, messages, tools, stream, &plan, forced);
    // 只有流式请求限制建立阶段；非流式传 `None`（其整体时限在 `chat_full` 里已包住）。
    let setup_timeout = stream.then(|| Duration::from_secs(STREAM_SETUP_TIMEOUT_SECS));
    match post_raw(client, cfg, &body, accept, setup_timeout).await {
        Ok(resp) => Ok(resp),
        Err((status, err)) => {
            // 两类「我们主动加的可选字段」都在这个分支里降级：
            // ① 思考参数（`emitted_thinking`：**请求体里真的写了**，不是「计划里有等级」）；
            // ② 强制工具 `tool_choice`（`forced.is_some()`）。
            //
            // 为什么必须同一条路径而不是另开一层：它们是**同一个故障形态**——
            // 请求本身没毛病，只是某个网关不认识这个字段，于是整个请求被 400。
            // 实测本机 6 个模型里 `sensenova` 对 `tool_choice` 直接 400（其余 5 个接受），
            // 若不降级，那个模型上「优化指令」就**永远不可用**，而用户只看到一个 502。
            //
            // 降级只去**我们加的那一个**：已有思考参数时只去思考（保留 tool_choice，
            // 它可能是真正的原因），否则只去 tool_choice。一次只动一个变量才能归因。
            let rejected_thinking = matches!(status, 400 | 422) && emitted_thinking;
            if !rejected_thinking {
                // tool_choice 不被接受：去掉它、其余字段原样重发一次。这次**不**记入降级记忆：
                // 主对话从不带 tool_choice，而 `thinking_rejected` 会让后续所有请求（含主对话）
                // 静默丢掉思考参数——把「这个网关不认 tool_choice」记到那个名单上是串扰。
                if matches!(status, 400 | 422) && forced.is_some() {
                    tracing::warn!(
                        model = %cfg.model,
                        status,
                        forced = ?forced,
                        "上游拒绝带 tool_choice 的请求，去掉 tool_choice 后重试一次"
                    );
                    let retry_body =
                        build_request_with(cfg, messages, tools, stream, &plan, None).0;
                    return post_raw(client, cfg, &retry_body, accept, setup_timeout)
                        .await
                        .map_err(|(_, second)| second);
                }
                return Err(err);
            }
            // 「历史缺思考」的 400 **不归这一档**：它是我们自己的历史回传缺陷，
            // 去掉思考参数救不了（实测该渠道不带 `thinking` 也照样 400），却会把模型名
            // 记进 `THINKING_REJECTED`——之后每个请求都静默丢掉思考参数，用户设的等级
            // 从此无声失效。2026-11-06 的事故里正是这样：一个历史回传 400 被误归成
            // 「上游不支持思考」，降级记忆把后续请求全部带偏。
            if is_reasoning_replay_rejection(&err) {
                tracing::error!(
                    model = %cfg.model,
                    status,
                    "上游判定历史缺少 reasoning_content（这不是思考参数问题，不进入降级记忆）"
                );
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
                &crate::model::thinking::Plan::follow(),
                // 思考与 tool_choice 都是「不认识就 400」的可选字段。既然已经要重发一次，
                // 就两个一起去：一起去才能一次失败就换到「全兼容」的形态；只去思考的话，
                // 一个同时不认两者的网关会多花一个往返仍拿不到结果。
                None,
            )
            .0;
            post_raw(client, cfg, &retry_body, accept, setup_timeout)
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
pub(in crate::model::llm) static THINKING_REJECTED: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// `THINKING_REJECTED` 是**进程级**静态量，而 cargo 默认多线程跑用例：
/// 断言或清理它的用例必须先拿这把锁，否则会互相盖掉对方的前提
/// （实测：`上游拒绝思考参数时降级重试且只降一次` 与
/// `历史缺思考的400不进思考降级记忆` 各自 `clear()`，并行时前者断言「已记住」会随机失败）。
///
/// 与 `record.rs::LLM_RECORD_TEST_LOCK` 同一形态：用 tokio 异步锁，因为用例体要跨
/// `await` 持有，标准库锁的 guard 跨 await 会被 clippy 判为隐患。
#[cfg(test)]
pub(in crate::model::llm) static THINKING_REJECTED_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// 拿住降级记忆的测试锁，并**顺带清空**降级记忆：每个用例都从「干净且独占」开始。
#[cfg(test)]
pub(in crate::model::llm) async fn thinking_rejected_test_lock(
) -> tokio::sync::MutexGuard<'static, ()> {
    let guard = THINKING_REJECTED_TEST_LOCK.lock().await;
    if let Ok(mut g) = THINKING_REJECTED.lock() {
        g.clear();
    }
    guard
}

/// 降级记忆的容量：模型列表通常只有几个，64 足够容纳「多套配置来回切」的场景，
/// 又不会因为模型名频繁变化（每次改配置换一个名字）而无限增长。
pub(in crate::model::llm) const MAX_THINKING_REJECTIONS: usize = 64;

/// 识别「上游要求历史回传 `reasoning_content`」这一类 400。
///
/// 判据是错误文案里的两个特征词（大小写不敏感）：`reasoning_content` + `thinking mode`。
/// 为什么必须单独识别：这类 400 与「不认识思考参数」在 HTTP 层面完全同形（都是 400），
/// 但**处置相反**——思考参数该去掉，历史思考必须补上。误归成前者会让
/// `mark_thinking_rejected` 把这个模型永久打进降级名单，之后每个请求都静默丢掉
/// 思考参数，而真正的故障（历史缺字段）一点没解决（2026-11-06 实测）。
fn is_reasoning_replay_rejection(err: &LlmError) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("reasoning_content") && text.contains("thinking mode")
}

/// 该模型的上游是否已确认拒绝思考参数。
pub(in crate::model::llm) fn thinking_rejected(model: &str) -> bool {
    THINKING_REJECTED
        .lock()
        .map(|g| g.iter().any(|m| m == model))
        .unwrap_or(false)
}

/// 记住「该模型的上游不接受思考参数」。已存在则不动（避免重复项挤掉别人）；
/// 满员时淘汰最早的。
pub(in crate::model::llm) fn mark_thinking_rejected(model: &str) {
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

/// 清空整份降级记忆。**全局默认思考等级被改动**时调用：那次改动影响的是所有
/// 机制上未单独指定等级的模型，而降级记忆是按模型名记的——只清被改的那一个无从谈起。
pub(crate) fn clear_thinking_rejections() {
    if let Ok(mut guard) = THINKING_REJECTED.lock() {
        guard.clear();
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

/// 流式请求**建立阶段**（发出到拿到响应头）的超时（秒）。
///
/// # 为何必须有这一条（一个真实的「无限卡死」）
///
/// 客户端只设了 `connect_timeout`（10s，只管 TCP 建连）与**流内**空闲超时
/// （`SSE_IDLE_TIMEOUT_SECS`，只管首包**之后**的间隔）。两者之间这一段——请求已发出、
/// 上游正在排队/处理，一个字节都没回来——**没有任何上限**。
///
/// 而这一段恰恰在长上下文下最长：服务端要先吃完整个请求体（实测一轮 745k est_tokens）
/// 才开始生成，几分钟没有任何响应是常态。这段期间：
/// `spawn_stream_reader` 还没被创建（它要拿到 `Response`），所以连空闲超时也不存在；
/// agent 循环挂在 `.send().await` 上，`sink.cancelled_changed()` 虽然能胜出，
/// 但**界面上没有任何相位提示**——用户在截图里看到的正是这个：任务行挂着、耗时在跳、
/// 内容一动不炒，看起来就是「无限卡住」。
///
/// 取 300s：与 `REQUEST_TIMEOUT_SECS`（非流式整体）同口径——那里已经是「上游300 秒不给
/// 完整响应就判死」；流式建立阶段比它更早拿到响应头，没有理由比它更宽容。
/// 真遇到更慢的上游（超大 prompt 的首包延迟）时它会成为可重试的 `Timeout`，
/// 走既有退避阶梯，而不是静态挂死。
pub(in crate::model::llm) const STREAM_SETUP_TIMEOUT_SECS: u64 = 300;

/// 发送一次请求并做非 2xx 分类；`Err` 里带上 HTTP 状态码（供降级判定使用）。
///
/// `setup_timeout` 只管**流式请求的建立阶段**（`.send().await` 到拿到响应头）；
/// 传 `None` = 不限时（非流式走这条：它的整体时限由 `chat_full` 的
/// `REQUEST_TIMEOUT_SECS` 包住，在这里再包一层会让两层超时互相遮蔽）。
///
/// 为什么要参数而不是直接读常量：这条超时值本身得能被**快速验证**——
/// 用例传 `300ms` 就能证「超时真的会触发」，不必让门禁等 5 分钟；
/// 而生产值由调用方传常量，两者共用同一段代码。
pub(in crate::model::llm) async fn post_raw(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    body: &serde_json::Value,
    accept: &str,
    setup_timeout: Option<Duration>,
) -> Result<reqwest::Response, (u16, LlmError)> {
    let send = apply_headers(client.post(endpoint(cfg)), cfg)
        .header("Content-Type", "application/json")
        .header("Accept", accept)
        .json(body)
        .send();
    let resp = match setup_timeout {
        Some(limit) => match tokio::time::timeout(limit, send).await {
            Ok(r) => r.map_err(|e| (0, classify_transport_error(&e)))?,
            Err(_) => {
                return Err((
                    0,
                    LlmError::Timeout(format!(
                        "流式请求在 {}s 内没有拿到上游响应头\
                         （请求已发出，上游仍在排队/处理；可重试，或缩小上下文/换模型）",
                        limit.as_secs()
                    )),
                ));
            }
        },
        None => send.await.map_err(|e| (0, classify_transport_error(&e)))?,
    };
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    // 限流头要在 text() 消费 body 前先取出（响应头与正文是两处独立信息）。
    // 4xx 与 5xx 都可能带它：429/503 都会用 `Retry-After` 表达“多久后再来”。
    let header_wait = retry_after_from_headers(resp.headers());
    let code = status.as_u16();
    let text = read_error_text(resp).await;
    // 头部没说、正文说了也算：OpenAI 官方 429 把等待时长写在正文
    // （「Please try again in 1.5s」），Gemini 写 `retryDelay`。
    let retry_after = header_wait.or_else(|| retry_after_from_body(&text));
    Err((code, classify_http_error(code, &text, retry_after)))
}

/// 从响应头取「上游建议的等待秒数」。
///
/// 四条来源，按**最早到期**取一个：
/// - `retry-after-ms`（OpenAI 官方的**毫秒**形态：429 实例实测只发这个头，
///   不发标准 `Retry-After`；不认它则官方限流的建议全部丢失）；
/// - `Retry-After`（标准头；秒数或 HTTP-date）—— 取值范围最广；
/// - `x-ratelimit-reset-after`（OpenAI/Anthropic 风格的相对秒数）；
/// - `x-ratelimit-reset`（**epoch 秒**，很多网关用这个）。
///
/// 为什么取最早到期而不是最大值：这些头描述的是**同一个限流窗口**的不同口径，
/// 取最大值等于把窗口当两倍长，白白多等；取最早那个才是“可以试了”。
/// 真正需要保守的地方由阶梯档位（[`RETRY_DELAYS_SECS`]）与
/// [`retry_delay`] 的 `max` 承担，不靠这里多发。
///
/// 为什么自己算而不是只认 `Retry-After`：实测中转站普遍只发 `x-ratelimit-*`，
/// 只认标准头时这些上游的建议全部丢失，表现是「它说等 60s，我们 3s 就撞回去」。
fn retry_after_from_headers(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let now = crate::platform::clock::unix_secs();
    retry_after_from_headers_at(headers, now)
}

/// [`retry_after_from_headers`] 的纯函数内核（`now` 显式传入，可单测）。
pub(in crate::model::llm) fn retry_after_from_headers_at(
    headers: &reqwest::header::HeaderMap,
    now_unix: u64,
) -> Option<u64> {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut candidates: Vec<u64> = Vec::new();
    // ① 毫秒形态（OpenAI 官方 429 只用这个头）
    if let Some(v) = text("retry-after-ms")
        .and_then(|v| v.parse::<f64>().ok())
        .and_then(|ms| wait_secs(ms, "ms"))
    {
        candidates.push(v);
    }
    // ② 标准头：秒数或 HTTP-date
    if let Some(v) = text("retry-after").and_then(|v| parse_retry_after(v, now_unix)) {
        candidates.push(v);
    }
    // ③ 相对秒数（可能带小数，取整向上去：提前一秒回去就会再撞一次）
    if let Some(v) = text("x-ratelimit-reset-after").and_then(|v| v.parse::<f64>().ok()) {
        if v.is_finite() && v >= 0.0 {
            candidates.push(v.ceil() as u64);
        }
    }
    // ④ epoch 秒（已经是绝对时间，换算成“还剩几秒”）
    if let Some(v) = text("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()) {
        candidates.push(v.saturating_sub(now_unix));
    }
    candidates.into_iter().min()
}
