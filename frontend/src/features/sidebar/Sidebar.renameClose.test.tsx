import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { SessionRow } from '@/api/types'
import { Sidebar } from '@/features/sidebar/Sidebar'
import { queryKeys } from '@/state/query'
import { useRenameStore } from '@/state/rename'

/**
 * 接线层：**改名的会话被删掉时，编辑框必须自己收起**。
 *
 * # 为什么这条必须有（判据写对了但没接线的老形态）
 *
 * `SessionTitleEditor.tsx` 里一直有 `useCloseRenameOnMissing`，注释也写清了后果：
 * 「会话都没了还留着一个编辑框，用户敲进去的那段永远落不了库（提交时后端 404）」。
 * 但**全仓调用点是 0**（实测命中数 1 = 仅定义处），于是那条判据从未生效：
 * 删掉某条正在改名的会话后，输入框留在原地，用户接着敲的字提交时拿到 404
 * 「会话不存在」——而界面上看不出任何区别。
 *
 * # 怎么模拟「被删掉」
 *
 * 走 `queryClient.setQueryData(queryKeys.sessions, [...])` 换成一份不含该会话的清单：
 * 那**正是**轮询/别处删除之后真实发生的状态（`Sidebar` 读的就是这份缓存）。
 * 不用点删除按钮——那条路径用户自己点了会走 `navigate`，覆盖不到「别人删的 / 另一标签页删的」。
 *
 * 反向对照（已实测）：把 `Sidebar.tsx` 里那行 `useCloseRenameOnMissing(...)` 注掉
 * → 本文件第一条用例变红（输入框仍在）。
 */

function row(over: Partial<SessionRow> = {}): SessionRow {
  return {
    id: 's1',
    cwd: 'D:\\ws\\demo',
    cwd_exists: true,
    title: '待改标题',
    created_at: '2026-11-02T00:00:00Z',
    updated_at: '2026-11-02T00:00:00Z',
    ...over,
  }
}

function stubFetch(sessions: SessionRow[]) {
  const calls: string[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url).split('?')[0]!
      const method = init?.method ?? 'GET'
      if (method === 'POST') calls.push(path)
      if (path === '/api/sessions') return new Response(JSON.stringify(sessions), { status: 200 })
      if (path === '/api/workspaces/names') return new Response(JSON.stringify({ names: [] }), { status: 200 })
      if (path === '/api/pins') return new Response(JSON.stringify({ pins: [] }), { status: 200 })
      return new Response(JSON.stringify({ ok: true, title: '改名后' }), { status: 200 })
    }),
  )
  return calls
}

function renderSidebar(sessions: SessionRow[], currentId: string | null = null) {
  const calls = stubFetch(sessions)
  useRenameStore.setState({ state: null })
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  // 预置清单缓存：`Sidebar` 读的就是它，后面直接改它来模拟「会话被删」
  qc.setQueryData(queryKeys.sessions, sessions)
  const utils = render(
    <QueryClientProvider client={qc}>
      <Sidebar currentId={currentId} />
    </QueryClientProvider>,
  )
  return { ...utils, qc, calls }
}

beforeEach(() => {
  useRenameStore.setState({ state: null })
  vi.unstubAllGlobals()
})

describe('会话被删时收起标题编辑框', () => {
  it('正在改名的会话从清单里消失 → 编辑态清空（否则敲的字提交必 404）', async () => {
    const { qc } = renderSidebar([row({ id: 's1' })], 's1')
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())

    // 用户点铅笔开始改名
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    await waitFor(() => expect(screen.getByLabelText('会话标题')).toBeTruthy())

    // 换个标签页把那会话删了 → 这份清单不再含 s1（本组件不做任何动作）
    act(() => {
      qc.setQueryData(queryKeys.sessions, [])
    })

    // 编辑态必须自己收起：`useCloseRenameOnMissing` 真的接上了
    await waitFor(() => expect(useRenameStore.getState().state).toBeNull())
    await waitFor(() => expect(screen.queryByLabelText('会话标题')).toBeNull())
  })

  it('清单里还有该会话时**不得**收起（判据不能写成「一律收起」）', async () => {
    const { qc } = renderSidebar([row({ id: 's1' })], 's1')
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    await waitFor(() => expect(screen.getByLabelText('会话标题')).toBeTruthy())

    // 清单刷新了一次、该会话仍在（标题变了那种刷新）
    act(() => {
      qc.setQueryData(queryKeys.sessions, [row({ id: 's1', title: '待改标题' })])
    })
    await new Promise((r) => setTimeout(r, 30))
    expect(useRenameStore.getState().state?.sessionId).toBe('s1')
    expect(screen.getByLabelText('会话标题')).toBeTruthy()
  })

  it('没有打开会话时（currentId=null）不误伤别的会话的编辑态', async () => {
    // 判据里 `currentId` 参与比较；写成「currentId 不在清单里就清」会让
    // 「没打开任何会话、但正在改某一条」这种情况下编辑框凭空消失。
    const { qc } = renderSidebar([row({ id: 's2', title: '另一条' })], null)
    await waitFor(() => expect(screen.getByText('另一条')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 另一条' }))
    await waitFor(() => expect(screen.getByLabelText('会话标题')).toBeTruthy())

    act(() => {
      qc.setQueryData(queryKeys.sessions, [row({ id: 's2', title: '另一条' })])
    })
    await new Promise((r) => setTimeout(r, 30))
    expect(useRenameStore.getState().state?.sessionId).toBe('s2')
  })
})

describe('标题编辑框的输入法防护（接线）', () => {
  it('组字态按 Enter 不提交（中文标题必然经过组字）', async () => {
    const calls = renderSidebar([row({ id: 's1' })], 's1').calls
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: 'zhongwen' } })
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true })

    await new Promise((r) => setTimeout(r, 30))
    expect(calls.filter((p) => p.endsWith('/rename'))).toHaveLength(0)
    expect(screen.getByLabelText('会话标题')).toBeTruthy() // 仍在编辑，字没丢
  })

  it('正面对照：非组字态按 Enter **必须**提交（判据不得宽到挡住正常改名）', async () => {
    const calls = renderSidebar([row({ id: 's1' })], 's1').calls
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '新名字' } })
    fireEvent.keyDown(input, { key: 'Enter', isComposing: false })

    await waitFor(() => expect(calls.filter((p) => p.endsWith('/rename'))).toHaveLength(1), {
      timeout: 2000,
    })
  })
})
