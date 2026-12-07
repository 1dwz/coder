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

/**
 * 提交成功后只清「仍是本次提交那一份」的草稿。
 *
 * `send` 是一次真实 HTTP 往返，而输入框在等待期间没有 disabled：用户会接着打字、
 * 再粘一张图。无条件清空会把那段新内容与刚粘的截图一起抹掉，而且没有任何提示
 * （2026-12 审查 P1）；图片那一半尤其不可逆——剪贴板一旦换过就找不回来。
 *
 * 反向对照：把 `clearDraftIfUnchanged` 的函数体换成无条件 `clearDraft` 的语义
 * （去掉那个 `if (cur !== text || imgs.length !== imageCount) return s`）→ 第二条红。
 */
describe('草稿清空的快照判据', () => {
  async function store() {
    const mod = await import('./ui')
    mod.useUi.setState({ drafts: {}, draftsImages: {} })
    return mod.useUi
  }

  it('内容没变 → 清掉（正常路径不受影响）', async () => {
    const ui = await store()
    ui.getState().setDraft('s1', '发出去的那句话')
    ui.getState().setDraftImages('s1', [{ mime: 'image/png', data: 'a' }] as never)
    ui.getState().clearDraftIfUnchanged('s1', '发出去的那句话', 1)
    expect(ui.getState().drafts['s1']).toBeUndefined()
    expect(ui.getState().draftsImages['s1']).toBeUndefined()
  })

  it('等待期间又打了字 / 又粘了图 → 一个字都不动', async () => {
    const ui = await store()
    ui.getState().setDraft('s1', '发出去的那句话')
    ui.getState().setDraftImages('s1', [{ mime: 'image/png', data: 'a' }] as never)
    // 等待期间用户继续输入（与提交内容是「一个更长的串」这种真实形态）
    ui.getState().setDraft('s1', '发出去的那句话，再加一句')
    ui.getState().clearDraftIfUnchanged('s1', '发出去的那句话', 1)
    expect(ui.getState().drafts['s1']).toBe('发出去的那句话，再加一句')
    expect(ui.getState().draftsImages['s1']).toHaveLength(1)

    // 只粘了图（文字没变）也必须留下来
    ui.getState().setDraft('s1', '发出去的那句话')
    ui.getState().addDraftImages('s1', [{ mime: 'image/png', data: 'b' }] as never)
    ui.getState().clearDraftIfUnchanged('s1', '发出去的那句话', 1)
    expect(ui.getState().drafts['s1']).toBe('发出去的那句话')
    expect(ui.getState().draftsImages['s1']).toHaveLength(2)
  })
})
