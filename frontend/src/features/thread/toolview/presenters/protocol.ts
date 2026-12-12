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

/** 队友返回体里的 `teammate` 子对象（坏形状给 null，退化成纯文本）。 */
function teammateOf(raw: Record<string, unknown> | null): Record<string, unknown> | null {
  const t = raw?.teammate
  if (!t || typeof t !== 'object' || Array.isArray(t)) return null
  return t as Record<string, unknown>
}

/** run / 会话 id 的短形态（折叠行只有一格宽，完整 id 在展开体里）。 */
function shortId(v: unknown): string {
  return typeof v === 'string' && v.length > 10 ? `${v.slice(0, 6)}…` : typeof v === 'string' ? v : ''
}

/**
 * 申请队友（`request_teammate`）。
 *
 * 折叠行要说清三件事：**申请了什么**（名字 / 角色）、**会话短 id**、**成没成**。
 * 名字是后面 `assign_task` / `wait_teammate` 的唯一句柄，所以它必须在折叠行上可见。
 *
 * 结果没给名字时（申请失败、或载荷里没有 `teammate` 子对象）退到入参 `name` 别名：它是
 * 用户自己起的那个句柄，比一句角色词条更能认出「这是哪个队友」。不退这一步的话，一次失败
 * 的申请会被画成「角色 coder」，看起来像申请成功了。
 */
export function requestTeammateView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const t = teammateOf(env.raw)
  const name = typeof t?.name === 'string' ? t.name : ''
  const nameArg = strArg(a, 'name') ?? ''
  const role = strArg(a, 'role') ?? ''
  const task = strArg(a, 'task') ?? ''
  const firstTaskLine = task.split('\n').find((l) => l.trim()) ?? ''
  const target = name || nameArg || (role ? `角色 ${role}` : firstTaskLine.slice(0, 60)) || '（未指定角色）'
  const session = shortId(t?.session_id)
  const status = typeof t?.status === 'string' ? t.status : ''
  return {
    glyph: '＋',
    verb: '申请队友',
    target,
    role: 'row',
    stats: [
      { text: session ? `会话 ${session}` : '' },
      { text: status ? statusWord(status) : '' },
    ],
    state: outcomeState(result, env.ok, '已申请', '申请失败'),
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text: bodyText(env) },
  }
}

/**
 * 派活 / 续接（`assign_task`）。
 *
 * `busy:true` 是**正常拒绝**（队友正在跑），不是系统故障；胶囊要说清这一点，
 * 否则用户会以为工具坏了。
 *
 * `inserted:true` 是**插话**（`insert=true`）而不是派活：那段话只是并进了队友正在跑的
 * 那一轮，没有新开一轮。两者共用「已派活」会让用户以为队友重新开始了。
 */
export function assignTaskView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const t = teammateOf(env.raw)
  const target =
    (strArg(a, 'teammate') ?? (typeof t?.name === 'string' ? t.name : '')) || '（未指定队友）'
  const status = typeof t?.status === 'string' ? t.status : ''
  const busy = env.raw?.busy === true
  // 「是不是插话」看**调用意图**（入参 `insert`）或回执的 `inserted`，不只看回执：
  // 插话失败时载荷是 `inserted:false`，若只看它，一次失败的插话会被画成「派活失败」——
  // 用户会以为模型派了新活、而队友其实什么也没接。
  const insertArg = a.insert === true || a.insert === 'true'
  const inserted = env.raw?.inserted === true
  const isInsert = inserted || insertArg
  return {
    glyph: '⇢',
    verb: isInsert ? '插话' : '派活',
    target,
    role: 'row',
    stats: [
      { text: status ? statusWord(status) : '' },
      { text: '' },
    ],
    state:
      result === undefined
        ? undefined
        : isInsert
          ? env.ok
            ? { label: '已插入', tone: 'ok' as const }
            : { label: '插入失败', tone: 'fail' as const }
          : busy
            ? { label: '正在跑', tone: 'run' as const }
            : env.ok
              ? { label: '已派活', tone: 'ok' as const }
              : { label: '派活失败', tone: 'fail' as const },
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text: bodyText(env) },
  }
}

/**
 * 等队友（`wait_teammate`）。
 *
 * 三态**不得合并**（它们对用户的含义完全不同）：
 * - `running: true` → 「还在跑」，这是**进展读数**而不是失败（超时即返回它）；
 * - `already_delivered` → 「已交付过」，这一轮的结论**此前已经交付过**；exactly-once 约束的是
 *   「只交付一次」，不是「只许读一次」——载荷里仍然带完整正文，所以展开体与正常交付同形。
 *   画成空壳会让「想再看一遍结论」变成不可能，而模型重读是正常动作；
 * - 其余 → 正常交付（带结论正文）。
 *
 * 三态共用同一条正文出口（`bodyText`）：**差异只在胶囊，不在内容**。
 */
