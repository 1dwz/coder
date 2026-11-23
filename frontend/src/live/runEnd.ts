import { runEndSignals, sendRunEndNotification } from '@/app/notify'
import { useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'

/**
 * 已发过**收尾**信号的 run id（有界，最多 `MAX_SIGNALED` 条）。
 *
 * 为什么不是「只记最近一条」：收尾有两条来源（当前会话的 `finalize`、会话列表轮询的
 * `runWatch`），多个会话同时收尾时 A、B 交替到达会把「上一次」挤掉，导致同一条 run
 * 再被轮询看到时又弹一次。用 Set 按插入序记最近 64 条，超出淘汰最旧。
 */
const signaledRuns = new Set<string>()
const MAX_SIGNALED = 64

/**
 * 收尾与提问两条信号共用的**发送骨架**：有界去重 → 判据 → 计数 → 发送。
 *
 * 为什么要抽（2026-11-24）：`signalRunEnd` 与 `signalRunAsk` 的函数体除「用哪个
 * 去重集合、发什么 payload」之外**逐行相同**（15 行）。两份副本的漂移不会报错，
 * 只会表现为「收尾通知变了、提问通知没变」——而它们共用同一个 `runEndSignals` 开关
 * 判据，改一处漏一处就是在两处说两套话。
 *
 * `key` 已在 `set` 里 → 直接返回（重连重放不重复提醒）；`emit` 只在 `signals.notify`
 * 为真时被调用，构造失败返回 false，**不影响已完成的计数**——测试
 * `先计数再发送：通知构造失败也不影响徽标` 钉着这一顺序。
 */
function emitOnce(
  set: Set<string>,
  key: string,
  opts: { notifyOn: boolean; foreground: boolean; bump: () => void },
  emit: () => boolean,
): { countUnseen: boolean; notified: boolean } {
  if (set.has(key)) return { countUnseen: false, notified: false }
  set.add(key)
  if (set.size > MAX_SIGNALED) {
    const oldest = set.values().next().value
    if (oldest !== undefined) set.delete(oldest)
  }
  const signals = runEndSignals({ notifyOn: opts.notifyOn, foreground: opts.foreground })
  if (signals.countUnseen) opts.bump()
  const notified = signals.notify && emit()
  return { countUnseen: signals.countUnseen, notified }
}

/**
 * 一条 run 收尾时的「没在看」信号：标题未读徽标 +（可选）桌面通知。
 *
 * 与提示音分开：提示音任何终态都响；这两个只在 `foreground === false` 时动作
 * （`runEndSignals` 的唯一判据）。判据与副作用都从参数注入，便于单测。
 * 去重与发送骨架见 [`emitOnce`]。
 */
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
  return emitOnce(signaledRuns, opts.runId, opts, () =>
    opts.send({
      status: opts.status,
      title: opts.title,
      sessionId: opts.sessionId,
      foreground: opts.foreground,
    }),
  )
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
  return emitOnce(signaledAsks, `${opts.runId}:${opts.callId}`, opts, () =>
    opts.send({
      status: 'ask',
      title: opts.detail ?? null,
      sessionId: opts.sessionId,
      foreground: opts.foreground,
    }),
  )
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
