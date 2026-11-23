/**
 * 桌面通知与「没在看」信号（任务结束）。
 *
 * **通知源已改为服务端**：网页的 `Notification` API 在 WebView2（Pake 桌面壳）里不可靠，
 * 点击回调也只能 `window.focus()` 到自己那个上下文；而人切走时页面还可能已被限流或挂起。
 * 现在由 `coder.exe` 用 WinRT 弹 Windows 原生 Toast（`crates/app/src/toast.rs`），
 * 点击经 `on_activated` 回到服务端，再把桌面壳（必要时拉起）带到前台。
 *
 * 本模块保留两侧各自算得对的那一半：
 *
 * - **前端**回答「何时该提醒」：`isForeground()`（可见**且**有焦点）——不是
 *   `isPageHidden()`（那是轮询/同步的判据）。同屏切到别的窗口时页面仍可见，但人
 *   确实没看到我们，此时才该提醒。只有服务端不知道这一件事。
 * - **服务端**回答「怎么真的送到系统」：弹 Toast 并接收点击。
 *
 * 开关也随之搬到服务端（settings 表的 `notify_desktop`）——发通知的是服务端，
 * 它必须自己读得到这个开关。旧的 `localStorage` 键已不再决定行为（开关默认关）。
 *
 * 标题徽标留在前端（它不需要任何授权，也不需要服务端参与），与通知**互相独立**：
 * 关掉通知不影响徽标；徽标在回到前台时清零。
 *
 * 纯逻辑（该不该计数、正文写什么、标题怎么加徽标）与副作用（服务端调用）分开：
 * 前者直接单测。
 */

import { api } from '@/api/client'

/**
 * 通知开关的**旧**持久化键（`localStorage`）。
 *
 * 已不再决定行为：开关住在服务端（settings 表的 `notify_desktop`），因为发通知的是
 * 服务端。保留这个常量只为两件事：单测还能固定旧语义，以及将来若需要一次性迁移/清理
 * 旧值时有一个唯一的键名可引用。
 */
export const NOTIFY_STORAGE_KEY = 'coder:notifyDesktop'

/** 读原始值 → 开关状态。缺省/脏数据都算关闭（只有显式 `'1'` 算开）。 */
export function notifyEnabled(raw: unknown): boolean {
  return String(raw ?? '') === '1'
}

/**
 * 这一条**已结束**的任务该不该计入「没被看到」。
 *
 * `ended` 恒为真由调用方保证；`foreground === true` 时不计数——人就盯着屏幕，
 * 再叠徽标/弹通知是噪声。
 */
export function shouldCountUnseen({
  foreground,
  ended,
}: {
  foreground?: boolean
  ended?: boolean
}): boolean {
  if (!ended) return false
  return foreground !== true
}

const STATUS_LABEL: Record<string, string> = {
  done: '任务完成',
  error: '任务失败',
  cancelled: '任务已取消',
  interrupted: '任务被中断',
  // 提问卡出现、这一轮在等作答：不提醒的话，人切走后任务会静默停到超时
  ask: '需要你作答',
}

/**
 * 通知正文。不带 emoji、不带「Coder」前缀（系统会显示来源）；
 * `detail`（会话标题）缺失时只说状态，不编造成「任务完成：（空）」。
 */
export function notificationBody({
  status,
  detail,
}: {
  status: string
  detail?: string | null
}): string {
  const label = STATUS_LABEL[status] || '已结束'
  const s = typeof detail === 'string' ? detail.trim() : ''
  return s ? `${label}：${s}` : label
}

/** 页面标题的基础值（先把上一次的徽标剥掉，别的代码写标题也不会叠成 `(1) (2) x`）。 */
export function baseTitle(current: unknown): string {
  const t = String(current ?? '').replace(/^\(\d+\)\s*/, '')
  return t || 'Coder'
}

/** 把未读计数写进标题。0 时**原样返回**基础标题（不留 `(0)` 这种残留）。 */
export function titleWithBadge(base: string, count: number): string {
  const n = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0
  return n > 0 ? `(${n}) ${base}` : base
}

/**
 * 收尾时两条信号的唯一判据。
 *
 * 徽标只看「没在看」；通知再多要「开关开着」——权限那一道已经不需要了
 * （原生 Toast 不经浏览器）。两者分开返回而不是合成一个布尔：
 * 关掉通知不该连带关掉标题徽标（后者不需要任何授权）。
 */
