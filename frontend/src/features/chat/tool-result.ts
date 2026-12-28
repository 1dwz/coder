/**
 * 工具结果信封解析与视图规划（纯函数：不含 JSX、不碰 DOM、不读时间）。
 *
 * 后端 `crates/app/src/tools/mod.rs::finish_result` 把每次工具结果统一装进 JSON 信封：
 * `{ ok, output, error?, duration_ms?, exit_code?, encoding?, bom?, stored?, images? }`。
 * 历史行 `data.result` 就是这个 JSON 字符串——界面**绝不能把信封原样当正文展示**，
 * 而是先在这里拆成各工具可读的结构化视图，再由 ToolCard 渲染。
 */
import { asRecord, asString, fmtBytes } from '../../text/fmt'
import { teamPlan, type TeamView } from './tool-team'

export type ToolResultInput = {
  tool: string
  view?: string
  args?: unknown
  result?: string
  status: 'running' | 'ok' | 'error'
  elapsedMs?: number
  error?: string
}

export type ToolEnvelope = {
  ok?: boolean
  output: string
  error?: string
  durationMs?: number
  exitCode?: number
  encoding?: string
  bom?: string
  stored?: string
  images?: unknown[]
  hasEnvelope: boolean
  /** 解析出的原始 JSON 对象（协议工具如 todo_write 的 todos 可能在这里）。 */
  record?: Record<string, unknown>
}

export type ViewBase = {
  running: boolean
  ok?: boolean
  durationMs?: number
  stored?: string
  error?: string
}

export type TermView = ViewBase & {
  kind: 'term'
  command: string
  output: string
  failed: boolean
  exitCode?: number
}

export type SearchHit = { line: number; text: string; context: boolean }
export type SearchGroup = { file: string; hits: SearchHit[] }

export type SearchView = ViewBase & {
  kind: 'search'
  pattern: string
  path: string
  include: string
  groups: SearchGroup[]
  hitCount: number
  contextCount: number
  notes: string[]
}

export type FileView = ViewBase & {
  kind: 'file'
  text: string
  encoding: string
  bom: string
}

export type DirEntryView = {
  name: string
  type: 'dir' | 'file' | 'link' | '?'
  size: number
  sizeText: string
  target?: string
}

export type DirView = ViewBase & {
  kind: 'dir'
  entries: DirEntryView[]
  notes: string[]
  fallback: string
}

export type TodoItemView = {
  id: string
  content: string
  status: 'pending' | 'in_progress' | 'completed'
  blockedBy?: string[]
}

export type TodoView = ViewBase & {
  kind: 'todo'
  items: TodoItemView[]
  completed: number
  total: number
  planId?: string
  unchanged?: boolean
}

export type AskOptionView = { label: string; description?: string }
export type AskQuestionView = {
  question: string
  header: string
  options: AskOptionView[]
  multiSelect: boolean
}

export type AskView = ViewBase & {
  kind: 'ask'
  questions: AskQuestionView[]
  answer: string
}

export type SkillView = ViewBase & {
  kind: 'skill'
  name: string
  path: string
  output: string
}

export type KvRow = { key: string; value: string }

export type GenericView = ViewBase & {
  kind: 'generic'
  text: string
  rows: KvRow[]
}

export type ToolView =
  | TermView
  | SearchView
  | FileView
  | DirView
  | TodoView
  | AskView
  | SkillView
  | TeamView
  | GenericView

const ENVELOPE_KEYS = ['ok', 'output', 'error', 'duration_ms', 'exit_code', 'stored', 'encoding', 'bom', 'images']

function finiteNumber(v: unknown): number | undefined {
  return typeof v === 'number' && Number.isFinite(v) ? v : undefined
}

function stringValue(v: unknown): string {
  if (typeof v === 'string') return v
  if (v === null || v === undefined) return ''
  return asString(v)
}

