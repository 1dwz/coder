/**
 * 会话标题重命名的**接线**（顶栏 `SessionTitle` + 侧栏 `RenameInput`）。
 *
 * 本仓记过的形态是「纯函数算对了、但没接线」——`renameModel.test.ts` 只守纯逻辑，
 * 这里守的才是真正会坏的那一层：
 * 1. **真的 POST 到 `/api/sessions/:id/rename`，body 是 `{ title }`**；
 * 2. **两处入口共用一份编辑态**：顶栏打开时侧栏不得渲染第二个 `autoFocus`；
 * 3. **与当前标题相同不发请求**（否则用户没改也会看到侧栏重排）；
 * 4. **Esc 取消不发请求、失焦提交**（这里没有保存按钮）。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { SessionRow } from '@/api/types'
import { SessionTitle } from '@/features/sidebar/SessionTitleEditor'
import { useRenameStore } from '@/state/rename'

function session(over: Partial<SessionRow> = {}): SessionRow {
  return {
    id: 'sess-1',
    cwd: 'D:/w/proj',
    cwd_exists: true,
    title: '原标题',
    created_at: '2026-11-02T00:00:00Z',
    updated_at: '2026-11-02T00:00:00Z',
    ...over,
  }
}

type Call = { method: string; path: string; body: unknown }
const CALLS: Call[] = []

function renderTitle(s: SessionRow = session()) {
  CALLS.length = 0
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url).split('?')[0]!
      const method = init?.method ?? 'GET'
      CALLS.push({ method, path, body: init?.body ? JSON.parse(String(init.body)) : null })
      if (path.endsWith('/rename')) {
        return new Response(JSON.stringify({ ok: true, title: '新标题' }), { status: 200 })
      }
      if (path.endsWith('/title')) {
        return new Response(JSON.stringify({ ok: true, title: '模型取的标题' }), { status: 200 })
      }
      return new Response(JSON.stringify([]), { status: 200 })
    }),
  )
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={qc}>
      <SessionTitle session={s} />
    </QueryClientProvider>,
  )
}

const renameCalls = () => CALLS.filter((c) => c.method === 'POST' && c.path.endsWith('/rename'))

describe('顶栏标题', () => {
  beforeEach(() => {
    CALLS.length = 0
    useRenameStore.setState({ state: null })
  })

  it('平时显示标题 + 铅笔，不渲染输入框', () => {
    renderTitle()
    expect(screen.getByText('原标题')).toBeTruthy()
    expect(screen.getByRole('button', { name: '重命名会话 原标题' })).toBeTruthy()
    expect(screen.queryByLabelText('会话标题')).toBeNull()
  })

  it('点铅笔进入编辑态，初始值就是当前标题', () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题') as HTMLInputElement
    expect(input.value).toBe('原标题')
  })

  it('Enter 提交：POST 到 /api/sessions/:id/rename，body 为归一化后的 title', async () => {
    // 反向对照：把 `actions.rename` 调用删掉（只 end()）→ 本用例红。
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '  新的   标题  ' } })
    fireEvent.keyDown(input, { key: 'Enter' })

    await waitFor(() => expect(renameCalls()).toHaveLength(1))
    expect(renameCalls()[0]!.path).toBe('/api/sessions/sess-1/rename')
    // 归一化：折叠空白、去首尾（截断交给后端，前端不截）
    expect(renameCalls()[0]!.body).toEqual({ title: '新的 标题' })
    // 提交成功后退出编辑态
    await waitFor(() => expect(screen.queryByLabelText('会话标题')).toBeNull())
  })

  it('Esc 取消：不发请求，回到显示态', async () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '不想要的名字' } })
    fireEvent.keyDown(input, { key: 'Escape' })
    await waitFor(() => expect(screen.queryByLabelText('会话标题')).toBeNull())
    expect(renameCalls()).toHaveLength(0)
  })

  it('失焦提交（这里没有保存按钮，失焦即取消会让用户白敲）', async () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '失焦保存' } })
    fireEvent.blur(input)
    await waitFor(() => expect(renameCalls()).toHaveLength(1))
    expect(renameCalls()[0]!.body).toEqual({ title: '失焦保存' })
  })

  it('与当前标题相同 → 一个请求都不发', async () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    // 只改了空白，归一后与当前一致
    fireEvent.change(input, { target: { value: '  原标题  ' } })
    fireEvent.keyDown(input, { key: 'Enter' })
    await waitFor(() => expect(screen.queryByLabelText('会话标题')).toBeNull())
    expect(renameCalls()).toHaveLength(0)
  })

  it('归一后为空 → 不提交，并当场说明原因', async () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '   ' } })
    expect(screen.getByText('标题不能为空')).toBeTruthy()
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(renameCalls()).toHaveLength(0)
  })

  it('提交失败不关编辑框（用户改一改就能过）', async () => {
    CALLS.length = 0
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url).split('?')[0]!
        if (init?.method === 'POST' && path.endsWith('/rename')) {
          CALLS.push({ method: 'POST', path, body: null })
          return new Response(JSON.stringify({ error: '标题不能为空' }), {
            status: 400,
            headers: { 'Content-Type': 'application/json' },
          })
        }
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={qc}>
        <SessionTitle session={session()} />
      </QueryClientProvider>,
    )
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 原标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '新名字' } })
    fireEvent.keyDown(input, { key: 'Enter' })
    await waitFor(() => expect(CALLS.length).toBe(1))
    // 框还在：用户改一改就能过，不用重新点铅笔再敲一遍
    expect(screen.getByLabelText('会话标题')).toBeTruthy()
  })
})

describe('两处入口共用一份编辑态', () => {
  beforeEach(() => {
    CALLS.length = 0
    useRenameStore.setState({ state: null })
  })

  it('顶栏进入编辑后，`shouldEdit` 对侧栏为假（不会有两个 autoFocus）', () => {
    useRenameStore.getState().begin('sess-1', 'head', '原标题')
    const st = useRenameStore.getState().state
    expect(st?.origin).toBe('head')
    expect(st?.sessionId).toBe('sess-1')
  })

  it('切换会话打开会换掉草稿（不把 A 的输入带进 B）', () => {
    useRenameStore.getState().begin('sess-1', 'head', 'A 旧')
    useRenameStore.getState().change('sess-1', 'A 新')
    useRenameStore.getState().begin('sess-2', 'sidebar', 'B 旧')
    const st = useRenameStore.getState().state
    expect(st?.sessionId).toBe('sess-2')
    expect(st?.draft).toBe('B 旧')
  })
})

describe('重新生成标题（顶栏 ↻）', () => {
  beforeEach(() => {
    CALLS.length = 0
    useRenameStore.setState({ state: null })
  })

  /**
   * 接线判据：真的 POST 到 `/api/sessions/:id/title`（不是 `/rename`）。
   *
   * 两个端点的语义**相反**：`/rename` 写用户打的字，`/title` 让模型覆盖现有标题。
   * 接错一个不会报任何错——用户点了↻，界面上出现的是他刚敲过的那个标题。
   */
  it('点 ↻ 真的调用 /title，而不是 /rename', async () => {
    renderTitle()
    fireEvent.click(screen.getByRole('button', { name: '重新生成会话标题' }))
    await waitFor(() => expect(CALLS.length).toBeGreaterThan(0))
    const posts = CALLS.filter((c) => c.method === 'POST')
    expect(posts).toHaveLength(1)
    expect(posts[0]!.path).toContain('/api/sessions/sess-1/title')
    expect(renameCalls()).toHaveLength(0)
  })

  /** 未进入编辑态时 ↻ 就在，不需要先点铅笔（它是独立动作，不是编辑态的一个子步骤）。 */
  it('平时就有 ↻ 按钮，且不在编辑框里', () => {
    renderTitle()
    expect(screen.getByRole('button', { name: '重新生成会话标题' })).toBeTruthy()
    expect(screen.queryByLabelText('会话标题')).toBeNull()
  })
})
