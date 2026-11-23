import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { SessionRow } from '@/api/types'
import { NewSessionDialog } from './NewSessionDialog'

/**
 * 新建会话弹窗的行为契约。
 *
 * 为什么这些用例必须存在（全是「界面上看着正常、实际做错事」的形态）：
 * 1. **预选**：打开后输入框必须是最近用过的那个工作区——否则「＋ 新建会话 → Enter」这条
 *    两键路径退化成「先选一次再 Enter」，而这是本弹窗最常用的用法。
 * 2. **回填**：点候选行必须把路径写进输入框（用户要能看见并改）。判据按
 *    **选项文本 → 输入框值** 的对应关系断言，不查类名：类名会随样式调整漂移。
 * 3. **↑↓/Enter**：键盘必须能独立完成整件事（焦点在输入框，候选不占 Tab 序）。
 * 4. **忙态 + 一次点完**：「新建空白工作区」会真的在磁盘上建目录，请求期间必须变成「创建中…」
 *    并禁用（连点三下 = 三个不可撤销的空目录，后端没有删除端点）；而且它必须**同一次点击里**
 *    接着建会话并切过去——否则用户得多点一下，且那一下没点时磁盘上已经多了一个空目录。
 * 5. **失败可见**：创建失败必须留在弹窗里报错，不能静默关掉。
 *
 * 反向对照（已实测）：把 `setCwd(hit.cwd)` 从 `moveSelection` 里删掉 → ② 红；
 * 把 `disabled={creating}` 去掉 → ④/⑤ 红；把 `setError(describeError(e))` 换成
 * `onClose()` → ⑥ 红；把 ⑤ 里「建目录后接着 `actions.create`」那两行删掉改回只 `setCwd`
 * → ⑤ 红（没有 `POST /api/session`、也没有跳转）。
 */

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

const json = (v: unknown, status = 200) =>
  new Response(JSON.stringify(v), { status, headers: { 'Content-Type': 'application/json' } })

/** 两份工作区：demo 更新（2 个会话），other 更旧（1 个会话）。 */
const SESSIONS = [
  row({ id: 's1', cwd: 'D:\\ws\\demo', title: 'coder', updated_at: '2026-10-27T04:00:00+08:00' }),
  row({ id: 's2', cwd: 'D:\\ws\\demo', title: 'coder-2', updated_at: '2026-10-26T23:00:00+08:00' }),
  row({ id: 's3', cwd: 'D:\\ws\\other', title: 'other', updated_at: '2026-10-20T10:00:00+08:00' }),
]

/** 装一个 fetch 桩；`over` 返回非 null 时优先用它（用于逐个用例改写某个端点）。 */
function stubFetch(
  over: (url: string, init?: RequestInit) => Response | Promise<Response> | null = () => null,
) {
  const calls: string[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url)
      calls.push(`${init?.method ?? 'GET'} ${path}`)
      const custom = over(path, init)
      if (custom) return custom
      if (path.startsWith('/api/sessions')) return json(SESSIONS)
      if (path.startsWith('/api/workspaces/names')) return json({ names: [] })
      if (path.startsWith('/api/pins')) return json({ pins: [] })
      return json({})
    }),
  )
  return calls
}

function renderDialog() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={client}>
      <NewSessionDialog open onClose={() => {}} />
    </QueryClientProvider>,
  )
}

const cwdInput = () => screen.getByLabelText('工作区目录') as HTMLInputElement
const nameOf = (o: HTMLElement) => o.querySelector('.f-newsession__name')?.textContent ?? ''

