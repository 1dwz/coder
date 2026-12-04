import { describe, expect, it } from 'vitest'

import { centerScrollTop } from './peekScroll'

/**
 * 预览窗口的滚动落点。
 *
 * 关键一条：**居中之后目标行真的在容器中线上**。反向对照——把 `boxClientHeight / 2`
 * 写成 `boxScrollHeight / 2`（一个看起来同样「算个中间值」的写法）会让第一条用例红：
 * 目标行被滚到容器顶部之外。
 */
const base = {
  boxTop: 100,
  boxClientHeight: 400,
  boxScrollHeight: 4000,
  scrollTop: 0,
  lineHeight: 20,
}

describe('centerScrollTop：目标行居中', () => {
  it('目标行在下方时滚到居中位置', () => {
    // 目标行在视口里的顶边 y=1500 → 内容坐标系 1500-100+0 = 1400
    // 居中 = 1400 − (400−20)/2 = 1210
    expect(centerScrollTop({ ...base, lineTop: 1500 })).toBe(1210)
  })

  it('目标行已在视口里时仍按居中对齐（不是「不动」）', () => {
    // 内容坐标 100，居中要往上滚 90 → 钳到 0
    expect(centerScrollTop({ ...base, lineTop: 200 })).toBe(0)
    // 内容坐标 500 → 500 − 190 = 310（即使它当前已经可见也要居中）
    expect(centerScrollTop({ ...base, lineTop: 600 })).toBe(310)
  })

  it('容器已经滚过一段时用当前 scrollTop 换算，不会算成绝对值', () => {
    // 视口顶边 100、行顶边 300 → 视口内偏移 200；容器已滚 1000 → 内容坐标 1200
    // 居中 = 1200 − 190 = 1010
    expect(centerScrollTop({ ...base, scrollTop: 1000, lineTop: 300 })).toBe(1010)
  })

  it('靠近末尾时钳到最大滚动位，不把末行顶到屏幕中间', () => {
    // 内容高 4000、容器高 400 → 最大 3600
    expect(centerScrollTop({ ...base, lineTop: 100 + 3950 })).toBe(3600)
  })

  it('内容比容器矮时恒为 0', () => {
    expect(
      centerScrollTop({ ...base, boxScrollHeight: 300, lineTop: 100 + 200 }),
    ).toBe(0)
  })
})
