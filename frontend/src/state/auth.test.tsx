import { act, renderHook, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { AUTH_REQUIRED_EVENT, api } from '@/api/client'
import { useAuthGate } from '@/state/auth'

/**
 * 口令门的接线（`useAuthGate`）。
 *
 * 这里守的四条都是「错一帧就出问题」的时序契约：
 * 1. **哈希里的口令只读一次，且读到立刻抹掉地址栏**（否则它会进浏览历史与书签）；
 * 2. **在途时压住口令门**（否则「先要求输口令、一秒后自己进去」）；
 * 3. **扫码成功整页重载**（首屏请求全部失败过，只拆门口会留一片空白）；
 * 4. **任一 API 401 都开门**（广播只有一处，这里订阅一次覆盖全部入口）。
 *
 * 反向对照（已实测）：把 `stripTokenHash` 那行删掉 ⇒ 用例 1 红；
 * 把 `!gate.scanPending` 从 App 的条件里去掉 ⇒ 用例 2 的语义失效
 * （本文件的 2 号用例断言的是 hook 的 `scanPending`，那一条是它的直接读数）。
 */
const TOKEN = 'e963ffea02f331f100564611b7ff444e'

const originalHref = window.location.href

beforeEach(() => {
  vi.restoreAllMocks()
})

afterEach(() => {
  // 复位地址栏与 reload 桩：`useAuthGate` 会读 `location.hash`
  window.history.replaceState(null, '', originalHref)
  vi.unstubAllGlobals()
})

/**
 * 把地址栏设成扫码进来的形态，并给 `location.reload` 打桩。
 *
 * **只桩 reload，不桩整个 `location`**（2026-11 实测教训）：整份 stub 之后
 * `history.replaceState` 仍然是真实现，它会派发 `hashchange`，而监听器从桩里读到的是
 * **旧** hash —— 于是「抹掉地址栏」之后状态被重置回去，表现为「登录失败没开门」。
 * 那是测试自己造出来的假红（真浏览器里 `replaceState` 不派发 hashchange）。
 */
function enterViaScan(token = TOKEN) {
  window.history.replaceState(null, '', `/#t=${token}`)
  const reload = vi.fn()
  Object.defineProperty(window.location, 'reload', { value: reload, configurable: true, writable: true })
  return reload
}

/** 同页改 hash（「把扫码链接粘进地址栏」的真实形态：不重新加载文档）。 */
function enterViaHashChange(token = TOKEN) {
  const reload = vi.fn()
  Object.defineProperty(window.location, 'reload', { value: reload, configurable: true, writable: true })
  return { reload, go: () => window.history.replaceState(null, '', `/#t=${token}`) }
}

describe('口令门接线', () => {
  it('哈希里的口令被提交，且地址栏立刻被抹掉（不留在历史与书签里）', async () => {
    const reload = enterViaScan()
    const login = vi.spyOn(api, 'login').mockResolvedValue(undefined)
    // replaceState 必须在提交期间就被调用过；用 spy 记账（happy-dom 的真实现也可用）
    const replace = vi.spyOn(window.history, 'replaceState')

    const { result } = renderHook(() => useAuthGate())

    await waitFor(() => expect(login).toHaveBeenCalledWith(TOKEN))
    // 地址栏那一份必须被清掉，且清理目标不含口令
    expect(replace).toHaveBeenCalled()
    const cleaned = replace.mock.calls.at(-1)?.[2]
    expect(String(cleaned)).not.toContain(TOKEN)
    // 成功后整页重载
    await waitFor(() => expect(reload).toHaveBeenCalled())
    expect(result.current.scanError).toBe('')
  })

  it('扫码在途时 scanPending 为真（App 靠它压住口令门）', () => {
    enterViaScan()
    vi.spyOn(api, 'login').mockReturnValue(new Promise<void>(() => {})) // 永不 resolve
    const { result } = renderHook(() => useAuthGate())
    expect(result.current.scanPending).toBe(true)
    expect(result.current.needsToken).toBe(false)
  })

  it('扫码口令失效时：不重载、开门、并把原因带进门里', async () => {
    const reload = enterViaScan()
    vi.spyOn(api, 'login').mockRejectedValue(new Error('口令不正确'))
    const { result } = renderHook(() => useAuthGate())

    await waitFor(() => expect(result.current.needsToken).toBe(true))
    expect(result.current.scanPending).toBe(false)
    expect(result.current.scanError).toBe('口令不正确')
    expect(reload).not.toHaveBeenCalled()
  })

  it('没有哈希（手输场景）时不发登录请求、不弹门', () => {
    window.history.replaceState(null, '', '/')
    const login = vi.spyOn(api, 'login').mockResolvedValue(undefined)
    const { result } = renderHook(() => useAuthGate())
    expect(login).not.toHaveBeenCalled()
    expect(result.current.needsToken).toBe(false)
    expect(result.current.scanPending).toBe(false)
  })

  it('任一 API 401 的广播都会开门（一处订阅覆盖全部入口）', async () => {
    window.history.replaceState(null, '', '/')
    const { result } = renderHook(() => useAuthGate())
    expect(result.current.needsToken).toBe(false)

    act(() => {
      window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
    })
    expect(result.current.needsToken).toBe(true)
  })

  it('页面已打开时 hash 变成 #t=… 也要登录（粘贴链接这条路不走挂载）', async () => {
    window.history.replaceState(null, '', '/')
    const { reload, go } = enterViaHashChange()
    const login = vi.spyOn(api, 'login').mockResolvedValue(undefined)
    const { result } = renderHook(() => useAuthGate())

    // 先把门口支起来（模拟「口令门正开着，用户把扫码链接粘进地址栏」）
    act(() => {
      window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
    })
    expect(result.current.needsToken).toBe(true)

    // 改 hash 但**不重新加载文档**——这正是「同页粘贴链接」的真实形态
    act(() => {
      go()
      window.dispatchEvent(new HashChangeEvent('hashchange'))
    })

    await waitFor(() => expect(login).toHaveBeenCalledWith(TOKEN))
    // 在途时门必须让位（否则「先要求输口令、一秒后自己进去」）
    expect(result.current.scanPending).toBe(true)
    expect(result.current.needsToken).toBe(false)
    await waitFor(() => expect(reload).toHaveBeenCalled())
  })

  it('同一条扫码链接失败后重贴一次，必须再试一遍（口令门不能永久消失）', async () => {
    /*
     * 2026-11 并发审查抓到的缺陷：处理器先 `setNeedsToken(false)` 再 `setScanToken(t)`，
     * 而登录 effect 只依赖 `[scanToken]`。第二次粘**同一条**链接时 token 字符串没变，
     * React 对它 bail out，effect 不重跑 —— 但门已经被关掉了（needsToken=false），
     * 设置里的在途标志也被置真后不再有人复位。结果：口令门永久消失，用户回到一片
     * 空白的 401 页面，再贴一次也毫无反应。
     *
     * 修法是另加一个递增的 nonce 进依赖，让「又收到一次口令」本身成为信号。
     */
    window.history.replaceState(null, '', '/')
    const { reload, go } = enterViaHashChange()
    const login = vi.spyOn(api, 'login').mockRejectedValue(new Error('口令不正确'))
    const { result } = renderHook(() => useAuthGate())

    act(() => {
      go()
      window.dispatchEvent(new HashChangeEvent('hashchange'))
    })
    await waitFor(() => expect(login).toHaveBeenCalledTimes(1))
    await waitFor(() => expect(result.current.needsToken).toBe(true))
    expect(result.current.scanPending).toBe(false)

    // 再贴**同一条**链接（地址栏里的 hash 已被抹掉，重新写回同一个 token）
    login.mockRejectedValueOnce(new Error('口令不正确'))
    act(() => {
      window.location.hash = `#t=${TOKEN}`
      window.dispatchEvent(new HashChangeEvent('hashchange'))
    })
    await waitFor(() => expect(login).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(result.current.needsToken).toBe(true))
    expect(reload).not.toHaveBeenCalled()
  })

  it('submit 成功才过门（失败向上抛，由表单显示原因）', async () => {
    window.history.replaceState(null, '', '/')
    const reload = vi.fn()
    Object.defineProperty(window.location, 'reload', { value: reload, configurable: true, writable: true })
    const login = vi.spyOn(api, 'login').mockRejectedValueOnce(new Error('口令不正确'))
    const { result } = renderHook(() => useAuthGate())

    await act(async () => {
      await expect(result.current.submit('wrong')).rejects.toThrow('口令不正确')
    })
    expect(reload).not.toHaveBeenCalled()

    login.mockResolvedValueOnce(undefined)
    await act(async () => {
      await result.current.submit(TOKEN)
    })
    expect(login).toHaveBeenLastCalledWith(TOKEN)
    expect(reload).toHaveBeenCalledTimes(1)
  })
})