describe('新建会话弹窗', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/')
  })

  it('① 候选按最近使用排序，显示短名 + 会话数 + 完整路径，并预选最近那个', async () => {
    stubFetch()
    renderDialog()
    const opts = await screen.findAllByRole('option')
    // 短名与侧栏同源（`rust/coder` 这类），不是整条 `D:\…` 路径
    expect(opts.map(nameOf)).toEqual(['demo', 'other'])
    // 上下文：会话数与完整路径（旧版只有路径，扫不出来是哪个工作区）
    expect(opts[0]?.textContent).toContain('2 个会话')
    expect(opts[0]?.textContent).toContain('D:\\ws\\demo')
    // 预选：打开即可按 Enter（本弹窗最常用的两键路径）
    await waitFor(() => expect(cwdInput().value).toBe('D:\\ws\\demo'))
    expect(opts[0]?.getAttribute('aria-selected')).toBe('true')
    expect(opts[1]?.getAttribute('aria-selected')).toBe('false')
  })

  it('② 点候选行回填输入框；↑↓ 在候选间切换并同步选中态', async () => {
    stubFetch()
    renderDialog()
    const opts = await screen.findAllByRole('option')
    fireEvent.click(opts[1] as HTMLElement)
    expect(cwdInput().value).toBe('D:\\ws\\other')
    expect(opts[1]?.getAttribute('aria-selected')).toBe('true')

    // 键盘：回到上一个候选。判据同时看**值**与**选中态**——只改其中一个都是坏的
    fireEvent.keyDown(cwdInput(), { key: 'ArrowUp' })
    expect(cwdInput().value).toBe('D:\\ws\\demo')
    expect(opts[0]?.getAttribute('aria-selected')).toBe('true')
    // 到头不翻页（不把输入框换成最后一个候选）
    fireEvent.keyDown(cwdInput(), { key: 'ArrowUp' })
    expect(cwdInput().value).toBe('D:\\ws\\demo')
  })

  it('③ Enter 直接用当前路径创建会话（不必先点按钮）', async () => {
    const calls = stubFetch((path, init) =>
      path === '/api/session' && (init?.method ?? 'GET') === 'POST'
        ? json(row({ id: 'new-1', cwd: 'D:\\ws\\other' }))
        : null,
    )
    renderDialog()
    await waitFor(() => expect(cwdInput().value).toBe('D:\\ws\\demo'))
    fireEvent.change(cwdInput(), { target: { value: 'D:\\ws\\other' } })
    fireEvent.keyDown(cwdInput(), { key: 'Enter' })
    await waitFor(() => expect(calls.some((c) => c === 'POST /api/session')).toBe(true))
    // 创建后切到新会话
    await waitFor(() => expect(window.location.pathname).toBe('/s/new-1'))
  })

  it('④ 目录已不存在时挂红徽标并提前说明（后端会 400，不该让用户点了才知道）', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/sessions')) {
          return json([
            row({ id: 's1', cwd: 'D:\\ws\\gone', cwd_exists: false, updated_at: '2026-10-27T04:00:00+08:00' }),
          ])
        }
        if (path.startsWith('/api/workspaces/names')) return json({ names: [] })
        if (path.startsWith('/api/pins')) return json({ pins: [] })
        return json({})
      }),
    )
    renderDialog()
    const opt = (await screen.findAllByRole('option'))[0] as HTMLElement
    expect(opt.textContent).toContain('目录不存在')
    // 预选它时给出可执行说明（而不是让用户点了再读 400）
    await waitFor(() => expect(document.querySelector('.f-newsession__warn')).toBeTruthy())
  })

  it('⑤ 「新建空白工作区」一次点击建完：忙态 + 建目录 + 建会话 + 切过去（连点会留下多个空目录）', async () => {
    // 用可变容器持有 resolve：写成 `let release: fn | null` 时 TS 会把闭包里的赋值
    // 当成不可见，在使用点把类型收窄为 never（TS2349）。
    const deferred: { resolve?: (r: Response) => void } = {}
    const pending = new Promise<Response>((res) => {
      deferred.resolve = res
    })
    /** 建会话请求体（要验的是「用刚建好的那个目录」，不是输入框里的旧值） */
    const posts: string[] = []
    stubFetch((path, init) => {
      if (path === '/api/new-workspace') return pending
      if (path === '/api/session' && (init?.method ?? 'GET') === 'POST') {
        posts.push(String(init?.body ?? ''))
        return json(row({ id: 'new-ws', cwd: 'C:\\data\\workspace\\20261101-abc123' }))
      }
      return null
    })
    renderDialog()
    await waitFor(() => expect(cwdInput().value).toBe('D:\\ws\\demo'))

    const btn = screen.getByRole('button', { name: '新建空白工作区' }) as HTMLButtonElement
    fireEvent.click(btn)
    // 忙态：文案变了**且**按钮不可点——只改文案仍可连点是没保护
    const busyBtn = (await screen.findByRole('button', { name: '创建中…' })) as HTMLButtonElement
    expect(busyBtn.disabled).toBe(true)

    deferred.resolve?.(json({ cwd: 'C:\\data\\workspace\\20261101-abc123' }))
    // 同一次点击里接着建会话（旧行为到此为止：只把路径填进输入框，等用户再点一次）
    await waitFor(() => expect(posts.length).toBe(1))
    expect(JSON.parse(posts[0]!).cwd).toBe('C:\\data\\workspace\\20261101-abc123')
    // 并直接切到新会话
    await waitFor(() => expect(window.location.pathname).toBe('/s/new-ws'))
  })

  it('⑥ 创建失败要在弹窗里报错且不关掉（静默关闭 = 用户以为建好了）', async () => {
    stubFetch((path, init) =>
      path === '/api/session' && (init?.method ?? 'GET') === 'POST'
        ? json({ error: '工作目录不存在: D:\\ws\\demo' }, 400)
        : null,
    )
    renderDialog()
    await waitFor(() => expect(cwdInput().value).toBe('D:\\ws\\demo'))
    fireEvent.click(screen.getByRole('button', { name: '创建会话' }))
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toMatch(/工作目录不存在/)
    // 弹窗还在（没 navigate 走，也没有清空输入）
    expect(screen.getByRole('dialog')).toBeTruthy()
    expect(cwdInput().value).toBe('D:\\ws\\demo')
  })
})
