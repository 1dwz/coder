import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'

import { queryKeys } from '@/state/query'
import { initLive } from '@/live/reduce'
import { useLive } from '@/state/live'
import { Thread } from './Thread'

/** 仓库前端根（vitest 的 cwd）：import.meta.url 在 jsdom 下不是 file scheme。 */
const ROOT = process.cwd()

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

/**
 * 事件流**只能有一处订阅**。
 *
 * `App` 已经用 `useLiveStream(sessionId)` 订过当前会话；`Thread` 以前也调一次，于是
 * 同一个活跃 run 恒有两条 `GET /api/runs/:id/events` 长连接 + 两次 `/status` 探针：
 * 服务端为同一 run 持两份流、每条事件传两遍；第二份靠 `reduce.ts::isStale` 丢弃，
 * 但 `live.ts` 的 `onTerminal` / `onPersisted` 在**被丢弃的陈旧帧上照样触发**，
 * 于是每次落库多一轮 `/messages` 重拉、每次终态多一轮 `/sessions` 重拉
 * （2026-12 审查 P3）。`hooks.ts` 里「subscribe 对同一 runId 幂等」那句是假事实：
 * `subscribe` 无条件 `new AbortController()` 再 `connect()`。
 *
 * 反向对照：在 `Thread.tsx` 里加回 `useLiveStream(sessionId)` → 本条红。
 */
describe('Thread 不重复订阅事件流', () => {
  it('订阅只由 App 发起，Thread 只用 HTTP 动作', () => {
    const src = readFileSync(join(ROOT, 'src/features/thread/Thread.tsx'), 'utf8')
    expect(src).not.toContain('useLiveStream')
    expect(src).toContain('runActions.retry')
  })
})
