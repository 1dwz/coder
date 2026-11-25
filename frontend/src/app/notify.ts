/**
 * 桌面通知与「没在看」信号（任务结束）。
 *
 * **通知源已改为服务端**：网页的 `Notification` API 在 WebView2（Pake 桌面壳）里不可靠，
 * 点击回调也只能 `window.focus()` 到自己那个上下文；而人切走时页面还可能已被限流或挂起。
 * 现在由 `coder.exe` 用 WinRT 弹 Windows 原生 Toast（`crates/app/src/toast.rs`），
 * 点击经 `on_activated` 回到服务端，再把桌面壳（必要时拉起）带到前台。
 *
 * 分工只有一条：**客户端只说「哪条 run」和「人在不在看」，其余全由服务端自己查**。
 *
 * - 客户端唯一独占的事实是 `isForeground()`（可见**且**有焦点）——同屏切到别的窗口时
 *   页面仍可见，但人确实没看到我们。服务端无论怎么探测都拿不到这一件事。
 * - 「这条 run 是什么终态」「会话叫什么」「提问的正文是什么」全在库里 / 进程内注册表里。
 *   前端**不得**上报这些：那是一份随时过期的副本（轮询间隔、多标签页、切会话），而服务端
 *   一旦照抄，就会把「前端以为的结果」播成系统通知里的既定事实。
 *
 * 开关、正文文案、`status → 中文标签` 的映射都在服务端（`toast.rs`）；这里不再各留一份。
 *
 * 标题徽标留在前端（它不需要任何授权，也不需要服务端参与），与通知**互相独立**：
 * 关掉通知不影响徽标；徽标在回到前台时清零。
 *
 * 标题徽标留在前端（它不需要任何授权，也不需要服务端参与），与通知**互相独立**：
 * 关掉通知不影响徽标；徽标在回到前台时清零。
 *
 * 纯逻辑（该不该计数、正文写什么、标题怎么加徽标）与副作用（服务端调用）分开：
 * 前者直接单测。
 */

import { api } from '@/api/client'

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
 * `runId` 是服务端唯一的输入：终态、会话标题、提问正文都由它自己从库里 / 注册表里读。
 * `foreground` 一定要如实传：服务端不知道人在不在看（客户端可能在任何一个浏览器里），
 * 它靠这个字段决定「弹」还是「只记一次未读」。
 *
 * 失败一律**静默**：它跑在收尾链上，抛错会打断终态落库。返回 true 仅表示
 * 「请求已交给服务端」，不代表用户看到了（专注模式下系统会丢弃）。
 */
export function sendRunEndNotification({
  runId,
  foreground,
}: {
  runId: string
  /** 人是不是正在看这个页面（可见**且**有焦点）。 */
  foreground: boolean
}): boolean {
  void Promise.resolve()
    .then(() => api.notifyEvent({ run_id: runId, foreground }))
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
