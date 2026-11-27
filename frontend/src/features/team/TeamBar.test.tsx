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
import { render, screen } from '@testing-library/react'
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
})
