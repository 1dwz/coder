import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const WORKER = { id: 'worker', name: 'Worker', description: '', when_use: '', selectable: true, builtin: true, source: null, default: true }
const ORCH = { id: 'orchestrator', name: 'Orchestrator', description: '', when_use: '', selectable: true, builtin: true, source: null, default: false }

import { Composer } from '@/features/composer/Composer'
import { useUi } from '@/state/ui'

/**
 * 接线层：**输入法组字期间按 Enter / Esc 不得触发任何动作**。
 *
 * # 为什么必须有这一层（不能只测 `isImeComposing`）
 *
 * `text/keyboard.test.ts` 证明判据本身对；本仓反复踩过的形态是**判据写对了但没接线**
 * （`Thread` 不接 `useStickToBottom`、`Composer` 不接 `onPaste` 都是同一形态）。
 * 这里从组件入口验：真按一下组字态的 Enter，确认**一个请求都不发**。
 *
 * # 两条后果都按「发出去就改不了」分级
 *
 * - Enter 上屏 → 半截话被当成消息 POST 出去（用户在输入法候选条里看到的是「拼音」，
 *   而服务端收到的是那条拼音串）；
 * - Esc 取消候选 → **停掉正在跑的任务**（`cancelRun` 是不可撤销的）。
 *
 * 反向对照（已实测）：把 `Composer.tsx` 里那行 `if (isImeComposing(e)) return`
 * 注掉 → 本文件两条用例都红（`/api/chat` 与 `/api/runs/r1/cancel` 各被调用一次）。
 */

const SESSION_IDLE = {
  id: 's1',
  title: '空闲',
  cwd: 'D:\\ws\\demo',
  cwd_exists: true,
  created_at: '2026-11-02T00:00:00Z',
  updated_at: '2026-11-02T00:00:01Z',
  model: null,
  queued: 0,
  active_run: null,
}

const SESSION_RUNNING = {
  ...SESSION_IDLE,
  active_run: { id: 'r1', status: 'running', phase: 'thinking' },
}

type Call = { method: string; path: string }

function renderComposer(running: boolean) {
  const calls: Call[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const raw = String(url)
      const path = raw.split('?')[0]!
      // 角色切换器会拉 `/api/agents`：不桩它会落到 catch-all 的 `{}`，形状不对会让整棵 Composer 渲染失败。
      if (path === '/api/agents')
        return new Response(JSON.stringify({ root: '', selected: 'worker', agents: [WORKER, ORCH] }), { status: 200 })
      const method = init?.method ?? 'GET'
      calls.push({ method, path })
      // 注意：URL 可能带查询串（如 `/api/files?cwd=...`），所以匹配必须按
      // **去掉查询串后**的精确路径比，不能写 `startsWith('/api/files?')`
      // ——那样会落到默认分支，于是 `sessions.find` 在一个 `{}` 上炸掉，
      // 症状是「组件整个没渲染」，而用例失败在一条与根因无关的断言上。
      if (path === '/api/sessions') {
        return new Response(JSON.stringify([running ? SESSION_RUNNING : SESSION_IDLE]), { status: 200 })
      }
      if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/commands')) return new Response(JSON.stringify({ commands: [] }), { status: 200 })
      if (path.startsWith('/api/skills')) return new Response(JSON.stringify({ skills: [] }), { status: 200 })
      if (path.startsWith('/api/sessions/s1/queue')) return new Response(JSON.stringify({ queue: [] }), { status: 200 })
      if (path.startsWith('/api/sessions/s1/messages')) {
        return new Response(JSON.stringify({ messages: [], pending_inputs: [] }), { status: 200 })
      }
      if (path.startsWith('/api/chat')) {
        return new Response(JSON.stringify({ id: 'r-new', status: 'running' }), { status: 202 })
      }
      if (path.includes('/cancel')) return new Response(null, { status: 204 })
      return new Response(JSON.stringify({}), { status: 200 })
    }),
  )
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  const utils = render(
    <QueryClientProvider client={client}>
      <Composer sessionId="s1" cwd="D:\ws\demo" />
    </QueryClientProvider>,
  )
  return { ...utils, calls }
}

beforeEach(() => {
  useUi.setState({ drafts: {}, draftsImages: {} })
})

afterEach(() => {
  vi.unstubAllGlobals()
  useUi.setState({ drafts: {}, draftsImages: {} })
})

describe('输入法组字期间不接管按键（接线）', () => {
  it('组字态按 Enter → 不发消息（半截拼音不得被当成内容发出去）', async () => {
    const h = renderComposer(false)
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    // 等 sessions 落地，确保「空闲 → 本会走发送分支」这个前提成立
    await waitFor(() => expect(h.calls.some((c) => c.path === '/api/sessions')).toBe(true))
    fireEvent.change(ta, { target: { value: 'zhongwen' } })
    fireEvent.keyDown(ta, { key: 'Enter', isComposing: true })

    // 给异步链路一点时间（若误发，POST 会在这段时间内到达）
    await new Promise((r) => setTimeout(r, 30))
    expect(h.calls.filter((c) => c.method === 'POST' && c.path === '/api/chat')).toHaveLength(0)
    // 草稿必须还在（误发路径会 clearDraft）
    expect((ta as HTMLTextAreaElement).value).toBe('zhongwen')
  })

  it('组字态按 Esc → 不停任务（停止是不可撤销的）', async () => {
    const h = renderComposer(true)
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    // 必须等「运行中」真的读到：判据是 sessions 的 active_run，异步落地
    await screen.findByRole('button', { name: '停止' })

    fireEvent.change(ta, { target: { value: 'zhongwen' } })
    fireEvent.keyDown(ta, { key: 'Escape', isComposing: true })

    await new Promise((r) => setTimeout(r, 30))
    expect(h.calls.filter((c) => c.path.includes('/cancel'))).toHaveLength(0)
  })

  it('正面对照：非组字态按 Enter **必须**照常发送（判据不得宽到挡住正常输入）', async () => {
    // 反向防线的反向：把判据写宽（例如 `keyCode !== undefined`）会让中文界面的
    // Enter 全部失效，而症状只是「按 Enter 没反应」，极难归因。
    const h = renderComposer(false)
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    await waitFor(() => expect(h.calls.some((c) => c.path === '/api/sessions')).toBe(true))

    fireEvent.change(ta, { target: { value: '真的发出去了' } })
    fireEvent.keyDown(ta, { key: 'Enter', isComposing: false })

    await waitFor(
      () => expect(h.calls.filter((c) => c.method === 'POST' && c.path === '/api/chat')).toHaveLength(1),
      { timeout: 2000 },
    )
  })
})
