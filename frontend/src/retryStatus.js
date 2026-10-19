// 「重试中」的**展示投影**（纯函数，可单测）。
//
// 为什么单独成模块：同一份读数要在两处用——阶段条（本 run 内的 `retry` 事件）
// 与目标卡（goal 轮间的 `next_retry_at`）。两处各写一遍文案就会漂移
// （「等待重试」与「正在重试」在同一屏上并存），而用户只会以为程序在乱说话。
//
// 判据全部来自后端：`attempt`/`max_attempts`/`delay_ms`（run 内）与
// `retry_attempt`/`next_retry_at`（goal 轮间）。前端**不自己猜**重试次数上限，
// 也不自己算阶梯——阶梯的唯一实现在后端 `llm::RETRY_DELAYS_SECS`。

/** 错误种类 → 一句话原因。取值集合与后端 `LlmError::kind` 一一对应，不得自造。 */
const KIND_LABEL = {
  rate_limit: '请求频率受限',
  server: '上游服务故障',
  timeout: '请求超时',
  network: '网络中断',
  incomplete: '响应不完整',
  auth: '认证失败',
  overflow: '上下文溢出',
  parse: '响应无法解析',
  upstream: '上游返回错误',
}

/**
 * 错误种类的可读文案。
 *
 * 未知值（未来后端新增种类）走中性兜底而不是空白：显示「上游错误（未知类型）」
 * 比显示一个空括号或英文键名更像人话。
 */
export function retryKindLabel(kind) {
  const k = String(kind || '')
  return KIND_LABEL[k] || '上游错误'
}

/**
 * 把毫秒等待时长说成人话：`3s` / `1m30s` / `5m`。
 *
 * 为什么要换算而不是永远写秒：阶梯最后一档是 300s，用户看到「300 秒后重试」
 * 还得自己算；写「5m」一眼就知道可以去干别的。
 */
export function formatWait(ms) {
  const total = Math.max(0, Math.ceil(Number(ms || 0) / 1000))
  if (total < 60) return `${total}s`
  const m = Math.floor(total / 60)
  const s = total % 60
  return s === 0 ? `${m}m` : `${m}m${s}s`
}

/**
 * 重试等待的**绝对**截止时刻（毫秒）。
 *
 * 唯一来源是事件自带的 `next_at`（后端 `ChatEvent::Retry`，与 `goals.next_retry_at`
 * 同口径的 RFC3339）。**不得**用「现在 + `delay_ms`」推算：`run_events` 会重放
 * （切会话 / 断线重连 / F5 都是 `since=0`），历史事件按到达时刻加相对时长就会
 * 凭空造出一个未来（阶梯末档 300s）——表现是「切到别的会话仍在说正在重试」。
 *
 * @returns {number} 毫秒时间戳；`0` = 无法解析（旧事件 / 脏数据）→ 调用方**不 arm**
 *   阶段，而不是猜一个时长。
 */
export function retryDeadline(retry) {
  const at = Date.parse(String(retry?.next_at || ''))
  return Number.isFinite(at) ? at : 0
}

/**
 * 本条重试读数**现在是否仍在等待期内**。
 *
 * 阶段条要不要显示「等待重试」只看这一处判据（`App` 的 1s tick 与文案共用）。
 * 重放到一条早已过去的 retry 事件 → `false`，阶段交给后端 `run.phase`。
 */
export function retryWaiting(retry, nowMs) {
  const at = retryDeadline(retry)
  return at > 0 && at > Number(nowMs || 0)
}

/**
 * 还要等多久（毫秒）。有绝对时刻就用它算剩余，没有才回落到 `delay_ms`
 * （旧事件兼容：它至少是事件发生时的真实等待，不会被重放放大）。
 */
function retryRemainingMs(retry, nowMs) {
  const at = retryDeadline(retry)
  if (at) return Math.max(0, at - Number(nowMs || 0))
  return Math.max(0, Number(retry?.delay_ms) || 0)
}

