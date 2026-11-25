import { describe, expect, it } from 'vitest'

import type { Goal } from '@/api/types'
import {
  canPause,
  canResume,
  formatDuration,
  formatHoursMinutesSeconds,
  formatTokens,
  goalElapsedSeconds,
  goalElapsedText,
  goalObjectiveShort,
  goalStatusLabel,
  goalTone,
  goalTurnsExhausted,
  goalUsageText,
  isGoalCommand,
} from './goalModel'

function goal(p: Partial<Goal> = {}): Goal {
  return {
    session_id: 's1',
    goal_id: 'g1',
    objective: '把 p95 降到 120ms',
    status: 'active',
    token_budget: null,
    tokens_used: 0,
    time_used_seconds: 0,
    max_turns: 20,
    turns_used: 0,
    run_seconds: 0,
    credits_budget: null,
    credits_used: 0,
    created_at: '2026-11-22T00:00:00Z',
    updated_at: '2026-11-22T00:00:00Z',
    ...p,
  }
}

describe('isGoalCommand：与后端 parse_command 同口径', () => {
  it('识别 /goal 与带参数的命令', () => {
    expect(isGoalCommand('/goal')).toBe(true)
    expect(isGoalCommand('  /goal pause')).toBe(true)
    expect(isGoalCommand('/goal 把 p95 降到 120ms')).toBe(true)
  })

  it('前缀后必须接空白：/goalkeeper 是普通消息', () => {
    // 反向对照：把判据改成 startsWith('/goal') → 本用例红。
    expect(isGoalCommand('/goalkeeper 进球')).toBe(false)
    expect(isGoalCommand('普通消息里的 /goal')).toBe(false)
  })
})

describe('状态文案与色相', () => {
  it('六个状态各有中文标签', () => {
    expect(goalStatusLabel('active')).toBe('进行中')
    expect(goalStatusLabel('paused')).toBe('已暂停')
    expect(goalStatusLabel('blocked')).toBe('已阻塞')
    expect(goalStatusLabel('usage_limited')).toBe('额度用尽')
    expect(goalStatusLabel('budget_limited')).toBe('预算用尽')
    expect(goalStatusLabel('complete')).toBe('已完成')
  })

  it('未知状态原样显示（不吞掉后端新增值）', () => {
    expect(goalStatusLabel('future_state')).toBe('future_state')
  })

  it('色相分档', () => {
    expect(goalTone('active')).toBe('active')
    expect(goalTone('budget_limited')).toBe('limited')
    expect(goalTone('complete')).toBe('done')
    expect(goalTone('blocked')).toBe('blocked')
  })
})

describe('按钮可用性', () => {
  it('只有 active 能暂停', () => {
    expect(canPause(goal({ status: 'active' }))).toBe(true)
    expect(canPause(goal({ status: 'paused' }))).toBe(false)
  })

  it('只有 paused / blocked 能恢复（Qoder activateAfterResume 的判据）', () => {
    // 反向对照：把 usage_limited / budget_limited 放回 canResume → 第二个断言红。
    for (const status of ['paused', 'blocked'] as const) {
      expect(canResume(goal({ status }))).toBe(true)
    }
    for (const status of ['usage_limited', 'budget_limited'] as const) {
      // 原文里这两种状态也走 activateAfterResume，但返回 false → 「No paused goal to resume.」。
      expect(canResume(goal({ status }))).toBe(false)
    }
    expect(canResume(goal({ status: 'active' }))).toBe(false)
    expect(canResume(goal({ status: 'complete' }))).toBe(false)
  })
})

