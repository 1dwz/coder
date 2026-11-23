import { describe, expect, it } from 'vitest'

import { cacheHitRate, fmtContextPercent, fmtContextUsage, fmtPermille, fmtToken } from './format'

describe('fmtToken：紧凑 token 数（四档阈值）', () => {
  it('小于 1000 原样显示', () => {
    expect(fmtToken(0)).toBe('0')
    expect(fmtToken(950)).toBe('950')
    expect(fmtToken(999)).toBe('999')
  })

  it('1k~10k 保留一位小数，且去掉多余的 .0', () => {
    expect(fmtToken(1000)).toBe('1k')
    expect(fmtToken(9500)).toBe('9.5k')
  })

  it('10k~100k 保留一位小数', () => {
    expect(fmtToken(10_000)).toBe('10k')
    expect(fmtToken(12_300)).toBe('12.3k')
  })

  it('100k~10m 取整（此档小数无意义）', () => {
    expect(fmtToken(150_000)).toBe('150k')
    expect(fmtToken(9_900_000)).toBe('9900k')
  })

  it('≥10m 才用 m 档', () => {
    // 旧树的注释写「8.1m」，但 8_100_000 < 10m，走的是 k 档 —— 注释举例不可达。
    // 这里钉住**代码的真实行为**，而不是那句错注释。
    expect(fmtToken(10_000_000)).toBe('10m')
    expect(fmtToken(12_500_000)).toBe('12.5m')
    expect(fmtToken(8_100_000)).toBe('8100k')
  })

  it('负数与非法值归一为 0（不显示 -1k 或 NaN）', () => {
    // 读库失败时后端给 null，`Number(null)` 是 0；这里守的是任何漏斗都不产生
    // 「NaN」「-5」这类用户看不懂的读数。
    expect(fmtToken(-5)).toBe('0')
    expect(fmtToken(Number.NaN)).toBe('0')
    expect(fmtToken('abc' as unknown as number)).toBe('0')
  })
})

describe('cacheHitRate：由三件套算命中率', () => {
  it('命中 / 全部输入，小数有意义时不丢精度', () => {
    // 875/1000 = 87.5%。把 87.5% 说成 88% 是无谓的信息损失。
    expect(cacheHitRate(875, 100, 25)).toBe('87.5%')
    expect(cacheHitRate(900, 100, 0)).toBe('90%')
  })

  it('整数结果不带多余的 .0', () => {
    expect(cacheHitRate(3, 1, 0)).toBe('75%')
  })

  it('分母为 0 时返回破折号，不谎报 0%', () => {
    // 0% 会被读成「缓存完全没命中」，而事实是「还没跑过」——两者含义不同。
    expect(cacheHitRate(0, 0, 0)).toBe('—')
  })

  it('极低命中率保留一位小数（不显示成 0%）', () => {
    expect(cacheHitRate(1, 1000, 0)).toBe('0.1%')
  })

  it('负数被夹到 0，不产生负命中率', () => {
    expect(cacheHitRate(-100, 0, 0)).toBe('—')
  })
})

describe('fmtPermille：后端千分比 → 百分比', () => {  it('875 千分比 = 87.5%（不是 875%）', () => {
    // 这是最容易写错的一处：直接把 permille 加 % 会显示 875%。
    expect(fmtPermille(875)).toBe('87.5%')
    expect(fmtPermille(1000)).toBe('100%')
  })

  it('与 cacheHitRate 对同一组数字给出同一个字符串', () => {
    // 两个入口口径必须一致，否则同一会话在两处显示 87.5% / 88%。
    expect(fmtPermille(875)).toBe(cacheHitRate(875, 100, 25))
  })

  it('0 表示还没跑过，返回破折号', () => {
    expect(fmtPermille(0)).toBe('—')
  })

  it('小数值保留一位小数，整数不带多余的 .0', () => {
    // 统一口径：整数 → `5%`；非整数 → `5.5%`。旧实现在 <10% 档无条件补 `.0`
    // （`5.0%`），既冗余又与 ≥10% 档的写法不一致。
    expect(fmtPermille(50)).toBe('5%')
    expect(fmtPermille(55)).toBe('5.5%')
    // 关键边界：0.4% 不能因为取整显示成 0%（那等于说「完全没命中」）
    expect(fmtPermille(4)).toBe('0.4%')
  })
})

describe('fmtContextUsage：占用/窗口（如 100/200k）', () => {
  it('按 fmtToken 的紧凑口径渲染两端', () => {
    expect(fmtContextUsage(100_000, 200_000)).toBe('100k/200k')
    expect(fmtContextUsage(573_484, 1_000_000)).toBe('573k/1000k')
    expect(fmtContextUsage(950, 1000)).toBe('950/1k')
    // 复用它已有的分段，不另立口径：两端各自走 fmtToken，本函数只负责拼接。
    // 1m 档要 ≥10,000,000 才命中（fmtToken 的既有阈值，不为本函数改）。
    expect(fmtContextUsage(9_000_000, 10_000_000)).toBe(`${fmtToken(9_000_000)}/${fmtToken(10_000_000)}`)
  })

  it('窗口未知（0）时返回空串——整段不渲染，别显示残缺读数', () => {
    // `100/` 或 `100/0` 会让用户去猜分母，比不显示更差
    expect(fmtContextUsage(100_000, 0)).toBe('')
    expect(fmtContextUsage(100_000, -1)).toBe('')
  })

  it('占用为 0 也要渲染（新会话显示 0/200k 是有意义的）', () => {
    expect(fmtContextUsage(0, 200_000)).toBe('0/200k')
  })
})

describe('fmtContextPercent：占用百分比（向下取整）', () => {
  it('常规换算', () => {
    expect(fmtContextPercent(100_000, 200_000)).toBe('50%')
    expect(fmtContextPercent(150_000, 200_000)).toBe('75%')
  })

  it('向下取整：99.6% 不得显示成 100%（那会让人以为已满）', () => {
    expect(fmtContextPercent(199_200, 200_000)).toBe('99%')
  })

  it('有占用时至少显示 1%，不显示 0%（否则读起来像上下文是空的）', () => {
    // 0.4% 的情况：既没满、也不是空
    expect(fmtContextPercent(800, 200_000)).toBe('1%')
  })

  it('真的空上下文才显示 0%', () => {
    expect(fmtContextPercent(0, 200_000)).toBe('0%')
  })

  it('窗口未知返回破折号（不是 0%，那是「空上下文」的意思）', () => {
    expect(fmtContextPercent(100_000, 0)).toBe('—')
  })

  it('占用超过窗口时如实显示 >100%（不夹到 100%）', () => {
    // 压缩前的瞬间可能超出窗口；夹到 100% 会掩盖「已经超了」这个事实
    expect(fmtContextPercent(220_000, 200_000)).toBe('110%')
  })
})
