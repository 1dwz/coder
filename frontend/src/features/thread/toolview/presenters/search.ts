/**
 * `search_code` 的展示器。
 *
 * ## 结果格式（`tools/search.rs::render`，逐字依据源码）
 *
 * ```
 * 路径:行号: 内容          ← 命中行（`:` 分隔）
 * 路径:行号- 内容          ← 带 context 时的上下文行（`-` 分隔）
 * —— 匹配 11 处（输出 11 行），涉及 7 个文件；实际扫描 168 个文件.
 * ```
 *
 * 末尾那句 `—— …` 是**统计**，不是命中；它在折叠态要变成读数（`11 处 / 7 文件`），
 * 因为那才是人判断「要不要点开」的依据。
 *
 * ## 为什么按文件分组而不是照抄行
 *
 * 一段 100 条的搜索命中里，人先看「哪些文件」，再看「那几行」。
 * 平铺会让同一个文件出现十几次，而文件名每次都要重读一遍。
 */

import {
  argsOf,
  bodyText,
  parseEnvelope,
  strArg,
  type MatchRow,
  type Stat,
  type ToolView,
} from '@/features/thread/toolview/types'

/** 搜索结果的统计句（末尾那行）。 */
type SearchStats = { matched: number; files: number; scanned?: number; note: string }

/**
 * 解析末尾统计句。**只认 `——` 开头的最后一行**，不做模糊匹配——
 * 正文里完全可能出现「匹配」这个词（本仓的注释里就有）。
 */
export function parseSearchNote(text: string): SearchStats | null {
  const lines = text.split('\n')
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i]!.trim()
    if (!line) continue
    if (!line.startsWith('——')) return null
    const body = line.replace(/^——\s*/, '').replace(/\.$/, '')
    const m = /匹配\s*(\d+)\s*处.*?涉及\s*(\d+)\s*个文件(?:；实际扫描\s*(\d+)\s*个文件)?/.exec(body)
    if (!m) return { matched: 0, files: 0, note: body }
    return {
      matched: Number(m[1]),
      files: Number(m[2]),
      scanned: m[3] ? Number(m[3]) : undefined,
      note: body,
    }
  }
  return null
}

/**
 * 拆命中行。返回 `是否命中`（`:` → 命中，`-` → 上下文）。
 *
 * 判据是**行号后面的那个分隔符**，不是「行里有没有冒号」：
 * 正文（尤其是本仓的注释）里到处是冒号，按后者判会把上下文行全标成命中。
 */
export function parseMatchLine(line: string): { path: string; no: number; text: string; hit: boolean } | null {
  const m = /^(.*?):(\d+)([:-])\s?(.*)$/.exec(line)
  if (!m) return null
  const path = m[1]!
  if (!path || path.startsWith('——')) return null
  const no = Number(m[2])
  if (!Number.isFinite(no)) return null
  return { path, no, text: m[4]!, hit: m[3] === ':' }
}

export function searchView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const stats = parseSearchNote(text)

  // 命中行 = 去掉末尾统计句之后的那些
  const lines = text.split('\n')
  const bodyLines = stats ? lines.slice(0, lines.findLastIndex((l) => l.trim().startsWith('——'))) : lines

  const groups: Array<{ path: string; rows: MatchRow[] }> = []
  const at = new Map<string, number>()
  for (const raw of bodyLines) {
    if (!raw.trim()) continue
    if (raw.trim().startsWith('——')) continue
    const p = parseMatchLine(raw)
    if (!p) continue
    let idx = at.get(p.path)
    if (idx === undefined) {
      idx = groups.length
      at.set(p.path, idx)
      groups.push({ path: p.path, rows: [] })
    }
    groups[idx]!.rows.push({ no: p.no, text: p.text, hit: p.hit })
  }

  const needles = [
    strArg(a, 'pattern'),
    ...(Array.isArray(a.patterns) ? a.patterns.filter((x): x is string => typeof x === 'string') : []),
  ].filter((x): x is string => typeof x === 'string' && x.trim() !== '')

  // 两条读数**两个固定格位**：命中规模在前、扫描规模在后。
  //
  // 一条读数里塞三样东西是「不统一」的直接成因（2026-11 操作者截图：同一列里
  // `1 处 / 1 文件 扫 13` 与 `无匹配` 宽窄差一倍，读数起点于是落不到同一条竖线上）。
  // 拆成两格后每格只表达一件事，格宽由列宽钉住，内容长短不再影响位置。
  // 「没搜到」不再另写一句 `无匹配`：`0 处 / 0 文件` 就是同一件事，两张说法并存
  // 只会让人怀疑「无匹配」与「0 处」是不是两种情况。是否真的一处都没有、以及
  // 「有文件被跳过」这个前提，展开体末尾的统计句里逐字写着。
  const stat: Stat[] = []
  if (stats) {
    stat.push({ text: `${stats.matched} 处 / ${stats.files} 文件` })
    stat.push({ text: stats.scanned !== undefined ? `扫 ${stats.scanned}` : '' })
  } else if (groups.length === 0) {
    // 连统计句都没有（旧结果 / 外部写入）：如实说没拿到读数，不编一个 0。
    // 第二格空着：「没统计」与「扇描了 0 个」不得混为一谈。
    stat.push({ text: '无统计' })
    stat.push({ text: '' })
  } else {
    // 有命中行但没有统计句：能数出来的只有命中数，扇描数未知——不编一个 0。
    stat.push({ text: `${groups.reduce((n, g) => n + g.rows.filter((r) => r.hit).length, 0)} 处 / ${groups.length} 文件` })
    stat.push({ text: '' })
  }

  return {
    glyph: '⌕',
    verb: '搜索',
    target: needles.length ? needles.map((n) => `"${n}"`).join(' | ') : '(未指定模式)',
    detail: strArg(a, 'path') ?? undefined,
    role: 'row',
    stats: stat,
    body: {
      kind: 'matches',
      groups,
      note: stats?.note,
    },
  }
}

