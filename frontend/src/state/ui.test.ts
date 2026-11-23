import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { SIDEBAR_STORAGE_KEY, sidebarOpenFrom } from './ui'

/**
 * 侧栏收起偏好：默认展开、只有显式 `'0'` 才是收起；刷新后保持。
 * 存储被禁时写入不抛错，本次会话仍按内存值生效。
 */
beforeEach(() => {
  localStorage.clear()
  vi.resetModules()
})

afterEach(() => {
  vi.unstubAllGlobals()
})

/** `memorySidebarOpen` 是模块内状态，会跨用例携带。 */
async function fresh() {
  return await import('./ui')
}

describe('侧栏偏好', () => {
  it('缺省/脏数据都算展开，只有 0 算收起', () => {
    expect(sidebarOpenFrom(null)).toBe(true)
    expect(sidebarOpenFrom(undefined)).toBe(true)
    expect(sidebarOpenFrom('')).toBe(true)
    expect(sidebarOpenFrom('1')).toBe(true)
    expect(sidebarOpenFrom('true')).toBe(true)
    expect(sidebarOpenFrom('0')).toBe(false)
  })

  it('store 初始值来自 localStorage', async () => {
    localStorage.setItem(SIDEBAR_STORAGE_KEY, '0')
    const { useUi } = await fresh()
    expect(useUi.getState().sidebarOpen).toBe(false)
  })

  it('收起写 0，展开移除键，且 store 同步', async () => {
    const { useUi, readSidebarOpen } = await fresh()
    useUi.getState().setSidebarOpen(false)
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBe('0')
    expect(readSidebarOpen()).toBe(false)
    expect(useUi.getState().sidebarOpen).toBe(false)

    useUi.getState().setSidebarOpen(true)
    expect(localStorage.getItem(SIDEBAR_STORAGE_KEY)).toBeNull()
    expect(readSidebarOpen()).toBe(true)
    expect(useUi.getState().sidebarOpen).toBe(true)
  })

  it('存储不可用时写入不抛错，且本次会话仍生效', async () => {
    const { writeSidebarOpen, readSidebarOpen } = await fresh()
    const orig = Storage.prototype.setItem
    Storage.prototype.setItem = () => {
      throw new Error('blocked')
    }
    try {
      expect(() => writeSidebarOpen(false)).not.toThrow()
      expect(readSidebarOpen()).toBe(false)
    } finally {
      Storage.prototype.setItem = orig
    }
  })
})
