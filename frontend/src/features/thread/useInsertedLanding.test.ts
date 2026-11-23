import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import type { Row } from '@/features/thread/cut'
import { useInsertedLanding } from './useInsertedLanding'

/**
 * 「运行中插入」落位后的处置计划。
 *
 * 目标（操作者原话）：`提示条出现 → 提示条消失 → 消息记录里出现插入消息`。
 *
 * 真实缺陷（2026-10-30，连报三次）后端与渲染都正常，问题在**位置**：插入按轮边界
 * 落位，用户盯着底部时它在视口上方几十条（实测 57/40/35 条），界面在 pending
 * 归零后全程沉默。
 *
 * 本 hook 只产出**计划**、不碰 DOM。这是上一版踩坑的直接结果：把 `scrollIntoView`
 * 写在检测 effect 里会被紧随其后的贴底 effect 立刻拽回底部——滚了等于没滚。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-10-30T00:00:00Z', ...p, role: p.role } as ChatMessage
}
function ins(id: number): Row {
  return { kind: 'inserted', msg: msg({ id, role: 'user', kind: 'input', content: `i${id}` }), key: `i-${id}` }
}
function user(id: number): Row {
  return { kind: 'user', msg: msg({ id, role: 'user', content: `u${id}` }), key: `u-${id}` }
}
afterEach(() => {
  seq = 1
})

/**
 * 首屏数据未到时的空 `rows` 不得确立基线。
 *
 * 真实缺陷（2026-10-31 操作者报「当前刷新会跳转到 ↩ 任务执行中插入 这个地方，
 * 而不是最新消息」）：`Thread` 首帧 `data` 是 `undefined` → `rows = []`，
 * effect 于是把已知集合记成**空**。真实数据到达后，历史里**每一条**插入消息
 * 都被判成「刚落地」——实测该会话有 13 条 —— `focus` 指向其中最早的一条，
 * 把「打开会话落在底部」整个抢掉。
 *
 * 反向对照：去掉 `ready` 判据（`if (!ready) return` 删掉）→ 本组变红。
 */
describe('首帧数据未到：空 rows 不等于「没有插入」', () => {
  it('ready=false 时不确立基线，数据到达后历史插入仍算历史', () => {
    // 首帧：查询在飞，rows 空、ready 还假
    const { result, rerender } = renderHook(
      ({ rows, ready }) => useInsertedLanding(rows, 's1', true, ready),
      { initialProps: { rows: [] as Row[], ready: false } },
    )
    // 数据到达：整段历史里有三条插入，没有一条是「刚落地」的
    rerender({ rows: [ins(1), user(2), ins(3), ins(4)], ready: true })
    expect(result.current.focus).toBeNull()
    expect(result.current.prompt).toEqual([])
  })

  it('基线确立后，真正新增的插入照常触发（不因加判据而失效）', () => {
    const { result, rerender } = renderHook(
      ({ rows, ready }) => useInsertedLanding(rows, 's1', true, ready),
      { initialProps: { rows: [] as Row[], ready: false } },
    )
    const history = [ins(1), user(2)]
    rerender({ rows: history, ready: true })
    expect(result.current.focus).toBeNull()
    // 这条才是运行中真正插入的
    rerender({ rows: [...history, ins(9)], ready: true })
    expect(result.current.focus).toBe(9)
  })

  it('ready=false 期间的 rows 变化一律不处置（不抢滚动、不弹条）', () => {
    const { result, rerender } = renderHook(
      ({ rows, ready }) => useInsertedLanding(rows, 's1', false, ready),
      { initialProps: { rows: [user(1)] as Row[], ready: false } },
    )
    rerender({ rows: [user(1), ins(7)], ready: false })
    expect(result.current.prompt).toEqual([])
    expect(result.current.focus).toBeNull()
  })
})

describe('首屏 / 切会话：现有插入视为历史', () => {
  it('首屏就有的插入不提示也不滚（那是几天前的事）', () => {
    const { result } = renderHook(() => useInsertedLanding([ins(1), ins(2)], 's1', false, true))
    expect(result.current.prompt).toEqual([])
    expect(result.current.focus).toBeNull()
  })

  it('切会话后旧 id 不会被当成新落地（哪怕 id 相同）', () => {
    const rows = [ins(1)]
    const { result, rerender } = renderHook(({ sid }) => useInsertedLanding(rows, sid, false, true), {
      initialProps: { sid: 's1' },
    })
    rerender({ sid: 's2' })
    expect(result.current.prompt).toEqual([])
    expect(result.current.focus).toBeNull()
  })
})

describe('用户贴底：产出「滚到这条」的计划（= 消息出现）', () => {
  it('新落地时 focus 指向最后一条', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', true, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(10)] })
    expect(result.current.focus).toBe(10)
  })

  it('贴底时不弹提示（已经看见了，不该同时出提示条）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', true, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(10)] })
    expect(result.current.prompt).toEqual([])
  })

  it('consumeFocus 清掉计划（宿主滚完后调用，避免重复滚）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', true, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(10)] })
    expect(result.current.focus).toBe(10)
    act(() => {
      result.current.consumeFocus()
    })
    expect(result.current.focus).toBeNull()
  })
})

describe('用户脱底：只出提示，不产出滚动计划', () => {
  it('弹出待提示的 id，且 focus 保持 null（不得抢滚动位置）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', false, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(20)] })
    expect(result.current.prompt).toEqual([20])
    // 关键：不能把正在读历史的用户拽走
    expect(result.current.focus).toBeNull()
  })

  it('批量落地收敛成一次提示，且保序', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', false, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(30), ins(31)] })
    expect(result.current.prompt).toEqual([30, 31])
  })

  it('同一条不会重复提示（known 记忆生效）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', false, true), {
      initialProps: { rows: first },
    })
    const grown = [...first, ins(40)]
    rerender({ rows: grown })
    expect(result.current.prompt).toEqual([40])
    rerender({ rows: [...grown] })
    expect(result.current.prompt).toEqual([40])
  })

  it('dismiss 收起提示', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', false, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(50)] })
    act(() => {
      result.current.dismiss()
    })
    expect(result.current.prompt).toEqual([])
  })

  it('reveal 转为 focus 并收起提示（点「定位」的路径）', () => {
    const first = [user(1)]
    const { result, rerender } = renderHook(({ rows }) => useInsertedLanding(rows, 's1', false, true), {
      initialProps: { rows: first },
    })
    rerender({ rows: [...first, ins(60)] })
    act(() => {
      result.current.reveal(60)
    })
    expect(result.current.focus).toBe(60)
    expect(result.current.prompt).toEqual([])
  })
})
