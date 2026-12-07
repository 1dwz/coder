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

/**
 * 是否允许「恢复」：**只有** `paused` / `blocked`（Qoder `activateAfterResume` 的判据）。
 *
 * `usage_limited` / `budget_limited` 的原文同样走它，但返回 false → `/goal resume` 回
 * `No paused goal to resume.`；本仓把「预算没提高、恢复后仍不够」也落回 `budget_limited`。
 * 不在这里放行它们：按钮点了只会得到一句「没有可恢复的目标」，比不给按钮更糟。
 */
export function canResume(goal: Goal): boolean {
  return goal.status === 'paused' || goal.status === 'blocked'
}

/** 紧凑 token 数：`999` / `1.2k` / `3.4m`（目标条放不下完整数字，底栏另有精确读数）。 */
export function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '0'
  if (n < 1_000) return String(Math.round(n))
  if (n < 1_000_000) return `${trimZero((n / 1_000).toFixed(1))}k`
  return `${trimZero((n / 1_000_000).toFixed(1))}m`
}

/**
 * 目标条上的耗时读数：**已结算 + 本段**，两段都是服务端字段。
 *
 * 对外口径就一个：`time_used_display`（`db/goals.rs`）= `time_used_seconds +
 * max(run_seconds, 0)`——前者是历次停下时结算的累计，后者是本段 active 已走过、
 * 尚未结算的秒数。
 *
 * 前端**不做** `now - created_at` 这类推算：那是「目标存在了多久」，不是「目标花了多久」，
 * 它会把暂停/阻塞的整段时间也算进去，与真正消耗的时长无关。
 *
 * 旧实现读的是 `active_elapsed_seconds` / `last_resumed_at`——两个**服务端根本不发**的
 * 字段，于是一切非 active 状态（complete / blocked / paused 无回退命中）永久显示 `0:0:0`，
 * 而 active 时拿 `now - created_at` 充当读数（2026-12 审查发现，且旧用例喂的正是那两个
 * 幽灵字段，所以一直绿）。
 *
 * 刷新节奏由 `useGoal` 的轮询给（active 时 5s），本函数是纯读数、不持有时钟。
 */
export function goalElapsedText(
  goal: Pick<Goal, 'time_used_seconds' | 'run_seconds'>,
  format: (seconds: number) => string = formatHoursMinutesSeconds,
): string {
  return format(goalElapsedSeconds(goal))
}

/** 目标条耗时的本体（秒，未格式化；便于单测分开断言）。 */
export function goalElapsedSeconds(
  goal: Pick<Goal, 'time_used_seconds' | 'run_seconds'>,
): number {
  const stored = Number.isFinite(goal.time_used_seconds)
    ? Math.max(0, Math.floor(goal.time_used_seconds))
    : 0
  const live = Number.isFinite(goal.run_seconds) ? Math.max(0, Math.floor(goal.run_seconds)) : 0
  return stored + live
}

/**
 * 三段式 `时:分:秒`（Qoder YMt 的三个分支：有小时 / 有分钟 / 只有秒）。
 *
 * 结构对应：小时恒显示（`0:0:7`），不进位成天。具体分隔符与各分支文案来自 Qoder 语言包
 * （不在本仓反编译范围内），见 `docs/DESIGN-goal-qoder.md` §1.16 与 §8.2 D25。
 */
export function formatHoursMinutesSeconds(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds))
  const hours = Math.floor(s / 3600)
  const minutes = Math.floor((s % 3600) / 60)
  const seconds = s % 60
  return `${hours}:${minutes}:${seconds}`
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
 * 目标条的用量读数：`1/20 轮 · 已用 1.2k / 50k tokens · 12m`。
 *
 * - 轮次在前：它是 Stop 判定每轮拒一次就 +1 的那个数，也是「什么时候会被自动暂停」的依据
 *   （Qoder 的 `Turns: X/Y`）。`max_turns = -1` 显示 `不限`。
 * - 未设 token 预算时**不写分母**（`已用 1.2k tokens`）：把「无上限」画成 `/ 0` 或 `/ ∞`
 *   都会被读成一个数。
 */
export function goalUsageText(goal: Goal): string {
  const turns = goal.max_turns < 0 ? `${goal.turns_used}/不限 轮` : `${goal.turns_used}/${goal.max_turns} 轮`
  const used = formatTokens(goal.tokens_used)
  const budget = goal.token_budget == null ? '' : ` / ${formatTokens(goal.token_budget)}`
  const time = goal.time_used_seconds > 0 ? ` · ${formatDuration(goal.time_used_seconds)}` : ''
  return `${turns} · 已用 ${used}${budget} tokens${time}`
}

/**
 * 轮次是否已用满（Qoder `jne(turnsUsed, maxTurns)`：`maxTurns = -1` 永不触顶）。
 * 与后端 `SessionGoal::turns_exhausted` 同口径；目标条显示它，用户才知道「为什么停下了」。
 */
export function goalTurnsExhausted(goal: Goal): boolean {
  return goal.max_turns >= 0 && goal.turns_used >= goal.max_turns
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
