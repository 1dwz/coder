import { describe, expect, it, vi } from 'vitest'

import {
  THEMES,
  applyTheme,
  prefersLightNow,
  readTheme,
  resolveTheme,
  setTheme,
  watchSystemTheme,
} from '@/app/theme'

describe('theme 解析（纯函数）', () => {
  it('system 跟随系统深浅，其余主题不受系统影响', () => {
    expect(resolveTheme('system', false)).toBe('dark')
    expect(resolveTheme('system', true)).toBe('light')
    expect(resolveTheme('dark', true)).toBe('dark')
    expect(resolveTheme('light', false)).toBe('light')
    // paper 是显式选择：系统变浅也不该被解析成 light（否则护眼底会在白天消失）
    expect(resolveTheme('paper', true)).toBe('paper')
    expect(resolveTheme('paper', false)).toBe('paper')
  })

  it('四种主题都被覆盖（漏一种 = 那个选项点了没反应）', () => {
    expect(THEMES).toEqual(['system', 'dark', 'light', 'paper'])
    for (const t of THEMES) expect(['dark', 'light', 'paper']).toContain(resolveTheme(t, false))
  })
})

describe('theme 持久化与 DOM', () => {
  it('非法存储值回落到 system（不信任外部内容）', () => {
    localStorage.setItem('coder.theme', 'neon')
    expect(readTheme()).toBe('system')
    localStorage.setItem('coder.theme', 'paper')
    expect(readTheme()).toBe('paper')
  })

  it('setTheme 同时写 localStorage 与 <html data-theme>', () => {
    const resolved = setTheme('light')
    expect(resolved).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(localStorage.getItem('coder.theme')).toBe('light')
  })

  it('applyTheme 只认已解析的主题（不接受 system 落进 DOM）', () => {
    applyTheme('paper')
    expect(document.documentElement.dataset.theme).toBe('paper')
  })
})

describe('系统主题订阅', () => {
  it('变化时回调、取消后不再回调', () => {
    const listeners: Array<(e: MediaQueryListEvent) => void> = []
    const mq = {
      matches: false,
      addEventListener: (_: string, fn: (e: MediaQueryListEvent) => void) => listeners.push(fn),
      removeEventListener: (_: string, fn: (e: MediaQueryListEvent) => void) => {
        const i = listeners.indexOf(fn)
        if (i >= 0) listeners.splice(i, 1)
      },
    }
    vi.stubGlobal('matchMedia', () => mq)
    const seen: boolean[] = []
    const off = watchSystemTheme((light) => seen.push(light))
    listeners.forEach((fn) => fn({ matches: true } as MediaQueryListEvent))
    off()
    listeners.forEach((fn) => fn({ matches: false } as MediaQueryListEvent))
    expect(seen).toEqual([true])
    vi.unstubAllGlobals()
  })

  it('没有 matchMedia 的环境不抛错（老 WebView / 单测）', () => {
    vi.stubGlobal('matchMedia', undefined)
    expect(() => watchSystemTheme(() => {})()).not.toThrow()
    expect(prefersLightNow()).toBe(false)
    vi.unstubAllGlobals()
  })
})
