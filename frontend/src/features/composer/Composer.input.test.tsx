import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const WORKER = { id: 'worker', name: 'Worker', description: '', when_use: '', selectable: true, builtin: true, source: null, default: true }
const ORCH = { id: 'orchestrator', name: 'Orchestrator', description: '', when_use: '', selectable: true, builtin: true, source: null, default: false }

import { Composer } from '@/features/composer/Composer'
import { useUi } from '@/state/ui'

/**
 * 回归：**运行中插入（Ctrl+Enter 补入）必须有即时反馈**。
 *
 * 真实缺陷（2026-10-29 操作者报「运行中插入没有反馈啊 前端看不到」）：
 * `useRunActions.input` 提交成功后**不失效任何缓存**——而「N 条已送出」那行提示
 * （插入的唯一即时反馈，对话流按设计不显示 pending）的数据源是
 * `useMessages(sessionId).data.pending_inputs`。不重拉就永远不更新：
 * 输入框清空了、后端也落库了（202），界面上却**什么都没出现**，
 * 直到别的失效偶然触发重拉——而那往往已是下一轮边界之后（pending 已被消费，
 * 提示从头到尾没出现过）。
 *
 * 对比同文件里 `queue`（失效 queue+sessions）与 `send`（失效 messages+sessions）：
 * 只有 `input` 什么都不做，是明显遗漏。
 *
 * 判据三条（都要）：
 * ① 插入成功后 `/messages` 被重拉（失效真的接上了）；
 * ② 重拉后「已插入 N 条」提示出现（反馈真的可见）；
 * ③ **后端 pending 已归零时提示仍须出现**（见下面第三条用例）。
 */

const SESSION_RUNNING = {
  id: 's1',
  title: '运行中',
  cwd: 'D:\\ws\\demo',
  cwd_exists: true,
  created_at: '2026-10-29T00:00:00Z',
  updated_at: '2026-10-29T00:00:01Z',
  model: null,
  queued: 0,
  active_run: { id: 'r1', status: 'running', phase: 'thinking' },
}

function renderRunning(opts: { pendingAfterInsert?: boolean } = {}) {
  const { pendingAfterInsert = true } = opts
  const posts: { url: string; body: unknown }[] = []
  let messageFetches = 0
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url)
      // 角色切换器会拉 /api/agents：不桩它会落到 catch-all 的 {}，形状不对会让整棵 Composer 渲染失败。
      if (String(url) === '/api/agents') return new Response(JSON.stringify({ root: '', selected: 'worker', agents: [WORKER, ORCH] }), { status: 200 })
      const method = init?.method ?? 'GET'
      if (path === '/api/sessions') {
        return new Response(JSON.stringify([SESSION_RUNNING]), { status: 200 })
      }
      if (path.startsWith('/api/files')) return new Response(JSON.stringify([]), { status: 200 })
      if (path.startsWith('/api/commands'))
        return new Response(JSON.stringify({ commands: [] }), { status: 200 })
      if (path.startsWith('/api/skills'))
        return new Response(JSON.stringify({ skills: [] }), { status: 200 })
      if (path.startsWith('/api/sessions/s1/queue'))
        return new Response(JSON.stringify({ queue: [] }), { status: 200 })
      if (path.includes('/api/runs/r1/input') && method === 'POST') {
        posts.push({ url: path, body: JSON.parse(String(init?.body)) })
        return new Response(JSON.stringify({ ok: true }), { status: 202 })
      }
      if (path.startsWith('/api/sessions/s1/messages')) {
        messageFetches++
        // 首次（挂载）没有待生效；插入之后的重拉返回一条 pending——
        // 与真实后端一致：`run_inputs` 里 consumed=0 的条目随 `/messages` 下发。
        // `pendingAfterInsert: false` 模拟**线上真实情形**：插入被下一轮边界瞬间消费，
        // 重拉时 `pending_inputs` 已经是空的了。
        const pending =
          pendingAfterInsert && messageFetches > 1
            ? [{ id: -1, content: '顺带看一眼门禁', kind: 'input', created_at: '2026-10-29T00:00:02Z' }]
            : []
        return new Response(JSON.stringify({ messages: [], pending_inputs: pending }), { status: 200 })
      }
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
  return {
    ...utils,
    posts,
    messageFetches: () => messageFetches,
  }
}

