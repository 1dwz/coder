/**
 * 协议类工具的展示器：`todo_write` / `use_skill` / `use_command` / `mcp_reconnect`。
 *
 * ## `todo_write` 的结果是**对象载荷**，不是信封
 *
 * `todo/execute` 直接返回 `{ok, todos[], completed, cancelled, total}`（无 `output`）。
 * 所以它走 `parseEnvelope().raw`，并在这里被结构化渲染——清单就是清单，
 * 不该按一段文本排版。
 */

import {
  argsOf,
  bodyText,
  parseEnvelope,
  strArg,
  type Stat,
  type TodoItem,
  type ToolView,
} from '@/features/thread/toolview/types'

const TODO_STATUSES = ['pending', 'in_progress', 'completed', 'cancelled'] as const

/**
 * 「这次调用的成败」胶囊：**没有结果时不表态**（返回 `undefined`，交给平台判）。
 *
 * 为何必须这样（2026-12 审查 P1）：`parseEnvelope(undefined)` 的 `ok` 缺省是 `true`
 * （「没有 ok 字段的外部工具载荷不该被标成失败」——那条本意没错），于是展示器会把
 * 「已连接 / 已派发 / 已交付」写到一次**还没回来**或**已经不可能回来**的调用上；
 * 而展示器的结论在 `ToolCard.resolveState` 里优先级最高，「进行中」「已中断」「失败」
 * 三档因此同时失效（本仓记过的「胶囊说 ok、读数说失败」同形）。
 *
 * 反过来说：有结果且 `ok:false` 才允许它说失败——那是它真的看到的东西。
 */
function outcomeState(
  result: string | undefined,
  ok: boolean,
  okLabel: string,
  failLabel = '失败',
): { label: string; tone: 'ok' | 'fail' } | undefined {
  if (result === undefined) return undefined
  return ok ? { label: okLabel, tone: 'ok' } : { label: failLabel, tone: 'fail' }
}

/** 从 `todo_write` 的结果对象里取清单（坏形状返回 null，退化成文本）。 */
export function todosOf(raw: Record<string, unknown> | null): {
  items: TodoItem[]
  completed: number
  cancelled: number
  total: number
} | null {
  if (!raw || !Array.isArray(raw.todos)) return null
  const items: TodoItem[] = []
  for (const x of raw.todos) {
    if (!x || typeof x !== 'object') continue
    const o = x as Record<string, unknown>
    const content = typeof o.content === 'string' ? o.content : ''
    const st = typeof o.status === 'string' ? o.status : ''
    if (!content || !(TODO_STATUSES as readonly string[]).includes(st)) continue
    items.push({
      id: typeof o.id === 'string' ? o.id : String(items.length + 1),
      content,
      status: st as TodoItem['status'],
    })
  }
  if (items.length === 0) return null
  const count = (s: string) => items.filter((i) => i.status === s).length
  return {
    items,
    completed: typeof raw.completed === 'number' ? raw.completed : count('completed'),
    cancelled: typeof raw.cancelled === 'number' ? raw.cancelled : count('cancelled'),
    total: typeof raw.total === 'number' ? raw.total : items.length,
  }
}

export function todoView(_args: unknown, result: string | undefined): ToolView {
  const env = parseEnvelope(result)
  const list = todosOf(env.raw)
  // 两格：**只放目标里没有的两件事**——进行中计数与总量。
  //
  // 不在此重复完成进度：`target` 已经写了「N / M 完成」，两边各写一遍会被读成
  // 两个不同的量（2026-11 真机截图里就出现过「2 / 5 完成 2 / 5 完成 1 项进行中」）。
  // 「无进行中」不写数字 0：0 是一个真实读数，但它在这里的含义是「当前没有在做的事」，
  // 那句话本身就是结论，写 0 反而像个待凑的计数器。
  const doing = list ? list.items.filter((i) => i.status === 'in_progress').length : 0
  const stats: Stat[] = [
    { text: list ? (doing > 0 ? `${doing} 项进行中` : '无进行中') : '' },
    { text: list ? `共 ${list.total} 项` : '' },
  ]

  return {
    glyph: '☑',
    verb: '待办',
    target: list ? `${list.completed} / ${list.total} 完成` : '清单无效',
    role: 'row',
    stats,
    // 无结果时不表态（理由见 `outcomeState`）；有结果且清单有效时也不表态——
    // 那时的胶囊就是平台判的 `ok`，多写一句「清单已更新」只是把同一个意思换个词。
    state: result === undefined ? undefined : list ? undefined : { label: '清单无效', tone: 'fail' },
    sev: list ? 0 : 3,
    body: list
      ? { kind: 'todos', items: list.items, completed: list.completed, total: list.total, cancelled: list.cancelled }
      : { kind: 'text', text: bodyText(env) || (typeof env.raw?.error === 'string' ? env.raw.error : '（无内容）') },
  }
}

