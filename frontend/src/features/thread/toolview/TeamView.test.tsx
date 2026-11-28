/**
 * 委派卡片的**三层**：折叠行（由 `ToolCard` 画）/ 成员列表 / 每条成员的流水与结论。
 *
 * 钉三件事：
 * 1. 第 2 层把每位成员都列出来（不是只列一个「进行中」）；
 * 2. 第 3 层默认收起，点开后能看到**它调用过哪些工具**与结论；
 * 3. 成员还在跑时用轮询（`/api/sessions/:id/agents`）覆盖成更新的流水——
 *    否则「实时」只在结果返回那一刻才有，用户看一整段时间都是空列表。
 *
 * 反向对照：把 `AgentRow` 里的 `{open ? …}` 删掉 → 第 3 层断言红（点开也没有流水）；
 * 把 `merged` 里的 `tools: tools ?? a.tools` 删掉 → 「轮询覆盖」断言红。
 */
import { render, screen, fireEvent } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamView } from './TeamView'

const state = {
  agents: { data: undefined as unknown, error: null as unknown },
}

vi.mock('@/state/query', () => ({
  useSessionAgents: (_id: string | null, enabled = true) => {
    if (!enabled) return { data: undefined, error: null }
    return state.agents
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
})