export function waitTeammateView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const t = teammateOf(raw)
  const status = typeof t?.status === 'string' ? t.status : ''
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
    verb: '等队友',
    target: strArg(a, 'teammate') ?? '（未指定）',
    role: 'row',
    stats: [
      { text: status ? statusWord(status) : '' },
      { text: text ? `${text.split('\n').length} 行` : '' },
    ],
    state,
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

/**
 * 读队友过程（`get_teammate_transcript`，只读）。
 *
 * 折叠行给两件只有它才知道的事：**读到了多少行**、**那个队友现在是什么状态**。名字进
 * `target`——它是其余队友工具的唯一句柄，换个名字就是另一个队友的过程。
 *
 * `lines` 是**本次给出的行数**（发过来的正文有几行就报几行），优先取载荷读数、缺了才自己数：
 * 展示器不编读数，后端给了就信它。真正说明「还有没给的」是 `truncated`——它只在这里出现，
 * 一份被截断的过程若不说，用户会以为队友只说了这么多，于是把「没读完」当成「没内容」。
 */
export function getTeammateTranscriptView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const t = teammateOf(raw)
  const text = bodyText(env)
  const reported = typeof raw.lines === 'number' && Number.isFinite(raw.lines) ? raw.lines : undefined
  const lines = reported ?? (text ? text.split('\n').length : 0)
  const truncated = raw.truncated === true
  const status = typeof t?.status === 'string' ? t.status : ''
  const name = typeof t?.name === 'string' ? t.name : ''
  return {
    glyph: '▤',
    verb: '队友过程',
    target: (name || strArg(a, 'teammate')) ?? '（未指定）',
    role: 'row',
    stats: [
      // 0 行不编成「0 行」：那一格的含义是「读到了多少」，没读到就该说没有
      { text: lines > 0 ? `${lines} 行${truncated ? ' · 已截断' : ''}` : '无过程' },
      { text: status ? statusWord(status) : '' },
    ],
    // 只读工具：成败归状态胶囊，不占读数格（与 `mcp_reconnect` 同形）
    state: outcomeState(result, env.ok, '已读取', '读取失败'),
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text },
  }
}

/** 队友名册（`list_teammates`）：一行一个，空闲也要显示出来。 */
export function listTeammatesView(_args: unknown, result: string | undefined): ToolView {
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const rows = Array.isArray(raw.teammates) ? raw.teammates : []
  const active = typeof raw.active === 'number' ? raw.active : 0
  const lines = rows.map((r) => {
    const o = (r && typeof r === 'object' ? r : {}) as Record<string, unknown>
    const name = typeof o.name === 'string' ? o.name : '?'
    const role = typeof o.role === 'string' ? o.role : '?'
    const status = typeof o.status === 'string' ? statusWord(o.status) : '空闲'
    return `- ${name}（${role}）：${status}`
  })
  return {
    glyph: '≡',
    verb: '队友名册',
    target: `${rows.length} 个`,
    role: 'row',
    stats: [{ text: `${active} 在跑` }, { text: '' }],
    state: outcomeState(result, env.ok, '已读取', '读取失败'),
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text: lines.join('\n') || bodyText(env) },
  }
}

/**
 * 删除队友（`dismiss_teammate`）：`busy:true` 是「正在跑、需要 force」，不是故障。
 *
 * 删除是**不可逆**的（会话与全部历史一起没了），因此后端的 `output` **已经**把删前最后一份
 * 结论写进去了；载荷里那份 `last_result` 是给程序读的同一份文本。
 *
 * 所以展开体**只能有一条正文出口**（`bodyText(env)`）：再拿 `last_result` 拼一段，
 * 两段逐字相同，用户点开看见同一份结论两遍（2026-12 审查 P2 实测）。
 * 判据是「同一件事只画一次」——不是「把能拿到的字段都铺上去」。
 */
export function dismissTeammateView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const raw = env.raw ?? {}
  const deleted = raw.deleted === true
  const busy = raw.busy === true
  const target = strArg(a, 'teammate') ?? '（未指定）'
  return {
    glyph: '－',
    verb: '删除队友',
    target,
    role: 'row',
    stats: [{ text: deleted ? '已删除' : busy ? '正在跑' : '' }, { text: '' }],
    state:
      result === undefined
        ? undefined
        : deleted
          ? { label: '已删除', tone: 'ok' as const }
          : busy
            ? { label: '正在跑', tone: 'run' as const }
            : { label: '删除失败', tone: 'fail' as const },
    sev: env.ok ? 0 : 3,
    body: { kind: 'text', text: bodyText(env) },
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