beforeEach(() => {
  useUi.setState({ drafts: {}, draftsImages: {} })
})

afterEach(() => {
  vi.unstubAllGlobals()
  useUi.setState({ drafts: {}, draftsImages: {} })
})

describe('运行中插入：即时反馈', () => {
  it('Ctrl+Enter 补入 → POST /input，且 /messages 被重拉（失效接上了）', async () => {
    const h = renderRunning()
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    await waitFor(() => expect(h.messageFetches()).toBeGreaterThan(0))
    const before = h.messageFetches()

    fireEvent.change(ta, { target: { value: '顺带看一眼门禁' } })
    fireEvent.keyDown(ta, { key: 'Enter', ctrlKey: true })

    await waitFor(() => expect(h.posts).toHaveLength(1))
    expect(String(h.posts[0]!.url)).toContain('/api/runs/r1/input')
    // 旧实现停在这里：POST 成功但没有任何失效 → messageFetches 不再增长
    await waitFor(() => expect(h.messageFetches()).toBeGreaterThan(before))
  })

  it('重拉后「已插入 N 条」提示出现（用户能看见插入已被受理）', async () => {
    const h = renderRunning()
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    fireEvent.change(ta, { target: { value: '顺带看一眼门禁' } })
    fireEvent.keyDown(ta, { key: 'Enter', ctrlKey: true })

    await waitFor(
      () => expect(screen.getByText(/已插入/)).toBeTruthy(),
      { timeout: 3000 },
    )
    expect(screen.getByRole('status').textContent).toContain('模型走到下一轮边界时并入对话')
    // 草稿必须清空（这条一直是对的，钉住防止修反馈时把清空弄坏）
    expect((ta as HTMLTextAreaElement).value).toBe('')
    void h
  })

  /**
   * **线上真实情形**（2026-10-29 操作者报「插入完全看不到，实际已经插入了！」）。
   *
   * 插入被下一轮边界瞬间消费：POST 成功后重拉，`pending_inputs` 已经是空数组。
   * 只靠后端那一路做判据时，提示的可见性取决于「重拉恰好落在几秒的 pending 窗口内」，
   * 而真实窗口可能短到看不见。
   *
   * 反向对照：把 `pendingCount` 改回 `(messages?.pending_inputs ?? []).length`
   * （去掉本地回执）→ 本用例变红。
   */
  it('后端 pending 已归零时，插入回执仍须出现', async () => {
    const h = renderRunning({ pendingAfterInsert: false })
    const ta = await screen.findByRole('textbox', { name: '输入消息' })
    fireEvent.change(ta, { target: { value: '顺带看一眼门禁' } })
    fireEvent.keyDown(ta, { key: 'Enter', ctrlKey: true })

    await waitFor(() => expect(h.posts).toHaveLength(1), { timeout: 3000 })
    // 关键：不等重拉后的 pending（它已是 0），回执本身必须出现
    await waitFor(() => expect(screen.getByText(/已插入/)).toBeTruthy(), { timeout: 3000 })
    expect(screen.getByRole('status').textContent).toContain('不会丢')
  })

  /** 「插入」必须有按钮：只能靠快捷键到达的行为，用户无法确认「刚才那下生没生效」。 */
  it('运行中同时给出「插入」与「排队」两个按钮', async () => {
    renderRunning()
    await screen.findByRole('textbox', { name: '输入消息' })
    // `running` 来自 `useSessions` 的异步查询，不是同步可得：必须等它落地
    expect(await screen.findByRole('button', { name: '插入' })).toBeTruthy()
    expect(screen.getByRole('button', { name: '排队' })).toBeTruthy()
  })
})
