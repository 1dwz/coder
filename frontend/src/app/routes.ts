/**
 * 路由（ADR-02）：自写 60 行，URL 是**唯一真相**。
 *
 * 为什么不用 react-router：只有少量视图，而 router 会引入第二套「当前在哪」的语义
 * （组件内部的 state vs URL），刷新/前进后退时两者不一致就是 bug 温床。
 *
 * 形状：
 * - `/` → thread（无会话）
 * - `/s/<id>` → thread
 * - `/settings` / `/settings/<tab>` → **设置弹窗**（覆盖在会话之上，见 `SettingsModal`）
 *
 * 2026-10-29：设置从「全屏页面」改成「大弹窗」，URL 形状**不变**——老书签
 * （`/settings/models`、`/settings/agents`…）继续可用，旧 tab key 由
 * `features/settings/settingsModel.ts::parseSettingsTab` 映射到新的六个分区。
 *
 * 2026-10-27：删掉 `/tasks` 路由——它只指向占位页。老书签落到未知
 * 路径时按下面的兜底回 thread，不会白屏。
 */

import { SETTINGS_TABS, parseSettingsTab, type SettingsTab } from '@/features/settings/settingsModel'

export type Route =
  | { view: 'thread'; sessionId: string | null }
  | { view: 'settings'; tab: SettingsTab }

export { SETTINGS_TABS }
export type { SettingsTab }

/**
 * 解码单个 URL 段；转义畸形时返回 null，**绝不抛**。
 *
 * 为什么不能用裸 `decodeURIComponent`：遇到不完整/非法的百分号转义（`%`、`%E4%`、
 * `%zz`）它会抛 `URIError: URI malformed`。而调用点恰好在 `App` 的
 * `useState(() => parseRoute(...))` 初始化与 popstate 回调里，那里没有 ErrorBoundary，
 * 一次抛错就是整棵 React 树渲染失败、整页白屏——手输/stale 书签最容易带进这类输入。
 * 兜底回落 thread 才是本文件承诺的行为。
 */
function safeDecode(raw: string | undefined): string | null {
  if (raw === undefined) return null
  try {
    return decodeURIComponent(raw)
  } catch {
    return null
  }
}

/** URL 路径 → 路由状态。无法识别的一律回落 thread（不要白屏）。 */
export function parseRoute(pathname: string): Route {
  const path = pathname.replace(/\/+$/, '') || '/'
  if (path === '/' || path === '') return { view: 'thread', sessionId: null }
  const s = /^\/s\/([^/]+)$/.exec(path)
  if (s) {
    // 解码失败说明 URL 本身畸形（不是「未知会话」），按无法识别处理，落到下面的兜底。
    const sessionId = safeDecode(s[1])
    if (sessionId !== null) return { view: 'thread', sessionId }
  }
  if (path === '/settings') return { view: 'settings', tab: 'general' }
  const st = /^\/settings\/([^/]+)$/.exec(path)
  if (st) {
    // 同理：`parseSettingsTab` 只处理「能解码但未知的 tab」，畸形转义必须先挡住。
    const rawTab = safeDecode(st[1])
    if (rawTab !== null) return { view: 'settings', tab: parseSettingsTab(rawTab) }
  }

  return { view: 'thread', sessionId: null }
}

/** 路由状态 → URL（与 parseRoute 互逆）。 */
export function routePath(route: Route): string {
  switch (route.view) {
    case 'thread':
      return route.sessionId ? `/s/${encodeURIComponent(route.sessionId)}` : '/'
    case 'settings':
      // `general` 的 URL 不带 tab 段：避免两个地址指向同一页。
      return route.tab === 'general' ? '/settings' : `/settings/${route.tab}`
  }
}

/**
 * 视图切换：写 history 并广播（popstate 由 subscribeRoute 接管）。
 *
 * `replace` 的唯一用途是**弹窗内换分区**：分区不是「一次导航」，用 push 会让
 * 浏览器的后退键变成「退到上一个分区」——用户按后退想回会话，却要按六次。
 */
export function navigate(route: Route, replace = false): void {
  const path = routePath(route)
  if (window.location.pathname === path) return
  if (replace) window.history.replaceState({}, '', path)
  else window.history.pushState({}, '', path)
  window.dispatchEvent(new PopStateEvent('popstate'))
}

/** 订阅 URL 变化（含 back/forward）。返回取消函数。 */
export function subscribeRoute(onChange: (r: Route) => void): () => void {
  const handler = () => onChange(parseRoute(window.location.pathname))
  window.addEventListener('popstate', handler)
  return () => window.removeEventListener('popstate', handler)
}
