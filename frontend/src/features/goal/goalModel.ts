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
 * 目标条上的耗时读数（Qoder 渲染层 WMt/GMt/KMt/YMt 的逐行对应）。
 *
 * Qoder 的目标条只读**三段**：时 / 分 / 秒，不进位成天（`2d 3h` 那类是本仓旧写法），
 * 且不足一分钟时也**显示** 0 分（`0m 7s` 而不是 `7s`）。秒数来自目标自身的两个字段，
 * 不是「已结算时长」：
 *
 * - `active`：`floor((now - (lastResumedAt ?? createdAt)) / 1000)` 加上
 *   `floor(activeElapsedMs / 1000)`——已结算的那一段 + 本段 active 从恢复时刻起的秒数；
 * - `paused` **且没有** `activeElapsedMs`：`floor((updatedAt - createdAt) / 1000)`；
 * - 其它状态（或带了 `activeElapsedMs`）：只用 `activeElapsedMs`，缺省按 0。
 *
 * data 是 Goal 的超集：`active_elapsed_seconds` 对应 Qoder 的 `activeElapsedMs`，
 * `last_resumed_at` 对应 `lastResumedAt`；两者缺失时按 null 处理（paused 走
 * updatedAt - createdAt 回退，与原文 KMt 的 typeof 分支一致）。
 */
export function goalElapsedText(
  data: Pick<Goal, 'status' | 'created_at' | 'updated_at'> & {
    active_elapsed_seconds?: number | null
    last_resumed_at?: string | null
  },
  now = Date.now(),
  format: (seconds: number) => string = formatHoursMinutesSeconds,
): string {
  return format(goalElapsedSeconds(data, now))
}

/** 目标条耗时的分支本体（秒，未格式化；便于单测分开断言）。 */
export function goalElapsedSeconds(
  data: Pick<Goal, 'status' | 'created_at' | 'updated_at'> & {
    active_elapsed_seconds?: number | null
    last_resumed_at?: string | null
  },
  now = Date.now(),
): number {
  // DTO 单位就是**秒**（命名 `active_elapsed_seconds`）；Qoder 的 `activeElapsedMs` 是毫秒，
  // 两边在字段边界上换算一次——这里不再除以 1000。
  const secs = data.active_elapsed_seconds
  const base =
    typeof secs === 'number' && Number.isFinite(secs) && secs >= 0 ? Math.floor(secs)
      : data.status === 'paused'
        ? pausedFallbackSeconds(data, now)
        : 0
  if (data.status !== 'active') return base
  const from = parseTime(data.last_resumed_at) ?? parseTime(data.created_at) ?? now
  return base + Math.max(0, Math.floor((now - from) / 1000))
}

function pausedFallbackSeconds(
  data: Pick<Goal, 'created_at' | 'updated_at'>,
  now: number,
): number {
  const created = parseTime(data.created_at)
  if (created === null) return 0
  const updated = parseTime(data.updated_at) ?? now
  return Math.floor((updated - created) / 1000)
}

function parseTime(v: string | null | undefined): number | null {
  if (!v) return null
  const t = Date.parse(v)
  return Number.isFinite(t) ? t : null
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
