import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { AgentRow, AgentsResponse } from '@/api/client'

/**
 * 「角色」分区的生命周期回归。
 *
 * 三条判据都来自「后端有、界面没有入口」这种不会让任何单测变红的缺口：
 * ① 非入口角色（reviewer / researcher）不能出现可点击的选择按钮；
 * ② 导入面板真的把 YAML 交给 `POST /api/agents/import`；
 * ③ 外部角色删除是两段式（第一次只展开确认，第二次才真的删）。
 */

const mocks = vi.hoisted(() => ({
  agents: vi.fn(),
  selectAgent: vi.fn(),
  agentBody: vi.fn(),
  importAgents: vi.fn(),
  exportAgent: vi.fn(),
  deleteAgent: vi.fn(),
}))

vi.mock('@/api/client', () => ({
  api: {
    agents: (...a: unknown[]) => mocks.agents(...a),
    selectAgent: (...a: unknown[]) => mocks.selectAgent(...a),
    agentBody: (...a: unknown[]) => mocks.agentBody(...a),
    importAgents: (...a: unknown[]) => mocks.importAgents(...a),
    exportAgent: (...a: unknown[]) => mocks.exportAgent(...a),
    deleteAgent: (...a: unknown[]) => mocks.deleteAgent(...a),
  },
}))

const { RoleSection } = await import('@/features/settings/sections/Role')

const AGENTS: AgentRow[] = [
  {
    id: 'coder',
    name: 'Coder',
    description: '默认执行者',
    groups: ['read', 'edit'],
    groups_declared: true,
    selectable: true,
    dispatchable: true,
    builtin: true,
    default: true,
  },
  {
    id: 'reviewer',
    name: '审查员',
    description: '只读复核',
    groups: ['read'],
    groups_declared: true,
    selectable: false,
    dispatchable: true,
    builtin: true,
  },
  {
    id: 'docs-writer',
    name: 'Docs Writer',
    description: '只写文档',
    groups: ['read', 'edit'],
    groups_declared: true,
    file_restrictions: [{ group: 'edit', regex: '\\.md$', description: '只改 Markdown' }],
    selectable: true,
    dispatchable: true,
    builtin: false,
    source: 'C:/data/Agents/docs-writer.yaml',
  },
  {
    id: 'orchestrator-like',
    name: '编排者',
    description: '只派活，不碰工作区',
    groups: [],
    groups_declared: true,
    allowed_mcp_servers: [],
    selectable: false,
    dispatchable: false,
    builtin: true,
  },
]

const RESPONSE: AgentsResponse = {
  root: 'C:/data/Agents',
  selected: 'coder',
  agents: AGENTS,
}

function renderSection() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <RoleSection />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.agents.mockResolvedValue(RESPONSE)
  mocks.importAgents.mockResolvedValue({ imported: ['docs-writer'], overwritten: [] })
  mocks.deleteAgent.mockResolvedValue({ deleted: 'docs-writer' })
})

describe('角色分区 · 生命周期', () => {
  it('非入口角色没有选择按钮，外部角色才有删除入口', async () => {
    renderSection()
    await waitFor(() => expect(screen.getByRole('button', { name: /Coder/ })).toBeTruthy())

    expect(screen.getByText('审查员')).toBeTruthy()
    expect(screen.getAllByText('子代理专用').length).toBeGreaterThanOrEqual(1)
    expect(screen.getByText('编辑受限')).toBeTruthy()
    expect(screen.getByText('无工作区工具')).toBeTruthy()
    expect(screen.getByText('无 MCP')).toBeTruthy()
    // 审查员那一行没有按钮承载它的名字（名字是 span），Coder 与外部角色才是按钮。
    expect(screen.queryByRole('button', { name: /审查员/ })).toBeNull()
    expect(screen.getAllByRole('button', { name: '删除' })).toHaveLength(1)
  })

  it('导入面板把 YAML 与覆盖开关交给后端', async () => {
    renderSection()
    await waitFor(() => expect(screen.getByRole('button', { name: /Coder/ })).toBeTruthy())

    fireEvent.click(screen.getByRole('button', { name: '导入 YAML' }))
    fireEvent.change(screen.getByLabelText('Zoo-Code 模式 YAML'), {
      target: { value: 'customModes:\n  - slug: docs-writer\n    name: Docs Writer\n' },
    })
    fireEvent.click(screen.getByRole('button', { name: '导入' }))

    await waitFor(() =>
      expect(mocks.importAgents).toHaveBeenCalledWith(
        'customModes:\n  - slug: docs-writer\n    name: Docs Writer\n',
        false,
      ),
    )
    expect((await screen.findByRole('status')).textContent).toContain('已导入 1 个新角色')
  })

  it('删除是两段式：第一次只确认，第二次才调用后端', async () => {
    renderSection()
    await waitFor(() => expect(screen.getByRole('button', { name: /Coder/ })).toBeTruthy())

    fireEvent.click(screen.getByRole('button', { name: '删除' }))
    expect(mocks.deleteAgent).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: '确认删除' })).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '确认删除' }))
    await waitFor(() => expect(mocks.deleteAgent).toHaveBeenCalledWith('docs-writer'))
  })
})
