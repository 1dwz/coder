/**
 * 文件类工具的展示器：`read_file` / `write_file` / `edit_file` / `list_dir`。
 *
 * ## 每个展示器只吃 `args` + `result`
 *
 * 这是硬约束（见 `types.ts` 文件头）：历史重放只有这两样。任何「运行时才知道」的事实
 * 都不许进来。
 *
 * ## `write_file` 不假装是 diff
 *
 * 它只有 `content`（整篇），**没有旧侧可比**。结果里也只有 `已写入 <path>（N 字节）`，
 * 推不出「新建」还是「覆盖」——所以动词一律是「写入」，不编一个推不出来的区分。
 */

import { diffLines, diffStats, foldRows, numberRows } from '@/features/thread/toolview/diff'
import {
  argsOf,
  bodyText,
  parseEnvelope,
  readRange,
  splitPath,
  strArg,
  type CodeLine,
  type Entry,
  type Stat,
  type ToolView,
} from '@/features/thread/toolview/types'

/** `read_file` 结果首行的元信息：`[行 1840-1935，全文共 1999 行；…]`。 */
type RangeMeta = { start: number; end?: number; total?: number; totalBytes?: number }

/**
 * 解析 `read_file` 首行的范围元信息。
 *
 * 三种真实形态（都出自 `tools/fs/mod.rs::render_lines` 与 `truncate_read_text`）：
 * - `[行 1840-1935，全文共 1999 行；…]` —— 行范围读取且读到末尾；
 * - `[行 100-，全文共 12345 字节但未读到末尾…]` —— 未指定 end_line；
 * - 无首行方括号 —— 全文读取（不走 `render_lines`）。
 *
 * 解析不出来**返回 null**，不猜：行号是给人定位的，猜错比不显示更糟。
 */
export function parseRangeHeader(firstLine: string): RangeMeta | null {
  const m = /^\[行\s*(\d+)-(\d*)[，,]\s*全文共\s*(\d+)\s*(行|字节)/.exec(firstLine.trim())
  if (!m) return null
  const start = Number(m[1])
  const end = m[2] ? Number(m[2]) : undefined
  const n = Number(m[3])
  if (!Number.isFinite(start)) return null
  if (m[4] === '行') return { start, end, total: n }
  return { start, end, totalBytes: n }
}

/**
 * 把带行号的正文拆成 `CodeLine[]`。
 *
 * 后端渲染成 `行号\t正文`（右对齐 5 位，见 `LINE_NO_WIDTH`）。
 * 不用 `split('\t')` 后取 `[1]`：正文自己也可能含 tab，那样会截断内容。
 */
function parseNumberedLines(lines: string[], meta: RangeMeta | null): CodeLine[] {
  const out: CodeLine[] = []
  // 没有元信息时按 1 起算——但此时正文里通常**不带**行号前缀（全文读取路径），
  // 那种情况在下面按「整行匹配 行号+tab」失败后退回原文。
  let expect = meta?.start ?? 1
  for (const raw of lines) {
    const m = /^\s*(\d+)\t(.*)$/.exec(raw)
    if (m) {
      out.push({ no: Number(m[1]), text: m[2]! })
      expect = Number(m[1]) + 1
    } else {
      out.push({ no: expect, text: raw })
      expect++
    }
  }
  return out
}

export function readFileView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const path = strArg(a, 'path') ?? ''
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const lines = text.split('\n')
  const meta = lines.length > 0 ? parseRangeHeader(lines[0]!) : null
  // 首行是元信息 → 它不进代码视图（已提到折叠态）
  const body = meta ? lines.slice(1) : lines
  const { dir, name } = splitPath(path)

  // 行范围后缀从**参数**取（`readRange` 是唯一实现）：结果首行在「读了全文」与
  // 「读失败」两种情况下都不给元信息，而参数总有。没给 `start_line` 就不加后缀。
  const range = readRange(args)

  // 读数两格：**本次规模**与**总量**。
  //
  // 本次规模的口径按可信度取：参数里有 `start_line` 时以后端回的执行读数为准
  // （`读 100–200 行` —— 它的末行号是真实读到的位置，比参数更可信，参数可能超出文件末尾），
  // 没有参数时退回后端首行元信息，两者都没有才算「整篇 / 未知」。
  // 总量同样两源：元信息的 `全文共 N 行` 优先，否则数本次拿到的非空行。
  const stats: Stat[] = []
  if (meta) {
    // **后端回的真实执行读数优先于参数**（参数只是意图）：`end` 缺失 = 它自己声明
    // 「没读到末尾」（`[行 100-，全文共 N 字节但未读到末尾…]`）。
    // 以前这里优先用参数、且把缺 `end` 一律写 `读 100–末 行`——两处都会把「只读了一段」
    // 说成「读到了最后一行」，用户与模型都据此认为内容完整（2026-12 审查 P3）。
    stats.push({
      text:
        meta.end !== undefined
          ? `读 ${meta.start}–${meta.end} 行`
          : `读 ${meta.start} 起（未读到末尾）`,
      role: 'range',
    })
  } else if (range.label) {
    stats.push({ text: range.label, role: 'range' })
  } else {
    // 整篇读取：不编一个「读 1–末」——那会让人以为模型指定了范围
    stats.push({ text: '', role: 'range' })
  }
  const seen = body.filter((l) => l !== '').length
  // 总量三源：行数元信息 > 字节元信息 > 本次拿到的非空行数（后者只是「本次」的口径，
  // 所以不写成「共 N 行」——那会被读成全文件共 N 行）。
  stats.push({
    text:
      meta?.total !== undefined
        ? `共 ${meta.total} 行`
        : meta?.totalBytes !== undefined
          ? `共 ${meta.totalBytes} 字节`
          : `${seen} 行`,
  })

  return {
    glyph: '▤',
    verb: '读取',
    target: name || path,
    detail: dir || undefined,
    targetRange: range.suffix,
    role: 'row',
    stats,
    body: {
      kind: 'code',
      lines: parseNumberedLines(body, meta),
      truncated: env.ok ? undefined : text,
    },
  }
}

