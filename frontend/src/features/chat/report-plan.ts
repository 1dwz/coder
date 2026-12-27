/**
 * `finish_task` 的交付结论 → 可渲染的报告（纯函数：不含 JSX、不碰 DOM、不读时间）。
 *
 * 契约在服务端 `crates/app/src/engine/finish.rs`（`CONTRACT_VERSION = 4`）：
 * 结构化形状 `{status?, blocks: [{t, title?, …}]}`（九种块：`text` / `list` / `checks` /
 * `files` / `kv` / `table` / `code` / `md` / `note`），以及自然语言回退 `{result}`
 * （或整串 args）。未知 `t` 不丢——服务端放行、前端 `default` 降级为文本或表格。
 *
 * ## 为什么要容错
 *
 * 这里的输入是**模型写的原始参数**，不是服务端归一化后的那一份，所以什么形状都可能出现。
 * 每条规则都对应线上见过的一种抖动（`finish.rs` 的模块文档记着来源）：
 * 整段 `blocks` 写成字符串化的 JSON、只写了一个块对象没包数组、`t` 拼错或干脆没写
 * （老格式 `{text, path}`）、条目写成 `{v}`、`table` 行比表头短。判据只有一条：
 * **能不能画出来**。猜模型的意图是另一回事——猜错会把「它想说的话」变成卡片上的一行别的东西。
 *
 * 归一化的接受面**对齐服务端 `normalize_block`**（本仓的原则：同一件事只有一份判据）。
 * 两者唯一的差别是错误路径：服务端报错让模型重写，前端只能降级——所以这里多做的是
 * 「跳过画不出来的」，不是「猜写错的」。
 *
 * ## 三条纪律
 *
 * 1. **不截断正文**：结论卡是交付物本身，`finish.rs` 明确写了「完整性优先于体积」；
 * 2. **不重排块**：数组顺序就是模型的书写顺序（第一块是开头）；
 * 3. **修不好就跳过整块**，绝不把原始 JSON 丢给用户看——那是这次要消灭的形态。
 *
 * ## 块类型清单的唯一来源
 *
 * [`BLOCK_KINDS`] 是运行时清单，`gates/finish-blocks.test.mjs` 拿它与后端 `finish.rs` 的
 * `BLOCK_TYPES`、与 `ReportCard.tsx` 的 `case` 集合三向比对。`BlockView` 每个变体的 `kind`
 * 仍写字面量——那是 TS 区分联合（discriminated union）的必需形态，`Body` 靠它窄化字段；
 * 写了清单里没有的 `kind` 时，`ReportCard` 的 `assertNever` 会让 `tsc` 报错。
 */
import { asString } from '../../text/fmt'

/**
 * 九种块的类型名，**顺序即推荐书写顺序**（与后端 `finish.rs::BLOCK_TYPES` 逐项一致，门禁双向比对）。
 */
export const BLOCK_KINDS = ['text', 'list', 'checks', 'files', 'kv', 'table', 'code', 'md', 'note'] as const
export type BlockKind = (typeof BLOCK_KINDS)[number]

/** `checks` 的一条：`ok` 缺省 = 只报读数不判对错；`detail` 是可选的可展开明细日志。 */
export type CheckItem = { label: string; value?: string; ok?: boolean; detail?: string }
/** `files` 的一条：行号与增删行数都是可缺省的读数。 */
export type FileItem = { path: string; line?: number; add?: number; del?: number }
/** `kv` 的一条。 */
export type KvItem = { k: string; v?: string }

/**
 * 一块的渲染视图。`kind` 就是 `t`（未知 `t` 已降级成 `text`），
 * 渲染层据此选渲染器，**不再看原始参数**。
 */
export type BlockView =
  | { kind: 'text'; title?: string; text: string }
  | { kind: 'md'; title?: string; text: string }
  | { kind: 'list'; title?: string; items: string[] }
  | { kind: 'checks'; title?: string; items: CheckItem[] }
  | { kind: 'files'; title?: string; items: FileItem[] }
  | { kind: 'kv'; title?: string; items: KvItem[] }
  | { kind: 'table'; title?: string; head: string[]; rows: string[][] }
  | { kind: 'code'; title?: string; lang?: string; text: string }
  | { kind: 'note'; title?: string; tone: 'info' | 'ok' | 'warn' | 'err'; text: string }

