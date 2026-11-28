import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { RoleSwitcher } from './RoleSwitcher'

/**
 * 输入区角色切换器（`/api/agents`）。
 *
 * 钉住的事：
 * - 没数据时**完全不渲染**（冷启动不闪一个错误的角色名）；
 * - 只展示 `selectable` 的角色（Task-Acceptance 不得成为主代理选项）；
 * - 锁定由后端 `locked` 回答，置灰后不可点；
 * - 切换只发一次正确请求，失败必须留痕。
 */

const AGENTS = [
  { id: 'worker', name: 'Worker', description: '执行者', when_use: '默认选择', selectable: true, builtin: true, source: null, default: true },
  { id: 'orchestrator', name: 'Orchestrator', description: '编排者', when_use: '分析再规划时', selectable: true, builtin: true, source: null, default: false },
  { id: 'task-acceptance', name: 'Task-Acceptance', description: '验收者', when_use: '实现完成后', selectable: false, builtin: true, source: null, default: false },
]

const state = { agents: { data: undefined as unknown, error: null as unknown } }

vi.mock('@/state/query', () => ({ useAgents: () => state.agents }))

const selectSpy = vi.fn(async (_id: string, _sessionId?: string | null) => ({ selected: 'worker' }))
vi.mock('@/state/actions', () => ({
  useAgentActions: () => ({ select: (id: string, sid?: string | null) => selectSpy(id, sid) }),
}))
const notifyError = vi.fn()
vi.mock('@/state/notify', () => ({ useNotice: () => notifyError }))

function renderSwitcher(props: { disabled?: boolean; sessionId?: string | null } = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <RoleSwitcher {...props} />
    </QueryClientProvider>,
  )
}

describe('RoleSwitcher', () => {
  beforeEach(() => {
    selectSpy.mockClear()
    notifyError.mockClear()
    state.agents = { data: undefined, error: null }
  })
  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('首帧无数据时不渲染', () => {
    const { container } = renderSwitcher()
    expect(container.innerHTML).toBe('')
  })

  it('展示当前默认角色并只列可选角色', () => {
    state.agents = {
      data: { root: 'C:/data/Agents', selected: 'worker', agents: AGENTS },
      error: null,
    }
    renderSwitcher()
    expect(screen.getByText('Worker')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '角色' }))
    const opts = screen.getAllByRole('option').map((o) => o.getAttribute('data-value'))
    expect(opts).toEqual(['worker', 'orchestrator'])
    expect(opts).not.toContain('task-acceptance')
  })

  it('会话绑定与全局默认不同时显示会话绑定（后端 null 也不回落全局）', () => {
    state.agents = {
      data: {
        root: '',
        selected: 'worker',
        session_selected: 'orchestrator',
        locked: false,
        agents: AGENTS,
      },
      error: null,
    }
    const first = renderSwitcher({ sessionId: 's1' })
    expect(screen.getByRole('button', { name: '角色' }).textContent).toContain('Orchestrator')
    first.unmount()
  })

  it('后端说本会话没有绑定（null）时不显示全局默认', () => {
    state.agents = {
      data: { root: '', selected: 'orchestrator', session_selected: null, agents: AGENTS },
      error: null,
    }
    renderSwitcher({ sessionId: 's2' })
    expect(screen.getByRole('button', { name: '角色' }).textContent).not.toContain('Orchestrator')
  })

  it('触发器旁用一行标注执行模式（替代已删除的协作选择器）', () => {
    state.agents = {
      data: { root: '', selected: 'worker', agents: AGENTS },
      error: null,
    }
    const first = renderSwitcher()
    expect(screen.getByText('直接执行')).toBeTruthy()
    first.unmount()
    document.body.innerHTML = ''
    state.agents = {
      data: { root: '', selected: 'orchestrator', agents: AGENTS },
      error: null,
    }
    renderSwitcher()
    expect(screen.getByText('编排')).toBeTruthy()
  })

  it('标题区分本会话角色与全局默认', () => {
    state.agents = {
      data: { root: '', selected: 'worker', agents: AGENTS },
      error: null,
    }
    const first = renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: '角色' }) as HTMLButtonElement).title).toContain(
      '本会话的角色',
    )
    first.unmount()
    document.body.innerHTML = ''
    renderSwitcher()
    expect((screen.getByRole('button', { name: '角色' }) as HTMLButtonElement).title).toContain(
      '新会话的默认角色',
    )
  })

  it('切换调用 action 并带上会话 id', async () => {
    state.agents = {
      data: { root: '', selected: 'worker', agents: AGENTS },
      error: null,
    }
    renderSwitcher({ sessionId: 's1' })
    fireEvent.click(screen.getByRole('button', { name: '角色' }))
    fireEvent.click(screen.getByRole('option', { name: /^Orchestrator/ }))
    await waitFor(() => expect(selectSpy).toHaveBeenCalledTimes(1))
    expect(selectSpy).toHaveBeenCalledWith('orchestrator', 's1')
  })

  it('锁定时置灰且点击不触发切换', () => {
    state.agents = {
      data: { root: '', selected: 'orchestrator', locked: true, agents: AGENTS },
      error: null,
    }
    renderSwitcher({ sessionId: 's1' })
    const trigger = screen.getByRole('button', { name: '角色' })
    expect((trigger as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(trigger)
    expect(selectSpy).not.toHaveBeenCalled()
  })

  it('失败时提示用户', async () => {
    state.agents = {
      data: { root: '', selected: 'worker', agents: AGENTS },
      error: null,
    }
    selectSpy.mockRejectedValueOnce(new Error('409 conflict'))
    renderSwitcher()
    fireEvent.click(screen.getByRole('button', { name: '角色' }))
    fireEvent.click(screen.getByRole('option', { name: /^Orchestrator/ }))
    await waitFor(() => expect(notifyError).toHaveBeenCalled())
    expect(String(notifyError.mock.calls[0]![0])).toContain('切换角色失败')
  })
})
