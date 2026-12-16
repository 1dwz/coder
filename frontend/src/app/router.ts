/**
 * 路由：地址栏 ↔ 视图状态。
 *
 * 设置弹窗**带着当前会话**（`/settings?s=<id>`）：能力清单、角色选用、定时任务表单
 * 都按会话取工作区，丢掉它就会变成「同一个人在这个页面上看到两份不同的能力」。
 */
export type Route = { view: 'chat'; id: string | null } | { view: 'settings'; id: string | null }

export function parseRoute(): Route {
  const m = /^\/s\/([^/]+?)\/?$/.exec(window.location.pathname)
  if (m) return { view: 'chat', id: decodeURIComponent(m[1]!) }
  if (window.location.pathname.startsWith('/settings')) {
    const s = new URLSearchParams(window.location.search).get('s')
    return { view: 'settings', id: s || null }
  }
  return { view: 'chat', id: null }
}

/** 视图 → 地址栏 URL（`pushState` 用）。规则：`/s/:id`、`/settings?s=<id>`。 */
export function routeUrl(next: Route): string {
  if (next.view === 'settings') {
    return next.id ? `/settings?s=${encodeURIComponent(next.id)}` : '/settings'
  }
  return next.id ? `/s/${encodeURIComponent(next.id)}` : '/'
}
