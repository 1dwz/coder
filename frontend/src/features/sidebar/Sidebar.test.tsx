import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { SessionRow } from '@/api/types'
import { useUnseen } from '@/state/unseen'
import { groupByWorkspace, shortTime, Sidebar } from './Sidebar'

function row(over: Partial<SessionRow>): SessionRow {
  return {
    id: 'id-1',
    cwd: 'C:\\ws\\a',
    cwd_exists: true,
    title: 't',
    created_at: '2026-10-26T10:00:00+08:00',
    updated_at: '2026-10-26T10:00:00+08:00',
    ...over,
  }
}

describe('侧栏分组', () => {
  it('正反斜杠/大小写/尾斜杠视为同一工作区（不拆成两组）', () => {
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'D:\\Ws\\A' }), row({ id: '2', cwd: 'd:/ws/a/' })],
      [],
      [],
    )
    expect(groups).toHaveLength(1)
    expect(groups[0]?.sessions).toHaveLength(2)
  })

  it('别名按 cwd 归一后生效；置顶工作区即使没有会话也常驻且排在最前', () => {
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'C:\\ws\\a', title: '会话' })],
      [{ cwd: 'C:/WS/A/', name: '我的工作区' }],
      ['D:\\ws\\empty'],
    )
    const aliased = groups.find((g) => g.cwd === 'C:\\ws\\a')
    expect(aliased?.label).toBe('我的工作区')
    expect(aliased?.pinned).toBe(false)
    const empty = groups.find((g) => g.cwd === 'D:\\ws\\empty')
    expect(empty?.sessions).toEqual([])
    expect(empty?.pinned).toBe(true)
    expect(groups[0]?.cwd).toBe('D:\\ws\\empty')
  })

  it('同名目录补短后缀；会话按更新时间倒序', () => {
    const groups = groupByWorkspace(
      [
        row({ id: '1', cwd: 'D:\\rust\\coder', updated_at: '2026-10-26T10:00:00+08:00' }),
        row({ id: '2', cwd: 'D:\\go\\coder', updated_at: '2026-10-25T10:00:00+08:00' }),
        row({ id: '3', cwd: 'D:\\rust\\coder', updated_at: '2026-10-27T10:00:00+08:00' }),
      ],
      [],
      [],
    )
    const labels = groups.map((g) => g.label).sort()
    expect(labels).toEqual(['go/coder', 'rust/coder'])
    expect(groups.find((g) => g.label === 'rust/coder')?.sessions[0]?.id).toBe('3')
  })

  it('行尾时间：今天 HH:MM，同年 MM-DD，跨年 YYYY-MM-DD', () => {
    const now = Date.parse('2026-10-27T12:00:00+08:00')
    expect(shortTime('2026-10-27T04:05:00+08:00', now)).toBe('04:05')
    expect(shortTime('2026-10-26T23:59:00+08:00', now)).toBe('10-26')
    expect(shortTime('2025-12-31T23:59:00+08:00', now)).toBe('2025-12-31')
  })
})

