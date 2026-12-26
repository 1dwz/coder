//! 流式调用与流事件折叠：SSE 读线程、分帧、事件解码、折叠成回复
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

use super::*;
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
pub(in crate::model::llm) struct StreamProgress {
    /// 收到过任何一条能解析的 `data:` 行（判据：本次响应到底是不是 SSE）。
    /// 全程为假 ⇒ 上游回了非 SSE 正文，走兼容阶梯。
    pub(in crate::model::llm) saw_any_sse: bool,
    /// 收到过正文 / 工具调用 / 思考增量（续写提示据此判断「有没有半截正文」）。
    pub(in crate::model::llm) saw_content: bool,
    /// 收到过 `finish_reason`。
    pub(in crate::model::llm) saw_finish: bool,
    /// 收到过 `[DONE]`。
    pub(in crate::model::llm) saw_done: bool,
}

impl StreamProgress {
    /// 上游是否给过协议层结束信号。不给就说明这一轮的话没说完。
    pub(in crate::model::llm) fn finished(&self) -> bool {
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
pub(in crate::model::llm) struct StreamChunk {
    #[serde(default)]
    pub(in crate::model::llm) choices: Vec<StreamChoice>,
    #[serde(default)]
    pub(in crate::model::llm) usage: Option<UsageRaw>,
}

#[derive(Debug, Default, Deserialize)]
pub(in crate::model::llm) struct StreamChoice {
    #[serde(default)]
    pub(in crate::model::llm) delta: StreamDelta,
    #[serde(default)]
    pub(in crate::model::llm) finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(in crate::model::llm) struct StreamDelta {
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
pub(in crate::model::llm) fn chunk_to_events(chunk: StreamChunk) -> Vec<StreamEvent> {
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
/// 主对话不强制工具（`forced = None`）：强制会劫持模型自己的工具决策。
pub async fn chat_stream(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Result<StreamReceiver, LlmError> {
    let resp = post_chat_request(client, cfg, messages, tools, true, None).await?;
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
        RetryLimits::FULL,
        || chat_stream(client, cfg, messages, tools),
    )
    .await?;
    tracing::info!(
        model = %cfg.model,
        messages = messages.len(),
        est_tokens = crate::model::llm::tokens::est_total_tokens(messages),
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
pub(in crate::model::llm) fn fallback_events_from_non_sse(
    buf: &[u8],
) -> Result<Option<Vec<StreamEvent>>, LlmError> {
    let raw = String::from_utf8_lossy(buf);
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    // ① 完整 JSON 回复体（可选地包在 SSE 的 `data: ` 前缀里）
    let json_text = text.strip_prefix("data:").map(str::trim).unwrap_or(text);
    if let Ok(resp) = serde_json::from_str::<RespBody>(json_text) {
        match reply_from_body(resp, json_text) {
            Ok(reply) => {
                return Ok(Some(reply_to_events(
                    &reply,
                    "stream:true 但上游回了非流式 JSON",
                )));
            }
            Err(e) => {
                // 内嵌错误（Overflow/Auth/RateLimit/Server…）：保留原分类上抛，
                // 不得在外层被压成 Incomplete（那会让该压缩/退避/终止的故障变成断流）。
                tracing::warn!("流式请求收到非流式 JSON 且内含错误: {e}");
                return Err(e);
            }
        }
    }
    // ② 纯文本正文（网关直通了一个不守协议的后端）
    if let Some(t) = usable_plain_text(text) {
        if looks_like_interstitial_error(&t) {
            // 错误页：按瞬时故障（Server）上报，交给上层退避重试，不得降级成断流。
            return Err(LlmError::Server {
                retry_after: None,
                detail: format!(
                    "流式响应不是 SSE（疑似网关/代理错误页，已按瞬时故障处理）: {}",
                    truncate(&redact_secrets(&t), 300)
                ),
            });
        }
        tracing::warn!(
            bytes = t.len(),
            "流式响应不是 SSE 也不是 JSON，按纯文本正文处理（上游未遵守协议）"
        );
        return Ok(Some(vec![StreamEvent::Delta { text: t }]));
    }
    Ok(None)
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
        // 空闲超时按**最后一条 data 事件**计时（不是「收到任意字节」）：上游每 60s
        // 发一条 `: keep-alive\n\n` 注释帧就能无限重置旧实现的 sleep，挂起永不超时。
        let mut idle_deadline =
            tokio::time::Instant::now() + Duration::from_secs(SSE_IDLE_TIMEOUT_SECS);
        loop {
            let next = tokio::select! {
                biased;
                _ = tx.closed() => return,
                _ = tokio::time::sleep_until(idle_deadline) => {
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
                    let mut saw_data = false;
                    buf.extend_from_slice(&bytes);
                    if !sse_confirmed && data_line_at(&buf, hint_scanned) {
                        // 首次确认：从头扫一遍（首个事件边界可能早已到达）
                        sse_confirmed = true;
                        scanned = 0;
                        saw_data = true;
                    } else if !sse_confirmed {
                        hint_scanned = buf.len();
                    }
                    if sse_confirmed {
                        // 按空行切分完整 SSE 事件，逐条处理
                        while let Some(pos) = find_event_boundary(&buf, scanned) {
                            let raw: Vec<u8> = buf.drain(..pos).collect();
                            scanned = 0;
                            if raw.windows(5).any(|w| w == b"data:") {
                                saw_data = true;
                            }
                            match emit_sse_event(&tx, &raw, &mut unparsed, &mut progress).await {
                                EmitOutcome::Stop => return,
                                EmitOutcome::Continue => {}
                            }
                        }
                    }
                    if saw_data {
                        idle_deadline = tokio::time::Instant::now()
                            + Duration::from_secs(SSE_IDLE_TIMEOUT_SECS);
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
                        match fallback_events_from_non_sse(&tail) {
                            Ok(Some(events)) if !events.is_empty() => {
                                for ev in events {
                                    let _ = tx.send(Ok(ev)).await;
                                }
                                tracing::info!(
                                    "流式响应不是 SSE：已按完整响应拆成事件下发（上游未遵守协议）"
                                );
                                return;
                            }
                            Ok(_) => {}
                            Err(e) => {
                                // 保留内嵌错误分类（Overflow/Auth/RateLimit/Server…），
                                // 交给上层压缩/退避/报错，不得压成 Incomplete 断流。
                                let _ = tx.send(Err(e)).await;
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
pub(in crate::model::llm) enum EmitOutcome {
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
pub(in crate::model::llm) async fn emit_sse_event(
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
pub(in crate::model::llm) fn find_event_boundary(buf: &[u8], from: usize) -> Option<usize> {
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
pub(in crate::model::llm) fn extract_stream_error(data: &str) -> Option<LlmError> {
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    let err = v.get("error")?;
    Some(classify_inband_error(err))
}

// ---------------------------------------------------------------------------
// 流事件折叠
// ---------------------------------------------------------------------------

/// 把流事件折叠进累积状态：`message` 累积正文、思考与 tool_calls 分片，
/// `usage` / `finish_reason` 记录最新值。
///
/// 思考**也**折进 `message.reasoning`：历史回放时它必须原样送回上游
/// （DeepSeek 思考模式对带 `tool_calls` 的一轮是硬要求，缺了整份请求 400）。
/// `agent::stream_round` 另有自己的思考累积器（要把增量实时转发给前端并统计块耗时），
/// 但从事件流重放的路径（`llm::reply::reply_from_sse_text` 与测试）只能靠这里。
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
        StreamEvent::Reasoning { text } => {
            message
                .reasoning
                .get_or_insert_with(String::new)
                .push_str(text);
        }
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
