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
  type TeamAgent,
  type TeamToolLine,
  type TodoItem,
  type ToolState,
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
 * `team_delegate_task`——**一次调用就是一段完整的委派**（派一或多个目标 + 阻塞等这批结束）。
 *
 * 折叠态是**一行压缩状态**（`委派 2 个成员 · 1 完成 1 进行中`），展开后是三层：
 * 1. 这一行本身：派了几个、几个完成、几个在跑、耗时；
 * 2. 展开体逐条列出每位成员：成员、任务首行、状态、它此刻在做什么；
 * 3. 每条成员再展开：**它调用过的工具**（工具名 + 路径/命令 + 成败 + 耗时）与它发布的结论。
 *
 * # 数据从哪来
 *
 * 三层都由服务端给：任务状态与结论在工具结果里（`tasks[].status/result`），工具流水在
 * `tasks[].tools`（收尾快照）——运行中则由 `TeamView` 用 `GET /api/sessions/:id/agents`
 * 的轮询覆盖成更新的那一份。前端**不自己汇总**、不自己估进度：实时与刷新后读的是同一份
 * 投影，只是时刻不同。
 *
 * # 超时不是失败
 *
 * `timed_out: true` 只说明这批没在时限内全部结束：任务继续跑、结论下一轮补上。
 * 胶囊给 `run`（进行中）或 `ok`，**不给 fail**——那会把「还在干活」显示成「干坏了」。
 */
export function teamDelegateView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const num = (k: string): number | undefined =>
    typeof raw[k] === 'number' && Number.isFinite(raw[k]) ? (raw[k] as number) : undefined

  const agents = agentsOf(raw, a, Boolean(result && result.trim()))
  const rejected = rejectedOf(raw)
  const total = agents.length
  const done = agents.filter((x) => x.status === 'completed').length
  const failed = agents.filter((x) => x.status === 'failed').length
  const live = agents.filter((x) => x.status === 'running' || x.status === 'queued').length
  const timedOut = raw.timed_out === true
  const cancelled = raw.cancelled === true
  const elapsedSecs = num('elapsed_secs')

  const headline =
    total === 0
      ? rejected.length > 0
        ? `没有派出任务（${rejected.length} 项被拒）`
        : '没有任务'
      : `${total} 个成员${live > 0 ? ` · ${live} 进行中` : ''}${failed > 0 ? ` · ${failed} 失败` : ''}`

  // 两格定长读数：`[0]` 完成进度，`[1]` 等待读数（让「它真的在等」有可见证据）。
  const stats: Stat[] = [
    { text: total > 0 ? `${done}/${total} 完成` : '' },
    {
      text: cancelled
        ? '已停止'
        : elapsedSecs !== undefined
          ? timedOut
            ? `等了 ${elapsedSecs}s 未齐`
            : `耗时 ${elapsedSecs}s`
          : '',
    },
  ]

  const state: ToolState | undefined = cancelled
    ? { label: '已停止', tone: 'ok' }
    : timedOut
      ? { label: '超时', tone: 'ok' }
      : failed > 0
        ? { label: '有失败', tone: 'fail' }
        : undefined

  return {
    glyph: '⚑',
    verb: '委派',
    target: headline,
    role: 'row',
    stats,
    state,
    sev: failed > 0 ? 3 : 0,
    body: {
      kind: 'team',
      agents,
      elapsedSecs,
      timedOut,
      cancelled,
      pending: num('pending'),
      rejected,
    },
  }
}

/**
 * 从工具结果（优先）或参数（结果还没到时）取出成员执行读数。
 *
 * 结果没到之前只能按参数画**骨架**：成员、任务正文、状态 `running`。这不是「造数据」——
 * 骨架里的每一项都来自这次调用自己的参数，且它只是「已经派出去了」这一事实的展示；
 * 真实的进度与结论只从服务端的 `tasks[]` 来。
 */
function agentsOf(
  raw: Record<string, unknown>,
  args: Record<string, unknown>,
  hasResult: boolean,
): TeamAgent[] {
  const out: TeamAgent[] = []
  const rows = Array.isArray(raw.tasks) ? raw.tasks : []
  for (const x of rows) {
    if (!x || typeof x !== 'object') continue
    const o = x as Record<string, unknown>
    const id = typeof o.id === 'string' ? o.id : ''
    if (!id) continue
    out.push({
      id,
      member: typeof o.member === 'string' ? o.member : '',
      task: typeof o.task === 'string' ? o.task : '',
      status: typeof o.status === 'string' ? o.status : '',
      result: typeof o.result === 'string' ? o.result : null,
      error: typeof o.error === 'string' ? o.error : null,
      tools: toolsOf(o.tools),
    })
  }
  if (out.length > 0) return out
  // **结果已经回来了但一个任务都没有**：那就是「一个都没派出去」，不许再拿参数画骨架
  // ——否则界面会显示「1 个成员 · 进行中」，而事实是这项委派根本没成行。
  if (hasResult) return out
  // 结果还没到：按参数画骨架（`tasks` 数组或单任务简写）
  const items = Array.isArray(args.tasks) ? args.tasks : [args]
  for (const x of items) {
    if (!x || typeof x !== 'object') continue
    const o = x as Record<string, unknown>
    const member = typeof o.member === 'string' ? o.member : ''
    if (!member) continue
    out.push({
      // 骨架里的 `id` 只能是**成员名**（参数里没有任务 id），`draft` 就是这件事的声明：
      // 消费端据此知道「这不是任务 id」，不许拿它去拼按需详情端点，也不许按它匹配任务。
      id: `${member}`,
      member,
      task: typeof o.task === 'string' ? o.task : '',
      status: 'running',
      result: null,
      error: null,
      tools: [],
      draft: true,
    })
  }
  return out
}

function toolsOf(v: unknown): TeamToolLine[] {
  if (!Array.isArray(v)) return []
  const out: TeamToolLine[] = []
  for (const x of v) {
    if (!x || typeof x !== 'object') continue
    const o = x as Record<string, unknown>
    out.push({
      tool: typeof o.tool === 'string' ? o.tool : '',
      view: typeof o.view === 'string' ? o.view : '',
      target: typeof o.target === 'string' ? o.target : '',
      state: typeof o.state === 'string' ? o.state : '',
      elapsed_ms: typeof o.elapsed_ms === 'number' ? o.elapsed_ms : null,
      // 原样透传：空串**不写**（写成 `undefined` 让「没有这个事实」与「有但为空」可区分）。
      // 旧记录没有 `call_id`，那时那条不可点开——由消费端如实降级，不在这里补一个。
      ...(typeof o.call_id === 'string' && o.call_id ? { call_id: o.call_id } : {}),
    })
  }
  return out
}

function rejectedOf(raw: Record<string, unknown>): Array<{ member: string; error: string }> {
  if (!Array.isArray(raw.rejected)) return []
  const out: Array<{ member: string; error: string }> = []
  for (const x of raw.rejected) {
    if (!x || typeof x !== 'object') continue
    const o = x as Record<string, unknown>
    out.push({
      member: typeof o.member === 'string' ? o.member : '',
      error: typeof o.error === 'string' ? o.error : '',
    })
  }
  return out
}