export function writeFileView(args: unknown, _result: string | undefined): ToolView {
  const a = argsOf(args)
  const path = strArg(a, 'path') ?? ''
  const content = typeof a.content === 'string' ? a.content : ''
  const { dir, name } = splitPath(path)
  const lines = content.split('\n')
  // 末尾换行不多算一行（与 `splitLines` 同口径，但这里要保留空行以便如实显示）
  const count = content === '' ? 0 : content.endsWith('\n') ? lines.length - 1 : lines.length

  return {
    glyph: '✎',
    verb: '写入',
    target: name || path,
    detail: dir || undefined,
    role: 'row',
    // 结果（`已写入 <path>（N 字节）`）里既没有行数也没有「新建/覆盖」，
    // 所以读数只报参数里能确认的那一项，**不猜**。
    //
    // 两格：本次行数在前、总行数在后——**写入后文件就是这么多行**，两个数相等不是
    // 冗余而是口径：第一格与其它工具的「本次规模」同列，第二格与读取的「共 N 行」同列，
    // 这样同一竖列里出现的一直是同一类量。
    stats: [
      { text: `${count} 行` },
      { text: `共 ${count} 行` },
    ],
    body: {
      kind: 'code',
      lines: lines.slice(0, count).map((t, i) => ({ no: i + 1, text: t })),
      truncated: undefined,
    },
  }
}

/** 从结果里抽 `→ line N` 锚点（`edit_file` 每条编辑一行）。 */
export function parseAnchors(text: string): number[] {
  const out: number[] = []
  for (const m of text.matchAll(/→\s*line\s*(\d+)/g)) out.push(Number(m[1]))
  return out
}

/**
 * 从 `edit_file` 结果首行抽**真实落盘计数**（四档文案逐字对应 `edit/mod.rs::run`）。
 *
 * 为什么必须解析它而不是只数参数：`editsOf` 只能看到模型想改几处，看不到后端
 * 实际应用了几处。两者在失败路径上必然不同（原文没找到 / 出现次数不符），而折叠态
 * 若只报参数，就会在「一处都没应用」的失败卡上显示 `+0 −0`——徽标是 fail、读数是零，
 * 卡片在说什么取决于读者先看哪一半。
 *
 * 四档文案（后端逐字）：
 * - `✓ 已应用 N 个编辑`
 * - `DRY RUN：N 个编辑将应用，M 个失败（未写入）`
 * - `✗ edit aborted：requireAll=true，M 个失败，未写入任何文件`
 * - `✗ edit failed：M 个失败，**磁盘未改动**…` / `✗ edit failed：N 个应用，M 个失败…`
 *
 * 解析不出时返回空对象，调用方退回参数计数——**不猜**。
 */
