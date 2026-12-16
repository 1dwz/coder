//! 最近一次 LLM 调用的被动记录（供 /api/health 读取）
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

use super::*;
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
pub(in crate::model::llm) const LAST_ERROR_MAX_CHARS: usize = 180;

static LAST_LLM_CALL: std::sync::Mutex<Option<LastLlmCall>> = std::sync::Mutex::new(None);

/// `LAST_LLM_CALL` 是**进程级**读数，而 cargo 默认多线程跑用例：
/// 任何写入或断言它的测试都必须先拿这把锁，否则两条用例会互相盖掉对方的读数
/// （表现为与产品代码无关的偶发失败）。用 tokio 的异步锁：测试体要跨 `await` 持有，
/// 标准库锁的 guard 跨 await 会被 clippy 判定为隐患（同 `health::INTEGRITY_TEST_LOCK`）。
#[cfg(test)]
pub(crate) static LLM_RECORD_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub async fn llm_record_lock() -> tokio::sync::MutexGuard<'static, ()> {
    LLM_RECORD_TEST_LOCK.lock().await
}

pub fn record_llm_call(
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

/// 一次重试循环的**预算**（次数与总时限）。
///
/// 为什么需要它而不直接用 [`MAX_RETRIES`]：阶梯是为后台的 agent 轮设计的（等 60/120/300s
/// 是可以接受的，因为那一轮本来就要跑几分钟），而「优化指令」是**用户在界面上等的一次
/// 点击**。旧写法里两者共用同一份预算：一次上游抖动可以把这个按钮吊住几百秒，
/// 而前端在 180s 先超时——用户看到的是「连不上后端」，真相只是「上游慢」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::model::llm) struct RetryLimits {
    /// 最多重试几次（不含首次）。取 [`MAX_RETRIES`] 就是历史行为。
    pub max_retries: u32,
    /// 整笔调用（含重试等待）的**硬上限**。`None` = 不限（历史行为）。
    ///
    /// 它是「总时限」而不是「单次请求时限」：`chat_full` 自己已经包了 300s 的单请求上限，
    /// 那个上限管不住「重试若干了六次」的总量。
    pub total: Option<Duration>,
}

impl RetryLimits {
    /// 后台调用（agent 轮 / 压缩 / 标题）的默认预算：完整阶梯、不包总时限——
    /// 与引入本结构前的行为逐字相同。
    pub const FULL: RetryLimits = RetryLimits {
        max_retries: MAX_RETRIES,
        total: None,
    };

    /// 用户在等的交互调用：限定重试次数与总时限。
    pub const fn interactive(max_retries: u32, total_secs: u64) -> Self {
        RetryLimits {
            max_retries,
            total: Some(Duration::from_secs(total_secs)),
        }
    }
}

/// 通用重试循环：可重试错误按 [`RETRY_DELAYS_SECS`] 阶梯等待，最多 `limits.max_retries` 次。
/// 供非流式与流式（连接建立阶段）复用。两条路径都在此记录「最近一次调用」，
/// 但含义由 `mode` 区分 —— 见 [`CallMode`]。
pub(in crate::model::llm) async fn retry_with_backoff<T, F, Fut>(
    label: &str,
    mode: CallMode,
    cfg: &LlmConfig,
    notify: Option<RetryNotify<'_>>,
    limits: RetryLimits,
    mut call: F,
) -> Result<T, LlmError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, LlmError>>,
{
    let started = Instant::now();
    let mut attempts_done = 0u32;
    loop {
        // 总时限的**入口**检查：不包住正在跑的 `call()`（那由 `chat_full` 自己的 300s 管），
        // 而是在「要不要再来一次」之前算清。先查后等，就不会出现「已经过了截止还在睡」。
        if let Some(total) = limits.total {
            if started.elapsed() >= total {
                let e = LlmError::Timeout(format!(
                    "{label}已超过总时限 {}s（已发出 {} 次请求），不再重试",
                    total.as_secs(),
                    attempts_done + 1
                ));
                record_llm_call(mode, &cfg.model, false, attempts_done + 1, Some(&e));
                return Err(e);
            }
        }
        match call().await {
            Ok(v) => {
                if attempts_done > 0 {
                    tracing::info!(attempts = attempts_done + 1, model = %cfg.model, elapsed_ms = started.elapsed().as_millis() as u64, "{label}重试成功");
                }
                record_llm_call(mode, &cfg.model, true, attempts_done + 1, None);
                return Ok(v);
            }
            Err(e) if e.is_retryable() && attempts_done < limits.max_retries => {
                let step = retry_step_secs(attempts_done);
                let delay = retry_delay(attempts_done, e.retry_after());
                // 等完就跨过总时限的，**不等了**：与其让用户多等一个注定被丢弃的重试，
                // 不如当场如实报错（文案里带上已经花掉的时间与重试次数）。
                if let Some(total) = limits.total {
                    if started.elapsed() + delay >= total {
                        let spent = started.elapsed().as_secs();
                        let remain = total.as_secs().saturating_sub(spent);
                        let e = LlmError::Timeout(format!(
                            "{label}已重试 {attempts_done} 次仍失败（累计 {spent}s，剩余预算 {remain}s \
                             不足以再等 {}s）：{}",
                            delay.as_secs(),
                            e
                        ));
                        record_llm_call(mode, &cfg.model, false, attempts_done + 1, Some(&e));
                        return Err(e);
                    }
                }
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
                    // 取 `limits.max_retries`，不是模块常量：交互预算那两条路径
                    // （`polish` / `title`）把它设成 2，用常量会让日志写「准备重试（上限 6）」
                    // 而实际第二次失败就收工——按日志排查会以为重试阶梯没走完。
                    max_retries = limits.max_retries,
                    delay_ms = delay.as_millis() as u64,
                    error = %e,
                    "{label}失败，准备重试"
                );
                // 通知在**等待之前**发：界面要能看到倒计时，而不是等完了才知道。
                if let Some(f) = notify {
                    f(&RetryNotice {
                        attempt: attempts_done + 1,
                        max_attempts: limits.max_retries,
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
