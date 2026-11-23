import { describe, expect, it } from 'vitest'

import { POLISH_INPUT_LIMIT, canApplyPolish, validatePolishInput } from '@/features/composer/polishModel'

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
