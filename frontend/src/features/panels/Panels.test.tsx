import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { Panels } from '@/features/panels/Panels'

/**
 * 右栏三块读数（待办 / Git / 运行）——2026-11 操作者要求「展示 todo 和 git 状态」
 * 之后重写。
 *
 * 每条用例都对应一个**「读数看起来正常、其实是谎话」**的形态：
 *
 * | 用例 | 挡住的谎话 |
 * |---|---|
 * | 读不到 ≠ 0 | 把「不知道」显示成「0」（0 的含义是「确实没有」） |
 * | 三种空态分开 | 把「没建过清单」「不在 git 仓库」「后端不可达」混成同一句话 |
 * | 事实 vs 故障 | 把 `git 超时` 说成「工作区干净」 |
 * | 上次任务的清单 | 把上一次任务的清单显示成当前任务正在按它推进 |
 * | 无上游 ≠ 齐平 | `ahead/behind = null` 被渲染成 `↑0↓0` |
 * | 状态双通道 | 色盲用户分不出「进行中」与「待办」 |
 */

const HEALTHY = {
  status: 'ok',
  degraded_because: [],
  uptime_secs: 3661,
  rss_bytes: 31 * 1024 * 1024,
  db: { ok: true, integrity_ok: true, total_bytes: 2886177 + 189569 },
  runs: { active_entries: 2, queued_total: 1 },
  mcp: { connected: 1, total: 7 },
  plugins: { connected: 0, total: 0 },
  messages: { total: 2136, superseded: 0, bytes: 2886177, images_bytes: 189569 },
  frontend_build: 'abc1234',
}

const SESSION = {
  id: 's1',
  cwd: 'D:/w',
  cwd_exists: true,
  title: '会话一',
  created_at: '2026-11-01T00:00:00+08:00',
  updated_at: '2026-11-01T00:00:00+08:00',
  active_run: { id: 'r1', status: 'running' },
  queued: 0,
}

const CLEAN_GIT = {
  ok: true,
  repo: true,
  root: 'D:/w',
  branch: 'main',
  detached: false,
  oid: 'abc',
  upstream: 'origin/main',
  ahead: 1,
  behind: 0,
  // 工作区就是仓库根：scope 为空串、仓库里没有工作区外的改动
  scope: '',
  out_of_scope: 0,
  counts: { changed: 0, staged: 0, unstaged: 0, untracked: 0, conflicted: 0 },
  files: [],
  more: 0,
}

const DIRTY_GIT = {
  ...CLEAN_GIT,
  counts: { changed: 3, staged: 1, unstaged: 1, untracked: 1, conflicted: 0 },
  files: [
    { path: 'a.txt', x: '.', y: 'M', orig: null, untracked: false, conflicted: false },
    { path: 'staged.txt', x: 'A', y: '.', orig: null, untracked: false, conflicted: false },
    { path: 'new file.txt', x: '?', y: '?', orig: null, untracked: true, conflicted: false },
  ],
  more: 0,
}

const OPEN_TODOS = {
  ok: true,
  todos: {
    ok: true,
    total: 3,
    completed: 1,
    cancelled: 0,
    todos: [
      { id: '1', content: '第一步：读代码', status: 'completed' },
      { id: '2', content: '第二步：改实现', status: 'in_progress' },
      { id: '3', content: '第三步：跑测试', status: 'pending' },
    ],
  },
  run_id: 'r1',
  updated_at: '2026-11-01T00:00:00+08:00',
  active: true,
  run_exists: true,
}

const EMPTY_SUBAGENTS = {
  teammates: [],
  active: 0,
  limits: { max_active: 8, max_teammates: 16, max_depth: 1 },
}

type Overrides = Partial<
  Record<'health' | 'sessions' | 'git' | 'todos' | 'subagents', unknown>
>

function renderPanels(overrides: Overrides = {}, sessionId: string | null = 's1') {
  const table: Record<string, unknown> = {
    '/api/health': HEALTHY,
    '/api/sessions': [SESSION],
    '/api/sessions/s1/git': CLEAN_GIT,
    '/api/sessions/s1/todos': { ok: true, todos: null },
    '/api/sessions/s1/subagents': EMPTY_SUBAGENTS,
    ...Object.fromEntries(
      Object.entries(overrides).map(([k, v]) => [
        {
          health: '/api/health',
          sessions: '/api/sessions',
          git: '/api/sessions/s1/git',
          todos: '/api/sessions/s1/todos',
          subagents: '/api/sessions/s1/subagents',
        }[k]!,
        v,
      ]),
    ),
  }
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string) => {
      const path = String(url).split('?')[0]!
      const body = table[path] ?? {}
      return new Response(JSON.stringify(body), { status: 200 })
    }),
  )
  return render(
    <QueryClientProvider client={client}>
      <Panels sessionId={sessionId} />
    </QueryClientProvider>,
  )
}

