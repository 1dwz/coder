/**
 * 目标类工具的展示器：`create_goal` / `update_goal` / `get_goal`。
 *
 * ## 为什么需要专属卡而不是通用 kv 兜底
 *
 * 这三个工具的结果是**一段 JSON 里的六七个字段**，而通用卡把每个字段名原样排成键值行：
 * `objective` / `status` / `turns_used` / `max_turns` / `remaining_turns` /
 * `time_used_seconds`。折叠态那两格读数会空着（通用卡不填 `stats`），
 * 而这个工具**最要紧的读数就是轮次与用时**——用户看这一行是为了知道「目标跑到哪了」。
 *
 * ## 结果形态有三层，都要吃
 *
 * 1. `goal::tool::execute` 直接返回 `json!({..}).to_string()`；
 * 2. `tools/mod.rs::execute` 把它套进通用信封 → 真实到达前端的是
 *    `{"ok":true,"output":"{…}"}`，JSON 在 `output` **里面**；
 * 3. 失败与「无目标」不走 JSON，是一句人话（`cannot create …` / `ACK_NO_GOAL`）。
 *
 * 第 2 层是最容易漏的：只读 `parseEnvelope().raw` 拿到的 `objective` 永远是
 * `undefined`，界面会安静地退化成纯文本卡。
 */

import {
  argsOf,
  bodyText,
  parseEnvelope,
  strArg,
  type Stat,
  type ToolView,
} from '@/features/thread/toolview/types'

/** 目标状态 → 人读短词（后端的 `status` 是枚举字符串）。 */
const STATUS_LABEL: Record<string, string> = {
  active: '进行中',
  paused: '已暂停',
  blocked: '受阻',
  complete: '已完成',
}

type GoalPayload = {
  objective: string
  status?: string
  turnsUsed?: number
  maxTurns?: number | null
  remaining?: number | null
  timeUsed?: string
}

/**
 * 从结果里挖出目标载荷。
 *
 * 只认 `objective` 是字符串这一条——它是三个工具共同的必需字段，缺了就说明
 * 这段 JSON 不是目标载荷（可能是一句错误说明被序列化成了字符串）。
 */
function goalOf(result: string | undefined): { goal: GoalPayload | null; text: string } {
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const trimmed = text.trim()
  let obj: Record<string, unknown> | null = null
  if (trimmed.startsWith('{')) {
    try {
      const v: unknown = JSON.parse(trimmed)
      if (v && typeof v === 'object' && !Array.isArray(v)) obj = v as Record<string, unknown>
    } catch {
      // 不是 JSON：下面按纯文本处理（那是「无目标」/「失败」的正常形态）
    }
  }
  if (!obj) return { goal: null, text }
  if (typeof obj.objective !== 'string') return { goal: null, text }

  const num = (k: string): number | undefined => {
    const n = obj?.[k]
    return typeof n === 'number' && Number.isFinite(n) ? n : undefined
  }
  const nullable = (k: string): number | null | undefined => {
    const n = obj?.[k]
    if (n === null) return null
    return typeof n === 'number' && Number.isFinite(n) ? n : undefined
  }
  return {
    goal: {
      objective: obj.objective,
      status: typeof obj.status === 'string' ? obj.status : undefined,
      turnsUsed: num('turns_used'),
      maxTurns: nullable('max_turns'),
      remaining: nullable('remaining_turns'),
      timeUsed: typeof obj.time_used_seconds === 'string' ? obj.time_used_seconds : undefined,
    },
    text,
  }
}

/**
 * 三个工具共用的实现（靠 `name` 只区分动词与图标）。
 *
 * 状态胶囊的规矩与协议类工具一致：**没有结果时不表态**。否则一次还在跑的
 * `create_goal` 会被展示器写成「已建立」，而真正的结论在工具回来之后。
 */
export function goalView(name: string, args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const { goal, text } = goalOf(result)
  const isGet = name === 'get_goal'

  if (!goal) {
    // 没有载荷：两种真实情况都要如实说，不能都写成「无目标」——
    // 「工具失败」与「这个会话还没建目标」对用户是完全不同的两件事。
    const failed = /^(cannot |failed |Error)/i.test(text.trim()) || text.trim() === ''
    const label = text.trim()
      ? failed
        ? '失败'
        : '无目标'
      : undefined
    return {
      glyph: isGet ? '◎' : '⊙',
      verb: '目标',
      target: text.trim() ? firstLine(text) : strArg(a, 'objective') || '（无内容）',
      role: 'row',
      stats: [{ text: '' }, { text: '' }],
      state:
        result === undefined
          ? undefined
          : label
            ? { label, tone: failed ? 'fail' : 'ok' }
            : undefined,
      sev: failed ? 2 : 0,
      body: { kind: 'text', text: text.trim() || '（无内容）' },
    }
  }

  /**
   * 两格读数：`[0]` 本次规模（轮次进度），`[1]` 总量（用时）。
   *
   * 槽位约定见 `Stat`：同一含义永远住在同一个下标上，没有内容时放空串而不是少放一格。
   * `max_turns` 为 `null` = 不限轮次（`is_unlimited_turns`），写「不限」而不是编一个数。
   */
  const turns =
    goal.turnsUsed === undefined
      ? ''
      : goal.maxTurns === null
        ? `${goal.turnsUsed} 轮 · 不限`
        : `${goal.turnsUsed} / ${goal.maxTurns} 轮`
  const stats: Stat[] = [{ text: turns }, { text: goal.timeUsed ?? '' }]

  const statusLabel = goal.status ? (STATUS_LABEL[goal.status] ?? goal.status) : undefined

  return {
    glyph: isGet ? '◎' : '⊙',
    verb: '目标',
    // 目标陈述**不省略**（折叠态由 CSS 单行省略，`title` 与展开体给全文）
    target: goal.objective,
    detail: statusLabel,
    role: 'row',
    stats,
    state: result === undefined ? undefined : statusLabel ? { label: statusLabel, tone: 'ok' } : undefined,
    sev: goal.status === 'blocked' ? 2 : 0,
    body: { kind: 'text', text: text.trim() || '（无内容）' },
  }
}

/** 取第一行非空文本，用于把一整段说明压成折叠态的一行。 */
function firstLine(s: string): string {
  for (const line of s.split('\n')) {
    const t = line.trim()
    if (t) return t
  }
  return ''
}