/**
 * 归一后的报告。三个字段各自回答一个不同的问题，不要合并：
 *
 * - `blocks`：要画的东西；为空时调用方得知道「为什么空」。
 * - `authoritative`：`result.blocks` 是否在场。**「权威为空」与「没有权威结果」是两件事**：
 *   后端 `apply_system_files_block` 在「本次没有任何实际改动」时会把模型写的 `files` 块
 *   整块删掉（`空 items = 只删不补`，`finish/tests.rs` 已固定该行为），于是成功结果就是
 *   `blocks: []`。把这种空当成「没结果」而回退到 `args`，等于把后端刚删掉的估算值又画回去。
 * - `error`：`ok:false` 时服务端给的那句话。失败时它是用户唯一能读到的解释。
 * - `failed`：调用本身报 `ok:false`。**它必须与「成功但空」分开**：`{"ok":false}` 这种
 *   没带 `error` 的失败结果若走「本次交付没有可展示的内容块」，就把失败说成了成功。
 */
export type Report = {
  status: 'done' | 'partial' | 'blocked' | null
  blocks: BlockView[]
  /** `result.blocks` 是数组（权威形态在场）。 */
  authoritative: boolean
  /** `ok:false` 且服务端给了非空 `error`。 */
  error?: string
  /** `ok:false`（或 `result` 里 `status` 说失败）：这类结果不能当成「成功但没内容」。 */
  failed?: boolean
}

const NOTE_TONES = ['info', 'ok', 'warn', 'err'] as const
type Tone = (typeof NOTE_TONES)[number]

const STATUSES = ['done', 'partial', 'blocked'] as const
type Status = (typeof STATUSES)[number]

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v)

/** 解一层字符串化的 JSON。解不开就是「没写」，不是「写出了别的东西」。 */
function tryParse(s: string): unknown {
  const t = s.trim()
  if (!t.startsWith('[') && !t.startsWith('{')) return undefined
  try {
    return JSON.parse(t)
  } catch {
    return undefined
  }
}

/** 宽容取数组：数组原样、字符串化的 JSON 解一层、单个对象当只有一个元素。 */
function asArray(v: unknown): unknown[] {
  if (Array.isArray(v)) return v
  if (typeof v === 'string') {
    const p = tryParse(v)
    if (Array.isArray(p)) return p
    if (isObj(p)) return [p]
    return []
  }
  if (isObj(v)) return [v]
  return []
}

/** 一段可显示的文字：字符串去首尾空白；数字/布尔按字面；其余（对象、null）当没写。 */
function scalar(v: unknown): string {
  if (typeof v === 'string') return v.trim()
  if (typeof v === 'number') return Number.isFinite(v) ? String(v) : ''
  if (typeof v === 'boolean') return String(v)
  return ''
}

/** 正文取词：`v` → `text` → `content` → `body` → `value` → `message` → `markdown`（与后端容忍面一致）。 */
function bodyOf(o: Record<string, unknown>): string {
  for (const k of ['v', 'text', 'content', 'body', 'value', 'message', 'markdown', 'md']) {
    const s = scalar(o[k])
    if (s) return s
  }
  return ''
}

/** 自然语言回退字段（与后端 `RESULT_KEYS` 同面，仅用于 result 尚未到达时的预览）。 */
const RESULT_KEYS = [
  'result',
  'text',
  'content',
  'message',
  'answer',
  'output',
  'final',
  'response',
  'body',
  'markdown',
  'md',
  'summary',
] as const

function fallbackTextOf(o: Record<string, unknown>): string {
  for (const k of RESULT_KEYS) {
    const s = scalar(o[k])
    if (s) return s
  }
  if (isObj(o.report)) return fallbackTextOf(o.report)
  if (typeof o.report === 'string') {
    const t = o.report.trim()
    if (t && !t.startsWith('[') && !t.startsWith('{')) return t
  }
  return ''
}

function titleOf(o: Record<string, unknown>): string {
  return scalar(o.title) || scalar(o.heading)
}

