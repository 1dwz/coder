import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { useSend } from '@/live/finalize'
import { queryKeys } from '@/state/query'

/**
 * 发送消息后的缓存失效面：用户气泡与运行态必须立即从服务端重拉，
 * 不能等 30 秒轮询才出现。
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
  it('发消息后消息与会话读数都被标脏', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const sid = 'sess-1'
    qc.setQueryData(queryKeys.messages(sid), [])
    qc.setQueryData(queryKeys.sessions, [])

    const { result } = renderHook(() => useSend(sid), { wrapper: wrapper(qc) })
    await result.current('你好')

    expect(chatSpy).toHaveBeenCalledTimes(1)
    expect(qc.getQueryState(queryKeys.messages(sid))?.isInvalidated).toBe(true)
    expect(qc.getQueryState(queryKeys.sessions)?.isInvalidated).toBe(true)
  })
})