function parseAppliedCount(text: string): { a?: number; failed?: boolean } {
  const head = text.trimStart()
  // 失败档优先判：它同时含「N 个应用，M 个失败」，先按失败判掉，免得被下一条吞成成功。
  if (/^✗\s*edit\s+(?:failed|aborted)/.test(head)) return { failed: true }
  const m = /^✓\s*已应用\s*(\d+)\s*个编辑/.exec(head)
  if (m) return { a: Number(m[1]) }
  const dry = /^DRY RUN：\s*(\d+)\s*个编辑将应用/.exec(head)
  if (dry) return { a: Number(dry[1]) }
  return {}
}

/** `edit_file` 参数里的一处编辑。 */
type Edit = { old: string; new: string }

/**
 * 抽出 `edit_file` 的全部编辑（与后端 `edit/mod.rs::parse` 同一套键名）。
 *
 * 三条来源都要认，否则批量编辑的 diff 会算成空的：
 * - `files[{path, edits[]}]`（多文件批量）；
 * - `edits[{oldText,newText}]`（单文件批量）；
 * - `old_string` / `new_string`（旧式单条）。
 */
export function editsOf(args: unknown): Array<{ path: string; edits: Edit[] }> {
  const a = argsOf(args)
  const readEdits = (list: unknown): Edit[] => {
    if (!Array.isArray(list)) return []
    const out: Edit[] = []
    for (const x of list) {
      if (!x || typeof x !== 'object') continue
      const o = x as Record<string, unknown>
      const old = strArg(o, 'oldText', 'old_string', 'search', 'find') ?? ''
      const neu = strArg(o, 'newText', 'new_string', 'replacement', 'replace') ?? ''
      if (old === '' && neu === '') continue
      out.push({ old, new: neu })
    }
    return out
  }

  const files = a.files
  if (Array.isArray(files)) {
    const out: Array<{ path: string; edits: Edit[] }> = []
    for (const f of files) {
      if (!f || typeof f !== 'object') continue
      const o = f as Record<string, unknown>
      const path = strArg(o, 'path', 'file', 'file_path', 'target') ?? ''
      const edits = readEdits(o.edits)
      if (edits.length) out.push({ path, edits })
    }
    if (out.length) return out
  }

  const path = strArg(a, 'path', 'file', 'file_path', 'target') ?? ''
  const batch = readEdits(a.edits)
  if (batch.length) return [{ path, edits: batch }]

  const oldStr = strArg(a, 'oldText', 'old_string', 'search', 'find')
  if (oldStr !== undefined) {
    const newStr = strArg(a, 'newText', 'new_string', 'replacement', 'replace') ?? ''
    return [{ path, edits: [{ old: oldStr, new: newStr }] }]
  }
  return []
}