function langOf(o: Record<string, unknown>): string {
  return (scalar(o.lang) || scalar(o.language)).slice(0, 24)
}

function toneOf(o: Record<string, unknown>): Tone {
  const t = scalar(o.tone)
  return (NOTE_TONES as readonly string[]).includes(t) ? (t as Tone) : 'info'
}

/** 整数读数：只接受整数（`add: "12"` 这种不算事实）。 */
function intOf(v: unknown): number | undefined {
  return typeof v === 'number' && Number.isInteger(v) ? v : undefined
}

/** `list` 条目：字符串，或对象形态的 `{v}` / `{text}`。 */
function listItems(v: unknown): string[] {
  const out: string[] = []
  for (const it of asArray(v)) {
    if (typeof it === 'string') {
      const s = it.trim()
      if (s) out.push(s)
      continue
    }
    if (!isObj(it)) continue
    const s = bodyOf(it)
    if (s) out.push(s)
  }
  return out
}

/** `checks` 条目：对象（必须有 `label`），字符串退化成「只有标签的检查项」。 */
function checkItems(v: unknown): CheckItem[] {
  const out: CheckItem[] = []
  for (const it of asArray(v)) {
    if (typeof it === 'string') {
      const label = it.trim()
      if (label) out.push({ label })
      continue
    }
    if (!isObj(it)) continue
    const label = scalar(it.label)
    if (!label) continue
    const item: CheckItem = { label }
    if (it.value !== undefined && it.value !== null) item.value = asString(it.value).trim()
    if (typeof it.ok === 'boolean') item.ok = it.ok
    // `detail`（可选）：完整日志 / 失败原因，前端点开这一行才显示。空白串当没写。
    if (it.detail !== undefined && it.detail !== null) {
      const detail = asString(it.detail).trim()
      if (detail) item.detail = detail
    }
    out.push(item)
  }
  return out
}

/** `files` 条目：对象必须有 `path`；字符串即路径。 */
function fileItems(v: unknown): FileItem[] {
  const out: FileItem[] = []
  for (const it of asArray(v)) {
    if (typeof it === 'string') {
      const path = it.trim()
      if (path) out.push({ path })
      continue
    }
    if (!isObj(it)) continue
    const path = scalar(it.path)
    if (!path) continue
    const item: FileItem = { path }
    const line = intOf(it.line)
    if (line !== undefined) item.line = line
    const add = intOf(it.add)
    if (add !== undefined) item.add = add
    const del = intOf(it.del)
    if (del !== undefined) item.del = del
    out.push(item)
  }
  return out
}

/**
 * 「改动文件」列表的智能折叠判据：变更行数（add + del）**小于**此值的文件默认收起。
 * 阈值放这里而不是组件里：`gates/report-card.test.mjs` 直接 import 本函数跑真实实现。
 */
export const SMALL_CHANGE_LINES = 5

/**
 * 把 `files` 条目拆成「默认展示」与「默认折叠（小改动）」两组。
 *
 * 三条判定：
 * - 变更行数 = `add + del`（缺省按 0）；**恰等于 5 算大改动**（「< 5」才折叠）；
 * - 有主要文件也有小改动 → 只展开主要文件，小改动收进折叠组；
 * - **全部都是小改动时不折**（否则卡片上只剩一个折叠按钮，一个文件名都不剩）。
 */
export function foldFiles(
  items: FileItem[],
  threshold = SMALL_CHANGE_LINES,
): { shown: FileItem[]; folded: FileItem[] } {
  const lines = (it: FileItem) => (it.add ?? 0) + (it.del ?? 0)
  const major = items.filter((it) => lines(it) >= threshold)
  const minor = items.filter((it) => lines(it) < threshold)
  if (major.length === 0 || minor.length === 0) return { shown: items, folded: [] }
  return { shown: major, folded: minor }
}

