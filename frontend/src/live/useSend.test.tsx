import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { useSend } from '@/live/finalize'

/**
 * 发送消息时的**缓存失效面**。
 *
 * # 为什么这条用例必须存在
 *
 * 实测缺陷（2026-11-18，操作者报「新开会话不会锁定！还是可以切换」）：
 * 首条消息发出后后端 `locked=true`（`/api/agents?session_id=` 实测为真），但输入区那个
 * 角色下拉依旧可点——`useSend` 只失效了 `messages` 与 `sessions`，**没有失效 `gents`**，
 * 而它的 `staleTime` 是 30s，于是界面停在一个已经过期的 `locked=false` 上。
 *
 * 断言方式：用一个预置了 `['agents', sid]` 缓存的 queryClient，调一次 `send`，
 * 看这份数据是否被标记为 stale（`invalidateQueries` 的效果就是 `isInvalidated === true`）。
 * **不能只断言「调用了 invalidateQueries」**——那在失效了错误 key 时同样通过。
 */

const chatSpy = vi.fn(async () => ({ id: 'run-1' }))

vi.mock('@/api/client', () => ({
  api: { chat: (...a: unknown[]) => chatSpy(...(a as [])) },
  ApiError: class extends Error {},
}))

function wrapper(qc: QueryClient) {
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  )
}

describe('useSend 的缓存失效面', () => {
  it('发消息后 gents 读数被标脏（否则角色下拉会停在过期的「可切」）', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const sid = 'sess-1'
    // 预置：与 `useAgents(sid)` 完全相同的 key 形状。
    qc.setQueryData(['agents', sid], { selected: 'worker', locked: false, agents: [] })
    expect(qc.getQueryState(['agents', sid])?.isInvalidated).toBe(false)

    const { result } = renderHook(() => useSend(sid), { wrapper: wrapper(qc) })
    await result.current('你好')

    expect(chatSpy).toHaveBeenCalledTimes(1)
    expect(qc.getQueryState(['agents', sid])?.isInvalidated).toBe(true)
  })

  it('不带 sessionId 的 gents 变体同样被标脏（设置页那份读的是全局）', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const sid = 'sess-2'
    qc.setQueryData(['agents', ''], { selected: 'worker', agents: [] })

    const { result } = renderHook(() => useSend(sid), { wrapper: wrapper(qc) })
    await result.current('你好')

    // `['agents']` 前缀失效会覆盖全部变体——这一条防的是「只失效了带 sid 的那一个」。
    expect(qc.getQueryState(['agents', ''])?.isInvalidated).toBe(true)
  })
})