export function editFileView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const targets = editsOf(args)
  const anchors = parseAnchors(text)

  // 折叠态读数（**2026-11-18 操作者要求）：`[0]` 只放绿字 `+N`、`[1]` 只放红字 `−M`。
  //
  // 旧形态是两格 `[+N −M] [N 处]`：增删两种颜色**挤在同一个槽里**，而成败还另有一个
  // 胶囊位置。结果就是“折叠行只能看到一个灰色的 `+3 −3`”——颜色被同一个 span 的
  // 父级取中，视觉上两个数字一样亮。现在把增与减拆成两个定宽槽，各自上色，
  // 与展开体的绿/红颜色对得上（`types.ts::Stat` 的槽位契约只锁下标含义，不锁文案）。
  //
  // 处数不再占槽：它是“想改几处”的规模读数，而两格给了更重要的两个量（增/删）。
  // 拿不到真实增删时（参数里没编辑内容）才退回 `[N 处] [空]`。
  const allRows = targets.flatMap((t) => t.edits.flatMap((e) => diffLines(e.old, e.new)))
  const { add, del } = diffStats(allRows)
  const landed = parseAppliedCount(text)
  const patchCount = landed.a ?? targets.reduce((n, t) => n + t.edits.length, 0)
  const stats: Stat[] =
    add > 0 || del > 0
      ? [
          { text: `+${add}`, tone: 'add' },
          { text: `−${del}`, tone: 'del' },
        ]
      : [{ text: patchCount === 0 ? '无编辑内容' : `${patchCount} 处` }, { text: '' }]

  const first = targets[0]
  const { dir, name } = splitPath(first?.path ?? strArg(a, 'path') ?? '')

  // 展开体用**第一处编辑**的 diff（多文件时按文件拆开更有信息量，
  // 但那要求每处的 anchor 分别对上——见下方 `files` 字段的多文件分支）
  const primary = first?.edits[0]
  const primaryRows = primary ? diffLines(primary.old, primary.new) : []
  const numbered = numberRows(primaryRows, anchors[0])
  const folded = foldRows(numbered, 3)

  // 这组读数来自**参数**（两侧原文）。参数里算得出 add/del，却算不出「后端实际
  // 应用了几处」——而**成败并不靠这两个数表达**：它归状态胶囊（`ToolView.state`）
  // 与左侧语义条（`sev`）。同一个判断画两处就会出现「胶囊说 ok、读数说失败」，
  // 那条历史已经踩过（旧版曾把失败档写成 `1 增 / 1 删` 并染成红色）。

  return {
    glyph: '✎',
    verb: '编辑',
    target: name || (first?.path ?? ''),
    detail: dir || undefined,
    role: 'row',
    stats,
    body: {
      kind: 'diff',
      rows: folded.filter((r): r is Extract<typeof r, { t: 'add' | 'del' | 'ctx' }> => r.t !== 'gap'),
      add,
      del,
      anchor: anchors[0],
      files: targets.map((t) => t.path).filter(Boolean),
    },
  }
}

/**
 * `list_dir` 的每行是 `{"name","type","size"[,"target"]}`（见 `fs/mod.rs::entry_line`）。
 *
 * 末尾可能有一行 `—— 目录项超过单次上限…` 的说明（截断时必须如实报出）。
 */
export function parseEntries(text: string): { entries: Entry[]; note?: string } {
  const entries: Entry[] = []
  let note: string | undefined
  for (const raw of text.split('\n')) {
    const line = raw.trim()
    if (!line) continue
    if (line.startsWith('——')) {
      note = line.replace(/^——\s*/, '').replace(/。$/, '')
      continue
    }
    if (!line.startsWith('{')) continue
    try {
      const o = JSON.parse(line) as Record<string, unknown>
      const name = typeof o.name === 'string' ? o.name : ''
      if (!name) continue
      const t = o.type
      entries.push({
        name,
        type: t === 'dir' || t === 'file' || t === 'link' ? t : '?',
        size: typeof o.size === 'number' ? o.size : 0,
        target: typeof o.target === 'string' ? o.target : undefined,
      })
    } catch {
      // 单行坏 JSON 跳过，不影响其它行（一条坏行不该让整个目录不可读）
    }
  }
  return { entries, note }
}

export function listDirView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const path = strArg(a, 'path') ?? '.'
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const { entries, note } = parseEntries(text)
  const dirs = entries.filter((e) => e.type === 'dir').length
  const { dir, name } = splitPath(path)

  // 两格：总项数在前、目录数在后。**目录数 0 也报**——「两项都不是目录」与
  // 「没读到项数」是两件事，空着会让后者不可区分。
  const stats: Stat[] =
    entries.length > 0
      ? [{ text: `${entries.length} 项` }, { text: dirs > 0 ? `${dirs} 目录` : '0 目录' }]
      : [{ text: '' }, { text: '' }]

  return {
    glyph: '▤',
    verb: '列目录',
    target: name || path,
    detail: dir || undefined,
    role: 'row',
    stats,
    body: {
      kind: 'entries',
      entries,
      note,
    },
  }
}

