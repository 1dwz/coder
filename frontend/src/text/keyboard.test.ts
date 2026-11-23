import { describe, expect, it } from 'vitest'

import { isImeComposing } from '@/text/keyboard'

/**
 * 输入法组字判据（`text/keyboard.ts`）。
 *
 * # 守的真实事故形态
 *
 * 本仓界面全是中文，操作者必然用输入法。而输入法**上屏候选词**的那一下仍会派发
 * `keydown` —— 不看这条标记，`Composer` 的 Enter 会把半截话当消息**发出去**，
 * Esc 会**停掉正在跑的任务**。两者都是「发出去就改不了」。
 *
 * 全仓在本次修复前 `isComposing` 的命中数是 **0**（`search_code` 实测），
 * 所以这组用例不是补覆盖率，是补一条从未存在过的防护。
 */

describe('isImeComposing：两条判据都要认', () => {
  it('isComposing=true（W3C 标准字段）→ 组字中', () => {
    expect(isImeComposing({ isComposing: true })).toBe(true)
  })

  it('keyCode=229（只有老实现 / 部分输入法填这条）→ 组字中', () => {
    // 只认 isComposing 会在这些输入法下**100% 复现**误触发（每次上屏都发一条消息）。
    // 反向对照：把 `e.keyCode === 229` 这一支删掉 → 本用例红。
    expect(isImeComposing({ isComposing: false, keyCode: 229 })).toBe(true)
    expect(isImeComposing({ keyCode: 229 })).toBe(true)
  })

  it('原生事件层也要认（React 合成事件不保证镜像这两个字段）', () => {
    // 只读外层会在「原生有、合成没有」的 React 版本上静默失效——
    // 而那种失效在单测里看不出来（单测构造的对象恰好两层都填了）。
    expect(isImeComposing({ nativeEvent: { isComposing: true } })).toBe(true)
    expect(isImeComposing({ nativeEvent: { keyCode: 229 } })).toBe(true)
  })

  it('普通按键 → 不是组字（不得把正常输入也挡掉）', () => {
    // 这条是**反向**防线：判据写宽了（例如 `keyCode !== undefined`）会让中文界面
    // 的 Enter 全部失效——那比误发更难察觉（用户只会觉得「按 Enter 没反应」）。
    expect(isImeComposing({ isComposing: false, keyCode: 13 })).toBe(false)
    expect(isImeComposing({} as never)).toBe(false)
    expect(isImeComposing(null)).toBe(false)
    expect(isImeComposing(undefined)).toBe(false)
  })

  it('nativeEvent 为 null 时不抛（合成事件上它是 null 而不是 undefined）', () => {
    expect(isImeComposing({ isComposing: false, nativeEvent: null })).toBe(false)
  })
})
