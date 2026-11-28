/**
 * 会话顶部的编排名册条。
 *
 * 钉三件事：
 * - **非编排会话不占高度**（`team: null` → 不渲染）；
 * - **成员状态按后端给的字面量映射**，不自己算（queued 黄、running 高亮、idle 灰）；
 * - **名册不可用时如实显示**而不是悄悄消失。
 *
 * 反向对照：把 `if (!data || !data.team) return null` 改成渲染空条 → 「非编排不占高度」红。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamBar } from './TeamBar'

const state = {
  sessionAgents: { data: undefined as unknown, error: null as unknown },
}

vi.mock('@/state/query', () => ({
  useSessionAgents: () => state.sessionAgents,
}))

function renderBar() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <TeamBar sessionId="s1" />
    </QueryClientProvider>,
  )
}

const TEAM = {
  id: 'orchestrator',
  lead: 'orchestrator',
  description: '',
  members: [
    { id: 'orchestrator', role: '', instructions: '', effective_role: '编排', is_lead: true, agent_exists: true, builtin: true },
    { id: 'worker', role: '', instructions: '', effective_role: '写代码', is_lead: false, agent_exists: true, builtin: true },
    { id: 'task-acceptance', role: '', instructions: '', effective_role: '验收', is_lead: false, agent_exists: true, builtin: true },
  ],
}

describe('TeamBar', () => {
  beforeEach(() => {
    state.sessionAgents = { data: undefined, error: null }
  })

  it('非团队会话不占高度', () => {
    state.sessionAgents = { data: { team: null, members: [], tasks: [] }, error: null }
    const { container } = renderBar()
    expect(container.querySelector('[data-testid=team-bar]')).toBeNull()
  })

  it('按后端状态渲染成员并计数', () => {
    state.sessionAgents = {
      data: {
        team: TEAM,
        is_lead: true,
        members: [
          { id: 'worker', session_id: 'm1', status: 'running', task_id: 't1' },
          { id: 'task-acceptance', session_id: 'm2', status: 'queued', task_id: 't2' },
        ],
        tasks: [
          { id: 't1', member: 'worker', status: 'running', task: '', result: null, error: null, created_at: '', updated_at: '' },
          { id: 't2', member: 'task-acceptance', status: 'queued', task: '', result: null, error: null, created_at: '', updated_at: '' },
        ],
      },
      error: null,
    }
    renderBar()
    const bar = screen.getByTestId('team-bar')
    expect(bar.textContent).toContain('orchestrator')
    expect(bar.textContent).toContain('进行中 1')
    expect(bar.textContent).toContain('排队 1')
    expect(bar.textContent).toContain('♛ orchestrator')
    const coder = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('worker'))!
    expect(coder.className).toContain('is-running')
    const reviewer = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('task-acceptance'))!
    expect(reviewer.className).toContain('is-queued')
    const lead = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('orchestrator'))!
    expect(lead.className).toContain('is-idle')
  })

  it('团队被删时如实显示而不是消失', () => {
    state.sessionAgents = {
      data: { team: null, missing: 'orchestrator', error: '团队 `orchestrator` 已不存在', members: [], tasks: [] },
      error: null,
    }
    renderBar()
    const bar = screen.getByTestId('team-bar')
    expect(bar.className).toContain('f-team--broken')
    expect(bar.textContent).toContain('已不存在')
  })

  /**
   * 车道面板：展开后必须显示「在做什么 + 跑了多久」。
   *
   * 为什么钉这条：队长在 `team_wait_tasks` 里阻塞时自身没有事件可发，成员的过程在
   * **另一条会话**的 run 里，前端只订阅当前会话一条流——结构上看不到。旧版名册条只有
   * `idle/queued/running` 三个字，用户分不清成员是在干活还是卡死（2026-11-28 操作者报
   * 「结果都出来了还在等」）。
   *
   * 反向对照：把 `{open ? <div data-testid="team-lanes">…` 删掉 → 本用例红；
   * 把 `m.progress` 换成固定文案 → 「显示进度摘要」红。
   */
  it('展开车道后显示成员进度与已跑时长', () => {
    const started = new Date(Date.now() - 65_000).toISOString()
    state.sessionAgents = {
      data: {
        team: TEAM,
        is_lead: true,
        members: [
          {
            id: 'worker',
            session_id: 'm1',
            status: 'running',
            task_id: 't1',
            progress: '正在执行 run_command',
            progress_at: new Date(Date.now() - 3_000).toISOString(),
            since: started,
          },
        ],
        tasks: [
          {
            id: 't1',
            member: 'worker',
            status: 'running',
            task: '## 队长派给你的任务\n把测试跑通',
            result: null,
            error: null,
            progress: '正在执行 run_command',
            created_at: started,
            updated_at: started,
          },
        ],
        counts: { running: 1, queued: 0 },
      },
      error: null,
    }
    renderBar()
    // 折叠态不占高度：面板还没渲染
    expect(screen.queryByTestId('team-lanes')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: '车道' }))
    const lanes = screen.getByTestId('team-lanes')
    expect(lanes.textContent).toContain('正在执行 run_command')
    // 已跑时长由 `since` 算出：65 秒 → 1m（不挂计时器，渲染时算一次）
    expect(lanes.textContent).toContain('已跑 1m')
    expect(lanes.textContent).toContain('上报 3s前')
  })

  /**
   * 工具流水：展开车道后必须能看到「这个成员动了哪些工具」，且状态如实（跑中 / 成功 / 失败）。
   *
   * 为什么钉这条：`progress` 那一列只有一句「正在执行 X」，用户仍然不知道子代理到底调了
   * 什么——「子代理执行完全不透明」正是这条面板要解决的第一件事。这条流水完全由服务端
   * 投影（`tool_calls`），前端只渲染，所以断言的是「后端给的三条各自出现在该成员的车道里」。
   *
   * 反向对照：把 `m.tool_calls && …` 那段 JSX 删掉 → 本用例红；
   * 把 `toolTone` 的 `fail` 分支去掉 → `is-fail` 断言红（状态被压成成功）。
   */
  it('展开车道后显示成员最近调用过的工具与状态', () => {
    const started = new Date(Date.now() - 10_000).toISOString()
    state.sessionAgents = {
      data: {
        team: TEAM,
        is_lead: true,
        members: [
          {
            id: 'worker',
            session_id: 'm1',
            status: 'running',
            task_id: 't1',
            progress: '`worker` · 正在执行 run_command',
            progress_at: started,
            since: started,
            run_id: 'r1',
            tool_calls: [
              { tool: 'read_file', view: 'read_file', target: 'crates/app/src/agent/mod.rs', state: 'ok', elapsed_ms: 8 },
              { tool: 'run_command', view: 'run_command', target: 'cargo test -p app --lib', state: 'fail', elapsed_ms: 1200 },
              { tool: 'edit_file', view: 'edit_file', target: 'frontend/src/features/team/TeamBar.tsx', state: 'running', elapsed_ms: null },
            ],
          },
        ],
        tasks: [
          {
            id: 't1',
            member: 'worker',
            status: 'running',
            task: '把测试跑通',
            result: null,
            error: null,
            created_at: started,
            updated_at: started,
          },
        ],
        counts: { running: 1, queued: 0 },
      },
      error: null,
    }
    renderBar()
    // 折叠态不显示流水（面板不占高度）
    expect(screen.queryByTestId('member-tools-worker')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: '车道' }))
    const tools = screen.getByTestId('member-tools-worker')
    expect(tools.getAttribute('data-run')).toBe('r1')
    const items = Array.from(tools.querySelectorAll('.f-team__tool'))
    expect(items).toHaveLength(3)
    // 顺序就是服务端给的顺序（= 发生顺序），前端不重排
    expect(items[0]!.textContent).toContain('read_file')
    expect(items[0]!.textContent).toContain('crates/app/src/agent/mod.rs')
    expect(items[0]!.className).toContain('is-ok')
    expect(items[1]!.className).toContain('is-fail')
    expect(items[1]!.textContent).toContain('1.2s')
    expect(items[2]!.className).toContain('is-run')
  })

  it('没有进度时回落到任务正文而不是空白', () => {
    state.sessionAgents = {
      data: {
        team: TEAM,
        is_lead: true,
        members: [{ id: 'worker', session_id: 'm1', status: 'running', task_id: 't1', progress: null }],
        tasks: [
          {
            id: 't1',
            member: 'worker',
            status: 'running',
            task: '## 队长派给你的任务\n把测试跑通',
            result: null,
            error: null,
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString(),
          },
        ],
        counts: { running: 1, queued: 0 },
      },
      error: null,
    }
    renderBar()
    fireEvent.click(screen.getByRole('button', { name: '车道' }))
    // 任务书的第一行是标题（`##`），跳过它取第一条正文
    expect(screen.getByTestId('team-lanes').textContent).toContain('把测试跑通')
  })
})
