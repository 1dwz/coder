import { describe, expect, it } from 'vitest'

import { POLISH_INPUT_LIMIT, canApplyPolish, polishNotes, validatePolishInput } from '@/features/composer/polishModel'

/**
 * 「优化指令」的纯函数判据。
 *
 * 这三条之所以值得单测：它们的失效形态全是**静默**的——空结果回填会把用户的正文清空；
 * 上限漂移会让用户「点了才被拒」；而两者在组件测试里都要等一次假网络往返才暴露。
 */
describe('优化指令：本地校验', () => {
  it('空串 / 纯空白被拒，且文案说清要先写内容', () => {
    expect(validatePolishInput('')).toContain('先写点内容')
    expect(validatePolishInput('   \n\t ')).toContain('先写点内容')
  })

  it('上限边界：等于上限放行，多一个字符即拒（与前端口径一致）', () => {
    expect(validatePolishInput('字'.repeat(POLISH_INPUT_LIMIT))).toBeNull()
    const over = validatePolishInput('字'.repeat(POLISH_INPUT_LIMIT + 1))
    expect(over).toContain('超长')
    // 提示里要带实际数字，否则用户不知道该删多少
    expect(over).toContain(String(POLISH_INPUT_LIMIT))
  })

  it('首尾空白不计入长度（用户误按空格不该被拒）', () => {
    const text = `  ${'字'.repeat(POLISH_INPUT_LIMIT)}  `
    expect(validatePolishInput(text)).toBeNull()
  })
})

describe('优化指令：回填判据', () => {
  it('空结果不得回填（模型只吐思考时正文为空，回填会清空输入框）', () => {
    expect(canApplyPolish('', '把 A 改成 B')).toBe(false)
    expect(canApplyPolish('   \n ', '把 A 改成 B')).toBe(false)
  })

  it('与原文逐字相同不得回填（上游原样回显时不该假装成功）', () => {
    expect(canApplyPolish('把 A 改成 B', '把 A 改成 B')).toBe(false)
    // 首尾空白不算差异
    expect(canApplyPolish('  把 A 改成 B  ', '把 A 改成 B')).toBe(false)
  })

  it('真正改写过则回填', () => {
    expect(canApplyPolish('把 A 改成 B，并跑测试', '把 A 改成 B')).toBe(true)
  })
})

describe('优化指令：结果可用的代价提示', () => {
  const base = { instruction: '把 A 改成 B', has_context: true, via_tool: true }

  /**
   * 上游身份泄漏被删之后必须说出来（2026-12 操作者报告）。
   *
   * 不说的话，用户看到的是「结果比我预期的少了一句」而无法归因——他既可能以为模型改错了，
   * 也可能以为自己记错了。要同时说清**条数**与**归因**（那是上游把它自己的设定写进了回复）。
   */
  it('身份泄漏行被删时报条数并点名归因（不是你的内容被改）', () => {
    const notes = polishNotes({ ...base, removed_identity: 1 })
    expect(notes).toHaveLength(1)
    expect(notes[0]).toContain('1 行')
    expect(notes[0]).toContain('上游')
    // 反向对照：把 `removed_identity` 那条分支删掉 → 本用例红（拿到空数组）
  })

  it('一切正常时不给任何提示（没有降级就不该噪声）', () => {
    expect(polishNotes(base)).toEqual([])
  })

  it('三类降级各一条：上下文为空 / 上游忽略强制工具 / 有提问被删', () => {
    expect(polishNotes({ ...base, has_context: false })).toHaveLength(1)
    expect(polishNotes({ ...base, via_tool: false })).toHaveLength(1)
    const removed = polishNotes({ ...base, removed_pending: 2 })
    expect(removed).toHaveLength(1)    // 条数必须说出来：用户要知道结果里少了几处，否则无法归因「怎么少了一半」
    expect(removed[0]).toContain('2')
  })

  it('同时发生多条时必须给全（提示槽只有一个，只能拼成一条）', () => {
    const notes = polishNotes({ ...base, has_context: false, via_tool: false, removed_pending: 1 })
    expect(notes).toHaveLength(3)
  })
})