afterEach(() => {
  vi.unstubAllGlobals()
})

/**
 * 子代理块：它是这个功能在界面上的**唯一可见面**。
 *
 * 子代理跑在独立会话里，而那个会话不进侧栏——所以「派出去之后主视图一无所知」是这条
 * 功能的默认状态。这组用例守的就是「用户到底看得见什么」：
 *
 * | 用例 | 挡住的谎话 |
 * |---|---|
 * | 空态说清「什么会出现在这里」 | 把「还没派过」显示成一块空白（读不出是没派还是没读到） |
 * | 在跑的子代理不显示「结论」 | 把过程稿当结论（用户以为它已经做完了） |
 * | 停止真的 POST 到 `cancel` | 按钮看着能点、点了什么都没发生 |
 */
describe('右栏 · 队友', () => {
  it('空态说清「什么会出现在这里」并给出并发上限（不是一块空白）', async () => {
    const { container } = renderPanels()
    await waitFor(() => expect(screen.getByText(/还没申请过队友/)).toBeTruthy())
    // 上限是服务端给的读数（`limits.max_active`），界面不得自己写死一个数字
    expect(screen.getByText(/同时最多 8 个在跑/)).toBeTruthy()
    expect(screen.getByText(/名册上限 16 个/)).toBeTruthy()
    expect(container.querySelectorAll('.f-subagents__item')).toHaveLength(0)
  })

  it('在跑的队友只报进展、不给结论；跑完的才给结论', async () => {
    const { container } = renderPanels({
      subagents: {
        teammates: [
          {
            session_id: 'c1',
            name: 'coder-0001',
            role: 'coder',
            created_at: '2026-11-01T00:00:00+08:00',
            updated_at: '2026-11-01T00:00:00+08:00',
            run_id: 'r2',
            status: 'running',
            phase: 'tool',
            summary: '这一行是过程稿，不该被当成结论',
          },
          {
            session_id: 'c2',
            name: 'checker-0001',
            role: 'reviewer',
            created_at: '2026-11-01T00:00:00+08:00',
            updated_at: '2026-11-01T00:00:00+08:00',
            run_id: 'r3',
            status: 'done',
            phase: null,
            summary: '结论：报错来自缺一个字段',
          },
        ],
        active: 1,
        limits: { max_active: 8, max_teammates: 16, max_depth: 1 },
      },
    })
    await waitFor(() => expect(screen.getByText('coder-0001')).toBeTruthy())
    // 标题栏给出「N 在跑」（服务端算的 active，不是前端 filter 的长度）
    expect(screen.getByText('1 在跑')).toBeTruthy()
    const items = [...container.querySelectorAll('.f-subagents__item')]
    expect(items).toHaveLength(2)
    // 状态是**词**（不只是颜色）：色盲用户与读屏都靠它。
    // 必须按条目取而不是全局 `getByText('运行中')`——右栏「运行」块也有一个同名标签。
    expect(items[0]?.textContent).toContain('运行中')
    expect(items[1]?.textContent).toContain('完成')
    // 在跑的那条不给结论；跑完的那条给
    expect(items[0]?.textContent).not.toContain('这一行是过程稿')
    expect(items[0]?.textContent).toContain('还在跑')
    expect(items[1]?.textContent).toContain('结论：报错来自缺一个字段')
  })

  it('运行清单不重复列队友会话（那里已有专门的队友块）', async () => {
    // 队友会话在 `/api/sessions` 里**存在**（否则点开它时读数会退化成「会话不存在」），
    // 但侧栏与「运行」块都按 `parent_session_id` 把它排除：它由「队友」块呈现。
    // 反向对照：删掉 `Panels.tsx` 里 `running` 过滤的 `!s.parent_session_id` → 本用例红。
    renderPanels({
      sessions: [
        { ...SESSION, id: 's1', title: '我的会话' },
        {
          ...SESSION,
          id: 'c1',
          title: 'coder-0001',
          parent_session_id: 's1',
          active_run: { id: 'r9', status: 'running' },
        },
      ],
    })
    await waitFor(() => expect(screen.getByText('我的会话')).toBeTruthy())
    expect(screen.queryByText('coder-0001')).toBeNull()
  })

  it('「停止」真的 POST 到 /api/runs/:id/cancel（不是只改本地状态）', async () => {
    renderPanels({
      subagents: {
        teammates: [
          {
            session_id: 'c1',
            name: 'coder-0002',
            role: 'coder',
            created_at: '2026-11-01T00:00:00+08:00',
            updated_at: '2026-11-01T00:00:00+08:00',
            run_id: 'r2',
            status: 'running',
            phase: 'thinking',
            summary: null,
          },
        ],
        active: 1,
        limits: { max_active: 8, max_teammates: 16, max_depth: 1 },
      },
    })
    const stop = await waitFor(() => screen.getByText('停止'))
    fireEvent.click(stop)
    await waitFor(() => {
      const urls = vi
        .mocked(globalThis.fetch)
        .mock.calls.map(([u]) => String(u))
      expect(urls).toContain('/api/runs/r2/cancel')
    })
  })
})