describe('侧栏渲染', () => {
  beforeEach(() => {
    useUnseen.setState({ count: 0, bySession: {} })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/sessions')) {
          return new Response(
            JSON.stringify([
              row({
                id: 's1',
                cwd: 'D:\\ws\\demo',
                title: 'coder',
                updated_at: '2026-10-27T04:00:00+08:00',
                active_run: { id: 'r1', status: 'running' },
                queued: 2,
              }),
              row({ id: 's2', cwd: 'D:\\ws\\demo', title: 'coder', updated_at: '2026-10-26T23:00:00+08:00' }),
            ]),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/workspaces/names')) return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins')) return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
  })

  function renderSidebar() {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    return render(
      <QueryClientProvider client={client}>
        <Sidebar currentId={null} />
      </QueryClientProvider>,
    )
  }

  it('重名会话都显示，并用时间/运行态/排队数区分', async () => {
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getAllByText('coder')).toHaveLength(2))
    expect(container.querySelectorAll('.f-sidebar__time')).toHaveLength(2)
    expect(container.querySelector('.f-sidebar__dot[data-running="true"]')).toBeTruthy()
    expect(screen.getByText('+2')).toBeTruthy()
    expect(screen.getByText('2 个会话')).toBeTruthy()
  })

  it('有未查看结果的会话显示琥珀圆点；运行中的会话优先显示绿点', async () => {
    useUnseen.setState({ count: 1, bySession: { s2: 1 } })
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getAllByText('coder')).toHaveLength(2))
    // s1 在跑 → 绿点优先，不显示琥珀点；s2 空闲且有未查看结果 → 琥珀点
    const runningRow = container.querySelector('.f-sidebar__row[aria-label*="运行中"]')
    expect(runningRow).toBeTruthy()
    expect(runningRow?.querySelector('.f-sidebar__dot[data-unseen="true"]')).toBeNull()
    const unseenRow = container.querySelector('.f-sidebar__row[aria-label*="有未查看"]')
    expect(unseenRow).toBeTruthy()
    expect(unseenRow?.querySelector('.f-sidebar__dot[data-unseen="true"]')).toBeTruthy()
    // 鼠标悬停也要能看懂琥珀点是什么（否则只有读屏知道）
    expect(unseenRow?.getAttribute('title')).toContain('有未查看的完成结果')
  })

  it('挂起提问的会话显示 ? 标记（与运行中的绿点并存，读屏与悬停都说清）', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/sessions')) {
          return new Response(
            JSON.stringify([
              row({
                id: 's1',
                cwd: 'D:\\ws\\demo',
                title: '等你回答的会话',
                updated_at: '2026-10-27T04:00:00+08:00',
                active_run: { id: 'r1', status: 'running', pending_ask: true },
              }),
            ]),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/workspaces/names'))
          return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins'))
          return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getByText('等你回答的会话')).toBeTruthy())
    const rowEl = container.querySelector('.f-sidebar__row')!
    expect(rowEl.querySelector('.f-sidebar__ask')?.textContent).toBe('?')
    // run 仍在跑：绿点也要在（提问是阻塞，不是结束）
    expect(rowEl.querySelector('.f-sidebar__dot[data-running="true"]')).toBeTruthy()
    expect(rowEl.getAttribute('aria-label')).toContain('等你作答')
    expect(rowEl.getAttribute('title')).toContain('等你作答')
  })

  it('行尾的排队数与时间在同一个右对齐块里（否则时间左缘逐行参差）', async () => {
    // 两者宽度都不固定（`+2` / `10-28` / `2025-12-31`），散在行里会让时间左缘参差。
    // 判据取**DOM 归属**：右对齐靠 `.f-sidebar__meta { margin-left: auto }` 实现，
    // 把两个 span 直接放在按钮里就永远对不齐（CSS 无从判断「哪几个是一组」）。
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getAllByText('coder')).toHaveLength(2))
    const metas = [...container.querySelectorAll('.f-sidebar__meta')]
    expect(metas).toHaveLength(2)
    for (const m of metas) {
      expect(m.querySelector('.f-sidebar__time')).toBeTruthy()
      // 有排队数的那一行，排队数也必须在 meta 里（不能留在外面）
      const row = m.closest('.f-sidebar__row')
      const stray = [...(row?.querySelectorAll('.f-sidebar__queued') ?? [])].filter(
        (n) => !m.contains(n),
      )
      expect(stray).toHaveLength(0)
    }
  })

  it('搜索框能过滤会话，分组自动展开并显示无匹配提示', async () => {
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getAllByText('coder')).toHaveLength(2))
    const input = screen.getByRole('searchbox', { name: '搜索会话' })
    fireEvent.change(input, { target: { value: '不存在的标题' } })
    await waitFor(() => expect(screen.getByText(/没有匹配/)).toBeTruthy())
    expect(container.querySelectorAll('.f-sidebar__row')).toHaveLength(0)
    fireEvent.change(input, { target: { value: '' } })
    await waitFor(() => expect(container.querySelectorAll('.f-sidebar__row')).toHaveLength(2))
  })

  it('每个会话行都有删除按钮（删不掉的会话 = 用户无法清理历史）', async () => {
    renderSidebar()
    await waitFor(() => expect(screen.getAllByText('coder')).toHaveLength(2))
    // 按 aria-label 找：两条会话同名（都叫 coder），只能靠 aria-label 里的完整描述区分
    const dels = screen.getAllByRole('button', { name: /删除会话/ })
    expect(dels).toHaveLength(2)
  })

  it('删除是两次点击：第一次只进入确认态，第二次才真的发 DELETE', async () => {
    const calls: string[] = []
    let deleted = false
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        const method = init?.method ?? 'GET'
        calls.push(`${method} ${path}`)
        if (path.startsWith('/api/sessions') && method === 'GET') {
          // 删除后列表为空，验证「点了真的刷新了列表」而不是只改本地
          return new Response(JSON.stringify(deleted ? [] : [row({ id: 's1', cwd: 'D:\\ws\\demo', title: '待删' })]), {
            status: 200,
          })
        }
        if (method === 'DELETE') {
          deleted = true
          return new Response(null, { status: 204 })
        }
        if (path.startsWith('/api/workspaces/names')) return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins')) return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    renderSidebar()
    await waitFor(() => expect(screen.getByText('待删')).toBeTruthy())

    const del = screen.getByRole('button', { name: '删除会话 待删' })
    fireEvent.click(del)
    // 第一次点击：进入确认态，**不得**发 DELETE（误触不能直接删掉整段历史）
    expect(calls.filter((c) => c.startsWith('DELETE'))).toHaveLength(0)
    const confirm = screen.getByRole('button', { name: '确认删除会话 待删' })
    expect(confirm).toBeTruthy()

    fireEvent.click(confirm)
    await waitFor(() => expect(calls.some((c) => c.startsWith('DELETE /api/sessions/s1'))).toBe(true))
    await waitFor(() => expect(screen.queryByText('待删')).toBeNull())
  })

  it('删除失败时如实报错（不静默吞掉，界面不能假装删掉了）', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        const method = init?.method ?? 'GET'
        if (path.startsWith('/api/sessions') && method === 'GET') {
          return new Response(JSON.stringify([row({ id: 's1', cwd: 'D:\\ws\\demo', title: '删不掉' })]), { status: 200 })
        }
        if (method === 'DELETE') {
          return new Response(JSON.stringify({ error: '会话被占用' }), {
            status: 500,
            headers: { 'Content-Type': 'application/json' },
          })
        }
        if (path.startsWith('/api/workspaces/names')) return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins')) return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    renderSidebar()
    await waitFor(() => expect(screen.getByText('删不掉')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '删除会话 删不掉' }))
    fireEvent.click(screen.getByRole('button', { name: '确认删除会话 删不掉' }))
    await waitFor(() => expect(screen.getByText(/删除失败/)).toBeTruthy())
    // 失败后行还在（没有乐观删除）
    expect(screen.getByText('删不掉')).toBeTruthy()
  })

  it('工作区的 ＋ 立即创建会话并切过去，不弹对话框', async () => {
    const calls: string[] = []
    let created = false
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        const method = init?.method ?? 'GET'
        calls.push(`${method} ${path}`)
        if (path === '/api/session' && method === 'POST') {
          created = true
          return new Response(
            JSON.stringify({
              id: 'new-session',
              cwd: 'D:\\ws\\demo',
              cwd_exists: true,
              title: 'demo',
              created_at: '2026-10-27T00:00:00+08:00',
              updated_at: '2026-10-27T00:00:00+08:00',
            }),
            { status: 200, headers: { 'Content-Type': 'application/json' } },
          )
        }
        if (path.startsWith('/api/sessions') && method === 'GET') {
          return new Response(
            JSON.stringify(
              created
                ? [row({ id: 'new-session', cwd: 'D:\\ws\\demo', title: 'demo' })]
                : [row({ id: 's1', cwd: 'D:\\ws\\demo', title: '已有会话' })],
            ),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/workspaces/names')) return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins')) return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getByText('已有会话')).toBeTruthy())

    // **含会话**的工作区也必须有自己的 ＋（旧实现只有空置顶才有，
    // 于是 `manifold` 这类工作区没有新建入口 —— 操作者截图指出的问题）
    const add = container.querySelector('.f-sidebar__ws-add') as HTMLButtonElement | null
    expect(add, '含会话的工作区分组头必须有 ＋').toBeTruthy()
    fireEvent.click(add!)

    // 判据：直接 POST /api/session（不是弹对话框等用户点「创建」）
    await waitFor(() => expect(calls.some((c) => c === 'POST /api/session')).toBe(true))
    expect(calls.some((c) => c.startsWith('POST /api/session'))).toBe(true)
    // 且不弹对话框（弹窗是不需要额外输入时多一次点击）
    expect(screen.queryByRole('dialog')).toBeNull()
    // 创建后切到新会话（URL 变了）
    await waitFor(() => expect(window.location.pathname).toBe('/s/new-session'))
  })

  it('创建工作区会话失败时如实报错', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        const method = init?.method ?? 'GET'
        if (path === '/api/session' && method === 'POST') {
          return new Response(JSON.stringify({ error: '目录不存在' }), {
            status: 500,
            headers: { 'Content-Type': 'application/json' },
          })
        }
        if (path.startsWith('/api/sessions') && method === 'GET') {
          return new Response(JSON.stringify([row({ id: 's1', cwd: 'D:\\ws\\demo', title: '某会话' })]), { status: 200 })
        }
        if (path.startsWith('/api/workspaces/names')) return new Response(JSON.stringify({ names: [] }), { status: 200 })
        if (path.startsWith('/api/pins')) return new Response(JSON.stringify({ pins: [] }), { status: 200 })
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getByText('某会话')).toBeTruthy())
    fireEvent.click(container.querySelector('.f-sidebar__ws-add') as HTMLButtonElement)
    await waitFor(() => expect(screen.getByText(/新建会话失败/)).toBeTruthy())
  })
})
