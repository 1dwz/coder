import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { useMessages } from './query'

/**
 * 回归：**切回旧会话必须重新向后端拉消息**。
 *
 * 真实缺陷（2026-10-28 操作者报「切换会话前端更新不及时，要手动刷新」）：
 * `useMessages` 的 `staleTime: Infinity` 让同一会话第二次进入时**一个请求都不发**，
 * 直接读缓存。于是在 A 停留期间服务端新产生的消息永远看不到，只有 F5 才恢复。
 *
 * 实测读数（活服务）：服务端该会话 1459 条消息，切回后页面仍只渲染 1135 行，
 * 且切回窗口内 `/messages` 请求次数 = 0。
 *
 * 判据：挂载 → 卸载 → 再挂载（= 切换会话再切回来），fetch 必须被调用**两次**。
 * 只断言「第二次也调了」是不够的 —— 还要断言第一次也调了，
 * 否则「永远不调」也能通过（那是另一种坏法）。
 */

const calls: string[] = []

vi.mock('@/api/client', async () => {
  const actual = await vi.importActual<typeof import('@/api/client')>('@/api/client')
  return {
    ...actual,
    api: {
      ...actual.api,
      messages: (id: string) => {
        calls.push(id)
        return Promise.resolve({ messages: [], pending_inputs: [] })
      },
    },
  }
})

function Probe({ sid }: { sid: string }) {
  useMessages(sid)
  return <div>probe</div>
}

function mkQc() {
  return new QueryClient({
    // gcTime 设大：模拟「切走再切回」时缓存仍在（这正是缺陷发生的条件）
    defaultOptions: { queries: { retry: false, gcTime: 10 * 60_000 } },
  })
}

describe('useMessages：切回旧会话必须重新请求', () => {
  it('挂载 → 卸载 → 再挂载：fetch 调用两次（不能读缓存永不重拉）', async () => {
    calls.length = 0
    const qc = mkQc()
    const sid = 's1'

    const first = render(
      <QueryClientProvider client={qc}>
        <Probe sid={sid} />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(calls.length).toBe(1))
    first.unmount()

    // 模拟「在别的会话停留了一段时间」——期间服务端可能有新消息
    const second = render(
      <QueryClientProvider client={qc}>
        <Probe sid={sid} />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(calls.length).toBe(2))
    second.unmount()
  })

  it('同一挂载内不会重复请求（staleTime 仍生效，不是把缓存全关掉）', async () => {
    calls.length = 0
    const qc = mkQc()
    const sid = 's2'

    const { rerender } = render(
      <QueryClientProvider client={qc}>
        <Probe sid={sid} />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(calls.length).toBe(1))

    // 同会话内重渲染（例如父组件状态变化）——不应再发请求
    rerender(
      <QueryClientProvider client={qc}>
        <Probe sid={sid} />
      </QueryClientProvider>,
    )
    // 给一点时间让潜在的重复请求发生
    await new Promise((r) => setTimeout(r, 60))
    expect(calls.length).toBe(1)
  })

  it('切到**另一个**会话只请求对方一次（key 隔离，不串号）', async () => {
    calls.length = 0
    const qc = mkQc()

    const { unmount } = render(
      <QueryClientProvider client={qc}>
        <Probe sid="a" />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(calls).toEqual(['a']))
    unmount()

    render(
      <QueryClientProvider client={qc}>
        <Probe sid="b" />
      </QueryClientProvider>,
    )
    await waitFor(() => expect(calls).toEqual(['a', 'b']))
  })
})