/** 解一层工具结果信封；非 JSON 的纯文本原样作为输出。 */
export function parseEnvelope(result: unknown): ToolEnvelope {
  if (result === null || result === undefined) return { output: '', hasEnvelope: false }
  const raw = typeof result === 'string' ? result : asString(result)
  const trimmed = raw.trim()
  if (!trimmed) return { output: raw, hasEnvelope: false }
  if (trimmed.startsWith('{')) {
    try {
      const parsed: unknown = JSON.parse(trimmed)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        const rec = asRecord(parsed)
        if (ENVELOPE_KEYS.some((k) => k in rec)) {
          const env: ToolEnvelope = {
            output: stringValue(rec.output),
            hasEnvelope: true,
            record: rec,
          }
          if (typeof rec.ok === 'boolean') env.ok = rec.ok
          const error = stringValue(rec.error)
          if (error) env.error = error
          const durationMs = finiteNumber(rec.duration_ms)
          if (durationMs !== undefined) env.durationMs = durationMs
          const exitCode = finiteNumber(rec.exit_code)
          if (exitCode !== undefined) env.exitCode = exitCode
          const encoding = stringValue(rec.encoding)
          if (encoding) env.encoding = encoding
          const bom = stringValue(rec.bom)
          if (bom) env.bom = bom
          const stored = stringValue(rec.stored)
          if (stored) env.stored = stored
          if (Array.isArray(rec.images)) env.images = rec.images
          return env
        }
      }
    } catch {
      // 截断/损坏的信封（以 {"ok" 开头但解不开）不能当正文 dump 给用户。
      if (trimmed.startsWith('{"ok"')) return { output: '', hasEnvelope: true }
    }
  }
  return { output: raw, hasEnvelope: false }
}

/** 参数可能是对象，也可能是字符串化的 JSON（沿用 ToolCard 现状处理）。 */
export function argsOf(args: unknown): Record<string, unknown> {
  if (typeof args === 'string') {
    const t = args.trim()
    if (t.startsWith('{')) {
      try {
        return asRecord(JSON.parse(t))
      } catch {
        // 参数不是合法 JSON：当空对象处理，由调用方走兜底视图。
      }
    }
    return {}
  }
  return asRecord(args)
}

function clip(s: string, max = 600): string {
  return s.length > max ? `${s.slice(0, max)}…` : s
}

/** 未知工具参数的单行/分行可读值：不做整段 pretty JSON。 */
function brief(v: unknown, depth = 0): string {
  if (v === null || v === undefined) return ''
  if (typeof v === 'string') return clip(v)
  if (typeof v === 'number' || typeof v === 'boolean') return String(v)
  if (Array.isArray(v)) {
    if (v.length === 0) return '（空）'
    if (depth >= 3) return clip(asString(v))
    if (v.every((x) => x === null || typeof x !== 'object')) {
      return clip(v.map((x) => brief(x, depth + 1)).join('，'))
    }
    return clip(
      v.map((x, i) => `${i + 1}. ${brief(x, depth + 1)}`).join('\n'),
      1200,
    )
  }
  if (typeof v === 'object') {
    if (depth >= 3) return clip(asString(v))
    const rec = asRecord(v)
    const entries = Object.entries(rec)
    if (entries.length === 0) return '（空）'
    return clip(
      entries.map(([k, val]) => `${k}: ${brief(val, depth + 1)}`).join('，'),
      1200,
    )
  }
  return String(v)
}

function kvRowsOf(args: unknown): KvRow[] {
  const rec = argsOf(args)
  const rows = Object.entries(rec).map(([key, value]) => ({ key, value: brief(value) }))
  if (rows.length === 0 && typeof args === 'string' && args.trim()) {
    return [{ key: '参数', value: clip(args.trim()) }]
  }
  return rows
}

function baseOf(input: ToolResultInput, env: ToolEnvelope): ViewBase {
  const base: ViewBase = { running: input.status === 'running' }
  if (env.ok !== undefined) base.ok = env.ok
  if (env.durationMs !== undefined) base.durationMs = env.durationMs
  else if (typeof input.elapsedMs === 'number' && Number.isFinite(input.elapsedMs)) base.durationMs = input.elapsedMs
  if (env.stored) base.stored = env.stored
  if (env.error) base.error = env.error
  return base
}

function termPlan(input: ToolResultInput, env: ToolEnvelope): TermView {
  const a = argsOf(input.args)
  const command = typeof a.command === 'string' ? a.command : ''
  const exitCode = env.exitCode
  const failed = (exitCode !== undefined && exitCode !== 0) || env.ok === false || input.status === 'error'
  const view: TermView = {
    ...baseOf(input, env),
    kind: 'term',
    command,
    output: env.output,
    failed,
  }
  if (exitCode !== undefined) view.exitCode = exitCode
  return view
}

const SEARCH_LINE = /^(.+?):(\d+)([:-]) ?(.*)$/

