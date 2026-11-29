import { shouldCountUnseen, useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'

/**
 * 已发过**收尾**信号的 run id（有界，最多 `MAX_SIGNALED` 条）。
 *
 * 为什么不是「只记最近一条」：收尾有两条来源（当前会话的 `finalize`、会话列表轮询的
 * `runWatch`），多个会话同时收尾时 A、B 交替到达会把「上一次」挤掉，导致同一条 run
 * 再被轮询看到时又记一次未读。用 Set 按插入序记最近 64 条，超出淘汰最旧。
 */
const signaledRuns = new Set<string>()
const MAX_SIGNALED = 64

/**
 * 收尾与提问两条信号共用的**记账骨架**：有界去重 → 判据 → 计数。
 *
 * `key` 已在 `set` 里 → 直接返回（重连重放不重复计数）。
 */
function emitOnce(
  set: Set<string>,
  key: string,
  opts: { foreground: boolean; bump: () => void },
): { countUnseen: boolean } {
  if (set.has(key)) return { countUnseen: false }
  set.add(key)
  if (set.size > MAX_SIGNALED) {
    const oldest = set.values().next().value
    if (oldest !== undefined) set.delete(oldest)
  }
  // 唯一由客户端判的那一条：人在不在看。服务端不知道（客户端可能是任意浏览器）。
  const countUnseen = shouldCountUnseen({ foreground: opts.foreground, ended: true })
  if (!countUnseen) return { countUnseen: false }
  opts.bump()
  return { countUnseen: true }
}

/**
 * 一条 run 收尾时的「没在看」信号：标题未读徽标 + 侧栏圆点。
 *
 * 与提示音分开：提示音任何终态都响；这个只在 `foreground === false` 时动作
 * （`shouldCountUnseen` 的唯一判据）。判据与副作用都从参数注入，便于单测。
 */
export function signalRunEnd(opts: {
  sessionId: string
  runId: string
  foreground: boolean
  bump: () => void
}): { countUnseen: boolean } {
  return emitOnce(signaledRuns, opts.runId, opts)
}

/**
 * 提问卡首次出现时的「没在看」信号。
 *
 * 与收尾分开记：`ask_user_question` 会**阻塞**这一轮（最长等到提问超时），期间没有终态
 * 事件——如果人正切走，就没人知道该回来看一眼。
 *
 * 键是 `runId:callId`（同一 run 里可以有多个提问，各自都要提醒），与收尾的按 run 去重
 * 互不干扰。
 */
const signaledAsks = new Set<string>()

export function signalRunAsk(opts: {
  sessionId: string
  runId: string
  callId: string
  foreground: boolean
  bump: () => void
}): { countUnseen: boolean } {
  return emitOnce(signaledAsks, `${opts.runId}:${opts.callId}`, opts)
}

/** 生产接线：提问卡出现时由 `state/live.ts` 调用（音效另走 `playCue`）。 */
export function signalRunAskNow(sessionId: string, runId: string, callId: string): void {
  signalRunAsk({
    sessionId,
    runId,
    callId,
    foreground: isForeground(),
    bump: () => useUnseen.getState().bump(sessionId),
  })
}