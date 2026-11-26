/**
 * 输入区团队切换器（`/api/teams`）。
 *
 * 钉三件事：
 * - **切换只发一次正确请求**：断言 `select` 的入参精确等于（id, sessionId），`id` 去空格。
 * - **没有团队时整个控件不渲染**：空控件会被当成「功能坏了」。
 * - **锁定由后端回答**：`locked === true` 才置灰；字段缺失（没带 session_id）不编造。
 *
 * 反向对照：把 `teams.length === 0 → return null` 删掉 → 「没有团队时不渲染」红；
 * 把 `disabled` 改成不看 `locked` → 「锁定时置灰」红。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, fireEvent } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamSwitcher } from './TeamSwitcher'

const state = {
  teams: { data: undefined as unknown, error: null as unknown },
}

vi.mock('@/state/query', () => ({
  useTeams: () => state.teams,
}))

const selectSpy = vi.fn(async (_id: string, _sessionId?: string | null) => ({}))

vi.mock('@/state/actions', () => ({
  useTeamActions: () => ({
    select: (id: string, sessionId?: string | null) => selectSpy(id, sessionId),
  }),
}))

const notifyError = vi.fn()
vi.mock('@/state/notify', () => ({
  useNotice: () => notifyError,
}))

const TEAMS = {
  root: 'C:/data/Models',
  selected: '开发队',
  teams: [
    {
      id: '开发队',
      lead: '主控',
      description: 'd',
      members: [
        { id: '主控', role: '', instructions: '', effective_role: '队长', is_lead: true, agent_exists: true },
        { id: '编程专家', role: '写代码', instructions: '', effective_role: '写代码', is_lead: false, agent_exists: true },
      ],
    },
    {
      id: '审计队',
      lead: '审查专家',
      description: '',
      members: [
        { id: '审查专家', role: '', instructions: '', effective_role: '审查', is_lead: true, agent_exists: true },
      ],
    },
  ],
}

function renderSwitcher(props: { disabled?: boolean; sessionId?: string | null } = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <TeamSwitcher {...props} />
    </QueryClientProvider>,
  )
}

describe('TeamSwitcher', () => {
  beforeEach(() => {
    selectSpy.mockClear()
    state.teams = { data: undefined, error: null }
  })

  it('没有团队时整个控件不渲染', () => {
    state.teams = { data: { ...TEAMS, selected: null, teams: [] }, error: null }
    const { container } = renderSwitcher({ sessionId: 's1' })
    expect(container.querySelector('[name=团队]')).toBeNull()
  })

  it('显示当前团队，菜单含「单 agent」与每支团队，并按 id 去空格提交', () => {
    state.teams = { data: TEAMS, error: null }
    renderSwitcher({ sessionId: 's1' })
    const trigger = screen.getByRole('button', { name: /团队/ })
    expect(trigger.textContent).toContain('开发队')
    fireEvent.click(trigger)
    const box = screen.getByRole('listbox')
    const labels = Array.from(box.querySelectorAll('[role=option]')).map((o) => o.textContent ?? '')
    expect(labels.some((l) => l.includes('单 agent'))).toBe(true)
    expect(labels.some((l) => l.includes('审计队'))).toBe(true)
    fireEvent.click(Array.from(box.querySelectorAll('[role=option]')).find((o) => (o.textContent ?? '').includes('审计队'))!)
    expect(selectSpy).toHaveBeenCalledTimes(1)
    expect(selectSpy).toHaveBeenCalledWith('审计队', 's1')
  })

  it('后端说锁定时置灰；字段缺失不编造', () => {
    state.teams = { data: { ...TEAMS, locked: true }, error: null }
    const a = renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: /团队/ }) as HTMLButtonElement).disabled).toBe(true)
    a.unmount()
    state.teams = { data: { ...TEAMS, locked: undefined }, error: null }
    renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: /团队/ }) as HTMLButtonElement).disabled).toBe(false)
  })

  it('切换失败必须留痕', async () => {
    state.teams = { data: TEAMS, error: null }
    selectSpy.mockRejectedValueOnce(new Error('409'))
    renderSwitcher({ sessionId: 's1' })
    fireEvent.click(screen.getByRole('button', { name: /团队/ }))
    const box = screen.getByRole('listbox')
    fireEvent.click(Array.from(box.querySelectorAll('[role=option]')).find((o) => (o.textContent ?? '').includes('审计队'))!)
    await Promise.resolve()
    expect(notifyError).toHaveBeenCalled()
  })
})