export function useSkillView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const name = strArg(a, 'name') ?? ''
  const text = bodyText(env)
  const lines = text.split('\n').length
  return {
    glyph: '◈',
    verb: '技能',
    target: name || '(未指定)',
    role: 'row',
    // 两格：正文行数在前、格式在后（技能是 Markdown），与其它行的读数列同形
    stats: [{ text: `${lines} 行正文` }, { text: 'markdown' }],
    body: { kind: 'text', text },
  }
}

export function useCommandView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const text = bodyText(env)
  return {
    glyph: '⌘',
    verb: '命令说明',
    target: strArg(a, 'name') ?? '(未指定)',
    role: 'row',
    // 没拿到正文时说「无内容」而不是留空：空白读不出「本来就是空的」还是「没读到」
    stats: [
      { text: text ? `${text.split('\n').length} 行` : '无内容' },
      { text: '' },
    ],
    body: { kind: 'text', text },
  }
}

export function mcpReconnectView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const text = bodyText(env)
  return {
    glyph: '⇄',
    verb: '连接 MCP',
    target: strArg(a, 'server') ?? '*',
    role: 'row',
    // 成败归状态胶囊（`state`），不占读数格：同一条判断画两处会出现自相矛盾
    stats: [
      { text: text ? `${text.split('\n').length} 行` : '无输出' },
      { text: '' },
    ],
    state: outcomeState(result, env.ok, '已连接'),
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

/** 子代理返回体里的 `subagent` 子对象（坏形状给 null，退化成纯文本）。 */
function subagentOf(raw: Record<string, unknown> | null): Record<string, unknown> | null {
  const sub = raw?.subagent
  if (!sub || typeof sub !== 'object' || Array.isArray(sub)) return null
  return sub as Record<string, unknown>
}

/** run / 会话 id 的短形态（折叠行只有一格宽，完整 id 在展开体里）。 */
function shortId(v: unknown): string {
  return typeof v === 'string' && v.length > 10 ? `${v.slice(0, 6)}…` : typeof v === 'string' ? v : ''
}

/**
 * 派发子代理（`dispatch_subagent`）。
 *
 * 折叠行要说清三件事：**派了什么**（标题）、**派给谁**（子会话短 id）、**成没成**（胶囊）。
 * 子会话 id 是后面 `wait_subagent` 的唯一入参，所以它必须在折叠行上可见——
 * 只放在展开体里，模型/用户要展开一次才能抄。
 */
export function dispatchSubagentView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const sub = subagentOf(env.raw)
  const title = typeof sub?.title === 'string' ? sub.title : ''
  const task = strArg(a, 'task') ?? ''
  const firstTaskLine = task.split('\n').find((l) => l.trim()) ?? ''
  const target = title || firstTaskLine.slice(0, 60) || '（未给出任务）'
  const child = shortId(sub?.session_id)
  const text = bodyText(env)
  return {
    glyph: '⇢',
    verb: '派子代理',
    target,
    role: 'row',
    stats: [{ text: child ? `子会话 ${child}` : '' }, { text: '' }],
    state: outcomeState(result, env.ok, '已派发', '派发失败'),
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

/**
 * 等子代理（`wait_subagent`）。
 *
 * 三态**不得合并**（它们对用户的含义完全不同）：
 * - `running: true` → 「还在跑」，这是**进展读数**而不是失败（超时即返回它）；
 * - `already_delivered` → 「已交付过」，结论在回注的那条消息里，不再重复给；
 * - 其余 → 正常交付（带结论正文）。
 */
export function waitSubagentView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const sub = subagentOf(raw)
  const status = typeof sub?.status === 'string' ? sub.status : ''
  const running = raw.running === true
  const already = raw.already_delivered === true
  const text = bodyText(env)
  const state =
    result === undefined
      ? undefined
      : running
        ? { label: '还在跑', tone: 'run' as const }
        : already
          ? { label: '已交付过', tone: 'ok' as const }
          : env.ok
            ? { label: '已交付', tone: 'ok' as const }
            : { label: '失败', tone: 'fail' as const }
  return {
    glyph: '⌛',
    verb: '等子代理',
    target: strArg(a, 'subagent') ?? '（未指定）',
    role: 'row',
    // 两格：状态词在前、结论行数在后（与其它行的读数列同形；空位也要占位）
    stats: [
      { text: status ? statusWord(status) : '' },
      { text: text ? `${text.split('\n').length} 行` : '' },
    ],
    state,
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

/** `runs.status` → 人读词（与右栏「子代理」块的用词保持一致）。 */
function statusWord(status: string): string {
  switch (status) {
    case 'pending':
      return '排队中'
    case 'running':
      return '运行中'
    case 'done':
      return '完成'
    case 'cancelled':
      return '已取消'
    case 'interrupted':
      return '已中断'
    default:
      return '失败'
  }
}

