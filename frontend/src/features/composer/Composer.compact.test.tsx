import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const WORKER = { id: 'worker', name: 'Worker', description: '', when_use: '', selectable: true, builtin: true, source: null, default: true }
const ORCH = { id: 'orchestrator', name: 'Orchestrator', description: '', when_use: '', selectable: true, builtin: true, source: null, default: false }

import { Composer } from '@/features/composer/Composer'
import { NoticeHost } from '@/features/panels/NoticeHost'
import { useNotice } from '@/state/notify'
import { useUi } from '@/state/ui'

/**
 * 回归：**点「压缩上下文」之后，界面必须给出可见回执**。
 *
 * 操作者原话（2026-10-31）：「运行了压缩上下文失败了？没有变化 没有反应」，
 * 紧接着自己观察到了读数变化：「上下文 56.1k/800k (7%) 有变化了 …
 * 问题是界面没有任何反馈啊 比如插入一条压缩消息？」
 *
 * 真实缺陷（不是「压缩失败」）：`Composer.runCompact` 把**闭包里的旧 `compact`**
 * 交给了 `settle`/`reject`：
 *
 * ```ts
 * const next = compactBegin(compact, sessionId)   // 正确：本次的 running 态
 * setCompact(next)
 * const after = compactSettle(compact, sessionId, raw)  // ✗ 仍是旧值
 * ```
 *
 * `settle`/`reject` 的第一句都是「不是 running 就原样返回」，而首次点击时
 * `prev === null` → 返回 `null` → `reportCompact(null)` 被 `isNoteForSession`
 * 挡下 → **成功与失败都写不出一条提示**。压缩其实成功了（220k → 56.1k）。
 *
 * 为什么必须在**组件层**钉：`compactModel.test.ts` 把 `settle` 的契约测得很全，
 * 但它是纯函数——调用点传错参数，纯函数全绿、界面照样沉默。这正是本仓
 * 反复记过的「纯函数都对、接线没接上」形态（`images.ts` / `cut.ts` 都踩过）。
 *
 * 反向对照：把调用处改回 `compactSettle(compact, …)` → 本文件两条变红。
 */

function renderComposer(compactResponse: unknown, status = 200) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url)
      // 角色切换器会拉 /api/agents：不桩它会落到 catch-all 的 {}，形状不对会让整棵 Composer 渲染失败。
      if (String(url) === '/api/agents') return new Response(JSON.stringify({ root: '', selected: 'worker', agents: [WORKER, ORCH] }), { status: 200 })
      const method = (init?.method ?? 'GET').toUpperCase()
      // 压缩端点：GET 是预览、POST 是执行（同路径不同方法）
      if (path.includes('/compact')) {
        if (method === 'POST') {
          return new Response(JSON.stringify(compactResponse), {
            status,
            headers: { 'Content-Type': 'application/json' },
          })
        }
        return new Response(
          JSON.stringify({ est_tokens: 1, context_window: 800000, auto_threshold_reached: false, message_count: 1, active_run: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        )
      }
      if (path.startsWith('/api/sessions') && path.includes('/messages')) {
        return new Response(JSON.stringify({ messages: [], pending_inputs: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (path.startsWith('/api/sessions')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
      return new Response(JSON.stringify({}), { status: 200 })
    }),
  )
  return render(
    <QueryClientProvider client={client}>
      <Composer sessionId="s1" cwd="D:\\ws\\demo" />
      {/* 回执走全局提示通道（`state/notify` → `NoticeHost`），必须一起挂上 */}
      <NoticeHost />
    </QueryClientProvider>,
  )
}

describe('压缩上下文：点下去必须有可见回执', () => {
  beforeEach(() => {
    vi.stubGlobal('FileReader', class {})
    useUi.setState({ drafts: {}, draftsImages: {} })
    useNotice.setState({ notice: null })
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    useUi.setState({ drafts: {}, draftsImages: {} })
    useNotice.setState({ notice: null })
  })

  it('成功时弹出 info 回执（折叠条数 + 估算前后）', async () => {
    renderComposer({ compacted: true, dropped_count: 343, tokens_before: 272000, tokens_after: 42000 })
    fireEvent.click(screen.getByRole('button', { name: '压缩上下文' }))
    // 这一句就是「界面有任何反馈」的最小证据。旧实现里它**永远不会出现**。
    await waitFor(() => expect(screen.getByText(/已折叠 343 条早期消息/)).toBeTruthy())
    expect(screen.getByText(/估算 272k → 42k/)).toBeTruthy()
  })

  it('后端拒绝时弹出 error 回执并带原文（不抹成「服务器错误」）', async () => {
    renderComposer({ error: '该会话有任务正在执行，等它结束（或先取消）再压缩上下文' }, 400)
    fireEvent.click(screen.getByRole('button', { name: '压缩上下文' }))
    // 失败原因必须原样透出：用户要知道「该等」还是「该配模型」。
    await waitFor(() => expect(screen.getByText(/该会话有任务正在执行/)).toBeTruthy())
    // 错误级常驻（不自动消失），与 info 级区分
    expect(document.querySelector('.f-notice--err')).toBeTruthy()
  })

  it('「没压成」如实说会话历史未被改动（不是失败，也不是成功）', async () => {
    renderComposer({ compacted: false, dropped_count: 0, reason: '早期对话是一个不可拆分的整体' })
    fireEvent.click(screen.getByRole('button', { name: '压缩上下文' }))
    await waitFor(() => expect(screen.getByText(/没有压缩：早期对话是一个不可拆分的整体/)).toBeTruthy())
    expect(screen.getByText(/会话历史未被改动/)).toBeTruthy()
  })
})