describe('右栏 · 四块读数', () => {
  it('四块都在：待办 / 子代理 / Git / 运行（顺序即「先看什么」）', async () => {
    const { container } = renderPanels()
    await waitFor(() => expect(container.querySelectorAll('.u-box')).toHaveLength(4))
    const titles = [...container.querySelectorAll('.u-box__title')].map((n) =>
      (n.textContent ?? '').replace(/\s+/g, ' ').trim(),
    )
    expect(titles[0]).toContain('待办')
    // 子代理紧跟待办：两者都是「这件事的进度面」（待办是计划，子代理是分出去的活）。
    expect(titles[1]).toContain('队友')
    expect(titles[2]).toContain('Git')
    expect(titles[3]).toContain('运行')
  })

  it('待办：三档状态各有字形与 aria 状态词（色盲用户靠字形，读屏靠 label）', async () => {
    renderPanels({ todos: OPEN_TODOS })
    await waitFor(() => expect(screen.getByText('第二步：改实现')).toBeTruthy())

    // 字形三通道：✓ / ◐ / ○
    const marks = [...document.querySelectorAll('.f-todos__mark')].map((n) => n.textContent)
    expect(marks).toEqual(['✓', '◐', '○'])
    // 读屏拿到的是语义，不是那个字形本身
    const items = [...document.querySelectorAll('.f-todos__item')]
    expect(items.map((n) => n.getAttribute('aria-label'))).toEqual([
      '已完成：第一步：读代码',
      '进行中：第二步：改实现',
      '待办：第三步：跑测试',
    ])
    // 进度只按「已完成 / 总数」算（1/3），不是「有三条就算 100%」
    const bar = document.querySelector('[role="progressbar"]')
    expect(bar?.getAttribute('aria-valuenow')).toBe('1')
    expect(bar?.getAttribute('aria-valuemax')).toBe('3')
  })

  it('待办：没有清单是**事实**（说清「还没建清单」而不是显示 0/3）', async () => {
    renderPanels({ todos: { ok: true, todos: null } })
    await waitFor(() => expect(screen.getByText(/还没建清单/)).toBeTruthy())
    // 反证：不得出现进度条（0/0 的进度条会被读成「一条都没做完」）
    expect(document.querySelector('[role="progressbar"]')).toBeNull()
  })

  it('待办：清单来自已结束的 run 时必须标「上次任务」', async () => {
    const { container, unmount } = renderPanels({ todos: { ...OPEN_TODOS, active: false } })
    await waitFor(() => expect(screen.getByText('上次任务')).toBeTruthy())
    unmount()
    // 反向对照：active:true 时不得出现这个徽标（否则当前任务看起来像历史残留）
    vi.unstubAllGlobals()
    const again = renderPanels({ todos: { ...OPEN_TODOS, active: true } })
    await waitFor(() => expect(again.container.querySelectorAll('.f-todos__item').length).toBe(3))
    expect(again.container.querySelector('.u-badge--dim')).toBeNull()
    expect(container).toBeTruthy()
  })

  it('待办读取失败时渲染真实原因（不是「没有清单」，也不是一律说后端不可达）', async () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchInterval: false } } })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url).split('?')[0]!
        if (path === '/api/sessions/s1/todos') {
          return new Response(JSON.stringify({ error: '服务端内部错误' }), { status: 500 })
        }
        if (path === '/api/sessions') return new Response(JSON.stringify([SESSION]), { status: 200 })
        return new Response(JSON.stringify(HEALTHY), { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Panels sessionId="s1" />
      </QueryClientProvider>,
    )
    // 后端给的原文要透出来：只说「读取失败」等于让人去翻日志
    await waitFor(() => expect(screen.getByText(/服务端内部错误/)).toBeTruthy())
    expect(screen.queryByText(/还没建清单/)).toBeNull()
  })

  it('Git：工作区在仓库子目录时说出裁剪范围，并报出「工作区外还有几个」', async () => {
    /*
     * 真实缺陷（2026-11 操作者截图报「有问题啊 不是工作路径 的git」）：
     * 工作区是大仓库的一个子目录，右栏却报出 `已暂存 3 / 未暂存 2301 / 未跟踪 19`，
     * 前十几行全是 `.agents/skills/...`。修法在后端（按 `--show-prefix` 裁剪），
     * 前端负责把两件事说出来：
     * ① 只统计这个工作区（否则「3 个改动」会被读成「整个仓库只有 3 个」）；
     * ② 仓库的其它部分还有几个改动（藏而不说 = 让人以为仓库是干净的）。
     */
    const { container } = renderPanels({
      git: { ...DIRTY_GIT, scope: 'work/mine/', out_of_scope: 2297 },
    })
    await waitFor(() => expect(container.querySelector('.f-panels__scope')).toBeTruthy())
    expect(container.querySelector('.f-panels__scope')?.textContent).toContain('work/mine/')
    expect(screen.getByText(/另有 2297 个改动在工作区外/)).toBeTruthy()
  })

  it('Git：工作区就是仓库根时不说「只统计工作区」（否则等于凭空发明一个范围）', async () => {
    const { container } = renderPanels({ git: DIRTY_GIT })
    await waitFor(() => expect(container.querySelectorAll('.f-panels__git-row').length).toBe(3))
    expect(container.querySelector('.f-panels__scope')).toBeNull()
    expect(container.textContent).not.toContain('在工作区外')
    // 干净时用的是不带范围的措辞
    vi.unstubAllGlobals()
    const clean = renderPanels({ git: CLEAN_GIT })
    await waitFor(() => expect(clean.container.textContent).toContain('工作区干净'))
    expect(clean.container.textContent).not.toContain('这个工作区没有未提交改动')
  })

  it('Git：干净工作区说「干净」，但有改动时按四类分组给计数', async () => {
    renderPanels({ git: DIRTY_GIT })
    await waitFor(() => expect(screen.getByText('main')).toBeTruthy())
    expect(screen.getByText('已暂存 1')).toBeTruthy()
    expect(screen.getByText('未暂存 1')).toBeTruthy()
    expect(screen.getByText('未跟踪 1')).toBeTruthy()
    // 两个状态字符并排，**空位保留**（`. ` 与 ` ` 的差别是这一列存在的全部理由）：
    // `.M` = 只改了工作区、`A ` = 已暂存的新文件、` ?` = 未跟踪。
    const xy = [...document.querySelectorAll('.f-panels__git-xy')].map((n) => n.textContent)
    expect(xy).toEqual([' M', 'A ', ' ?'])
    // 带空格的路径必须原样显示（不许被截成 `new`）
    expect(screen.getByText(/new file\.txt/)).toBeTruthy()
  })

  it('Git：不是仓库是事实，读不到是故障——两句不同的话', async () => {
    const first = renderPanels({ git: { ok: true, repo: false, root: null, reason: '这个工作区不在 git 仓库里' } })
    await waitFor(() => expect(screen.getByText(/不在 git 仓库/)).toBeTruthy())
    expect(first.container.textContent).not.toContain('工作区干净')
    first.unmount()

    /*
     * 「读不到」的载荷是 `{ok:false, error}`，而 `api.request` 把 2xx + `{ok:false}`
     * 归一成业务失败并**抛出**（全仓约定）。所以这里必须让 fetch 返回那个真形状，
     * 由 client 自己转成 ApiError —— 直接塞一个 `{ok:false}` 的 200 响应也不会走到
     * 组件的 `ok:false` 分支，那样测的就是一条不存在的路径。
     */
    vi.unstubAllGlobals()
    const second = renderPanels({ git: { ok: false, error: 'git status 超过 3000ms 未返回' } })
    await waitFor(() => expect(screen.getByText(/超过 3000ms/)).toBeTruthy())
    // 反向对照：故障时**不得**出现「干净」或「不在仓库」这两句事实陈述
    expect(second.container.textContent).not.toContain('工作区干净')
    expect(second.container.textContent).not.toContain('不在 git 仓库')
  })

  it('Git：没设上游时写「无上游」，不得显示 ↑0↓0（那是「与远端齐平」）', async () => {
    renderPanels({ git: { ...CLEAN_GIT, upstream: null, ahead: null, behind: null } })
    await waitFor(() => expect(screen.getByText('无上游')).toBeTruthy())
    expect(screen.queryByText(/↑0/)).toBeNull()
    expect(screen.queryByText(/↓0/)).toBeNull()
  })

  it('Git：文件列表被上限截断时说出还有几个（静默少几行最容易被读成「就这些」）', async () => {
    const first = renderPanels({ git: { ...DIRTY_GIT, more: 12 } })
    await waitFor(() => expect(screen.getByText(/还有 12 个文件未列出/)).toBeTruthy())
    first.unmount()
    // 反向对照：`more:0` 时不得出现这句（否则「全列出来了」也带一句「还有 0 个」）
    vi.unstubAllGlobals()
    const second = renderPanels({ git: DIRTY_GIT })
    await waitFor(() => expect(second.container.querySelectorAll('.f-panels__git-row').length).toBe(3))
    expect(second.container.textContent).not.toContain('未列出')
  })

  it('运行块：三个「一个数」的读数做成指标卡，比例式读数留在键值表', async () => {
    const { container } = renderPanels()
    await waitFor(() => expect(container.querySelectorAll('.f-panels__metric')).toHaveLength(3))
    const values = [...container.querySelectorAll('.f-panels__metric-v')].map((n) => n.textContent)
    expect(values[0]).toBe('31 MB')
    expect(values[1]).toBe('1h1m')
    // 库体积取 `db.total_bytes`（主库 + WAL 实际占用），不是 messages.bytes：
    // 图片（本夹具 189569 字节 ≈ 185 KB）在后者里完全隐身。
    expect(values[2]).toBe('2.9 MB')

    const kv = container.querySelector('.f-panels__kv')?.textContent ?? ''
    expect(kv).toContain('1/7 已连') // MCP 是比例式读数
    // 指标卡里不该出现比例
    expect(values.some((v) => (v ?? '').includes('/'))).toBe(false)
  })

  it('读不到 ≠ 0：rss / 库体积缺失时显示 —，不显示 0', async () => {
    const { container } = renderPanels({ health: { ...HEALTHY, rss_bytes: null, db: undefined } })
    await waitFor(() => expect(container.querySelectorAll('.f-panels__metric')).toHaveLength(3))
    // 指标卡顺序固定：内存 / 运行时长 / 库体积
    const values = [...container.querySelectorAll('.f-panels__metric-v')].map((n) => n.textContent)
    expect(values[0]).toBe('—')
    expect(values[2]).toBe('—')
    expect(values.join('')).not.toContain('0 MB')
    expect(values.join('')).not.toContain('0 KB')
  })

  it('表面只留活数据，静态快照收进诊断折叠区（2026-11-17 用户评审）', async () => {
    /*
     * 反例（评审原文）：右栏把「内存 / 运行时长 / 库体积 / 构建」和活数据堆成一团，
     * 真正要持续盯的只有 MCP 连接状态与队列/线程数。
     *
     * 判据：**活数据在折叠区外**、**静态快照在折叠区内**。两条都要，只验一条会漏——
     * 比如把整个块都塞进 `<details>` 也能过「静态在区内」，但那时活数据也看不见了。
     *
     * 反向对照：把 `<details className="f-panels__diag">` 去掉（内容回到表面）
     * → 第二条红；把活数据的 `<dl>` 挪进 details → 第一条红。
     */
    const { container } = renderPanels()
    await waitFor(() => expect(screen.getByText('正常')).toBeTruthy())

    const diag = container.querySelector('details.f-panels__diag')
    expect(diag, '诊断折叠区必须存在').toBeTruthy()

    // ① 活数据在折叠区**外**
    const visibleKv = [...container.querySelectorAll('.f-panels__kv')].filter(
      (el) => !diag!.contains(el),
    )
    const visibleText = visibleKv.map((el) => el.textContent ?? '').join(' ')
    for (const live of ['连接', '运行中', '排队', 'MCP', '插件']) {
      expect(visibleText, `「${live}」必须留在表面上（它是活数据）`).toContain(live)
    }

    // ② 静态快照在折叠区**内**
    const diagText = diag!.textContent ?? ''
    for (const snapshot of ['内存', '运行时长', '库体积', '构建']) {
      expect(diagText, `「${snapshot}」应收进诊断区（静态快照，不该占主视线）`).toContain(snapshot)
    }
  })

  it('状态是「文字 + 圆点」双通道，且圆点不进无障碍树', async () => {
    renderPanels()
    await waitFor(() => expect(screen.getByText('正常')).toBeTruthy())
    const badge = screen.getByText('正常').closest('.u-badge')
    expect(badge?.querySelector('.f-panels__dot--ok')).toBeTruthy()
    expect(document.querySelector('.f-panels__dot')?.getAttribute('aria-hidden')).toBe('true')
  })

  it('降级时给出判据码，而不是只说「降级」', async () => {
    renderPanels({ health: { ...HEALTHY, status: 'degraded', degraded_because: ['db_probe_failed', 'resident_stalled'] } })
    await waitFor(() => expect(screen.getByText(/降级/)).toBeTruthy())
    expect(screen.getByText(/db_probe_failed, resident_stalled/)).toBeTruthy()
  })

  it('没有打开的会话：各块各自说清（而不是整栏空白）', async () => {
    const { container } = renderPanels({}, null)
    await waitFor(() => expect(container.querySelectorAll('.u-box').length).toBeGreaterThanOrEqual(3))
    expect(screen.getAllByText('没有打开的会话').length).toBeGreaterThanOrEqual(2)
  })

  /*
   * URL 里的会话已被删除（旧标签页 / 清空数据后刷新）——2026-11 操作者报的那个形态。
   *
   * 旧实现：待办块照旧发 `/api/sessions/<旧 id>/todos`，拿到 404 后把**所有**错误
   * 都说成「待办清单读取失败（后端可能不可达）」，而 Git 块同时说「没有打开的会话」。
   * 于是右栏两块自相矛盾，且把人送去查一个完全正常的后端。
   */
  it('会话已不存在：说「会话不存在」，不说「后端不可达」，也不去发那一条注定 404 的请求', async () => {
    const calls: string[] = []
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url).split('?')[0]!
        calls.push(path)
        // 会话列表里没有这个 id（= 已被删）
        if (path === '/api/sessions') return new Response(JSON.stringify([]), { status: 200 })
        if (path === '/api/health') return new Response(JSON.stringify(HEALTHY), { status: 200 })
        if (path.includes('/todos') || path.includes('/git')) {
          return new Response(JSON.stringify({ error: '会话不存在' }), { status: 404 })
        }
        return new Response('{}', { status: 200 })
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Panels sessionId="deleted-session" />
      </QueryClientProvider>,
    )

    // 三块（待办 / 子代理 / Git）说同一句话：右栏自己没有矛盾的说法。
    await waitFor(() => expect(screen.getAllByText(/会话不存在（可能已被删除）/).length).toBe(3))
    // 反证：两处都不得说「后端不可达」——那是另一种故障，且会把人送去重启一个正常的服务
    expect(screen.queryByText(/后端可能不可达/)).toBeNull()
    expect(screen.queryByText(/待办清单读取失败/)).toBeNull()
    // 反证：既然会话说「已删除」，就不该再为它发清单/ git 请求
    expect(calls.filter((p) => p.includes('deleted-session'))).toEqual([])
  })

  /*
   * 反向对照：**真的**连不上后端时，待办块必须仍然说出「连不上」，不能被上面那条
   * 修法掩盖成一句断言外的空话（否则「静默失败」就从另一头回来了）。
   */
  it('后端真的不可达时，待办块如实报「连不上后端」', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url).split('?')[0]!
        if (path === '/api/sessions') return new Response(JSON.stringify([SESSION]), { status: 200 })
        if (path === '/api/health') return new Response(JSON.stringify(HEALTHY), { status: 200 })
        throw new TypeError('Failed to fetch')
      }),
    )
    render(
      <QueryClientProvider client={client}>
        <Panels sessionId="s1" />
      </QueryClientProvider>,
    )
    // 待办与 Git 两块都拿不到数据 → 两块都说「连不上后端」（真故障时不该静默）
    await waitFor(() => expect(screen.getAllByText(/连不上后端/).length).toBe(2))
    expect(screen.queryByText(/会话不存在/)).toBeNull()
  })
})