/** `kv` 条目：`{k, v}` 或紧凑的两元素数组 `["k", "v"]`（模型最常写的形态）。 */
function kvItems(v: unknown): KvItem[] {
  const out: KvItem[] = []
  for (const it of asArray(v)) {
    if (Array.isArray(it) && it.length === 2) {
      const k = scalar(it[0])
      if (!k) continue
      const val = asString(it[1]).trim()
      out.push(val ? { k, v: val } : { k })
      continue
    }
    if (!isObj(it)) continue
    const k = scalar(it.k)
    if (!k) continue
    const raw = it.v !== undefined && it.v !== null ? it.v : it.value
    const val = raw === undefined || raw === null ? '' : asString(raw).trim()
    out.push(val ? { k, v: val } : { k })
  }
  return out
}

/**
 * `table`：`head` 定列数，`rows` 与它对齐（**不足补空串、超出截断**，不丢整行）。
 * `head` 没写时按最宽的一行推断列数（此时 `head` 留空，渲染层不出表头）。
 */
function tableOf(o: Record<string, unknown>): { head: string[]; rows: string[][] } {
  const cell = (c: unknown) => asString(c).trim()
  const rawHead = o.head ?? o.headers ?? o.columns
  const rawRows = o.rows ?? o.data
  const head = asArray(rawHead).map(cell)
  const rows = asArray(rawRows).map((row) => {
    if (Array.isArray(row)) return row.map(cell)
    // 行本身也可能是字符串化的一维数组（同一个抖动）；单值行当单列表格（不丢整行）。
    const parsed = typeof row === 'string' ? tryParse(row) : undefined
    return Array.isArray(parsed) ? parsed.map(cell) : [cell(row)]
  })
  const cols = head.length > 0 ? head.length : rows.reduce((m, r) => Math.max(m, r.length), 0)
  const aligned = rows.map((cells) => {
    const out = cells.slice(0, cols)
    while (out.length < cols) out.push('')
    return out
  })
  // 表头没写时留空（渲染层据此不出 <thead>），列数由最宽的一行推断。
  return { head, rows: aligned }
}

/** 块类型别名（与后端 `canonical_block_type` 同面，仅用于 result 尚未到达时的 args 预览）。 */
const KIND_ALIASES: Record<string, BlockKind> = {
  txt: 'text',
  paragraph: 'text',
  plain: 'text',
  content: 'text',
  body: 'text',
  section: 'text',
  summary: 'text',
  markdown: 'md',
  snippet: 'code',
  pre: 'code',
  shell: 'code',
  bash: 'code',
  command: 'code',
  console: 'code',
  terminal: 'code',
  bullets: 'list',
  bullet: 'list',
  bullet_list: 'list',
  steps: 'list',
  items: 'list',
  check: 'checks',
  checklist: 'checks',
  verification: 'checks',
  tests: 'checks',
  test: 'checks',
  file: 'files',
  changes: 'files',
  changed_files: 'files',
  modified_files: 'files',
  diff: 'files',
  keyvalue: 'kv',
  key_value: 'kv',
  fields: 'kv',
  properties: 'kv',
  props: 'kv',
  metrics: 'kv',
  pairs: 'kv',
  tbl: 'table',
  grid: 'table',
  notice: 'note',
  hint: 'note',
  tip: 'note',
  info: 'note',
  alert: 'note',
  warning: 'note',
  warn: 'note',
  success: 'note',
  error: 'note',
  err: 'note',
}

function kindOf(raw: Record<string, unknown>): string {
  const t = scalar(raw.t) || scalar(raw.type) || scalar(raw.kind) || scalar(raw.block_type) || scalar(raw.blockType)
  const key = t.trim().toLowerCase()
  if ((BLOCK_KINDS as readonly string[]).includes(key)) return key
  return KIND_ALIASES[key] ?? key
}