export function runEndSignals({
  notifyOn,
  foreground,
}: {
  notifyOn: boolean
  foreground: boolean
}): { countUnseen: boolean; notify: boolean } {
  const countUnseen = shouldCountUnseen({ foreground, ended: true })
  return { countUnseen, notify: countUnseen && notifyOn === true }
}

/**
 * 把桌面壳（`pake-coder.exe`）带到前台，必要时由服务端拉起它。
 *
 * 只有服务端做得到：网页的 `window.focus()` 只能激活**当前浏览上下文**，
 * 拿不到另一个应用进程的窗口；壳没开时更得有人把它拉起来。
 *
 * **失败一律静默**：它跑在交互回调里，抛错除了打断后续什么也做不到。
 * 响应体本身也把「没做成」编码成 `ok:false`（不是 HTTP 错误）。
 */
export function focusShell(): void {
  void Promise.resolve()
    .then(() => api.focusShell())
    .catch(() => undefined)
}

/**
 * 发一条收尾通知——**由服务端弹 Windows 原生 Toast**（`POST /api/notify/event`）。
 *
 * 为什么不再用 `new Notification(...)`：见文件头。网页通知在 WebView2 里不可靠，
 * 而且它点击后的 `window.focus()` 拉不起另一个应用的窗口。
 *
 * `foreground` 一定要如实传：服务端不知道人在不在看（客户端可能在任何一个浏览器里），
 * 它靠这个字段决定「弹」还是「只记一次未读」。
 *
 * 失败一律**静默**：它跑在收尾链上，抛错会打断终态落库。返回 true 仅表示
 * 「请求已交给服务端」，不代表用户看到了（专注模式下系统会丢弃）。
 */
export function sendRunEndNotification({
  status,
  title,
  sessionId,
  foreground,
}: {
  status: string
  title?: string | null
  /** 点击通知时由服务端拉起/聚焦桌面壳；前端不再自己导航。 */
  sessionId?: string | null
  /** 人是不是正在看这个页面（可见**且**有焦点）。 */
  foreground: boolean
}): boolean {
  void Promise.resolve()
    .then(() =>
      api.notifyEvent({
        status,
        title: title ?? null,
        session_id: sessionId ?? null,
        foreground,
      }),
    )
    .catch(() => undefined)
  // 请求是异步的：只能说「已交给服务端」，不代表发成功（也不该报假成功）
  return true
}

/**
 * 设置页的「发送测试通知」：请服务端真弹一条普通原生 Toast，点它会把桌面壳带回前台。
 *
 * 它是**唯一**不等任务结束就能验证「Toast 能弹 / 点击有回调 / 壳能被叫回来」的入口。
 * 失败不抛：调用方按 Promise 的 reject 显示原因。
 */
export function sendTestNotification(): Promise<void> {
  return api.notifyTest().then(() => undefined)
}
/**
 * 「带回桌面壳」的结局 → 给人看的一句话。
 *
 * 与服务端的 `outcome` 值一一对应；**未识别的值也要说清**（不能静默空白），
 * 而 `focused` / `launched` / `throttled` 是正常结局，不该弹提示——
 * 用户此刻已经看到窗口弹出来了，再弹一条只会多一次点击。
 * 返回 `null` = 无需提示。
 */
export function shellFocusMessage(r: {
  ok: boolean
  outcome: string
  throttled?: boolean
  path?: string
  error?: string
}): { tone: 'ok' | 'error'; text: string } | null {
  if (r.throttled && r.ok) return null
  switch (r.outcome) {
    case 'focused':
    case 'launched':
      return null
    case 'starting':
      return {
        tone: 'ok',
        text: '桌面端已在运行但还没有窗口（可能在托盘中）：从托盘图标打开即可。',
      }
    case 'missing':
      return {
        tone: 'error',
        text: `没找到桌面端程序（${r.path ?? '未报告路径'}）：请先安装 Coder.msi，或在设置里改正路径。`,
      }
    case 'launch_failed':
      return {
        tone: 'error',
        text: `拉起桌面端失败：${r.error ?? '未报告原因'}`,
      }
    default:
      return { tone: 'error', text: `未知结局（${r.outcome}）：桌面端可能没有启动。` }
  }
}