/**
 * 委派卡片的**三层**：折叠行（由 `ToolCard` 画）/ 成员列表 / 每条成员的流水与结论。
 *
 * 钉这些事：
 * 1. 第 2 层把每位成员都列出来（不是只列一个「进行中」）；
 * 2. 第 3 层默认收起，点开后能看到**它调用过哪些工具**与结论；
 * 3. 成员还在跑时用轮询（`/api/sessions/:id/agents`）覆盖成更新的流水——
 *    否则「实时」只在结果返回那一刻才有，用户看一整段时间都是空列表；
 * 4. **同名成员的流水不许串台**（P0，2026-11-28 操作者报「重复显示」）：一条 running、
 *    一条 queued 的 `planner`，轮询只认「当前活跃任务」那一条，旧的按成员名回退会把
 *    running 的流水盖到 queued 头上，两行渲染同一份数据；
 * 5. 第 3 层的单条调用可点开，按需取回**参数与结果原文**
 *    （`GET /api/sessions/:id/team-tasks/:taskId/tools`），三态如实区分；
 * 6. **骨架行不许继承另一次执行的数据**（P2）：结果还没到的骨架行只有成员名，
 *    名册条目的 `task_id` 属于「那个成员当前活跃的任务」，可能是上一轮还在跑的那一次。
 *
 * 反向对照（每一条都在本轮实测过「改坏即红」，红点是断言在 `TeamView.test.tsx` 的行号）：
 * - `AgentRow` 的 `{open ? (…)}` 换成 `{false ? (…)}` → 第 3 层永不渲染，8 条用例红（首个 `:100`）；
 * - `mergeOne` 的 `tools: tools ?? a.tools` 改成 `tools: a.tools` → `:132` / `:208` 红；
 * - 把 ② 的两条前置判据都去掉并改回整份合并（= 旧实现：先 `task_id`、否则无条件按成员名）
 *   → `:208`（注掉第①条后 `:210`）、`:427`、`:487` 三条用例红；
 * - 只去掉 ② 的同名唯一判据（保留 `draft`）→ `:487` 红（两条同名骨架行共用一份进度）；
 * - 骨架行兜底改回 `mergeOne`（整份合并）→ `:427` 红（注掉①②后 `:431`、`:434` 各自红）；
 * - `mergeDraft` 多借一个 `status` → `:434` 红（「排队」找不到；另 `:345`）；
 * - `MemberToolDetail` 的 `null` 分支删掉 → `:306` 红（「还没落库」渲染成空白）；
 * - `ToolLine` 的 `canOpen` 恒 `true` → `:346` / `:368` 红（不可点态消失）。
 */
import { render, screen, fireEvent } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamView } from './TeamView'

type ToolDetailCall = { sessionId: string; taskId: string; enabled: boolean }

const state = {
  agents: { data: undefined as unknown, error: null as unknown },
  tools: { data: undefined as unknown, error: null as unknown },
  /** 每次 `useTeamTaskTools` 被调用的参数（第四个字断言「骨架行不发请求」） */
  detailCalls: [] as ToolDetailCall[],
}

vi.mock('@/state/query', () => ({
  useSessionAgents: (_id: string | null, enabled = true) => {
    if (!enabled) return { data: undefined, error: null }
    return state.agents
  },
  useTeamTaskTools: (sessionId: string | null, taskId: string | null, enabled = true) => {
    state.detailCalls.push({
      sessionId: sessionId ?? '',
      taskId: taskId ?? '',
      enabled: Boolean(sessionId && taskId && enabled),
    })
    if (!enabled) return { data: undefined, error: null, refetch: () => undefined }
    return { ...(state.tools as object), refetch: () => undefined }
  },
}))

const SNAPSHOT = [
  {
    id: 'tt-1',
    member: 'worker',
    task: '实现登录页\n第二行',
    status: 'completed',
    result: '做完了：改了 2 个文件',
    error: null,
    tools: [
      { tool: 'read_file', view: 'read_file', target: 'src/a.ts', state: 'ok', elapsed_ms: 8 },
    ],
  },
  {
    id: 'tt-2',
    member: 'task-acceptance',
    task: '验收登录页',
    status: 'running',
    result: null,
    error: null,
    tools: [],
  },
]

