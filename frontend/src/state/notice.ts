/**
 * 提示/错误条的**数据模型**（纯函数，零 DOM、零 React）。
 *
 * 为什么需要这一层（用户实测反馈「错误展示体验不好」的同一套结论，从旧树沿用）：
 * 原先只有一个 `error` 字符串，三个不同语义挤在同一通道里：
 *   1. 失联横幅（`connectivity`/`state/connection` 写入，恢复时自愈）；
 *   2. 真实业务错误（后端 4xx/5xx 的正文，必须让人看见）；
 *   3. 状态提示（如「已保存」）。
 * 于是「提示」看起来像「故障」（全是红的），而且整条可点关闭 ⇒ 想选中复制错误文案
 * 会顺手把它关掉。
 *
 * 现在两级，合并会退化成「什么都是红的」：
 * - `info`：状态提示，中性色，`INFO_NOTICE_MS` 后自动消失；
 * - `error`：真错误，红色，常驻到人手动关闭，或由**写入方自愈**。
 *   错误**不自动消失**：自动消失的错误等于没报（人可能正好在别的窗口）。
 *
 * 后端语义的分界线（`state/notify.ts` 的 `notifyError`）：`ApiError.code === 'aborted'`
 * 是用户主动取消，**不弹任何东西**——那不是失败。
 */

export const NOTICE_KIND = { INFO: 'info', ERROR: 'error' } as const

export type NoticeKind = (typeof NOTICE_KIND)[keyof typeof NOTICE_KIND]

export type Notice = {
  text: string
  kind: NoticeKind
  /** 写入时刻（`Date.now()`）。只被定时器用来算剩余时长。 */
  at: number
}

/** 提示级（info）的存活时长。5 秒：够看清一句「已保存」，又不至于一直占着位置。 */
export const INFO_NOTICE_MS = 5000

/**
 * 造一条提示。空文案 = 没有提示（返回 null，调用方据此收起条子）。
 *
 * 为什么要 trim 后判空：`setNotice('')` 若造出一条 `{text:''}` 的提示，
 * 渲染出来是一个只剩 ✕ 的空条——用户看不出它是什么，也关不掉（点 ✕ 只是重渲染）。
 */
export function makeNotice(text: unknown, kind: NoticeKind, now: number): Notice | null {
  const t = String(text == null ? '' : text).trim()
  if (!t) return null
  return { text: t, kind: kind === NOTICE_KIND.INFO ? NOTICE_KIND.INFO : NOTICE_KIND.ERROR, at: Number(now) || 0 }
}

/**
 * 归约：把「要写的新提示」并进「当前提示」。
 *
 * 同一条重复写入时**保留原对象**（连 `at` 一起保留）——两个后果都必须如此：
 * - 失联期间轮询会连续失败几十次，若每次都重置计时，info 级提示会被无限续期、
 *   永远等不到自动消失；
 * - 每次写入都换对象会让 React 重渲染整条条子（长错误文案下是可见的抖动）。
 */
export function nextNotice(
  prev: Notice | null,
  text: unknown,
  kind: NoticeKind,
  now: number,
): Notice | null {
  const next = makeNotice(text, kind, now)
  if (!next) return null
  if (prev && prev.text === next.text && prev.kind === next.kind) return prev
  // **两级不得互相顶掉**：`error` 常驻到人点 ✕，`info` 5 秒自动消失。
  // 旧实现里一条错误正在显示时来一句「已保存」，错误被换成提示，5 秒后连错误也没了——
  // 用户再也看不到刚才那件事失败了（2026-12 审查 P2）。
  // 反方向不受影响：新的 `error` 仍顶掉旧的（后来的失败比旧的提示重要）。
  if (prev && prev.kind === NOTICE_KIND.ERROR && next.kind === NOTICE_KIND.INFO) return prev
  return next
}

/** 无障碍语义：错误用 `alert`（读屏立即打断读出），提示用 `status`（和缓播报）。 */
export function noticeRole(kind: NoticeKind): 'alert' | 'status' {
  return kind === NOTICE_KIND.INFO ? 'status' : 'alert'
}
