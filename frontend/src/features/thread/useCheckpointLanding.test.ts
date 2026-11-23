import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import type { Row } from '@/features/thread/cut'
import { checkpointDomId, checkpointIds, collapsedCount, newlyCompacted } from './insertedLanding'
import { useCheckpointLanding } from './useCheckpointLanding'

/**
 * 「压缩后检查点落在上方」的处置计划。
 *
 * 操作者原话（2026-10-31）：「运行了压缩上下文失败了？没有变化 没有反应」，
 * 紧接着「上下文 56.1k/800k (7%) 有变化了 … 问题是界面没有任何反馈啊 比如插入一条压缩消息？」
 *
 * 实测结论：**不是失败**。后端压缩成功（220k → 56.1k）、`role='summary'` 落库、
 * `/messages` 返回它、`CheckpointCard` 也渲染了（CDP 探针在 `.f-thread__scroll`
 * 里数出 3 张 `.f-ckpt`）。断点在**位置**：检查点行落在被折叠区间的起点
 * （后端 `surface_seq = MIN - 0.5`），于是它是对话流的**第一行**，
 * 而用户在底部——中间隔着整个被折叠区间（实测 343 条）。
 *
 * **第二版修正（2026-11-01，同为操作者报告）**：第一版照抄插入那边的
 * 「贴底 → 直接把视口滚到卡上」，实测把人从底部拽到对话流第一行：
 *
 * > 手动点击压缩上下文 会聚焦跳转到 🗜 上下文检查点 · 折叠 258 条 · 估算 386k → 33.4k
 * > 预期应该继续保持在底部
 *
 * 这一跳只有代价：压缩不改流尾部，用户正要「压完接着说」。
 * 所以本 hook 现在**任何分支都不产出 `focus`**，`focus` 只由人点「查看检查点」产生。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-10-31T00:00:00Z', ...p, role: p.role } as ChatMessage
}
function ck(id: number, dropped = 343): Row {
  return {
    kind: 'checkpoint',
    msg: msg({ id, role: 'summary', content: '{}' }),
    key: `ck-${id}`,
    summary: { brief: 'x', dropped, before: 272000, after: 42000 },
  }
}
function user(id: number): Row {
  return { kind: 'user', msg: msg({ id, role: 'user', content: `u${id}` }), key: `u-${id}` }
}
afterEach(() => {
  seq = 1
})

describe('checkpointIds / newlyCompacted / collapsedCount：纯函数判据', () => {
  it('只认 checkpoint 行（notice / inserted / user 不得混进来）', () => {
    const rows: Row[] = [
      ck(1),
      user(2),
      { kind: 'inserted', msg: msg({ id: 3, role: 'user', kind: 'input' }), key: 'i-3' },
      { kind: 'notice', msg: msg({ id: 4, role: 'user', kind: 'context' }), key: 'n-4' },
      ck(5),
    ]
    expect(checkpointIds(rows)).toEqual([1, 5])
  })

  it('保序且不修改入参（known 由调用方合并）', () => {
    const known = new Set<number>([3])
    const rows: Row[] = [ck(1), ck(3), ck(7)]
    expect(newlyCompacted(known, rows)).toEqual([1, 7])
    // 纯函数：known 不被它改掉，否则「先算 diff 再决定要不要提示」就做不到
    expect([...known]).toEqual([3])
  })

  it('DOM id 按消息 id 稳定（提示条的「定位」靠它找元素）', () => {
    expect(checkpointDomId(258056)).toBe('ck-258056')
  })

  it('collapsedCount 取信封里的 dropped（不是检查点个数）', () => {
    // 为何必须钉：第一版提示条写的是 `已折叠 {prompt.length} 段` ——
    // 一次压缩只产生 1 张卡，于是折掉 258 条的压缩被说成「已折叠 1 段」，
    // 而卡片头写「折叠 258 条」。两个数字同屏矛盾。
    const rows: Row[] = [ck(1, 258), user(2), ck(3, 40)]
    expect(collapsedCount(rows, [1])).toBe(258)
    expect(collapsedCount(rows, [3, 1])).toBe(298)
  })

  it('collapsedCount 只数指定 id（别的会话/别的检查点不掺进来）', () => {
    const rows: Row[] = [ck(1, 258), ck(2, 40)]
    expect(collapsedCount(rows, [2])).toBe(40)
  })

  it('dropped 缺失（旧库信封 / 硬裁剪）时记 0，不被当成脏数据', () => {
    // `CheckpointCard` 对 0 的处置是「不显示」——这里是同一条口径的另一半：
    // 前端算不出条数就如实给 0，绝不按卡片个数硬凑一个数出来。
    expect(collapsedCount([ck(1, 0)], [1])).toBe(0)
  })
})

describe('首帧数据未到：空 rows 不等于「没有检查点」', () => {
  it('ready=false 时不确立基线，数据到达后历史检查点仍算历史', () => {
    // 真实风险：该会话实测有 3 个检查点。若首帧空 rows 就确立基线，
    // 数据到达后 3 个全被判成「刚落地」，提示条会在首屏弹出（一条假事实：
    // 那几次压缩是几天前的）。
    //
    // 反向对照：删掉 `if (!ready) return` → 本用例变红。
    const { result, rerender } = renderHook(
      ({ rows, ready }) => useCheckpointLanding(rows, 's1', ready),
      { initialProps: { rows: [] as Row[], ready: false } },
    )
    rerender({ rows: [ck(257228), user(1), ck(257684), ck(258056)], ready: true })
    expect(result.current.focus).toBeNull()
    expect(result.current.prompt).toEqual([])
  })

  it('基线确立后，真正新增的检查点照常触发（不因加判据而失效）', () => {
    const { result, rerender } = renderHook(
      ({ rows, ready }) => useCheckpointLanding(rows, 's1', ready),
      { initialProps: { rows: [] as Row[], ready: false } },
    )
    const history = [ck(1), user(2)]
    rerender({ rows: history, ready: true })
    expect(result.current.prompt).toEqual([])
    rerender({ rows: [ck(9, 258), ...history], ready: true })
    expect(result.current.prompt).toEqual([9])
    expect(result.current.dropped).toBe(258)
  })
})

describe('首屏 / 切会话：现有检查点视为历史', () => {
  it('首屏就有的检查点不提示（否则一进会话就弹「刚压缩过」）', () => {
    const { result } = renderHook(() => useCheckpointLanding([ck(1), ck(2)], 's1', true))
    expect(result.current.prompt).toEqual([])
    expect(result.current.focus).toBeNull()
  })

  it('切会话后旧 id 不会被当成新落地（哪怕 id 相同）', () => {
    const rows = [ck(1)]
    const { result, rerender } = renderHook(({ sid }) => useCheckpointLanding(rows, sid, true), {
      initialProps: { sid: 's1' },
    })
    rerender({ sid: 's2' })
    expect(result.current.prompt).toEqual([])
    expect(result.current.focus).toBeNull()
  })
})

describe('新检查点落地：只出提示条，绝不抢滚动位置', () => {
  /**
   * 核心回归（2026-11-01 操作者报「会聚焦跳转… 预期应该继续保持在底部」）。
   *
   * **反向对照**：在 `useCheckpointLanding` 的落地分支里加回
   * `setFocus(fresh[fresh.length - 1]!)`（第一版的写法）→ 本组 2 条立刻变红。
   *
   * 注意本 hook 已**不接收 `pinned`**：贴底与脱底是同一处置。第一版按
   * `pinned` 分两支，贴底那支正是那次「被拽到顶」的成因。
   */
  it('新检查点出现时只出提示条，focus 保持 null（哪怕用户贴着底）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [ck(10, 258), ...first] })
    expect(result.current.prompt).toEqual([10])
    expect(result.current.dropped).toBe(258)
    // 关键：不得把人从底部拽到对话流第一行
    expect(result.current.focus).toBeNull()
  })

  it('连着落地两次压缩也都不滚；提示条说的是「刚才那一下」，只报最新那次的条数', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [ck(10, 100), ...first] })
    expect(result.current.focus).toBeNull()
    expect(result.current.dropped).toBe(100)
    rerender({ rows: [ck(11, 40), ck(10, 100), ...first] })
    expect(result.current.focus).toBeNull()
    // **只报本次新落地的那张**（`prompt` 是本轮的 diff，不是历史累积）：
    // 旧那张已在 `known` 里，重复报会变成「同一条压缩提示条一直跟着你走」。
    expect(result.current.prompt).toEqual([11])
    expect(result.current.dropped).toBe(40)
  })

  it('同一条不会重复提示（known 记忆生效）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    const grown = [ck(30), ...first]
    rerender({ rows: grown })
    expect(result.current.prompt).toEqual([30])
    rerender({ rows: [...grown] })
    expect(result.current.prompt).toEqual([30])
  })

  it('reveal 转为 focus 并收起提示（这是 focus 的唯一来源 = 人的明确动作）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [ck(40), ...first] })
    act(() => {
      result.current.reveal(40)
    })
    expect(result.current.focus).toBe(40)
    expect(result.current.prompt).toEqual([])
    expect(result.current.dropped).toBe(0)
  })

  it('consumeFocus 清掉计划（宿主滚完后调用，避免重复滚）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [ck(60), ...first] })
    act(() => {
      result.current.reveal(60)
    })
    expect(result.current.focus).toBe(60)
    act(() => {
      result.current.consumeFocus()
    })
    expect(result.current.focus).toBeNull()
  })

  it('dismiss 收起提示', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useCheckpointLanding(rows, 's1', true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [ck(50), ...first] })
    act(() => {
      result.current.dismiss()
    })
    expect(result.current.prompt).toEqual([])
    expect(result.current.dropped).toBe(0)
  })
})
