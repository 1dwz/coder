import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { useConnectionStore } from '@/state/connection'
import { queryKeys } from '@/state/query'
import { useForegroundResync } from '@/state/resync'

/**
 * 回归：**服务从失联中回来时必须主动对齐读数**（2026-10-29 优化服务器终止重连场景）。
 *
 * 为什么前两条路径（`watchVisibility` / `watchActivation`）覆盖不了这个场景：
 * `build.ps1` 重启替换时用户正盯着页面等结果——可见性与激活状态都没变，
 * 两条监听都不触发；而 `messages` 的 staleTime 是 Infinity，服务回来也不会自己重拉。
 * 于是界面停在「后端失联」横幅下，服务其实已经起来了，用户以为重启坏了。
 *
 * 判据是**跳变**而非常态：一直在线时不得空跑（否则每次挂载都白拉一轮消息）。
 */

function Harness({ sessionId }: { sessionId: string | null }) {
  useForegroundResync(sessionId)
  return null
}

function renderWith(sessionId: string | null) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const utils = render(
    <QueryClientProvider client={qc}>
      <Harness sessionId={sessionId} />
    </QueryClientProvider>,
  )
  return { qc, ...utils }
}

describe('useForegroundResync：offline → online 跳变', () => {
  it('失联后恢复 → 失效会话/健康/消息读数', () => {
    useConnectionStore.setState({ connection: 'online' })
    const { qc } = renderWith('s1')
    const spy = vi.spyOn(qc, 'invalidateQueries')

    // 失联（横幅出现）
    act(() => useConnectionStore.setState({ connection: 'offline' }))
    // 服务回来（重启替换完成）
    act(() => useConnectionStore.setState({ connection: 'online' }))

    const keys = spy.mock.calls.map(([arg]) => JSON.stringify(arg?.queryKey))
    expect(keys).toContain(JSON.stringify(queryKeys.sessions))
    expect(keys).toContain(JSON.stringify(queryKeys.health))
    expect(keys).toContain(JSON.stringify(queryKeys.messages('s1')))
  })

  it('一直在线不空跑（挂载与常态重渲染都不触发失效）', () => {
    useConnectionStore.setState({ connection: 'online' })
    const { qc, rerender } = renderWith('s1')
    const spy = vi.spyOn(qc, 'invalidateQueries')

    act(() => useConnectionStore.setState({ connection: 'online' }))
    rerender(
      <QueryClientProvider client={qc}>
        <Harness sessionId="s1" />
      </QueryClientProvider>,
    )

    expect(spy).not.toHaveBeenCalled()
  })

  it('offline → degraded 也算恢复（降级仍是可达的，读数该对齐）', () => {
    useConnectionStore.setState({ connection: 'online' })
    const { qc } = renderWith('s1')
    const spy = vi.spyOn(qc, 'invalidateQueries')

    act(() => useConnectionStore.setState({ connection: 'offline' }))
    act(() => useConnectionStore.setState({ connection: 'degraded' }))

    const keys = spy.mock.calls.map(([arg]) => JSON.stringify(arg?.queryKey))
    expect(keys).toContain(JSON.stringify(queryKeys.sessions))
  })
})