/** 解析 search_code 的 `路径:行号: 内容`（context 行分隔符为 `-`）与尾部备注。 */
export function parseSearchOutput(output: string): {
  groups: SearchGroup[]
  hitCount: number
  contextCount: number
  notes: string[]
} {
  const groups: SearchGroup[] = []
  const index = new Map<string, number>()
  const notes: string[] = []
  let hitCount = 0
  let contextCount = 0
  for (const rawLine of output.split('\n')) {
    if (!rawLine.trim()) continue
    const m = SEARCH_LINE.exec(rawLine)
    if (!m) {
      notes.push(rawLine)
      continue
    }
    const file = m[1] ?? ''
    const line = Number(m[2])
    const sep = m[3] ?? ':'
    const text = m[4] ?? ''
    const context = sep === '-'
    let gi = index.get(file)
    if (gi === undefined) {
      gi = groups.length
      index.set(file, gi)
      groups.push({ file, hits: [] })
    }
    groups[gi]!.hits.push({ line, text, context })
    if (context) contextCount++
    else hitCount++
  }
  return { groups, hitCount, contextCount, notes }
}

function searchPlan(input: ToolResultInput, env: ToolEnvelope): SearchView {
  const a = argsOf(input.args)
  const pats: string[] = []
  if (typeof a.pattern === 'string' && a.pattern.trim()) pats.push(a.pattern.trim())
  if (Array.isArray(a.patterns)) {
    for (const p of a.patterns) {
      if (typeof p === 'string' && p.trim()) pats.push(p.trim())
    }
  }
  const parsed = parseSearchOutput(env.output)
  return {
    ...baseOf(input, env),
    kind: 'search',
    pattern: pats.join(' | '),
    path: typeof a.path === 'string' ? a.path.trim() : '',
    include: typeof a.include === 'string' ? a.include.trim() : '',
    groups: parsed.groups,
    hitCount: parsed.hitCount,
    contextCount: parsed.contextCount,
    notes: parsed.notes,
  }
}

/**
 * 折叠态搜索卡片头部的摘要：关键词 + 命中计数（运行中显示「搜索中…」）。
 * 展开区里的 `.search__head` 另有完整版本（含范围 / include / 文件数）；这里补的是
 * 折叠行右侧那片空白——不展开也能看出搜了什么、命中多少。
 */
export function searchSummary(view: SearchView): string {
  const parts: string[] = []
  if (view.pattern) parts.push(`「${view.pattern}」`)
  parts.push(view.running ? '搜索中…' : `匹配 ${view.hitCount} 处`)
  return parts.join(' · ')
}

function filePlan(input: ToolResultInput, env: ToolEnvelope): FileView {
  return {
    ...baseOf(input, env),
    kind: 'file',
    text: env.output,
    encoding: env.encoding ?? '',
    bom: env.bom ?? '',
  }
}

/** 解析 list_dir 的逐行 JSON；解析不出条目时整体回退纯文本。 */
export function parseListDirOutput(output: string): {
  entries: DirEntryView[]
  notes: string[]
  fallback: string
} {
  const entries: DirEntryView[] = []
  const notes: string[] = []
  const leftovers: string[] = []
  for (const rawLine of output.split('\n')) {
    const line = rawLine.trim()
    if (!line) continue
    if (line.startsWith('{')) {
      try {
        const rec = asRecord(JSON.parse(line))
        const name = stringValue(rec.name)
        if (name) {
          const rawType = stringValue(rec.type)
          const type: DirEntryView['type'] =
            rawType === 'dir' || rawType === 'directory'
              ? 'dir'
              : rawType === 'file'
                ? 'file'
                : rawType === 'link'
                  ? 'link'
                  : '?'
          const size = finiteNumber(rec.size) ?? 0
          const entry: DirEntryView = { name, type, size, sizeText: fmtBytes(size) }
          const target = stringValue(rec.target)
          if (target) entry.target = target
          entries.push(entry)
          continue
        }
      } catch {
        // 不是合法 JSON：交给尾部备注/纯文本回退。
      }
    }
    if (line.startsWith('—— ')) notes.push(line)
    else leftovers.push(line)
  }
  if (entries.length === 0) {
    return { entries: [], notes: [], fallback: output.trim() }
  }
  return { entries, notes: [...notes, ...leftovers], fallback: '' }
}

function dirPlan(input: ToolResultInput, env: ToolEnvelope): DirView {
  const parsed = parseListDirOutput(env.output)
  return {
    ...baseOf(input, env),
    kind: 'dir',
    entries: parsed.entries,
    notes: parsed.notes,
    fallback: parsed.fallback,
  }
}

