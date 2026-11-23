import { afterEach, describe, expect, it, vi } from 'vitest'

import { isForeground, isPageHidden, watchActivation, watchVisibility } from './visibility'

/**
 * 回归：页面可见性 / 激活感知。
 *
 * 这些判据来自一次真实缺陷（2026-10-28 操作者报「切换会话前端更新不及时，
 * 要手动刷新」）：新树完全没有这一层。旧树有，且被两次事故打磨过 ——
 * 下面的用例就是那两次事故的判据。
 */

function setVisibility(hidden: boolean) {
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden })
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => (hidden ? 'hidden' : 'visible'),
  })
}

function setFocus(v: boolean) {
  document.hasFocus = () => v
}

afterEach(() => {
  setVisibility(false)
  setFocus(true)
  vi.restoreAllMocks()
})

describe('isPageHidden：轮询的唯一判据', () => {
  it('hidden=true → true', () => {
    setVisibility(true)
    expect(isPageHidden()).toBe(true)
  })

  it('hidden=false → false', () => {
    setVisibility(false)
    expect(isPageHidden()).toBe(false)
  })

  it('**可见但未聚焦 → false**（这正是修复点，别把焦点掺进来）', () => {
    // 浏览器只对 hidden 页面做 intensive throttling。
    // 旧实现把 hasFocus()===false 也当后台，于是用户在同屏操作别的应用窗口时
    // 本页所有轮询停摆，必须点一下窗口或 F5 才恢复。
    setVisibility(false)
    setFocus(false)
    expect(isPageHidden()).toBe(false)
  })
})

describe('isForeground：只用于「激活即对齐」，不做轮询判据', () => {
  it('可见且有焦点 → true', () => {
    setVisibility(false)
    setFocus(true)
    expect(isForeground()).toBe(true)
  })

  it('可见但未聚焦 → false', () => {
    setVisibility(false)
    setFocus(false)
    expect(isForeground()).toBe(false)
  })

  it('隐藏（无论焦点）→ false', () => {
    setVisibility(true)
    setFocus(true)
    expect(isForeground()).toBe(false)
  })
})

describe('watchVisibility：只在 hidden → visible 跳变时触发', () => {
  it('隐藏→可见触发一次', () => {
    setVisibility(true)
    const cb = vi.fn()
    const off = watchVisibility(cb)
    setVisibility(false)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(cb).toHaveBeenCalledTimes(1)
    off()
  })

  it('初始已可见不空触发（否则每次挂载都白跑一次对齐）', () => {
    setVisibility(false)
    const cb = vi.fn()
    const off = watchVisibility(cb)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(cb).not.toHaveBeenCalled()
    off()
  })

  it('**可见但失焦 → 获得焦点不得触发**（同步未被中断，不该补）', () => {
    setVisibility(false)
    setFocus(false)
    const cb = vi.fn()
    const off = watchVisibility(cb)
    setFocus(true)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(cb).not.toHaveBeenCalled()
    off()
  })

  it('取消订阅后不再触发', () => {
    setVisibility(true)
    const cb = vi.fn()
    const off = watchVisibility(cb)
    off()
    setVisibility(false)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(cb).not.toHaveBeenCalled()
  })
})

describe('watchActivation：未激活 → 激活时触发', () => {
  it('可见但失焦 → 取得焦点即触发（同屏切窗口的核心场景）', () => {
    // 这一档可见性始终 visible，visibilitychange 不改变状态 ——
    // 只有本路径能覆盖「切到别的应用再切回来」。
    setVisibility(false)
    setFocus(false)
    const cb = vi.fn()
    const off = watchActivation(cb)
    setFocus(true)
    window.dispatchEvent(new Event('focus'))
    expect(cb).toHaveBeenCalledTimes(1)
    off()
  })

  it('初始已激活不空触发', () => {
    setVisibility(false)
    setFocus(true)
    const cb = vi.fn()
    const off = watchActivation(cb)
    window.dispatchEvent(new Event('focus'))
    expect(cb).not.toHaveBeenCalled()
    off()
  })

  it('从隐藏恢复到可见且聚焦 → 触发', () => {
    setVisibility(true)
    setFocus(false)
    const cb = vi.fn()
    const off = watchActivation(cb)
    setVisibility(false)
    setFocus(true)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(cb).toHaveBeenCalledTimes(1)
    off()
  })

  it('取消订阅后不再触发', () => {
    setVisibility(false)
    setFocus(false)
    const cb = vi.fn()
    const off = watchActivation(cb)
    off()
    setFocus(true)
    window.dispatchEvent(new Event('focus'))
    expect(cb).not.toHaveBeenCalled()
  })
})
