import { runEndSignals, sendRunEndNotification } from '@/app/notify'
import { useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'

/**
 * 一条 run 收尾时的「没在看」信号：标题未读徽标 +（可选）桌面通知。
 *
 * 与提示音分开：提示音任何终态都响；这两个只在 `foreground === false` 时动作
 * （`runEndSignals` 的唯一判据）。判据与副作用都从参数注入，便于单测。
 *
 * `lastSignaledRunId` 防重：同一条 run 的终态可能经多条路径到达（重连重放、切回后
 * 重新订阅），徽标不能数两次、通知也不该弹两次。只记最近一条，内存有界。
 */
/**
 * 已发过信号的 run id（有界）。
 *
 * 只记「最近一条」不够：收尾现在有两条来源（当前会话的 `finalize`、会话列表轮询的
 * `runWatch`），多个会话同时收尾时 A、B 交替到达会把「上一次」挤掉，导致同一条 run
 * 再被轮询看到时又弹一次。用 Set 记住最近 64 条（插入序即时间序，超出淘汰最旧），
 * 内存有界且覆盖并发的收尾。
 */
const signaledRuns = new Set<string>()
const MAX_SIGNALED = 64

export function signalRunEnd(opts: {
  sessionId: string
  runId: string
  status: string
  title?: string | null
  foreground: boolean
  /** 服务端通知开关（settings 表）；发 Toast 的是服务端。 */
  notifyOn: boolean
  bump: () => void
  send: (o: {
    status: string
    title?: string | null
    sessionId?: string | null
    foreground: boolean
  }) => boolean
}): { countUnseen: boolean; notified: boolean } {
  if (signaledRuns.has(opts.runId)) return { countUnseen: false, notified: false }
  signaledRuns.add(opts.runId)
  if (signaledRuns.size > MAX_SIGNALED) {
    const oldest = signaledRuns.values().next().value
    if (oldest !== undefined) signaledRuns.delete(oldest)
  }
  const signals = runEndSignals({
    notifyOn: opts.notifyOn,
    foreground: opts.foreground,
  })
  if (signals.countUnseen) opts.bump()
  const notified =
    signals.notify &&
    opts.send({
      status: opts.status,
      title: opts.title,
      sessionId: opts.sessionId,
      foreground: opts.foreground,
    })
  return { countUnseen: signals.countUnseen, notified }
}

/**
 * 提问卡首次出现时的「没在看」信号。
 *
 * 与收尾分开记：`ask_user_question` 会**阻塞**这一轮（最长等到提问超时），期间没有终态
 * 事件——如果人正切走，就没有任何收尾提醒，任务静默停在那里。这里补一次「需要你作答」。
 *
 * 键是 `runId:callId`（同一 run 里可以有多个提问，各自都要提醒），与收尾的按 run 去重
 * 互不干扰——否则问完再跑完时，完成通知会被这条提问信号挤掉。
 */
const signaledAsks = new Set<string>()

export function signalRunAsk(opts: {
  sessionId: string
  runId: string
  callId: string
  /** 第一个问题的正文（已折叠/截断）；缺失时通知只说「需要你作答」。 */
  detail?: string | null
  foreground: boolean
  /** 服务端通知开关（settings 表）；发 Toast 的是服务端。 */
  notifyOn: boolean
  bump: () => void
  send: (o: {
    status: string
    title?: string | null
    sessionId?: string | null
    foreground: boolean
  }) => boolean
}): { countUnseen: boolean; notified: boolean } {
  const key = `${opts.runId}:${opts.callId}`
  if (signaledAsks.has(key)) return { countUnseen: false, notified: false }
  signaledAsks.add(key)
  if (signaledAsks.size > MAX_SIGNALED) {
    const oldest = signaledAsks.values().next().value
    if (oldest !== undefined) signaledAsks.delete(oldest)
  }
  const signals = runEndSignals({
    notifyOn: opts.notifyOn,
    foreground: opts.foreground,
  })
  if (signals.countUnseen) opts.bump()
  const notified =
    signals.notify &&
    opts.send({
      status: 'ask',
      title: opts.detail ?? null,
      sessionId: opts.sessionId,
      foreground: opts.foreground,
    })
  return { countUnseen: signals.countUnseen, notified }
}

/** 生产接线：提问卡出现时由 `state/live.ts` 调用（音效另走 `playCue`）。 */
export function signalRunAskNow(
  sessionId: string,
  runId: string,
  callId: string,
  detail?: string | null,
): void {
  signalRunAsk({
    sessionId,
    runId,
    callId,
    detail,
    foreground: isForeground(),
    // 开关是**服务端事实**（发 Toast 的是它）：前端只做乐观缓存，真正判据在 POST /api/notify/event。
    notifyOn: true,
    bump: () => useUnseen.getState().bump(sessionId),
    send: sendRunEndNotification,
  })
}
