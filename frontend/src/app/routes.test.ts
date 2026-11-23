import { describe, expect, it } from 'vitest'

import { parseRoute, routePath, SETTINGS_TABS } from '@/app/routes'

describe('URL ↔ 路由状态双射（ADR-02）', () => {
  it('thread 视图', () => {
    expect(parseRoute('/')).toEqual({ view: 'thread', sessionId: null })
    expect(parseRoute('/s/abc-123')).toEqual({ view: 'thread', sessionId: 'abc-123' })
    expect(parseRoute('/s/abc-123/')).toEqual({ view: 'thread', sessionId: 'abc-123' })
  })

  it('settings 视图：无 tab 回落 general，未知 tab 也回落 general（不白屏）', () => {
    expect(parseRoute('/settings')).toEqual({ view: 'settings', tab: 'general' })
    expect(parseRoute('/settings/models')).toEqual({ view: 'settings', tab: 'models' })
    expect(parseRoute('/settings/nope')).toEqual({ view: 'settings', tab: 'general' })
  })

  it('未知路径回落 thread（不能因为打错 URL 就白屏）', () => {
    expect(parseRoute('/whatever/deep')).toEqual({ view: 'thread', sessionId: null })
    // 已删除的占位路由：老书签不能白屏，落到 thread
    expect(parseRoute('/tasks')).toEqual({ view: 'thread', sessionId: null })
    expect(parseRoute('/removed-route')).toEqual({ view: 'thread', sessionId: null })
  })

  it('会话 id 会被解码（含特殊字符时不破坏路由）', () => {
    expect(parseRoute('/s/a%20b')).toEqual({ view: 'thread', sessionId: 'a b' })
  })

  /*
   * 畸形的百分号编码必须回落，不能抛。
   *
   * `decodeURIComponent('%E4%')` 抛 `URIError: URI malformed`，而 `parseRoute` 在
   * App 的 `useState` 初始化与 `popstate` 回调里被调用，根节点又没有 ErrorBoundary——
   * 旧实现直接白屏（整页空白，连导航都没有）。
   *
   * 两处都回落 thread：畸形 URL 连「想打开设置」都表达不出来，按无法识别处理。
   * （注意这与「未知 tab」不同——后者能解码，回落 general 而不是 thread。）
   */
  it('畸形百分号编码一律回落 thread，不抛 URIError', () => {
    for (const bad of ['/s/%', '/s/%E4%', '/s/%zz', '/settings/%E4%', '/settings/%zz']) {
      expect(() => parseRoute(bad)).not.toThrow()
      expect(parseRoute(bad)).toEqual({ view: 'thread', sessionId: null })
    }
    // 反向对照：能解码的未知 tab 仍回落 general（上面那条不能把它一并吃掉）
    expect(parseRoute('/settings/nope')).toEqual({ view: 'settings', tab: 'general' })
  })

  it('每个路由状态都能还原成 URL，再解析回来完全相等', () => {
    const routes = [
      { view: 'thread' as const, sessionId: null },
      { view: 'thread' as const, sessionId: 'x-1' },

      ...SETTINGS_TABS.map((tab) => ({ view: 'settings' as const, tab })),
    ]
    for (const r of routes) {
      expect(parseRoute(routePath(r))).toEqual(r)
    }
  })

  it('general 的 URL 不带 tab 段（避免两个地址指向同一页）', () => {
    expect(routePath({ view: 'settings', tab: 'general' })).toBe('/settings')
    expect(routePath({ view: 'settings', tab: 'models' })).toBe('/settings/models')
  })
})
