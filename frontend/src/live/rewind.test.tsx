import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { useRewindAndSend } from '@/live/finalize'
import { queryKeys } from '@/state/query'

/**
 * 回退历史（编辑并重发）之后的缓存失效面。
 *
 * 服务端 `Db::truncate_from_message` 在**同一个事务**里删掉 `messages` 之外的四类派生
 * 状态：`runs` / `run_events` / `run_inputs` / `run_queue` / `session_todos` /
 * `session_goals`。前端若只失效消息与会话列表，目标条与待办会继续显示服务端已经删掉的
 * 事实——`useGoal` 的 `refetchInterval` 只在 `status === 'active'` 时开表，非 active 的
 * 目标**不会自愈**，用户点「恢复」才撞上 `No paused goal`。
 *
 * 反向对照：删掉 `useRewindAndSend` 里 `queryKeys.goal(sessionId)` 那一句失效
 * → 「目标必须被标脏」红（`isInvalidated` 保持 false）。
 */

const rewindSpy = vi.fn(async () => ({ deleted: 2 }))
const chatSpy = vi.fn(async () => ({ id: 'run-2' }))

vi.mock('@/api/client', () => ({
  api: {
    rewind: (...a: unknown[]) => rewindSpy(...(a as [])),
    chat: (...a: unknown[]) => chatSpy(...(a as [])),
  },
  ApiError: class extends Error {},
}))

function wrapper(qc: QueryClient) {
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  )
}

describe('useRewindAndSend 的缓存失效面', () => {
  it('回退后目标与待办也一并标脏', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const sid = 'sess-rewind'
    // 四份读数都要先真的进缓存：`invalidateQueries` 只标脏已存在的查询，
    // 没有这条前置，断言在「根本没失效」的实现上也会通过（假绿）。
    qc.setQueryData(queryKeys.messages(sid), [])
    qc.setQueryData(queryKeys.sessions, [])
    qc.setQueryData(queryKeys.goal(sid), { goal: { status: 'paused' } })
    qc.setQueryData(queryKeys.todos(sid), [])

    const { result } = renderHook(() => useRewindAndSend(sid), { wrapper: wrapper(qc) })
    await result.current(7, '改写后的正文')

    expect(rewindSpy).toHaveBeenCalledTimes(1)
    expect(chatSpy).toHaveBeenCalledTimes(1)
    expect(qc.getQueryState(queryKeys.messages(sid))?.isInvalidated).toBe(true)
    expect(qc.getQueryState(queryKeys.sessions)?.isInvalidated).toBe(true)
    expect(
      qc.getQueryState(queryKeys.goal(sid))?.isInvalidated,
      '回退事务删了 session_goals，前端必须重拉目标，否则目标条显示一个已删除的目标',
    ).toBe(true)
    expect(
      qc.getQueryState(queryKeys.todos(sid))?.isInvalidated,
      '回退事务删了 session_todos，待办面板必须重拉',
    ).toBe(true)
  })
})
