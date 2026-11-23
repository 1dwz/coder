import type { Goal, GoalStatus } from '@/api/types'

/**
 * 目标条（`/goal`）的纯判据：命令识别、状态文案、用量/耗时格式化。
 *
 * 全部是**纯函数**（ADR-05 同一取向）：组件只负责摆放与交互，判断住在这里才能被
 * 单测钉住。特别是不在本文件里读 Query 或调用 api——那会让「文案」与「数据获取」
 * 的失败面缠在一起。
 */

/** `/goal` 命令词（与后端 `goal::parse_command` 同源）。 */
export const GOAL_COMMAND = '/goal'

/**
 * 输入是不是一条 `/goal` 命令。
 *
 * 判据与后端逐字一致：`/goal` 之后必须是空白或输入结束——`/goalkeeper` 是普通消息。
 * 前端用它决定「发给目标端点还是走普通发送」，后端仍会再判一次（旧客户端/直连 API）。
 */
export function isGoalCommand(text: string): boolean {
  const s = text.trimStart()
  if (!s.startsWith(GOAL_COMMAND)) return false
  const rest = s.slice(GOAL_COMMAND.length)
  return rest.length === 0 || /^\s/.test(rest)
}

/** 状态 → 人读标签。未知状态按原样显示（不吞掉后端新增的值）。 */
export function goalStatusLabel(status: GoalStatus | string): string {
  switch (status) {
    case 'active':
      return '进行中'
    case 'paused':
      return '已暂停'
    case 'blocked':
      return '已阻塞'
    case 'usage_limited':
      return '额度用尽'
    case 'budget_limited':
      return '预算用尽'
    case 'complete':
      return '已完成'
    default:
      return String(status)
  }
}

/** 状态 → 色相档（决定目标条左侧语义条的颜色）。 */
export function goalTone(status: GoalStatus | string): 'active' | 'paused' | 'limited' | 'done' | 'blocked' {
  switch (status) {
    case 'active':
      return 'active'
    case 'paused':
      return 'paused'
    case 'usage_limited':
    case 'budget_limited':
      return 'limited'
    case 'complete':
      return 'done'
    case 'blocked':
      return 'blocked'
    default:
      return 'paused'
  }
}

/** 是否允许「暂停」（只有进行中的目标）。 */
export function canPause(goal: Goal): boolean {
  return goal.status === 'active'
}

/** 是否允许「恢复」（停下的目标都能恢复；预算耗尽时后端会按预算重新判定）。 */
export function canResume(goal: Goal): boolean {
  return (
    goal.status === 'paused' ||
    goal.status === 'blocked' ||
    goal.status === 'usage_limited' ||
    goal.status === 'budget_limited'
  )
}

/** 紧凑 token 数：`999` / `1.2k` / `3.4m`（目标条放不下完整数字，底栏另有精确读数）。 */
export function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '0'
  if (n < 1_000) return String(Math.round(n))
  if (n < 1_000_000) return `${trimZero((n / 1_000).toFixed(1))}k`
  return `${trimZero((n / 1_000_000).toFixed(1))}m`
}

/** 紧凑耗时：`45s` / `12m` / `1h 20m` / `2d 3h`。 */
export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '0s'
  const s = Math.floor(seconds)
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m`
  const h = Math.floor(m / 60)
  if (h < 24) return `${h}h ${m % 60}m`
  return `${Math.floor(h / 24)}d ${h % 24}h`
}

/**
 * 目标条的用量读数：`已用 1.2k / 50k · 12m`。
 *
 * 未设预算时**不写分母**（`已用 1.2k · 12m`）：把「无上限」画成 `/ 0` 或 `/ ∞`
 * 都会被读成一个数。
 */
export function goalUsageText(goal: Goal): string {
  const used = formatTokens(goal.tokens_used)
  const budget = goal.token_budget == null ? '' : ` / ${formatTokens(goal.token_budget)}`
  const time = goal.time_used_seconds > 0 ? ` · ${formatDuration(goal.time_used_seconds)}` : ''
  return `已用 ${used}${budget} tokens${time}`
}

/** 目标正文的单行摘要（条上只放一行；全文在 title 与工具提示里）。 */
export function goalObjectiveShort(goal: Goal, max = 72): string {
  const one = goal.objective.replace(/\s+/g, ' ').trim()
  if (one.length <= max) return one
  return `${one.slice(0, max - 1)}…`
}

function trimZero(s: string): string {
  return s.endsWith('.0') ? s.slice(0, -2) : s
}
