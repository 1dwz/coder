/** 「加载更早的消息」纯逻辑：按检查点分批，插到所属检查点卡之前。 */
import type { Msg } from '../../api/types'

/** 某条检查点折叠掉的那批原文（`superseded_by === summaryId`）。 */
export function earlierBatch(all: readonly Msg[], summaryId: number): Msg[] {
  return all.filter((m) => m.superseded_by === summaryId)
}

/** 检查点信封里记的被折叠条数（0 = 没给）。 */
export function checkpointDropped(m: Msg): number {
  try {
    const v = JSON.parse(m.content ?? '') as Record<string, unknown>
    const n = Number(v.dropped_count)
    return Number.isFinite(n) && n > 0 ? n : 0
  } catch {
    return 0
  }
}

/** 合并已加载批次：插在所属检查点之前；去重并递归展开嵌套检查点。 */
export function mergeEarlier(visible: readonly Msg[], batches: ReadonlyMap<number, readonly Msg[]>): Msg[] {
  if (batches.size === 0) return visible as Msg[]
  const out: Msg[] = []
  const seen = new Set<number>()
  const MAX_DEPTH = 64
  const pushRow = (m: Msg, depth: number) => {
    if (seen.has(m.id)) return
    seen.add(m.id)
    if (m.role === 'summary' && depth < MAX_DEPTH) {
      const batch = batches.get(m.id)
      if (batch) for (const f of batch) pushRow(f, depth + 1)
    }
    out.push(m)
  }
  for (const m of visible) pushRow(m, 0)
  return out
}

export type EarlierState = 'idle' | 'loading' | 'done' | 'empty' | 'error'