function todoPlan(input: ToolResultInput, env: ToolEnvelope): TodoView {
  const a = argsOf(input.args)
  // 结束回执里的 `todos` 是服务端权威终态（已做依赖保留 / no-op 判定），优先于入参。
  let raw: unknown = env.record?.todos
  if (!Array.isArray(raw)) raw = a.todos
  const items: TodoItemView[] = []
  if (Array.isArray(raw)) {
    raw.forEach((item, i) => {
      const r = asRecord(item)
      const content = stringValue(r.content).trim()
      const id = stringValue(r.id).trim() || String(i + 1)
      const rawStatus = stringValue(r.status).trim()
      const status: TodoItemView['status'] =
        rawStatus === 'completed' || rawStatus === 'in_progress' ? rawStatus : 'pending'
      const blockedByRaw = r.blockedBy
      const blockedBy = Array.isArray(blockedByRaw)
        ? blockedByRaw.map((x) => stringValue(x).trim()).filter((x) => x.length > 0)
        : []
      if (!content && !stringValue(r.id) && !stringValue(r.status)) return
      const view: TodoItemView = { id, content, status }
      if (blockedBy.length > 0) view.blockedBy = blockedBy
      items.push(view)
    })
  }
  const completed = items.filter((t) => t.status === 'completed').length
  const view: TodoView = {
    ...baseOf(input, env),
    kind: 'todo',
    items,
    completed,
    total: items.length,
  }
  if (typeof env.record?.planId === 'string' && env.record.planId) view.planId = env.record.planId
  if (env.record?.unchanged === true) view.unchanged = true
  return view
}

function parseAskQuestion(raw: unknown): AskQuestionView | null {
  const r = asRecord(raw)
  const question = stringValue(r.question).trim()
  const header = stringValue(r.header).trim()
  const optionsRaw = Array.isArray(r.options) ? r.options : []
  const options: AskOptionView[] = []
  for (const o of optionsRaw) {
    if (typeof o === 'string') {
      const label = o.trim()
      if (label) options.push({ label })
      continue
    }
    const or = asRecord(o)
    const label = stringValue(or.label).trim()
    if (!label) continue
    const opt: AskOptionView = { label }
    const desc = stringValue(or.description).trim()
    if (desc) opt.description = desc
    options.push(opt)
  }
  if (!question && !header && options.length === 0) return null
  return {
    question,
    header,
    options,
    multiSelect: Boolean(r.multiSelect ?? r.multi_select),
  }
}

function askQuestionsOf(a: Record<string, unknown>): AskQuestionView[] {
  const out: AskQuestionView[] = []
  if (Array.isArray(a.questions)) {
    for (const raw of a.questions) {
      const q = parseAskQuestion(raw)
      if (q) out.push(q)
    }
    return out
  }
  // 兼容单问题形态（args 里直接有 question / header / options）。
  if ('question' in a || 'header' in a || 'options' in a) {
    const q = parseAskQuestion(a)
    if (q) out.push(q)
  }
  return out
}

function askPlan(input: ToolResultInput, env: ToolEnvelope): AskView | null {
  const a = argsOf(input.args)
  const questions = askQuestionsOf(a)
  if (questions.length === 0) return null
  return {
    ...baseOf(input, env),
    kind: 'ask',
    questions,
    answer: env.output,
  }
}

function skillPlan(input: ToolResultInput, env: ToolEnvelope): SkillView {
  const a = argsOf(input.args)
  return {
    ...baseOf(input, env),
    kind: 'skill',
    name: typeof a.name === 'string' ? a.name.trim() : '',
    path: typeof a.path === 'string' ? a.path.trim() : '',
    output: env.output,
  }
}

function genericPlan(input: ToolResultInput, env: ToolEnvelope): GenericView {
  const text = env.output
  const rows = text.trim() ? [] : kvRowsOf(input.args)
  return {
    ...baseOf(input, env),
    kind: 'generic',
    text,
    rows,
  }
}

/** 按 `view = data.view ?? data.tool` 分流到各工具视图。 */
export function planTool(input: ToolResultInput, precomputed?: ToolEnvelope): ToolView {
  const view = input.view ?? input.tool
  const env = precomputed ?? parseEnvelope(input.result)
  switch (view) {
    case 'run_command':
    case 'background_run':
    case 'background_wait':
    case 'background_output':
    case 'background_kill':
      return termPlan(input, env)
    case 'search_code':
      return searchPlan(input, env)
    case 'read_file':
      return filePlan(input, env)
    case 'list_dir':
      return dirPlan(input, env)
    case 'todo_write':
      return todoPlan(input, env)
    case 'ask_user_question':
      return askPlan(input, env) ?? genericPlan(input, env)
    case 'use_skill':
      return skillPlan(input, env)
    // 队友六件套：回执形状见 `tool-team.ts` 的模块文档（后端 `engine/subagent/`）。
    case 'request_teammate':
    case 'assign_task':
    case 'wait_teammate':
    case 'get_teammate_transcript':
    case 'list_teammates':
    case 'dismiss_teammate':
      return teamPlan(input, env)
    default:
      return genericPlan(input, env)
  }
}
