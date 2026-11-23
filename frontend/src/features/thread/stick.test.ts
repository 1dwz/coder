import { describe, expect, it } from 'vitest'

import { AT_BOTTOM_TOLERANCE_PX, followTarget, isAtBottom, isNearBottom, nextPinned } from './stick'

/**
 * 贴底判定。
 *
 * 这一组守的是**「在底部却不再自动跟随」**这个真实事故（`useStickToBottom.ts` 文件头
 * 有完整读数）：程序性贴底会触发**异步** scroll 事件，派发时若内容又长高了，
 * 量出的距离 > 阈值 → 把刚设好的贴底打成脱底 → 从此所有增长都不再跟随。
 *
 * 判据：**只有 `scrollTop` 真的变小，才算用户往上翻了。**
 */

const base = { scrollTop: 1000, prevTop: 1000, scrollHeight: 5000, clientHeight: 600 }

describe('nextPinned：贴底判定', () => {
  it('在底部 → true', () => {
    expect(nextPinned({ ...base, scrollTop: 4400, prevTop: 4400 })).toBe(true)
  })

  it('距底在容差内 → true（亚像素抖动不得判成脱底）', () => {
    // 差 1px：`scrollTop` 是亚像素取整值，实测常年在这个量级抖动
    expect(nextPinned({ ...base, scrollTop: 4399, prevTop: 4399 })).toBe(true)
    // 容差边界前 1px
    expect(nextPinned({ ...base, scrollTop: 4400 - AT_BOTTOM_TOLERANCE_PX + 1, prevTop: 4000 })).toBe(true)
  })

  it('内容不足一屏 → true（没有可滚余地，「脱底」不成立）', () => {
    expect(nextPinned({ scrollTop: 0, prevTop: 0, scrollHeight: 500, clientHeight: 600 })).toBe(true)
    expect(nextPinned({ scrollTop: 0, prevTop: 0, scrollHeight: 600, clientHeight: 600 })).toBe(true)
  })

  it('用户往上翻（scrollTop 变小）→ false', () => {
    expect(nextPinned({ ...base, scrollTop: 2000, prevTop: 4400 })).toBe(false)
  })

  /**
   * 这条是本轮修复的核心，且**反向对照已验证会红**：
   * 把 `nextPinned` 改回「不在底部就返回 false」（旧实现的无条件覆盖），本组即失败。
   */
  it('内容增长导致离底（scrollTop 没变小）→ null 不改判（否则跟随从此失效）', () => {
    // 程序性贴底到 4400 后，内容长了 2500px：scrollTop 仍是 4400，但距底已 2500
    expect(nextPinned({ ...base, scrollTop: 4400, prevTop: 4400, scrollHeight: 7500 })).toBeNull()
    // 真实事故读数复刻：流式连续追加，距离一路涨到 1184px 再也没回来
    expect(nextPinned({ scrollTop: 4400, prevTop: 4400, scrollHeight: 6184, clientHeight: 600 })).toBeNull()
  })

  it('scrollTop 微微上浮（钳制取整的 +1）不算「往上翻」', () => {
    // 程序性贴底后浏览器可能把 scrollTop 钳到比目标略大的整数；
    // 此时距底仍很大，但不是用户翻的 → 不改判
    expect(nextPinned({ scrollTop: 4401, prevTop: 4400, scrollHeight: 6000, clientHeight: 600 })).toBeNull()
  })
})

describe('followTarget：跟随目标', () => {
  it('跟到内容最底部（赋给 scrollTop 后由浏览器钳制到 scrollHeight - clientHeight）', () => {
    expect(followTarget({ scrollHeight: 5000 })).toBe(5000)
  })
})

/**
 * `isNearBottom`（宽 80px）与 `isAtBottom`（严 2px）两档必须同时存在。
 *
 * 为何不能只留一档：宽容差是给**滚动事件**的（要容忍亚像素抖动与滚轮惯性），
 * 而“用户手动展开后还贴不贴底”必须严——40px 的离底按宽容差算贴底，
 * 下一发流式增长立刻把卡头又推上去。合并任一档都会分别坏掉一边。
 */
describe('两档贴底容差（宽 80px / 严 2px）', () => {
  const g = { scrollTop: 4400, scrollHeight: 5000, clientHeight: 600 }

  it('离底 40px：宽容差算贴底，严格容差不算', () => {
    const near = { ...g, scrollTop: 4360 } // gap = 40
    expect(isNearBottom(near)).toBe(true)
    expect(isAtBottom(near)).toBe(false)
  })

  it('离底 2px（钳制取整噪声）：两档都算贴底', () => {
    const tight = { ...g, scrollTop: 4398 }
    expect(isNearBottom(tight)).toBe(true)
    expect(isAtBottom(tight)).toBe(true)
  })

  it('内容不足一屏：两档都算贴底（没有可滚余地）', () => {
    for (const fn of [isNearBottom, isAtBottom]) {
      expect(fn({ scrollTop: 0, scrollHeight: 500, clientHeight: 600 })).toBe(true)
      expect(fn({ scrollTop: 0, scrollHeight: 600, clientHeight: 600 })).toBe(true)
    }
  })

  it('完全在底部：两档都算贴底', () => {
    for (const fn of [isNearBottom, isAtBottom]) {
      expect(fn({ scrollTop: 4400, scrollHeight: 5000, clientHeight: 600 })).toBe(true)
    }
  })
})
