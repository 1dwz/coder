import { sendRunEndNotification, shouldCountUnseen } from '@/app/notify'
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
 * payload 只有 `runId` + `foreground`：终态、会话标题、提问正文都由服务端自己查
 * （见 `app/notify.ts` 文件头）。这里不再有 `status` / `title` / `sessionId`，
 * 因为它们都是**服务端事实的副本**，而副本会过期——轮询间隔里的终态、多标签页各自
 * 缓存的标题、切会话前一刻的会话 id，任一处过期就会在系统通知里播一句假话。
 *
 * `key` 已在 `set` 里 → 直接返回（重连重放不重复提醒）；`emit` 只在「人没在看」时
 * 被调用，构造失败返回 false，**不影响已完成的计数**——测试
 * `先计数再发送：通知构造失败也不影响徽标` 钉着这一顺序。
 */
function emitOnce(
  set: Set<string>,
  key: string,
  opts: { runId: string; foreground: boolean; bump: () => void },
  emit: () => boolean,
): { countUnseen: boolean; notified: boolean } {
  if (set.has(key)) return { countUnseen: false, notified: false }
  set.add(key)
  if (set.size > MAX_SIGNALED) {
    const oldest = set.values().next().value
    if (oldest !== undefined) set.delete(oldest)
  }
  // 唯一由客户端判的那一条：人在不在看。服务端不知道（客户端可能是任意浏览器）。
  const countUnseen = shouldCountUnseen({ foreground: opts.foreground, ended: true })
  if (!countUnseen) return { countUnseen: false, notified: false }
  opts.bump()
  // 开关在服务端：这里**无条件**上报，由它自己读 `settings.notify_desktop` 决定发不发。
  // 前端提前拦一次就等于自己维护一份开关副本——那正是要消掉的东西。
  return { countUnseen: true, notified: emit() }
}

/**
 * 一条 run 收尾时的「没在看」信号：标题未读徽标 +（服务端决定）桌面通知。
 *
 * 与提示音分开：提示音任何终态都响；这两个只在 `foreground === false` 时动作
 * （`shouldCountUnseen` 的唯一判据）。判据与副作用都从参数注入，便于单测。
 * 去重与发送骨架见 [`emitOnce`]。
 */
export function signalRunEnd(opts: {
  sessionId: string
  runId: string
  foreground: boolean
  bump: () => void
  send: (o: { runId: string; foreground: boolean }) => boolean
}): { countUnseen: boolean; notified: boolean } {
  return emitOnce(signaledRuns, opts.runId, opts, () =>
    opts.send({ runId: opts.runId, foreground: opts.foreground }),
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
 *
 * 不再传「第一个问题的正文」：那份正文服务端本来就有（`AskRegistry`），
 * 客户端转发一次只会多一条可能过期的副本。
 */
const signaledAsks = new Set<string>()

export function signalRunAsk(opts: {
  sessionId: string
  runId: string
  callId: string
  foreground: boolean
  bump: () => void
  send: (o: { runId: string; foreground: boolean }) => boolean
}): { countUnseen: boolean; notified: boolean } {
  return emitOnce(signaledAsks, `${opts.runId}:${opts.callId}`, opts, () =>
    opts.send({ runId: opts.runId, foreground: opts.foreground }),
  )
}

/** 生产接线：提问卡出现时由 `state/live.ts` 调用（音效另走 `playCue`）。 */
export function signalRunAskNow(sessionId: string, runId: string, callId: string): void {
  signalRunAsk({
    sessionId,
    runId,
    callId,
    foreground: isForeground(),
    bump: () => useUnseen.getState().bump(sessionId),
    send: sendRunEndNotification,
  })
}
