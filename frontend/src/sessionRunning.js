// 侧栏「运行中」标记的判定逻辑（纯函数，便于单测）。
//
// 抽出来的理由与 `visibility.js` 同：这是「同一事实」在两处被独立判定的地方
// （`SessionRow` 的标记渲染、`anyRunningRef` 的轮询节奏），一旦两处口径漂移就会出现
// 「标记亮着但轮询用慢节奏」这类难查的偏差。集中一处保证二者恒等。

/**
 * 会话是否应显示「运行中」标记。
 *
 * @param {{active_run?: {status?: string}, queued?: number}|null|undefined} s 会话 DTO
 * @returns {boolean}
 *
 * 为什么除了 `active_run` 还要看 `queued`：
 * 后端在任务结束时先 `finalize_run`（把旧 run 标为 done），**之后**才
 * `promote_queued_run`（创建新 run）。两者之间存在一个瞬间窗口：旧 run 已是 done、
 * 新 run 尚不存在。此时只看 `active_run` 会得出「没在跑」——表现为
 * 「上一个任务刚完、下一个（排队的）刚开始」时侧栏标记熄灭或闪烁。
 * 队列非空（`queued > 0`）是同一事实的**先行可见信号**（入队即已写库），
 * 用它兜住该窗口，让标记在整个会话「还有活要干」期间保持连续。
 */
export function isSessionRunning(s) {
  if (!s) return false
  const st = s.active_run?.status
  if (st === 'pending' || st === 'running') return true
  return (s.queued || 0) > 0
}

/**
 * 侧栏标记的**相位**（决定配色与 tooltip）：`thinking` / `tool` / `subagent`。
 *
 * @param {{active_run?: {status?: string, phase?: string}, queued?: number}|null|undefined} s
 * @returns {string|null} 不在运行中时为 `null`
 *
 * 有真实活跃 run 时用其后端 phase；仅有队列待执行（交接窗口内）时按 `thinking` 显示
 * ——此刻还没有 run 的 phase 可言，而队列里的下一条必然要从「思考」开始。
 */
export function sessionRunningPhase(s) {
  if (!s) return null
  const st = s.active_run?.status
  if (st === 'pending' || st === 'running') return s.active_run?.phase || 'thinking'
  if ((s.queued || 0) > 0) return 'thinking'
  return null
}

/**
 * 会话列表中是否有任一会话「还有活要干」——决定侧栏轮询节奏（快 2s / 慢 6s）。
 *
 * 必须与 [`isSessionRunning`] 同口径：否则「仅有队列待执行」的会话会被降到慢节奏，
 * 标记与真实状态收敛变慢。
 *
 * @param {Array} sessions
 * @returns {boolean}
 */
export function hasAnyRunningSession(sessions) {
  return Array.isArray(sessions) && sessions.some(isSessionRunning)
}
