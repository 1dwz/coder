/**
 * 协作开关：直接执行（Worker）↔ 编排执行（Orchestrator）。
 *
 * 钉住：没有 Orchestrator 时不渲染；选中项来自后端；锁定时不可切。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { TeamSwitcher } from './TeamSwitcher'

const AGENTS = [
  { id: 'worker', name: 'Worker', description: '', when_use: '', selectable: true, builtin: true, source: null, default: true },
  { id: 'orchestrator', name: 'Orchestrator', description: '', when_use: '', selectable: true, builtin: true, source: null, default: false },
]

const state = { agents: { data: undefined as unknown, error: null as unknown } }
vi.mock('@/state/query', () => ({ useAgents: () => state.agents }))
const selectSpy = vi.fn(async (_id: string, _sid?: string | null) => ({ selected: 'worker' }))
vi.mock('@/state/actions', () => ({
  useAgentActions: () => ({ select: (id: string, sid?: string | null) => selectSpy(id, sid) }),
}))
vi.mock('@/state/notify', () => ({ useNotice: () => vi.fn() }))

function renderSwitcher(props: { sessionId?: string | null; disabled?: boolean } = {}) {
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
    state.agents = { data: undefined, error: null }
  })

  it('没有编排角色时不渲染', () => {
    state.agents = { data: { root: '', selected: 'worker', agents: [AGENTS[0]] }, error: null }
    const { container } = renderSwitcher()
    expect(container.innerHTML).toBe('')
  })

  it('显示直接执行并可切到编排执行', async () => {
    state.agents = { data: { root: '', selected: 'worker', agents: AGENTS }, error: null }
    renderSwitcher({ sessionId: 's1' })
    expect(screen.getByText('直接执行')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '协作' }))
    fireEvent.click(screen.getByRole('option', { name: /编排执行/ }))
    await waitFor(() => expect(selectSpy).toHaveBeenCalledWith('orchestrator', 's1'))
  })

  it('锁定后不可切', () => {
    state.agents = {
      data: { root: '', selected: 'orchestrator', locked: true, agents: AGENTS },
      error: null,
    }
    renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: '协作' }) as HTMLButtonElement).disabled).toBe(true)
  })
})
