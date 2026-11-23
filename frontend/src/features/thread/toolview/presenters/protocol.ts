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
    state: list ? undefined : { label: '无效', tone: 'fail' },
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
    state: env.ok ? { label: '已连接', tone: 'ok' } : { label: '失败', tone: 'fail' },
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

