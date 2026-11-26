/**
 * 会话顶部的团队名册条。
 *
 * 钉三件事：
 * - **非团队会话不占高度**（`team: null` → 不渲染）；
 * - **成员状态按后端给的字面量映射**，不自己算（queued 黄、running 高亮、idle 灰）；
 * - **团队被删时如实显示「已不存在」**而不是悄悄消失。
 *
 * 反向对照：把 `if (!data || !data.team) return null` 改成渲染空条 → 「非团队不占高度」红。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamBar } from './TeamBar'

const state = {
  sessionTeam: { data: undefined as unknown, error: null as unknown },
}

vi.mock('@/state/query', () => ({
  useSessionTeam: () => state.sessionTeam,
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
  id: '设计工作流',
  lead: '主控',
  description: '',
  members: [
    { id: '主控', role: '', instructions: '', effective_role: '队长', is_lead: true, agent_exists: true },
    { id: '编程专家', role: '', instructions: '', effective_role: '写代码', is_lead: false, agent_exists: true },
    { id: '审查专家', role: '', instructions: '', effective_role: '审查', is_lead: false, agent_exists: true },
  ],
}

describe('TeamBar', () => {
  beforeEach(() => {
    state.sessionTeam = { data: undefined, error: null }
  })

  it('非团队会话不占高度', () => {
    state.sessionTeam = { data: { team: null, members: [], tasks: [] }, error: null }
    const { container } = renderBar()
    expect(container.querySelector('[data-testid=team-bar]')).toBeNull()
  })

  it('按后端状态渲染成员并计数', () => {
    state.sessionTeam = {
      data: {
        team: TEAM,
        is_lead: true,
        members: [
          { id: '编程专家', session_id: 'm1', status: 'running', task_id: 't1' },
          { id: '审查专家', session_id: 'm2', status: 'queued', task_id: 't2' },
        ],
        tasks: [
          { id: 't1', member: '编程专家', status: 'running', task: '', result: null, error: null, created_at: '', updated_at: '' },
          { id: 't2', member: '审查专家', status: 'queued', task: '', result: null, error: null, created_at: '', updated_at: '' },
        ],
      },
      error: null,
    }
    renderBar()
    const bar = screen.getByTestId('team-bar')
    expect(bar.textContent).toContain('设计工作流')
    expect(bar.textContent).toContain('进行中 1')
    expect(bar.textContent).toContain('排队 1')
    expect(bar.textContent).toContain('♛ 主控')
    const coder = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('编程专家'))!
    expect(coder.className).toContain('is-running')
    const reviewer = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('审查专家'))!
    expect(reviewer.className).toContain('is-queued')
    const lead = Array.from(bar.querySelectorAll('.f-team__member')).find((e) => e.textContent?.includes('主控'))!
    expect(lead.className).toContain('is-idle')
  })

  it('团队被删时如实显示而不是消失', () => {
    state.sessionTeam = {
      data: { team: null, missing: '设计工作流', error: '团队 `设计工作流` 已不存在', members: [], tasks: [] },
      error: null,
    }
    renderBar()
    const bar = screen.getByTestId('team-bar')
    expect(bar.className).toContain('f-team--broken')
    expect(bar.textContent).toContain('已不存在')
  })
})