/** 一块 → 视图。返回 `null` = 画不出内容（**整块跳过**，不留零像素块）。 */
function oneBlock(raw: unknown): BlockView | null {
  if (!isObj(raw)) return null
  const t = kindOf(raw)
  const title = titleOf(raw) || undefined
  const text = bodyOf(raw)
  switch (t) {
    case 'text':
    case 'md':
      return text || title ? { kind: t, title, text } : null
    case 'code':
      return text || title ? { kind: 'code', title, lang: langOf(raw), text } : null
    case 'note':
      return text || title ? { kind: 'note', title, tone: toneOf(raw), text } : null
    case 'list': {
      const items = listItems(raw.items)
      return items.length > 0 || title ? { kind: 'list', title, items } : null
    }
    case 'checks': {
      const items = checkItems(raw.items)
      return items.length > 0 || title ? { kind: 'checks', title, items } : null
    }
    case 'files': {
      const items = fileItems(raw.items)
      return items.length > 0 || title ? { kind: 'files', title, items } : null
    }
    case 'kv': {
      const items = kvItems(raw.items)
      return items.length > 0 || title ? { kind: 'kv', title, items } : null
    }
    case 'table': {
      const { head, rows } = tableOf(raw)
      return head.length > 0 || rows.length > 0 || title ? { kind: 'table', title, head, rows } : null
    }
    // 未知 t（含缺失 t）：服务端放行、前端降级渲染。有 `head`/`rows` 的按表格画，
    // 否则正文 + items 行；都不能为空时才保留 `title`（它是有意的分组标题）。
    //
    // `items` 不能丢：后端 `take_unknown` 会原样保留它，`has_visible_content` 也把非空
    // `items` 算作可见内容——所以 `{"t":"weird","items":["条目一"]}` 是**后端会接受**的交付。
    default: {
      const { head, rows } = tableOf(raw)
      if (head.length > 0 || rows.length > 0) return { kind: 'table', title, head, rows }
      const lines = unknownItems(raw)
      const body = [text, lines.join('\n')].filter(Boolean).join('\n') || unknownFields(raw)
      return body || title ? { kind: 'text', title, text: body } : null
    }
  }
}

/** 未知块的 items 来源（比后端更宽容：items / entries / list / children / values）。 */
function unknownItems(raw: Record<string, unknown>): string[] {
  const source = raw.items ?? raw.entries ?? raw.list ?? raw.children ?? raw.values
  const out: string[] = []
  for (const it of asArray(source)) {
    if (typeof it === 'string') {
      const s = it.trim()
      if (s) out.push(`· ${s}`)
      continue
    }
    if (isObj(it)) {
      const s = bodyOf(it) || scalar(it.label) || scalar(it.path) || scalar(it.k)
      if (s) {
        out.push(`· ${s}`)
        continue
      }
      const json = JSON.stringify(it)
      if (json && json !== '{}') out.push(`· ${json.length > 200 ? `${json.slice(0, 200)}…` : json}`)
      continue
    }
    const rawScalar = scalar(it)
    if (rawScalar) out.push(`· ${rawScalar}`)
  }
  return out
}

/** 未知块里认不出语义的散字段：逐行列出，保证不整块消失（长值截 200 字）。 */
function unknownFields(o: Record<string, unknown>): string {
  const skip = new Set([
    't', 'type', 'kind', 'block_type', 'blockType', 'title', 'heading', 'head', 'headers', 'columns',
    'rows', 'data', 'items', 'entries', 'list', 'children', 'values', 'v', 'text', 'content', 'body',
    'value', 'message', 'markdown', 'md',
  ])
  const out: string[] = []
  for (const [k, v] of Object.entries(o)) {
    if (skip.has(k)) continue
    const s = scalar(v)
    if (s) {
      out.push(`· ${k}: ${s.length > 200 ? `${s.slice(0, 200)}…` : s}`)
      continue
    }
    if (isObj(v) || Array.isArray(v)) {
      const json = JSON.stringify(v)
      if (json && json !== '{}' && json !== '[]') out.push(`· ${k}: ${json.length > 200 ? `${json.slice(0, 200)}…` : json}`)
    }
  }
  return out.join('\n')
}

/**
 * 把任意 args 归一成可渲染的报告（只读 args：没有权威结果，所以 `authoritative: false`）。
 * **无法归一时返回 `blocks: []`**，调用方据此退回通用视图（不会出现空白卡）。
 */
