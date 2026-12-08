import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { earlierBatch, mergeEarlier } from './earlierMessages'

/**
 * 「加载更早的消息」的合并规则（纯函数层）。
 *
 * 形态是操作者 2026-12 亲自纠正的：不做抽屉、不改数据，**时间线一条不少**，
 * 只是默认从压缩点开始读、更早的按需取回（原话见 `earlierMessages.ts` 文件头）。
 *
 * 三条判据各自的失效形态：
 * - 批内顺序被重排 → 历史里的插入消息（`surface_seq` 中值锚定）会跳位置；
 * - 插在卡**之后** → 时间线读起来是「压缩点 → 1-200 原文 → 201-300」，
 *   而原文其实比压缩点更早；
 * - 未加载的批次也插入东西 → 「默认只读压缩点之后」这条承诺当场失效。
 *
 * 反向对照（改坏 → 报什么）：
 * - `mergeEarlier` 里把 `out.push(...batch)` 挪到 `out.push(m)` 之后 → 第 2 条红；
 * - 去掉 `if (batch && batch.length > 0)` 的长度判断 → 第 3 条红（空批次也会插，但不影响顺序，
 *   所以那条断言的是「顺序与条数同时正确」）；
 * - `earlierBatch` 的过滤条件改成 `m.id < summaryId`（范围推断）→ 第 1 条红
 *   （把上一次压缩折叠的行也拉进来了）。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's1',
    created_at: '2026-12-07T00:00:00Z',
    ...p,
    role: p.role,
  } as ChatMessage
}

const SUMMARY = msg({ id: 100, role: 'summary', content: '{}' })
const OLD = [
  msg({ id: 1, role: 'user', content: '早先那句需求', superseded_by: 100 }),
  msg({ id: 2, role: 'assistant', content: '早先那段回答', superseded_by: 100 }),
]
const NEW = [msg({ id: 101, role: 'user', content: '压缩之后的新一句' })]

describe('earlierBatch：批的边界就是检查点', () => {
  it('只取 superseded_by 指向本条检查点的行，且保持库里的既有顺序', () => {
    const other = msg({ id: 9, role: 'user', content: '上一次压缩折叠的行', superseded_by: 50 })
    const all = [other, ...OLD, SUMMARY, ...NEW]
    expect(earlierBatch(all, 100).map((m) => m.id)).toEqual([1, 2])
  })

  it('判据是等值而不是「id 比摘要行小」：多级压缩不会把上一批串进来', () => {
    const older = msg({ id: 9, role: 'user', content: '上一次压缩折叠的行', superseded_by: 50 })
    expect(earlierBatch([older, ...OLD], 100).map((m) => m.id)).toEqual([1, 2])
  })
})

describe('mergeEarlier：更早的批次插在检查点卡**之前**', () => {
  it('未加载任何批次时，原样返回（默认只读压缩点之后）', () => {
    const visible = [SUMMARY, ...NEW]
    expect(mergeEarlier(visible, new Map())).toEqual(visible)
  })

  it('加载后顺序是 [原文…][检查点卡][之后的消息]', () => {
    const visible = [SUMMARY, ...NEW]
    const out = mergeEarlier(visible, new Map([[100, OLD]]))
    expect(out.map((m) => m.id)).toEqual([1, 2, 100, 101])
  })

  it('空批次不插入任何东西（查不到 ≠ 插一段空白）', () => {
    const visible = [SUMMARY, ...NEW]
    const out = mergeEarlier(visible, new Map([[100, []]]))
    expect(out.map((m) => m.id)).toEqual([100, 101])
  })

  it('多条检查点各插各的（嵌套压缩：去重不可省，否则会出现两张同样的卡）', () => {
    const inner = msg({ id: 50, role: 'summary', content: '{}', superseded_by: 100 })
    const visible = [SUMMARY, ...NEW]
    const out = mergeEarlier(visible, new Map([[100, [inner]]]))
    // 50 号卡被并进 100 的批次里，而它自己那批（OLD）还没加载 → 顺序仍是 [50, 100, 101]
    expect(out.map((m) => m.id)).toEqual([50, 100, 101])
    // 内层卡自己的批次一旦加载，会插在 50 之前；此时 50 同时出现在「100 的批次」与
    // 「now-visible 的列表」里，**不去重就会渲染两张 50 号卡**
    //
    // 注意这是**幂等性**断言（把已合并结果再喂回去也不重复），不是生产接线——
    // 生产接线是 `mergeEarlier(data.messages, batches)`，见下一条。
    const again = mergeEarlier(out, new Map([
      [100, [inner]],
      [50, OLD],
    ]))
    expect(again.map((m) => m.id)).toEqual([1, 2, 50, 100, 101])
  })

  /**
   * **生产接线**下的嵌套压缩（2026-12 审查 P2，本条就是那个回归）。
   *
   * 旧实现只对 `visible` 里的 summary 行展开批次——而内层卡只存在于**外层批次的输出行**里，
   * 于是点了内层卡，那批原文一条也不进流，而卡片已显示「已加载」（`state` 按
   * 「数据取到没有」判）。长会话压第二次后，最早那段对话在界面上永远看不到。
   *
   * 把坏哪一处会让它红：把 `pushRow` 里 `if (batch) for (const f of batch) pushRow(f, depth + 1)`
   * 的递归换成不展开（只 `pushRow(f, depth + 1)` 不递归），本用例得到 `[50, 100, 101]`。
   */
  it('生产接线下加载内层卡：批里的 summary 行也要展开自己那批', () => {
    const inner = msg({ id: 50, role: 'summary', content: '{}', superseded_by: 100 })
    // 关键：visible 里**没有** 50 号卡，它只随 100 的批次进来（这正是生产形态）
    const visible = [SUMMARY, ...NEW]
    const out = mergeEarlier(visible, new Map([
      [100, [inner]],
      [50, OLD],
    ]))
    expect(out.map((m) => m.id)).toEqual([1, 2, 50, 100, 101])
  })
})
