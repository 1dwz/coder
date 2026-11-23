import { describe, expect, it } from 'vitest'

import {
  begin,
  compactNoteText,
  fmtTokens,
  isNoteForSession,
  reject,
  settle,
  type CompactPlan,
} from './compactModel'

/**
 * 手动压缩状态机的回归。
 *
 * 为什么这些判据必须有测试：三个并发风险（连点 / 切会话 / 脏响应）都表现为
 * **界面上的静默错误**——要么白烧一次 token 压两遍，要么把别的会话的反馈画到
 * 当前会话上，要么替后端断言一句它没说过的话。它们都不会报错。
 */

const SID = 's1'

function running(): CompactPlan {
  return begin(null, SID)
}

describe('fmtTokens', () => {
  it('千分位缩写；非法值给 ?，不编造数字', () => {
    expect(fmtTokens(180_000)).toBe('180k')
    expect(fmtTokens(999)).toBe('999')
    expect(fmtTokens(0)).toBe('0')
    expect(fmtTokens(Number.NaN)).toBe('?')
    expect(fmtTokens(-1)).toBe('?')
  })
})

describe('连点保护', () => {
  it('running 时再 begin 原样返回同一份状态（后端没有去重，连点会压两遍）', () => {
    const first = running()
    const second = begin(first, SID)
    expect(second).toBe(first)
    expect(second.phase).toBe('running')
  })

  it('换了会话则重新开始（归属不同，不算连点）', () => {
    const first = running()
    const second = begin(first, 's2')
    expect(second).not.toBe(first)
    expect(second.owner).toBe('s2')
  })

  it('已结算后再点能开始新的一次', () => {
    const settled = settle(running(), SID, { compacted: true, dropped_count: 3, tokens_before: 100, tokens_after: 20 })
    expect(settled!.phase).toBe('settled')
    const again = begin(settled, SID)
    expect(again.phase).toBe('running')
  })
})

describe('切会话：归属不符一律丢弃', () => {
  it('结算的是别的会话 → 原样返回，不改当前状态', () => {
    const mine = running()
    const out = settle(mine, 'other', { compacted: true, dropped_count: 3, tokens_before: 1, tokens_after: 1 })
    expect(out).toBe(mine)
    expect(out!.phase).toBe('running')
  })

  it('失败也按归属丢弃', () => {
    const mine = running()
    expect(reject(mine, 'other', 'boom')).toBe(mine)
  })

  it('渲染处再验一次：别人的反馈不画在当前会话上', () => {
    const other = begin(null, 'other')
    expect(isNoteForSession(other, SID)).toBe(false)
    expect(isNoteForSession(other, 'other')).toBe(true)
    expect(isNoteForSession(null, SID)).toBe(false)
  })
})

describe('结算：脏响应不得被说成「没压成」', () => {
  it('响应不是对象 → 失败（不是「没有压缩」）', () => {
    for (const bad of [null, undefined, 42, 'x', []]) {
      const out = settle(running(), SID, bad)!
      expect(out.phase).toBe('failed')
      expect(out.note).toContain('压缩失败')
      expect(out.note).not.toContain('没有压缩')
    }
  })

  it('缺 compacted 字段 → 失败：那是在替后端断言它没动历史', () => {
    const out = settle(running(), SID, { dropped_count: 3, tokens_before: 1 })!
    expect(out.phase).toBe('failed')
    expect(out.note).toContain('缺少 compacted')
    // 反向对照：这条断言必须能区分「失败」与「没压成」两种文案
    expect(out.note).not.toContain('会话历史未被改动')
  })

  it('compacted=false 才是「没压成」，且要如实带原因并点明历史未被改动', () => {
    const out = settle(running(), SID, { compacted: false, reason: '会话太短' })!
    expect(out.phase).toBe('settled')
    expect(out.note).toContain('没有压缩：会话太短')
    expect(out.note).toContain('会话历史未被改动')
  })

  it('compacted=true 给出折叠条数与估算前后', () => {
    const out = settle(running(), SID, {
      compacted: true,
      dropped_count: 12,
      tokens_before: 180_000,
      tokens_after: 42_000,
    })!
    expect(out.phase).toBe('settled')
    expect(out.note).toBe('已折叠 12 条早期消息，估算 180k → 42k')
    expect(out.droppedCount).toBe(12)
  })

  it('失败信息带原文，不吞成因', () => {
    const out = reject(running(), SID, '会话有任务正在执行')!
    expect(out.phase).toBe('failed')
    expect(out.note).toBe('压缩失败：会话有任务正在执行')
    expect(out.error).toBe('会话有任务正在执行')
  })
})

/**
 * 回归：「首次点击、提示永远写不出来」的**契约侧**。
 *
 * 真实缺陷（2026-10-31 操作者报「运行了压缩上下文失败了？没有变化 没有反应」，
 * 而上下文实际从 220k 降到了 56.1k）：`Composer.runCompact` 把**闭包里的旧 `compact`**
 * 交给了 `settle`/`reject`。首次点击时 `prev === null`，而两者的第一句都是
 * 「不是 running 就原样返回」——于是返回 `null`，`reportCompact(null)` 又被
 * `isNoteForSession` 挡下，成功与失败**都写不出一条提示**。
 *
 * 本组只锁「传对 running 态才拿得到结果」这一侧。
 * **真正守住那次 bug 的用例在 `Composer.compact.test.tsx`**（组件层）：
 * 删掉/改坏 `settle` 内部的前置态判断**测不出来**（`prev=null` 时改前改后都返回 null），
 * 已实测确认那条是无效对照，所以不往这里放——写在表里的假守卫比没有守卫更糟。
 * 反向对照（真的会红）：把调用处改回 `compactSettle(compact, …)` → 组件层两条变红。
 */
describe('settle 的前置态契约（调用方必须传 running 态）', () => {
  it('传 null 返回 null：这就是「成功但界面没反应」的机制', () => {
    expect(settle(null, SID, { compacted: true, dropped_count: 343, tokens_before: 272000, tokens_after: 42000 })).toBeNull()
    expect(reject(null, SID, 'boom')).toBeNull()
  })

  it('传对 running 态才拿得到结果（正确用法）', () => {
    const out = settle(running(), SID, { compacted: true, dropped_count: 343, tokens_before: 272000, tokens_after: 42000 })
    expect(out).not.toBeNull()
    expect(out!.phase).toBe('settled')
    // 提示文本必须存在，否则 `reportCompact` 会因「空串」提前返回
    expect(compactNoteText(out)).toContain('已折叠 343 条')
  })
})

describe('compactNoteText：唯一一处汇成一句话', () => {
  it('running / failed / settled 三态都有文案，没有静默的空串', () => {
    expect(compactNoteText(running())).toContain('压缩中')
    expect(compactNoteText({ owner: SID, phase: 'failed', note: '压缩失败：x' })).toContain('x')
    expect(compactNoteText({ owner: SID, phase: 'settled', note: '已折叠 1 条' })).toBe('已折叠 1 条')
    expect(compactNoteText(null)).toBe('')
  })

  it('failed 但 note 为空时仍给出一句话（不返回空串）', () => {
    expect(compactNoteText({ owner: SID, phase: 'failed', note: '' })).toBe('压缩失败')
  })
})
