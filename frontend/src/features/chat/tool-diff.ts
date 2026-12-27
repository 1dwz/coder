/**
 * 工具卡的行级 diff：从 `edit_file` / `write_file` 的**参数**算出增删行数与逐行视图。
 *
 * 参数形状有两种（都在后端 `tools/edit/mod.rs` 里被接受）：
 * - 旧式单条：`old_string` / `new_string`（后端还容忍 `search`/`find`、`replacement`/`replace`）；
 * - 批量：`edits[{oldText,newText}]` 或 `files[{path,edits:[{oldText,newText}]}]`。
 *
 * 只读 `old_string`/`new_string` 会让绝大多数批量编辑卡显示 `+0 −0`（2026-12 操作者报的缺陷）。
 */
import { asRecord, asString, diffLines, diffStats, type DiffRow } from '../../text/fmt'

export type DiffInfo = { rows: DiffRow[]; add: number; del: number }

const oldOf = (r: Record<string, unknown>) =>
  asString(r.oldText ?? r.old_string ?? r.search ?? r.find ?? '')
const newOf = (r: Record<string, unknown>) =>
  asString(r.newText ?? r.new_string ?? r.replacement ?? r.replace ?? '')

export function diffOf(view: string, args: unknown): DiffInfo | null {
  const a = asRecord(args)
  const hunks: { before: string; after: string }[] = []
  const pushEdits = (edits: unknown) => {
    if (!Array.isArray(edits)) return
    for (const e of edits) {
      const r = asRecord(e)
      hunks.push({ before: oldOf(r), after: newOf(r) })
    }
  }
  if (view === 'edit_file') {
    if (Array.isArray(a.files)) {
      for (const f of a.files) {
        const r = asRecord(f)
        pushEdits(r.edits)
        if (!Array.isArray(r.edits) && ('oldText' in r || 'old_string' in r)) {
          hunks.push({ before: oldOf(r), after: newOf(r) })
        }
      }
    } else if (Array.isArray(a.edits)) {
      pushEdits(a.edits)
    } else if (
      ['old_string', 'new_string', 'oldText', 'newText', 'search', 'find', 'replacement', 'replace'].some(
        (k) => typeof a[k] === 'string',
      )
    ) {
      hunks.push({ before: oldOf(a), after: newOf(a) })
    }
  } else if (view === 'write_file') {
    hunks.push({ before: '', after: asString(a.content ?? '') })
  } else {
    return null
  }
  if (hunks.length === 0) return null
  const rows: DiffRow[] = []
  for (const h of hunks) {
    const r = diffLines(h.before, h.after)
    // 多个 hunk 之间插一行省略，避免读成一处连续修改
    if (rows.length > 0) rows.push({ k: 'ctx', no: 0, text: '⋯' })
    rows.push(...r)
  }
  const { add, del } = diffStats(rows)
  return { rows, add, del }
}
