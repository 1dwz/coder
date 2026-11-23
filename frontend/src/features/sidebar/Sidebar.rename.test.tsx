/**
 * 侧栏的重命名入口：**会话标题**与**工作区别名**。
 *
 * 两者都是「纯逻辑在别处守、但没接线就完全不生效」的形态，因此这里的断言全部是
 * 「点下去真的发了哪个请求」。
 *
 * 另外三条守的是结构：
 * - 标题编辑态**替掉整行按钮**（按钮内不得有 input）；
 * - 铅笔是行按钮的**兄弟**而不是子元素（否则「点改名却打开了会话」）；
 * - 工作区别名输入框替掉**整个头部按钮行**（否则点输入框会先命中折叠）。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { SessionRow } from '@/api/types'
import { Sidebar } from '@/features/sidebar/Sidebar'
import { useRenameStore } from '@/state/rename'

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

type Call = { method: string; path: string; body: unknown }
const CALLS: Call[] = []

function renderSidebar(sessions: SessionRow[] = [row()], names: { cwd: string; name: string }[] = []) {
  CALLS.length = 0
  useRenameStore.setState({ state: null })
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url).split('?')[0]!
      const method = init?.method ?? 'GET'
      CALLS.push({ method, path, body: init?.body ? JSON.parse(String(init.body)) : null })
      if (path.endsWith('/rename')) {
        return new Response(JSON.stringify({ ok: true, title: '改名后' }), { status: 200 })
      }
      if (path === '/api/workspaces/rename') {
        return new Response(JSON.stringify({ names: [{ cwd: 'D:\\ws\\demo', name: '我的工作区' }] }), {
          status: 200,
        })
      }
      if (path === '/api/sessions') return new Response(JSON.stringify(sessions), { status: 200 })
      if (path === '/api/workspaces/names') return new Response(JSON.stringify({ names }), { status: 200 })
      if (path === '/api/pins') return new Response(JSON.stringify({ pins: [] }), { status: 200 })
      return new Response(JSON.stringify({}), { status: 200 })
    }),
  )
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={qc}>
      <Sidebar currentId={null} />
    </QueryClientProvider>,
  )
}

const renameCalls = () => CALLS.filter((c) => c.method === 'POST' && c.path.endsWith('/rename'))

describe('会话标题改名（侧栏）', () => {
  beforeEach(() => {
    CALLS.length = 0
  })

  it('每行有铅笔按钮，且它是行按钮的**兄弟**而不是子元素', () => {
    // 反向对照：把铅笔塞进行按钮里 → 本用例红。
    // 按钮里套交互内容是非法 HTML，浏览器会把输入框拆到按钮之外，点击命中取决于布局。
    const { container } = renderSidebar()
    return waitFor(() => {
      const rowBtn = container.querySelector('.f-sidebar__row')!
      const renBtn = container.querySelector('.f-sidebar__ren')!
      expect(rowBtn).toBeTruthy()
      expect(renBtn).toBeTruthy()
      expect(rowBtn.contains(renBtn)).toBe(false)
    })
  })

  it('点铅笔后**行按钮被输入框替换**（不是把 input 塞进按钮）', async () => {
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    await waitFor(() => {
      expect(container.querySelector('.f-sidebar__rename')).toBeTruthy()
      // 行按钮整个消失（结构判据，不是"输入框也存在"）
      expect(container.querySelector('.f-sidebar__row')).toBeNull()
    })
    // 输入框不在任何按钮里
    const input = screen.getByLabelText('会话标题')
    expect(input.closest('button')).toBeNull()
  })

  it('Enter 提交 → POST /api/sessions/:id/rename', async () => {
    renderSidebar()
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名会话 待改标题' }))
    const input = screen.getByLabelText('会话标题')
    fireEvent.change(input, { target: { value: '改名后' } })
    fireEvent.keyDown(input, { key: 'Enter' })

    await waitFor(() => expect(renameCalls()).toHaveLength(1))
    expect(renameCalls()[0]!.path).toBe('/api/sessions/s1/rename')
    expect(renameCalls()[0]!.body).toEqual({ title: '改名后' })
  })

  it('顶栏已进入编辑时侧栏不再渲染第二个输入框（不会两个 autoFocus 抢焦点）', async () => {
    renderSidebar()
    await waitFor(() => expect(screen.getByText('待改标题')).toBeTruthy())
    // 模拟顶栏打开编辑态（origin='head'）
    act(() => {
      useRenameStore.getState().begin('s1', 'head', '待改标题')
    })
    // 侧栏不该出现输入框——行按钮仍在（编辑态不在这一处）
    await waitFor(() => expect(screen.queryByLabelText('会话标题')).toBeNull())
    expect(screen.getByText('待改标题')).toBeTruthy()
    // 再换成侧栏入口：这一下才该换成输入框
    act(() => {
      useRenameStore.getState().begin('s1', 'sidebar', '待改标题')
    })
    await waitFor(() => expect(screen.getByLabelText('会话标题')).toBeTruthy())
  })
})

describe('工作区别名', () => {
  beforeEach(() => {
    CALLS.length = 0
  })

  it('分组头有铅笔，点开替掉**整个头部按钮行**（否则点输入框会先命中折叠）', async () => {
    const { container } = renderSidebar()
    await waitFor(() => expect(screen.getByText('demo')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名工作区 demo' }))
    await waitFor(() => {
      expect(container.querySelector('.f-sidebar__ws-rename')).toBeTruthy()
      // 折叠按钮整个消失（结构判据）
      expect(container.querySelector('.f-sidebar__ws-toggle')).toBeNull()
    })
  })

  it('Enter 提交 → POST /api/workspaces/rename，body 是 {cwd, name}', async () => {
    renderSidebar()
    await waitFor(() => expect(screen.getByText('demo')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名工作区 demo' }))
    const input = screen.getByLabelText('重命名工作区 demo')
    fireEvent.change(input, { target: { value: '我的工作区' } })
    fireEvent.keyDown(input, { key: 'Enter' })

    await waitFor(() => {
      const c = CALLS.filter((x) => x.method === 'POST' && x.path === '/api/workspaces/rename')
      expect(c).toHaveLength(1)
      // `cwd` 必须是**原始 cwd**（不是归一 key）：后端按它定位
      expect(c[0]!.body).toEqual({ cwd: 'D:\\ws\\demo', name: '我的工作区' })
    })
  })

  it('留空提交 = 清除别名（发空串，不是不发这个字段）', async () => {
    // 后端契约：`name` 去空白后为空 = 清除别名（回落目录名）。
    // 前端改成「不传字段」会让 serde 用缺省值，语义从此分叉。
    renderSidebar([row()], [{ cwd: 'D:\\ws\\demo', name: '旧别名' }])
    await waitFor(() => expect(screen.getByText('旧别名')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名工作区 旧别名' }))
    const input = screen.getByLabelText('重命名工作区 旧别名') as HTMLInputElement
    // 初始值必须是**别名本身**（不是 label）：label 可能被"同名目录补后缀"处理过
    expect(input.value).toBe('旧别名')
    fireEvent.change(input, { target: { value: '  ' } })
    fireEvent.keyDown(input, { key: 'Enter' })

    await waitFor(() => {
      const c = CALLS.filter((x) => x.method === 'POST' && x.path === '/api/workspaces/rename')
      expect(c).toHaveLength(1)
      expect(c[0]!.body).toEqual({ cwd: 'D:\\ws\\demo', name: '' })
    })
  })

  it('Esc 取消不发请求', async () => {
    renderSidebar()
    await waitFor(() => expect(screen.getByText('demo')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: '重命名工作区 demo' }))
    const input = screen.getByLabelText('重命名工作区 demo')
    fireEvent.change(input, { target: { value: '不要了' } })
    fireEvent.keyDown(input, { key: 'Escape' })
    // 回到显示态：输入框消失，铅笔回来。
    // 注意不能断言 `queryByLabelText('重命名工作区 demo')` 为 null——铅笔按钮的
    // aria-label 恰好也是它（那正是这一格的命名方式），所以判据取**输入框**。
    await waitFor(() => expect(screen.queryByRole('textbox', { name: '重命名工作区 demo' })).toBeNull())
    expect(screen.getByRole('button', { name: '重命名工作区 demo' })).toBeTruthy()
    expect(CALLS.filter((x) => x.path === '/api/workspaces/rename')).toHaveLength(0)
  })
})
