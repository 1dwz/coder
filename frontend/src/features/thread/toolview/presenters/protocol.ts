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

/**
 * `team_wait_tasks`——**编排里最容易让人干等的那个工具**。
 *
 * 队长在这一行阻塞时（默认 120s、上限 600s），它自己的 run 没有任何事件可发；
 * 旧的折叠行只有「等待」两字，于是用户盯着一片空白，不知道成员是活着、卡住了，
 * 还是早就做完了在等超时。这里把三件事直接摆到行上：
 *
 * - ① `已等 N 秒` 或 `等了 N 秒超时`：这是「它真的在等」的唯一可见证据；
 * - ② `M 项在跑`：等待期间还有多少任务在执行；
 * - ③ `N 项有结果`：这次等待拿到了什么。
 *
 * 读数是**结果给的**（`elapsed_secs` / `pending` / `tasks`），不是前端自己计时：
 * 前端自己数秒会在重连、切会话后与后端分叉，而「等了多久」是服务端事实
 * （见「服务器权威」：能查就不传，也不要客户端造一份）。
 */
export function teamWaitView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const n = (k: string): number | undefined =>
    typeof raw[k] === 'number' && Number.isFinite(raw[k]) ? (raw[k] as number) : undefined
  const elapsed = n('elapsed_secs')
  const pending = n('pending')
  const tasks = Array.isArray(raw.tasks) ? raw.tasks : []
  const timedOut = raw.timed_out === true
  const cancelled = raw.cancelled === true
  const timeoutSecs = (() => {
    const v = a.timeout_secs
    return typeof v === 'number' && Number.isFinite(v) ? v : undefined
  })()

  const headline = cancelled
    ? '等待被停止 · 任务未受影响'
    : timedOut
      ? `这段时间没有新变化${elapsed !== undefined ? `（已等 ${elapsed} 秒）` : ''}`
      : `${tasks.length} 项有新结果`

  const stats: Stat[] = [
    {
      text:
        elapsed === undefined
          ? ''
          : timedOut
            ? `等了 ${elapsed}s`
            : `已等 ${elapsed}s`,
    },
    { text: pending === undefined ? '' : `${pending} 项在跑` },
  ]

  // 正文：把每个任务的成员与状态逐条列出（等待的产出就是这个）。
  const lines: string[] = []
  if (headline) lines.push(headline)
  if (timeoutSecs !== undefined && !cancelled) lines.push(`本次等待上限 ${timeoutSecs} 秒`)
  for (const t of tasks) {
    if (!t || typeof t !== 'object') continue
    const o = t as Record<string, unknown>
    const id = typeof o.id === 'string' ? o.id : ''
    const member = typeof o.member === 'string' ? o.member : ''
    const status = typeof o.status === 'string' ? o.status : ''
    lines.push(`- ${id} · ${member} · ${status}`)
  }
  return {
    glyph: '⏳',
    verb: '等成员',
    target: headline,
    role: 'row',
    stats,
    // 超时**不是失败**：它是「这段时间没有新变化」，胶囊给 run（进行中）而不是 fail。
    // 用户点过停止时也不该报错——任务并没有被取消。
    state: cancelled
      ? { label: '已停止', tone: 'ok' }
      : timedOut
        ? { label: '超时', tone: 'ok' }
        : { label: '有结果', tone: 'ok' },
    sev: 0,
    body: { kind: 'text', text: lines.join('\n') || bodyText(env) || '（无内容）' },
  }
}

