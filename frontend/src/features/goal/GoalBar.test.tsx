import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { Goal } from '@/api/types'
import { queryKeys } from '@/state/query'

import { GoalBar } from './GoalBar'

function goal(p: Partial<Goal> = {}): Goal {
  return {
    session_id: 's1',
    goal_id: 'g1',
    objective: '把 p95 降到 120ms',
    status: 'active',
    token_budget: 50_000,
    tokens_used: 1_200,
    time_used_seconds: 720,
    max_turns: 20,
    turns_used: 1,
    run_seconds: 720,
    credits_budget: null,
    credits_used: 0,
    created_at: '2026-11-22T00:00:00Z',
    updated_at: '2026-11-22T00:00:00Z',
    ...p,
  }
}

function renderWith(value: { goal: Goal | null }) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.goal('s1'), value)
  return render(
    <QueryClientProvider client={qc}>
      <GoalBar sessionId="s1" />
    </QueryClientProvider>,
  )
}

describe('目标条', () => {
  it('没有目标时什么都不渲染（不占高度）', () => {
    // 反向对照：去掉 `if (!goal) return null` → 条会出现，本用例红。
    const { container } = renderWith({ goal: null })
    expect(container.querySelector('[data-testid="goal-bar"]')).toBeNull()
  })

  it('进行中：正文、轮次/用量、暂停与清除；没有恢复', () => {
    renderWith({ goal: goal() })
    expect(screen.getByTestId('goal-bar')).toBeTruthy()
    expect(screen.getByText('把 p95 降到 120ms')).toBeTruthy()
    expect(screen.getByText(/^目标 · 进行中 · /)).toBeTruthy()
    expect(screen.getByText('1/20 轮 · 已用 1.2k / 50k tokens · 12m')).toBeTruthy()
    expect(screen.getByRole('button', { name: '暂停' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: '恢复' })).toBeNull()
  })

  it('预算用尽：显示原因；只给清除（原文不接受恢复这种状态）', () => {
    // 反向对照：把 canResume 改回包含 budget_limited → 本用例红。
    renderWith({ goal: goal({ status: 'budget_limited' }) })
    expect(screen.getByText(/^目标 · 预算用尽 · /)).toBeTruthy()
    expect(screen.queryByRole('button', { name: '恢复' })).toBeNull()
    expect(screen.queryByRole('button', { name: '暂停' })).toBeNull()
    expect(screen.getByRole('button', { name: '清除' })).toBeTruthy()
  })

  it('因触顶自动暂停：说明为何停下，并给出恢复（续轮）', () => {
    renderWith({ goal: goal({ status: 'paused', turns_used: 20, max_turns: 20 }) })
    expect(screen.getByText(/^目标 · 已暂停 · /)).toBeTruthy()
    expect(screen.getByText('20/20 轮 · 已用 1.2k / 50k tokens · 12m')).toBeTruthy()
    expect(screen.getByRole('button', { name: '恢复' })).toBeTruthy()
  })

  it('已完成：不再提供暂停/恢复，只保留清除', () => {
    renderWith({ goal: goal({ status: 'complete', token_budget: null }) })
    expect(screen.getByText(/^目标 · 已完成 · /)).toBeTruthy()
    expect(screen.queryByRole('button', { name: '暂停' })).toBeNull()
    expect(screen.queryByRole('button', { name: '恢复' })).toBeNull()
    expect(screen.getByRole('button', { name: '清除' })).toBeTruthy()
  })
})
