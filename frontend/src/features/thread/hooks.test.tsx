import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, waitFor } from '@testing-library/react'
import { Component, type ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { useLive } from '@/state/live'
import { queryKeys } from '@/state/query'
import { useLiveStream } from './hooks'

/**
 * 回归：订阅活跃 run 不能形成「订阅 → owner 变化 → 清理 end() → 再订阅」的循环。
 *
 * 真实事故（2026-10-27，生产会话正在跑）：打开运行中的会话整页白屏，
 * React #185（Maximum update depth exceeded）。原因是 owner 进了 effect 依赖，
 * 而 subscribe() 会同步写 owner，清理时又 end() 把它清空，于是无限重订阅。
 * 单测里必须让 subscribe 真的写 owner（用真实 store），否则测不到这条时序。
 */
vi.mock('@/api/sse', () => ({
  subscribeRun: vi.fn(() => () => {}),
  isTerminalEvent: vi.fn(() => false),
}))

const SESSION = {
  id: 's1',
  title: '运行中的会话',
  cwd: 'C:\\ws',
  cwd_exists: true,
  created_at: '2026-10-27T00:00:00Z',
  updated_at: '2026-10-27T00:00:01Z',
  model: null,
  queued: 0,
  active_run: { id: 'r1', status: 'running', phase: 'thinking' },
}

function Harness() {
  useLiveStream('s1')
  return null
}

/**
 * 错误边界：React #185 会被 React 接住并只打一条 console.error，
 * 若只看「owner 是否有值」会得到假绿——旧实现在这里同样能通过。
 * 必须显式把渲染期异常收集出来并断言为空。
 */
class Catch extends Component<{ onError: (e: Error) => void; children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  componentDidCatch(error: Error) {
    this.props.onError(error)
  }
  render() {
    return this.state.failed ? null : this.props.children
  }
}

function renderHarness() {
  const errors: Error[] = []
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  render(
    <QueryClientProvider client={client}>
      <Catch onError={(e) => errors.push(e)}>
        <Harness />
      </Catch>
    </QueryClientProvider>,
  )
  return { errors, client }
}

let activeRun: { id: string; status: string; phase?: string } | null = {
  id: 'r1',
  status: 'running',
  phase: 'thinking',
}

describe('useLiveStream', () => {
  beforeEach(() => {
    activeRun = { id: 'r1', status: 'running', phase: 'thinking' }
    useLive.setState({ owner: null, live: null, dropped: 0, reconnects: 0, streamError: null })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.includes('/api/runs/')) {
          return new Response(JSON.stringify({ id: 'r1', status: 'running', seq: 0, terminal: false }), {
            status: 200,
          })
        }
        if (path.includes('/api/sessions')) {
          return new Response(JSON.stringify([{ ...SESSION, active_run: activeRun }]), { status: 200 })
        }
        return new Response(JSON.stringify({ messages: [], pending_inputs: [] }), { status: 200 })
      }),
    )
  })

  it('订阅活跃 run 后 owner 稳定，不反复清空/重订阅', async () => {
    const { errors } = renderHarness()
    await waitFor(() => expect(useLive.getState().owner).toBe('s1:r1'))
    // 旧实现会在这里持续 owner=null ↔ subscribe，最终抛 React #185
    for (let i = 0; i < 5; i++) {
      await new Promise((r) => setTimeout(r, 20))
      expect(useLive.getState().owner).toBe('s1:r1')
    }
    expect(errors.map((e) => e.message)).toEqual([])
  })

  it('活跃 run 结束后主动失效消息缓存（队列换手可能错过终态）', async () => {
    const { client } = renderHarness()
    await waitFor(() => expect(useLive.getState().owner).toBe('s1:r1'))
    const spy = vi.spyOn(client, 'invalidateQueries')
    // 模拟 sessions 轮询发现 run 已结束/已换手（队列里的短任务可能在这两次轮询之间跑完）
    activeRun = null
    await client.invalidateQueries({ queryKey: queryKeys.sessions })
    await waitFor(() =>
      expect(
        spy.mock.calls.some(
          ([arg]) => JSON.stringify(arg?.queryKey) === JSON.stringify(queryKeys.messages('s1')),
        ),
      ).toBe(true),
    )
  })
})
