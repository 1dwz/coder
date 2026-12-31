//! 一次性对话入口与重试退避：chat_full、RetryNotice、可注入的等待实现
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

use super::*;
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
    chat_full_with(client, cfg, messages, tools, None).await
}

/// [`chat_full`] 的带 `tool_choice` 版本：`forced` 为 `Some(函数名)` 时请求体带上
/// `tool_choice: {type:"function", function:{name}}`，并且该函数**必须**在 `tools` 里
/// （[`build_request_with`] 负责这一约束）。辅助调用（指令优化）用它把产物逼成结构化的
/// 工具参数，而不是让模型自由发挥一段需要猜测的正文。
pub async fn chat_full_with(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    forced: Option<&str>,
) -> Result<ChatReply, LlmError> {
    let started = Instant::now();
    // 超时必须包住**整笔**请求（含 body 读取）：reqwest 0.13 客户端默认无 total timeout
    // （只有连接超时），若只包发送（内部到 `.send()` 返回为止），上游在返回
    // 响应头之后挂起不吐 body 时会无限等待——请求永远不返回、也不触发重试。
    let text = tokio::time::timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), async {
        let resp = post_chat_request(client, cfg, messages, tools, false, forced).await?;
        // 不直接用 `resp.text()`：它只受上面的时间约束，不受字节约束——
        // 一页病态正文（错误 HTML、无视 `stream:false` 的无限 SSE）能把常驻进程顶死。
        // 上限与判据住 `read_text_capped`（与流式路径的 `MAX_SSE_EVENT_BYTES` 对齐）。
        read_text_capped(resp).await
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
        est_tokens = crate::model::llm::tokens::est_total_tokens(messages),
        elapsed_ms = started.elapsed().as_millis() as u64,
        finish_reason = reply.finish_reason.as_deref().unwrap_or("none"),
        prompt_tokens = reply.usage.map(|u| u.prompt_tokens).unwrap_or(0),
        completion_tokens = reply.usage.map(|u| u.completion_tokens).unwrap_or(0),
        cache_read_tokens = reply.usage.map(|u| u.cache_read_tokens).unwrap_or(0),
        cache_write_tokens = reply.usage.map(|u| u.cache_write_tokens).unwrap_or(0),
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

/// [`chat_with_retry`] 的**带预算**版本（辅助调用用）。
///
/// `max_retries` / `total_secs` 由调用方给：辅助调用是**用户在界面上等的**一次点击，
/// 不能沿后台那个「最多重试 6 次、单档可等 300s」的预算（那比前端的等待上限长得多，
/// 结果就是「前端先超时 → 报成连不上后端」）。参数走普通标量而不是 `RetryLimits`：
/// 那个类型是 llm 层内部概念，不必为了两个调用点把它做成公开 API。
pub async fn chat_with_retry_budget(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    forced: Option<&str>,
    max_retries: u32,
    total_secs: u64,
) -> Result<ChatReply, LlmError> {
    let limits = RetryLimits::interactive(max_retries, total_secs);
    retry_with_backoff("LLM 调用", CallMode::Chat, cfg, None, limits, || {
        chat_full_with(client, cfg, messages, tools, forced)
    })
    .await
}

/// [`chat_with_retry`] 的带通知版本：`notify` 在每次重试即将开始前被调一次。
pub async fn chat_with_retry_notified(
    client: &reqwest::Client,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    notify: Option<RetryNotify<'_>>,
) -> Result<ChatReply, LlmError> {
    retry_with_backoff(
        "LLM 调用",
        CallMode::Chat,
        cfg,
        notify,
        RetryLimits::FULL,
        || chat_full(client, cfg, messages, tools),
    )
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
pub(crate) fn retry_step_secs(attempt: u32) -> u64 {
    let last = RETRY_DELAYS_SECS.len() - 1;
    RETRY_DELAYS_SECS[(attempt as usize).min(last)]
}

/// 决定一次重试前的等待时长：阶梯档位与上游建议（`Retry-After` 家族，如有）取较大者，
/// 再受 [`MAX_RETRY_WAIT_SECS`] 封顶。
///
/// `retry_after` 只由可重试的上游错误携带（429 与 5xx）；其余错误为 None → 纯阶梯。
pub(in crate::model::llm) fn retry_delay(attempt: u32, retry_after: Option<u64>) -> Duration {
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
pub fn noop_retry_wait() {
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

pub(in crate::model::llm) fn retry_wait(d: Duration) -> BoxFuture<'static, ()> {
    match RETRY_WAIT.get() {
        Some(f) => f(d),
        None => default_retry_wait(d),
    }
}
