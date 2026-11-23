import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { useUi } from '@/state/ui'
import {
  AUTO_RELOAD_DELAY_MS,
  MAX_AUTO_RELOADS,
  bumpAutoReloadCount,
  readAutoReloadCount,
  shouldAutoReload,
  useAutoReload,
} from './autoReload'

/**
 * 自动装载新版本（ADR-19 运行时那条）的四条守卫 + 接线。
 *
 * 为什么每条都必须有用例：四条守卫各自失效对应一个**真实事故**，而且都不是
 * 「不好看」，是「丢东西」或「页面用不了」——
 * ① 判据写错（`dev` / `+dirty` 之差）→ 每次部署都刷新；
 * ② 有草稿也刷 → 用户写到一半的字**直接没了**（草稿只在内存里，后端没有副本）；
 * ③ 页面不可见也刷 → 人切回来时整页重排，且白刷一次；
 * ④ 不做「同一构建只刷一次」→ 浏览器缓存住旧 bundle 时**无限自我刷新**。
 *
 * 反向对照（已实测）：把 `shouldAutoReload` 的 `if (i.hasDraft) return false` 删掉
 * → ② 的红用例与「有草稿不排刷新」都变红；把 `already < MAX_AUTO_RELOADS` 改成
 * `true` → ④ 与「已自动刷过一次不再刷」变红。
 */

const base = { staleBuild: true, visible: true, hasDraft: false, already: 0 }

describe('shouldAutoReload（纯判据）', () => {
  it('① 构建一致（或 dev/空串）：什么都不做', () => {
    expect(shouldAutoReload({ ...base, staleBuild: false })).toBe(false)
    expect(shouldAutoReload(base)).toBe(true)
  })

  it('② 有未发送草稿：不刷（草稿只活在内存，刷新即丢）', () => {
    expect(shouldAutoReload({ ...base, hasDraft: true })).toBe(false)
  })

  it('③ 页面不可见：不刷（人不在，刷了看不到；回来再刷）', () => {
    expect(shouldAutoReload({ ...base, visible: false })).toBe(false)
  })

  it('④ 同一个构建已经自动刷过：不再刷（缓存住旧 bundle 时不无限刷新）', () => {
    expect(shouldAutoReload({ ...base, already: MAX_AUTO_RELOADS - 1 })).toBe(true)
    expect(shouldAutoReload({ ...base, already: MAX_AUTO_RELOADS })).toBe(false)
  })
})

describe('计数按目标构建分桶', () => {
  beforeEach(() => sessionStorage.clear())

  it('写进去能读回来；不同构建互不影响（下次新部署仍允许自动刷一次）', () => {
    expect(readAutoReloadCount('aaa111')).toBe(0)
    bumpAutoReloadCount('aaa111')
    expect(readAutoReloadCount('aaa111')).toBe(1)
    expect(readAutoReloadCount('bbb222')).toBe(0)
  })

  it('空目标与脏数据都按 0 处理（不因为读不懂就永远不刷）', () => {
    expect(readAutoReloadCount('')).toBe(0)
    sessionStorage.setItem('coder:autoReload:ccc333', '不是数字')
    expect(readAutoReloadCount('ccc333')).toBe(0)
  })
})

describe('useAutoReload（接线）', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    sessionStorage.clear()
    useUi.setState({ drafts: {}, draftsImages: {} })
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  it('条件满足 → 到点自动刷新，不必人点；并记账（同一构建不再刷）', () => {
    const reload = vi.fn()
    const { result } = renderHook(() => useAutoReload(true, 'abc123', reload))
    expect(result.current).toBe(true) // 已排上：顶部那句改成「正在刷新…」
    expect(reload).not.toHaveBeenCalled()
    act(() => {
      vi.advanceTimersByTime(AUTO_RELOAD_DELAY_MS)
    })
    expect(reload).toHaveBeenCalledTimes(1)
    expect(readAutoReloadCount('abc123')).toBe(1)
  })

  it('有草稿时不排刷新；草稿清掉后自动补上（人写完就刷）', () => {
    useUi.setState({ drafts: { s1: '写到一半' } })
    const reload = vi.fn()
    renderHook(() => useAutoReload(true, 'abc123', reload))
    act(() => {
      vi.advanceTimersByTime(AUTO_RELOAD_DELAY_MS * 3)
    })
    expect(reload).not.toHaveBeenCalled()

    act(() => {
      useUi.setState({ drafts: {} })
    })
    act(() => {
      vi.advanceTimersByTime(AUTO_RELOAD_DELAY_MS)
    })
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it('待发送图片也算草稿（只发图不写字同样是人的东西）', () => {
    useUi.setState({ drafts: {}, draftsImages: { s1: [{ data: 'AAAA' }] } as never })
    const reload = vi.fn()
    renderHook(() => useAutoReload(true, 'abc123', reload))
    act(() => {
      vi.advanceTimersByTime(AUTO_RELOAD_DELAY_MS * 3)
    })
    expect(reload).not.toHaveBeenCalled()
  })

  it('已经自动刷过一次 → 不再排（退回手动按钮，title 里说明可能是缓存）', () => {
    bumpAutoReloadCount('abc123')
    const reload = vi.fn()
    const { result } = renderHook(() => useAutoReload(true, 'abc123', reload))
    expect(result.current).toBe(false)
    act(() => {
      vi.advanceTimersByTime(AUTO_RELOAD_DELAY_MS * 3)
    })
    expect(reload).not.toHaveBeenCalled()
  })
})
