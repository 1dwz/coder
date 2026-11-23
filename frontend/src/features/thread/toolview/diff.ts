/**
 * LCS 行差异（纯函数，无 DOM）。
 *
 * ## 为什么自己写而不是引 diff 库
 *
 * 本仓前端依赖表里没有任何 diff 包（见 `frontend/package.json`），而这里的需求很窄：
 * **两侧都是完整文本、要给人读、规模小**（`edit_file` 的一次 `old_string`/`new_string`
 * 通常几十行）。为此引一个库要连带接受它的输出格式、hunk 策略与体积，而那些恰好是
 * 我们要自己定口径的地方。
 *
 * ## 输入从哪来（这条决定了它能算对什么）
 *
 * `edit_file` 的**参数**里带着两侧原文：
 * - 旧式：`old_string` / `new_string`；
 * - 批量：`edits[{oldText,newText}]`、`files[{path,edits}]`。
 *
 * 结果字符串里则只有 `✓ edit #1 → line 3175 (exact)` 这样的**定位锚点**（行号、匹配方式）。
 * 所以：**diff 内容来自参数，行号来自结果**。这也是「历史重放能还原同样 diff」的原因
 * ——两者都在 `messages` 表里。
 *
 * `write_file` 只有 `content`（整篇），没有旧侧可比，**它不是 diff**，不走这里。
 */

import type { DiffRow } from '@/features/thread/toolview/types'

/** 把文本切成行；统一 CRLF，且**不产生尾随空行**（`a\n` 是 1 行，不是 2 行）。 */
export function splitLines(s: string): string[] {
  const t = s.replace(/\r\n/g, '\n').replace(/\r/g, '\n')
  if (t === '') return []
  const lines = t.split('\n')
  // `"a\n"` → ["a", ""]：末尾那个空串是「换行符之后没有内容」，不是一行空行。
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop()
  return lines
}

/**
 * 逐行 LCS 差异。
 *
 * 判据（`add` / `del` 的行数必须与 `diffStats` 完全一致——同一份实现只算一次）：
 * - 两侧相同的行 → `ctx`；
 * - 只在旧侧出现 → `del`；
 * - 只在新侧出现 → `add`；
 * - **相同前缀/后缀先剥离**再看中间：真实编辑绝大多数是「改几行、其余不动」，
 *   不剥离会让 LCS 矩阵对整篇文件展开（一个 2000 行的文件就是 4M 格），
 *   而收益只是把中间那几行的对应关系算得更「标准」一些。
 *
 * 剥离后的中间段才走完整 LCS：它通常只有几十行。
 */
export function diffLines(oldText: string, newText: string): DiffRow[] {
  const A = splitLines(oldText)
  const B = splitLines(newText)

  let head = 0
  while (head < A.length && head < B.length && A[head] === B[head]) head++
  let tailA = A.length
  let tailB = B.length
  while (tailA > head && tailB > head && A[tailA - 1] === B[tailB - 1]) {
    tailA--
    tailB--
  }

  const midA = A.slice(head, tailA)
  const midB = B.slice(head, tailB)

  const rows: DiffRow[] = []
  for (let i = 0; i < head; i++) rows.push({ t: 'ctx', text: A[i]! })

  // 中间段：LCS 回溯。规模已被前后缀剥离压到「真正变动的部分」。
  const n = midA.length
  const m = midB.length
  if (n === 0 && m === 0) {
    // 无变动：整段都是 ctx（已在上面 push）
  } else if (n === 0) {
    for (const line of midB) rows.push({ t: 'add', text: line })
  } else if (m === 0) {
    for (const line of midA) rows.push({ t: 'del', text: line })
  } else {
    // `dp[i][j]` = midA[i..] 与 midB[j..] 的 LCS 长度
    const dp: Uint32Array[] = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1))
    for (let i = n - 1; i >= 0; i--) {
      const row = dp[i]!
      const next = dp[i + 1]!
      for (let j = m - 1; j >= 0; j--) {
        row[j] = midA[i] === midB[j] ? next[j + 1]! + 1 : Math.max(next[j]!, row[j + 1]!)
      }
    }
    let i = 0
    let j = 0
    while (i < n && j < m) {
      if (midA[i] === midB[j]) {
        rows.push({ t: 'ctx', text: midA[i]! })
        i++
        j++
      } else if (dp[i + 1]![j]! >= dp[i]![j + 1]!) {
        rows.push({ t: 'del', text: midA[i]! })
        i++
      } else {
        rows.push({ t: 'add', text: midB[j]! })
        j++
      }
    }
    while (i < n) rows.push({ t: 'del', text: midA[i++]! })
    while (j < m) rows.push({ t: 'add', text: midB[j++]! })
  }

  for (let i = tailA; i < A.length; i++) rows.push({ t: 'ctx', text: A[i]! })
  return rows
}

/** 差异计数。**与 `diffLines` 共用同一份 rows**，不重算一遍（两份必然漂移）。 */
export function diffStats(rows: DiffRow[]): { add: number; del: number } {
  let add = 0
  let del = 0
  for (const r of rows) {
    if (r.t === 'add') add++
    else if (r.t === 'del') del++
  }
  return { add, del }
}

/**
 * 给 diff 行编号（旧侧序号与新侧序号分别推）。
 *
 * `anchor` 是这一处编辑在原文件里的起始行号（来自结果的 `→ line N`）。
 * 没有 anchor 时用 1 起——此时行号是**相对本片段**的，界面上必须能看出这一点
 * （渲染层据此显示 `+N` 前缀或省略行号，见 `DiffView`）。
 */
export function numberRows(rows: DiffRow[], anchor?: number): DiffRow[] {
  let oldNo = anchor ?? 1
  let newNo = anchor ?? 1
  return rows.map((r) => {
    if (r.t === 'add') {
      const out = { ...r, no: newNo }
      newNo++
      return out
    }
    if (r.t === 'del') {
      const out = { ...r, no: oldNo }
      oldNo++
      return out
    }
    const out = { ...r, no: newNo }
    oldNo++
    newNo++
    return out
  })
}

/**
 * 收敛过长 diff：只保留变动行附近的上下文，中间插入「⋯ 跳过 N 行」。
 *
 * 为什么必须有：一个 3000 行的文件里改 3 行，整篇铺出来既慢又没法读；
 * 而用户真正要看的就是那 3 行前后几行。
 *
 * `context` 是变动行两侧保留的行数（缺省 3，与 `git diff -U3` 一致）。
 * 返回的 `gap` 标记由渲染层画成一行省略提示。
 */
type FoldedRow = DiffRow | { t: 'gap'; skipped: number }

export function foldRows(rows: DiffRow[], context = 3): FoldedRow[] {
  if (rows.length === 0) return []
  const keep = new Uint8Array(rows.length)
  let any = false
  for (let i = 0; i < rows.length; i++) {
    if (rows[i]!.t === 'ctx') continue
    any = true
    const lo = Math.max(0, i - context)
    const hi = Math.min(rows.length - 1, i + context)
    for (let k = lo; k <= hi; k++) keep[k] = 1
  }
  if (!any) return rows // 没有变动行（例如纯上下文）：整段原样给，不折叠

  const out: FoldedRow[] = []
  let skipped = 0
  for (let i = 0; i < rows.length; i++) {
    if (keep[i]) {
      if (skipped > 0) {
        out.push({ t: 'gap', skipped })
        skipped = 0
      }
      out.push(rows[i]!)
    } else {
      skipped++
    }
  }
  if (skipped > 0) out.push({ t: 'gap', skipped })
  return out
}