export function planReport(args: unknown): Report {
  if (typeof args === 'string') {
    const text = args.trim()
    return {
      status: null,
      blocks: text ? [{ kind: 'text', text }] : [],
      authoritative: false,
    }
  }
  if (Array.isArray(args)) return { status: null, blocks: blocksOf(args), authoritative: false }
  if (!isObj(args)) return { status: null, blocks: [], authoritative: false }
  const rawBlocks =
    args.blocks ??
    (isObj(args.report) ? args.report.blocks : undefined) ??
    (Array.isArray(args.report) ? args.report : undefined)
  let blocks = blocksOf(rawBlocks)
  // 自然语言回退预览：没有 blocks 时读 result / text / content / …（与后端同一回退面）。
  if (blocks.length === 0) {
    const text = fallbackTextOf(args)
    if (text) blocks = [{ kind: 'text', text }]
  }
  return { status: statusOf(args), blocks, authoritative: false }
}

/**
 * 工具调用 → 报告：**`result.blocks` 优先**。
 *
 * 为什么不是 `planReport(args)`：`files`（改动读数）不归模型写——宿主在
 * `engine/file_edits.rs` 的 `attach_files_block` 把权威增删行数装进 **`result.blocks`**，
 * 同时 `finish.rs` 的 `apply_system_files_block` 把模型在 `args.blocks` 里写的那一块
 * 整块摘掉（或替换）。所以只看 `args` 会有两种错：模型没写就永远没有改动段；
 * 模型写了显示的是被后端剔掉的估算值。
 *
 * **判定看字段是否在场，不看数组长不长**：`result.blocks` 是数组就代表权威结果在场——
 * 空数组是「本次没有任何可展示的块」（后端「只删不补」的交付），**不能**回退到 `args`，
 * 否则会把后端刚删掉的估算值又画出来。只有 `result` 解不出来（非法 JSON / 历史行为空 /
 * 压根没有 `blocks` 字段）才退回 `args`：那是老形状的真实内容，比一张空白卡接近事实。
 *
 * `result` 明确 `ok:false` 时：不画卡，把 `error` 原文带出去，同时打上 `failed`
 * ——那一刻错误文案才是用户要看的；没带 `error` 也不能被说成「成功但没有内容」。
 */
export function planFromTool(args: unknown, result: unknown): Report {
  const res: unknown = typeof result === 'string' ? tryParse(result) : result
  const base = isObj(args) ? args : {}
  if (isObj(res) && res.ok === false) {
    const error = scalar(res.error)
    return error
      ? { status: null, blocks: [], authoritative: true, error, failed: true }
      : { status: null, blocks: [], authoritative: true, failed: true }
  }
  const hasAuthoritative = isObj(res) && Array.isArray(res.blocks)
  const fallback = planReport(args)
  return {
    status: isObj(res) ? statusFrom(res, base) : fallback.status,
    blocks: hasAuthoritative ? blocksOf(res.blocks) : fallback.blocks,
    authoritative: hasAuthoritative,
  }
}

/** 块数组归一（两个入口共用一份，不复制九种块的逻辑）。 */
function blocksOf(v: unknown): BlockView[] {
  const out: BlockView[] = []
  for (const raw of asArray(v)) {
    const b = oneBlock(raw)
    if (b) out.push(b)
  }
  return out
}

/** `status` 只认三个枚举值，其余（含缺失）→ `null`。 */
function statusOf(o: Record<string, unknown>): Report['status'] {
  const s = scalar(o.status)
  return (STATUSES as readonly string[]).includes(s) ? (s as Status) : null
}

/** 权威优先：`result` 里有 `status` 就用它（哪怕拼错 → `null`，不拿 `args` 的旧话充数）。 */
function statusFrom(res: Record<string, unknown>, args: Record<string, unknown>): Report['status'] {
  const raw = res.status
  return raw === undefined || raw === null ? statusOf(args) : statusOf(res)
}

/** `status` 的中文说法（头部徽章与 header 读数共用一份）。 */
export function statusLabel(status: Report['status']): string {
  return status === 'done' ? '已完成' : status === 'partial' ? '部分完成' : status === 'blocked' ? '受阻' : ''
}

/** 工具卡头部的读数：`已完成 · 5 块`（没有 status 就只报块数）。 */
export function reportTitle(report: Report): string {
  return [statusLabel(report.status), report.blocks.length > 0 ? `${report.blocks.length} 块` : '']
    .filter(Boolean)
    .join(' · ')
}