describe('委派卡片展开体', () => {
  beforeEach(() => {
    state.agents = { data: undefined, error: null }
    state.tools = { data: undefined, error: null }
    state.detailCalls = []
  })

  it('第 2 层列出每位成员，第 3 层点开才显示工具与结论', () => {
    render(<TeamView agents={SNAPSHOT} elapsedSecs={42} sessionId="s1" />)
    const rows = screen.getAllByRole('button')
    expect(rows).toHaveLength(2)
    expect(screen.getByText('worker')).toBeTruthy()
    expect(screen.getByText('task-acceptance')).toBeTruthy()
    // 已完成的那条默认收起：第 3 层内容不在 DOM 里
    expect(screen.queryByText('src/a.ts')).toBeNull()
    // 任务正文只放第一行（非标题行）
    expect(screen.getByText('实现登录页')).toBeTruthy()

    fireEvent.click(rows[0]!)
    expect(screen.getByText('src/a.ts')).toBeTruthy()
    expect(screen.getByText('做完了：改了 2 个文件')).toBeTruthy()
  })

  it('正在跑的成员用轮询覆盖成更新的流水', () => {
    state.agents = {
      data: {
        team: null,
        members: [
          {
            id: 'task-acceptance',
            session_id: 'm2',
            status: 'running',
            task_id: 'tt-2',
            progress: '正在执行 search_code',
            run_id: 'r2',
            tool_calls: [
              {
                tool: 'search_code',
                view: 'search_code',
                target: 'login',
                state: 'running',
                elapsed_ms: null,
              },
            ],
          },
        ],
      },
      error: null,
    }
    render(<TeamView agents={SNAPSHOT} elapsedSecs={10} sessionId="s1" running />)
    // 运行中的那条默认展开：轮询来的工具立刻可见
    expect(screen.getByText('search_code')).toBeTruthy()
    expect(screen.getByText('login')).toBeTruthy()
    // 进度（服务端给的「正在做什么」）压过任务正文首行
    expect(screen.getByText('正在执行 search_code')).toBeTruthy()
  })

  it('超时说「没在时限内全部结束」，不谎报失败', () => {
    render(
      <TeamView agents={SNAPSHOT} elapsedSecs={900} timedOut pending={1} sessionId="s1" />,
    )
    const note = screen.getByTestId('team-view').textContent ?? ''
    expect(note).toContain('不是失败')
    expect(note).toContain('900')
  })

  /**
   * **P0 回归**：两条同叫 `planner` 的任务，一条 running 一条 queued。
   *
   * 服务端名册里成员的 `id` 是**成员名**（`"id": s.title`），而 `task_id` 只给该成员
   * **当前活跃**的那一条任务——同一个 `planner` 只会有这一个成员条目。
   * 旧实现在 `task_id` 匹配不上时**按成员名回退**，于是 queued 那条命中了 running
   * 那位成员，把 running 的流水整份盖到自己头上：两行渲染同一批调用，看起来「重复显示」。
   */
  it('同名成员一对一认领：queued 那条不显示 running 那条的调用', () => {
    const twoPlanners = [
      {
        id: 'tt-run',
        member: 'planner',
        task: '拆解第一阶段',
        status: 'running',
        result: null,
        error: null,
        tools: [],
      },
      {
        id: 'tt-queued',
        member: 'planner',
        task: '拆解第二阶段',
        status: 'queued',
        result: null,
        error: null,
        // 这条自己**已经**有一份快照流水：它是「这一条任务」的事实，不能被别人的盖掉
        tools: [
          { tool: 'read_file', view: 'read_file', target: 'queued-only.ts', state: 'ok', elapsed_ms: 3 },
        ],
      },
    ]
    state.agents = {
      data: {
        team: null,
        // 一个成员条目（同一个成员子会话），只挂着 running 那一条任务
        members: [
          {
            id: 'planner',
            session_id: 'm1',
            status: 'running',
            task_id: 'tt-run',
            progress: '正在执行 run_command',
            run_id: 'r1',
            tool_calls: [
              {
                tool: 'run_command',
                view: 'run_command',
                target: 'npm test',
                state: 'running',
                elapsed_ms: null,
              },
            ],
          },
        ],
      },
      error: null,
    }
    render(<TeamView agents={twoPlanners} elapsedSecs={12} sessionId="s1" running />)
    // 两行都默认展开（running / queued）
    // ① running 那条拿到轮询流水，且**只有一份**
    expect(screen.getAllByText('npm test')).toHaveLength(1)
    // ② queued 那条保有自己的快照，而不是被 running 的流水顶掉
    expect(screen.getByText('queued-only.ts')).toBeTruthy()
  })

  it('单条调用点开才按需取回参数与结果原文', () => {
    state.tools = {
      data: {
        task_id: 'tt-1',
        tools: [
          {
            call_id: 'c1',
            tool: 'read_file',
            view: 'read_file',
            target: 'src/a.ts',
            state: 'ok',
            elapsed_ms: 8,
            args: '{"path":"src/a.ts"}',
            result: 'line-1\nline-2',
          },
        ],
      },
      error: null,
    }
    const snapshot = [
      {
        id: 'tt-1',
        member: 'worker',
        task: '实现登录页',
        status: 'completed',
        result: null,
        error: null,
        tools: [
          {
            call_id: 'c1',
            tool: 'read_file',
            view: 'read_file',
            target: 'src/a.ts',
            state: 'ok',
            elapsed_ms: 8,
          },
        ],
      },
    ]
    render(<TeamView agents={snapshot} elapsedSecs={5} sessionId="s1" />)
    // 成员行先点开
    fireEvent.click(screen.getByRole('button', { name: /worker/ }))
    // 还没点开单条调用：一次请求都不该发（按需，不轮询）
    expect(state.detailCalls).toHaveLength(0)

    fireEvent.click(screen.getByRole('button', { name: /src\/a\.ts/ }))
    // 此时才去取，且任务 id 是真实任务 id
    expect(state.detailCalls).toEqual([{ sessionId: 's1', taskId: 'tt-1', enabled: true }])
    expect(screen.getByText('{"path":"src/a.ts"}')).toBeTruthy()
    expect(screen.getByText(/line-1/)).toBeTruthy()
  })

  it('args 为 null 时说「还没落库」，不渲染成空白', () => {
    state.tools = {
      data: {
        task_id: 'tt-1',
        tools: [
          {
            call_id: 'c1',
            tool: 'run_command',
            view: 'run_command',
            target: 'npm test',
            state: 'running',
            elapsed_ms: null,
            args: null,
            result: null,
          },
        ],
      },
      error: null,
    }
    const snapshot = [
      {
        id: 'tt-1',
        member: 'worker',
        task: '跑测试',
        status: 'running',
        result: null,
        error: null,
        tools: [
          {
            call_id: 'c1',
            tool: 'run_command',
            view: 'run_command',
            target: 'npm test',
            state: 'running',
            elapsed_ms: null,
          },
        ],
      },
    ]
    render(<TeamView agents={snapshot} elapsedSecs={5} sessionId="s1" running />)
    fireEvent.click(screen.getByRole('button', { name: /npm test/ }))
    expect(screen.getAllByText(/还没落库/).length).toBeGreaterThan(0)
  })

  it('骨架行没有真实任务 id 时不给可点态，也不发请求', () => {
    // 结果还没到：`id` 是成员名，不是一个任务 id（`draft`）
    const skeleton = [
      {
        id: 'planner',
        member: 'planner',
        task: '拆解',
        status: 'running',
        result: null,
        error: null,
        draft: true,
        tools: [
          { tool: 'read_file', view: 'read_file', target: 'ghost.ts', state: 'ok', elapsed_ms: 1 },
        ],
      },
    ]
    // 轮询到的成员此刻没有活跃任务（`task_id: null`）——拿不到真实任务 id
    state.agents = {
      data: {
        team: null,
        members: [
          {
            id: 'planner',
            session_id: 'm1',
            status: 'idle',
            task_id: null,
            progress: null,
            run_id: null,
            tool_calls: [],
          },
        ],
      },
      error: null,
    }
    render(<TeamView agents={skeleton} elapsedSecs={1} sessionId="s1" running />)
    // 行还在（快照照常显示），但它不是可点行
    expect(screen.getByText('ghost.ts')).toBeTruthy()
    expect(screen.queryByRole('button', { name: /ghost\.ts/ })).toBeNull()
    expect(state.detailCalls).toHaveLength(0)
  })

  it('旧记录没有 call_id 时不给可点态（不编一个 id 去问后端）', () => {
    const snapshot = [
      {
        id: 'tt-9',
        member: 'worker',
        task: '旧记录',
        status: 'completed',
        result: null,
        error: null,
        // `call_id` 是后加的：这一条早于它落库
        tools: [
          { tool: 'read_file', view: 'read_file', target: 'legacy.ts', state: 'ok', elapsed_ms: 2 },
        ],
      },
    ]
    render(<TeamView agents={snapshot} elapsedSecs={5} sessionId="s1" />)
    fireEvent.click(screen.getByRole('button', { name: /worker/ }))
    expect(screen.getByText('legacy.ts')).toBeTruthy()
    expect(screen.queryByRole('button', { name: /legacy\.ts/ })).toBeNull()
    expect(state.detailCalls).toHaveLength(0)
  })

  /**
   * **P2 回归**（2026-11-28 独立验收）：骨架行按成员名兜底时，**不许**继承那个成员条目的
   * 任何「某次执行的事实」。
   *
   * 触发场景很常见：上一轮委派因 `timed_out` 返回、成员还在跑；此时又发一次委派，
   * 新卡片处在 args 阶段（骨架行）。名册条目的 `task_id` 属于**那个成员当前活跃的任务**
   * ——也就是上一次执行。整份合并的后果是：排队中的新任务显示**另一次执行**的调用，
   * 用户点开还会用那个任务 id 取回别人的参数与结果原文（跨任务贴数据）。
   *
   * 只允许借 `progress` 一句；`status` / `tools` / `result` / `error` / `taskId` 一概不借。
   */
  it('骨架行不继承另一次执行的流水与任务 id', () => {
    const skeleton = [
      {
        // 骨架行的 `id` 只是成员名，不是任务 id
        id: 'planner',
        member: 'planner',
        task: '拆解第二阶段',
        status: 'queued',
        result: null,
        error: null,
        draft: true,
        tools: [],
      },
    ]
    // 这个成员此刻正跑着**上一次**的任务（tt-OLD）
    state.agents = {
      data: {
        team: null,
        members: [
          {
            id: 'planner',
            session_id: 'm1',
            status: 'running',
            task_id: 'tt-OLD',
            progress: '正在执行 read_file',
            run_id: 'r-old',
            tool_calls: [
              {
                call_id: 'c-old',
                tool: 'read_file',
                view: 'read_file',
                target: 'old.ts',
                state: 'ok',
                elapsed_ms: 5,
              },
            ],
          },
        ],
      },
      error: null,
    }
    render(<TeamView agents={skeleton} elapsedSecs={3} sessionId="s1" running />)

    // ① 另一次执行的流水一个字都不许出现
    expect(screen.queryByText('old.ts')).toBeNull()
    expect(screen.getByText('还没调用工具')).toBeTruthy()
    // ② 不可点开（正文里除成员头之外没有第二个 aria-expanded 按钮），也没有发过详情请求
    const row = screen.getByText('planner').closest('.f-teamv__agent') as HTMLElement
    expect(row.querySelectorAll('button[aria-expanded]')).toHaveLength(1)
    expect(state.detailCalls).toHaveLength(0)
    // ③ 状态仍是骨架自己的「排队」，不冒充成员条目的 running
    expect(screen.getByText('排队')).toBeTruthy()
    expect(screen.queryByText('执行中')).toBeNull()
    // ④ `progress` 是唯一允许借来的那一句
    expect(screen.getByText('正在执行 read_file')).toBeTruthy()
  })

  /**
   * 同名唯一是兜底的**必要条件**：同一个成员被派了两次、两次结果都还没到（两条骨架行
   * 同名）时，两条行都会兜底到同一个成员条目，于是显示同一句「此刻在做什么」——
   * 而那两行是两条不同的任务。判据取「这个名字在本次委派里只出现一次」，宁可不显示。
   */
  it('两条同名骨架行不共用同一份进度（同名唯一才兜底）', () => {
    const twoDrafts = [
      {
        id: 'planner',
        member: 'planner',
        task: '拆解 A',
        status: 'queued',
        result: null,
        error: null,
        draft: true,
        tools: [],
      },
      {
        id: 'planner',
        member: 'planner',
        task: '拆解 B',
        status: 'queued',
        result: null,
        error: null,
        draft: true,
        tools: [],
      },
    ]
    state.agents = {
      data: {
        team: null,
        members: [
          {
            id: 'planner',
            session_id: 'm1',
            status: 'running',
            task_id: 'tt-OLD',
            progress: '正在执行 read_file',
            run_id: 'r-old',
            tool_calls: [],
          },
        ],
      },
      error: null,
    }
    render(<TeamView agents={twoDrafts} elapsedSecs={3} sessionId="s1" running />)
    // 两行各显示自己的任务首行，谁都不冒领那位成员的「此刻在做什么」
    expect(screen.queryByText('正在执行 read_file')).toBeNull()
    expect(screen.getByText('拆解 A')).toBeTruthy()
    expect(screen.getByText('拆解 B')).toBeTruthy()
  })
})
