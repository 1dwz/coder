// 流式正文的**增量** markdown 渲染：消除「打字机逐字输出」期间的两处闪屏。
//
// 闪屏的两个真实成因（都在本文件里被消除）：
//
// 1. **逐帧整段替换文本节点**：流式态曾把正文当纯文本塞进一个 `<div>`，每 16ms
//    （`App.jsx::TYPEWRITER_INTERVAL`）重设整段文本内容 → 每个 tick 都要把整段文字重新
//    做行盒换行与断行计算，长回复下表现为「持续抖动 / 花屏」。本模块把正文切成
//    「已冻结的前缀」与「仍在增长的尾块」，冻结前缀的渲染结果与 DOM 引用都稳定，
//    每 tick 只有尾块重渲染。
//
// 2. **streaming → done 的整段 DOM 重建**：旧实现在流式期间走纯文本路径、终态切到
//    markdown 路径，两种结构的节点无法复用 → 终态瞬间整块内容被卸载重建，肉眼可见
//    一次大闪烁（行高/字体/间距同时跳变）。本模块让流式期间**就走 markdown 路径**，
//    终态只是尾块又被冻结一次，DOM 前缀原样复用。
//
// 三条不可破坏的不变量（`streamMarkdown.test.mjs` 逐前缀断言，破坏即回归闪屏或错乱）：
// ① **无损**：`splitStreamBlocks(text)` 拼接结果与 `text` 逐字节相等——流式期间文本逐字增长，
//    任意中间前缀都必须无损，否则每帧都可能丢字/错位。
// ② **前缀性**：被判定为 `closed` 的内容恒为原文前缀。
// ③ **冻结安全**：短前缀里已冻结的内容，必须与更长前缀里同位置的内容逐字节相同。
//    这条最容易被忽略：CommonMark 允许「惰性续行」（lazy continuation）——紧跟段落之下、
//    无空行分隔的 `# 标题` 会被解析进**前一个段落**。因此块边界判据不是「这一行是不是块标记」，
//    而是「这一行与上一行是否**语法互斥**」。

/// 行首块标记。全部只认行首：正文块不会从行中间开始。
const RE_FENCE = /^ {0,3}(`{3,}|~{3,})/
const RE_HR = /^ {0,3}(?:\*{3,}|-{3,}|_{3,})\s*$/
const RE_QUOTE = /^ {0,3}>/
const RE_LIST = /^ {0,3}(?:[*+-]|\d{1,9}[.)])(?:\s|$)/
const RE_HEADING = /^ {0,3}#{1,6}(?:\s|$)/
const RE_INDENT = /^(?: {4}|\t)/

const isBlank = (line) => !line || !line.trim()

/// 行 `line` 与它上一行是否**语法互斥**（即 `line` 不可能是上一行的惰性续行，必然另起一块）。
///
/// 3a `prev` 为**空行**时恒为 true：空行已经终止上一个段落，所以任何行都不可能是它的续行
/// （`段落\n\n# 标题` 里的标题是一个独立块，而 `段落\n# 标题` 里的标题被惰性吸收进段落）。
/// 3b `prev` 非空行时逐条判定：`# 标题` 紧跟段落属于该段落（lax continuation），
/// 因此它紧跟引用（引用不能吸附段落）或围栏关闭行时才必然另起一块。
function startsNewBlock(prev, line) {
  if (!line) return false
  if (!prev.trim()) return true
  if (RE_HR.test(line)) return true
  if (RE_LIST.test(line)) return true
  if (RE_INDENT.test(line)) return true
  // 关闭围栏行紧跟开启围栏行：语法明确，必然是同一代码块的结束 + 新块
  if (RE_FENCE.test(prev) && RE_FENCE.test(line)) return true
  // 表格：分隔行紧跟表头行即为表格开始；与段落互斥（段落里 `| --- |` 只是普通文本）
  if (isTableDelimiterRow(line)) return true
  // 标题：上一行是引用时才必然新块
  if (RE_HEADING.test(line) && RE_QUOTE.test(prev)) return true
  return false
}

/// 表格分隔行（`| --- | :--: |` 形态）。
function isTableDelimiterRow(line) {
  if (!line.includes('|')) return false
  const cells = line.trim().replace(/^\||\|$/g, '').split('|')
  return cells.every((c) => /^:?-{1,}:?$/.test(c.trim()))
}

/// 扫描全部「块起始」行号（行 0 恒为第一个块的起点）。
function blockStartIndexes(lines) {
  const starts = [0]
  for (let i = 1; i < lines.length; i++) {
    if (isBlank(lines[i])) continue
    if (startsNewBlock(lines[i - 1], lines[i])) starts.push(i)
  }
  return starts
}

/**
 * 把流式正文切成块。每块是 `{ text, closed }`：
 * - `text` 含该块的全部字符（含块之间的分隔换行），保证 `join('') === 原文`；
 * - `closed === true` 表示块边界已确认、内容不会再增长，调用方可永久冻结它。
 *
 * **恒定返回 ≤ 2 个元素**：`[全部已冻结块的拼接, 尾块]`。这一点比看上去重要——
 * 块下标（React key / 冻结判定）因此不随流式增长而改变，已渲染的冻结块永远命中同一个
 * key，React 直接复用既有 DOM 前缀；若把每个块都作为独立元素返回，冻结块的数量会逐帧
 * 增加、数组长度持续变化，白白引入 diff 工作量。因此**没有块边界时返回单元素**（全是尾块）。
 */
export function splitStreamBlocks(text) {
  if (!text) return []
  if (!text.includes('\n')) return [{ text, closed: false }]
  const lines = text.split('\n')
  const starts = blockStartIndexes(lines)
  const tailStart = starts[starts.length - 1]
  const out = []
  if (tailStart > 0) {
    out.push({ text: `${lines.slice(0, tailStart).join('\n')}\n`, closed: true })
  }
  out.push({ text: lines.slice(tailStart).join('\n'), closed: false })
  return out
}

/// 统计「未闭合的围栏」数量（1 表示最后一处围栏代码块仍未结束）。
export function unclosedFenceCount(lines) {
  let depth = 0
  let openChar = null
  let openLen = 0
  for (const line of lines) {
    const m = RE_FENCE.exec(line)
    if (!m) continue
    const char = m[1][0]
    const len = m[1].length
    if (depth === 0) { depth = 1; openChar = char; openLen = len; continue }
    // 闭合必须同字符，且长度不短于开启围栏
    if (char === openChar && len >= openLen) { depth = 0; openChar = null; openLen = 0 }
  }
  return depth
}

/**
 * `splitStreamBlocks` 的便利包装：返回 `[{ key, text, closed, html, raw }]`。
 * - `html` 为渲染结果（`render` 由调用方注入，生产环境是 `marked.parse` + 净化）；
 * - 尾块若落在**未闭合围栏**内，`html` 为 `null`、`raw` 为原文——调用方以纯文本呈现，
 *   避免「先按普通文本渲染、围栏闭合后又整体变代码块」的反复重建；
 * - `closed` 对未闭合围栏的尾块恒为 false（它还得变成代码块）。
 */
export function renderStreamBlocks(text, render) {
  return splitStreamBlocks(text).map((b) => {
    const insideOpenFence = unclosedFenceCount(b.text.split('\n')) > 0
    return {
      key: b.closed ? 'frozen' : 'tail',
      text: b.text,
      closed: b.closed && !insideOpenFence,
      html: insideOpenFence ? null : render(b.text),
      raw: insideOpenFence ? b.text : null,
    }
  })
}