describe('读数格式化', () => {
  it('token 紧凑化', () => {
    expect(formatTokens(0)).toBe('0')
    expect(formatTokens(999)).toBe('999')
    expect(formatTokens(1_200)).toBe('1.2k')
    expect(formatTokens(1_000)).toBe('1k')
    expect(formatTokens(3_400_000)).toBe('3.4m')
  })

  it('耗时紧凑化', () => {
    expect(formatDuration(45)).toBe('45s')
    expect(formatDuration(12 * 60)).toBe('12m')
    expect(formatDuration(80 * 60)).toBe('1h 20m')
    expect(formatDuration(2 * 86400 + 3 * 3600)).toBe('2d 3h')
  })

  it('用量读数：轮次在前，无预算时不写分母', () => {
    // 反向对照：把 `token_budget == null` 也拼成 `/ ∞` → 本用例红。
    expect(
      goalUsageText(goal({ turns_used: 1, max_turns: 20, tokens_used: 1200, time_used_seconds: 720 })),
    ).toBe('1/20 轮 · 已用 1.2k tokens · 12m')
    expect(
      goalUsageText(
        goal({
          turns_used: 7,
          max_turns: 10,
          tokens_used: 1200,
          token_budget: 50_000,
          time_used_seconds: 720,
        }),
      ),
    ).toBe('7/10 轮 · 已用 1.2k / 50k tokens · 12m')
  })

  it('轮次上限 -1 显示「不限」，且永不触顶', () => {
    const g = goal({ turns_used: 42, max_turns: -1 })
    expect(goalUsageText(g)).toBe('42/不限 轮 · 已用 0 tokens')
    expect(goalTurnsExhausted(g)).toBe(false)
    expect(goalTurnsExhausted(goal({ turns_used: 20, max_turns: 20 }))).toBe(true)
    expect(goalTurnsExhausted(goal({ turns_used: 19, max_turns: 20 }))).toBe(false)
  })

  it('目标正文压成一行并在超长时截断', () => {
    expect(goalObjectiveShort(goal({ objective: 'a\n\n  b   c' }))).toBe('a b c')
    const long = 'x'.repeat(100)
    const short = goalObjectiveShort(goal({ objective: long }), 20)
    expect(short.length).toBe(20)
    expect(short.endsWith('…')).toBe(true)
  })
})

describe('目标条耗时（Qoder WMt/GMt/KMt/YMt）', () => {
  const t0 = Date.parse('2026-11-26T00:00:00Z')
  // 反向对照：把 goalElapsedSeconds 的 `base + (now - from)` 改成只返回 base →
  // 「active 每秒在走」那条红；把 paused 回退里的 `updated - created` 改成 `now - created`
  // → 「paused 停在 updatedAt」那条红；把 formatHoursMinutesSeconds 改回 formatDuration
  // → 「不进位成天 / 恒带小时」那两条红。
  it('active：已结算段 + 从 lastResumedAt 起算的当前段', () => {
    const g: Parameters<typeof goalElapsedSeconds>[0] = {
      status: 'active',
      created_at: '2026-11-26T00:00:00Z',
      updated_at: '2026-11-26T00:00:00Z',
      active_elapsed_seconds: 720,
      last_resumed_at: '2026-11-26T00:10:00Z',
    }
    expect(goalElapsedSeconds(g, t0 + 600_000 + 30_000)).toBe(720 + 30)
    // 没有 lastResumedAt 时退回 createdAt（原文 `CZ(e.lastResumedAt) ?? CZ(e.createdAt)`）。
    expect(goalElapsedSeconds({ ...g, last_resumed_at: null }, t0 + 45_500)).toBe(720 + 45)
    expect(goalElapsedText(g, t0 + 600_000 + 30_000)).toBe('0:12:30')
  })

  it('paused 且没有 activeElapsedMs：updatedAt - createdAt；带了就用它', () => {
    const g: Parameters<typeof goalElapsedSeconds>[0] = {
      status: 'paused',
      created_at: '2026-11-26T00:00:00Z',
      updated_at: '2026-11-26T00:07:00Z',
    }
    expect(goalElapsedSeconds(g, t0 + 3_600_000)).toBe(420)
    expect(goalElapsedSeconds(g, t0 + 10_000)).toBe(420)
    expect(goalElapsedSeconds({ ...g, active_elapsed_seconds: 60 }, t0 + 3_600_000)).toBe(60)
  })

  it('其它状态（blocked/complete/…）只用 activeElapsedMs，缺省为 0', () => {
    const g: Parameters<typeof goalElapsedSeconds>[0] = { status: 'blocked', created_at: '2026-11-26T00:00:00Z', updated_at: '2026-11-26T00:07:00Z' }
    expect(goalElapsedSeconds(g, t0 + 3_600_000)).toBe(0)
    expect(goalElapsedSeconds({ ...g, active_elapsed_seconds: 90 }, t0 + 3_600_000)).toBe(90)
  })

  it('三段式读数恒带小时，不进位成天', () => {
    expect(formatHoursMinutesSeconds(7)).toBe('0:0:7')
    expect(formatHoursMinutesSeconds(12 * 60 + 5)).toBe('0:12:5')
    expect(formatHoursMinutesSeconds(2 * 86400 + 3 * 3600)).toBe('51:0:0')
  })
})
