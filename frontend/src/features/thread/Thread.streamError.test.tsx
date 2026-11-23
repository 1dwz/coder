import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'

import { queryKeys } from '@/state/query'
import { initLive } from '@/live/reduce'
import { useLive } from '@/state/live'
import { Thread } from './Thread'

/**
 * 回归：**事件流中断必须可见**（2026-10-29 优化服务器终止重连场景）。
 *
 * 旧实现：`live.ts` 在快速退避预算耗尽时写 `streamError`，但**没有任何界面消费它**——
 * `build.ps1` 重启 / 网络抖动把流打断后，用户看到的只是「输出停在半路，什么提示都没有」，
 * 无法区分「模型在想」与「连接已经断了正在自愈」。
 *
 * 判据：`streamError` 非空且当前会话有 live 时，Thread 必须渲染一条说明横幅；
 * 恢复后（`streamError` 清空）横幅必须消失。
 */

function renderThread() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages: [], pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  useLive.setState({ owner: null, live: null, dropped: 0, reconnects: 0, streamError: null })
})

describe('Thread：事件流中断横幅', () => {
  it('streamError 非空且有本站 live → 显示「事件流中断，正在自动重连」', () => {
    const live = { ...initLive({ sessionId: 's1', runId: 'r1', now: 0 }), status: 'running' as const }
    useLive.setState({ owner: 's1:r1', live, streamError: 'HTTP 503' })

    renderThread()
    expect(screen.getByText(/事件流中断/)).toBeTruthy()
    expect(screen.getByText(/正在自动重连/)).toBeTruthy()
  })

  it('streamError 为空（正常流式 / 已恢复）→ 不显示横幅', () => {
    const live = { ...initLive({ sessionId: 's1', runId: 'r1', now: 0 }), status: 'running' as const }
    useLive.setState({ owner: 's1:r1', live, streamError: null })

    renderThread()
    expect(screen.queryByText(/事件流中断/)).toBeNull()
  })

  it('没有本站 live（不在流式期）→ 即使 streamError 残留也不显示', () => {
    // 横幅跟着「正在进行的这一回合」走；没有 live 时它没有语境，不该凭空出现
    useLive.setState({ owner: null, live: null, streamError: 'HTTP 503' })

    renderThread()
    expect(screen.queryByText(/事件流中断/)).toBeNull()
  })
})