/**
 * 阶段条上的一句话：「⟳ 第 2/6 次重试，5s 后重试（请求频率受限）」。
 *
 * @param {{attempt?:number, max_attempts?:number, delay_ms?:number, next_at?:string, kind?:string}|null} retry
 *   `retry` 事件（或重放解出来的等价对象）里的字段。
 * @param {number} [nowMs] 当前时间（毫秒）；有 `next_at` 时用它算剩余，重放也说得准。
 * @returns {string|null} 无重试信息时返回 `null`（调用方据此保留原阶段文案）
 *
 * 为什么 `attempt`/`max_attempts` 缺一个就不显示：单侧缺失会写出「第 2/ 次重试」
 * 这种残句。宁可退化成「正在等待重试」，也不要显示一句半截话。
 */
export function retryChipText(retry, nowMs) {
  if (!retry) return null
  const attempt = Number(retry.attempt)
  const max = Number(retry.max_attempts)
  const reason = retryKindLabel(retry.kind)
  const remaining = retryRemainingMs(retry, nowMs)
  // 计数只有**两侧都在**才写成分数：单侧缺失会写出「第 2/ 次重试」这种残句。
  const n = Number.isFinite(attempt) && attempt > 0 && Number.isFinite(max) && max > 0
    ? `${attempt}/${max}`
    : ''
  // 截止已过（或根本不知道要等多久）：不能说「0s 后重试」——那读起来像卡死。
  if (remaining <= 0) {
    return n ? `⟳ 正在重试第 ${n} 次（${reason}）` : `⟳ 正在等待重试（${reason}）`
  }
  return n
    ? `⟳ 第 ${n} 次重试，${formatWait(remaining)} 后重试（${reason}）`
    : `⟳ ${formatWait(remaining)} 后重试（${reason}）`
}


/**
 * 目标卡上的重试行：「⟳ 等待重试（第 3/6 次，剩余 4m12s）」。
 *
 * @param {{retry_attempt?:number, next_retry_at?:string}|null} goal 目标 DTO
 * @param {number} nowMs 当前时间（毫秒）；由调用方每秒推一次
 * @param {number} [maxAttempts] 次数上限（后端设置 `goal_retry_attempts` 的解析值）；
 *   缺省时只说「第 n 次」，不说分母——分母缺失时编一个等于撒谎。
 * @returns {{text:string, remainingMs:number, overdue:boolean}|null}
 *   `overdue` = 已到期但常驻任务还没接手（2s tick 内正常，持续则为异常）。
 *   无待重试时返回 `null`。
 *
 * 为什么读 `next_retry_at` 而不是只读 `retry_attempt`：前者是**唯一**决定
 * 「还要等多久」的字段（后端也按它排期）。只凭计数猜下一个档位等于在前端
 * 复制一份阶梯，两份必然漂移。
 */
export function goalRetryLine(goal, nowMs, maxAttempts) {
  if (!goal) return null
  const attempt = Number(goal.retry_attempt)
  if (!Number.isFinite(attempt) || attempt <= 0) return null
  // 次数上限由后端设置给出（`goal_retry_attempts`）。缺了就只说「第 n 次」——
  // 分母缺失时编一个等于在界面上撒谎。
  const n = Number(maxAttempts)
  const denom = Number.isFinite(n) && n > 0 ? `/${n}` : ''
  const at = Date.parse(String(goal.next_retry_at || ''))
  // `next_retry_at` 缺失或不可解析：仍然要说「在等重试」，但不能编剩余时间。
  if (!Number.isFinite(at)) {
    return {
      text: `⟳ 等待重试（第 ${attempt}${denom} 次）`,
      remainingMs: 0,
      overdue: true,
    }
  }
  const remainingMs = Math.max(0, at - Number(nowMs || 0))
  return {
    text: remainingMs > 0
      ? `⟳ 等待重试（第 ${attempt}${denom} 次，剩余 ${formatWait(remainingMs)}）`
      : `⟳ 等待重试（第 ${attempt}${denom} 次，正在重试…）`,
    remainingMs,
    overdue: remainingMs <= 0,
  }
}

/**
 * 目标是否处于「等待重试」——决定目标卡要不要显示那一行。
 *
 * 判据只看后端字段，不看状态：`active` 且带 `next_retry_at` 才是等待重试；
 * 终态目标即使残留该字段也不显示（那时它已经不是「在等」了）。
 *
 * @param {{status?:string, next_retry_at?:string}|null} goal
 */
export function isGoalWaitingRetry(goal) {
  if (!goal) return false
  if (String(goal.status || '') !== 'active') return false
  return Boolean(goal.next_retry_at)
}
