import { describe, expect, it } from 'vitest'

import { QR_FIXTURES } from '@/text/qr.fixtures'
import { MAX_VERSION, qrMatrix, qrPathData } from '@/text/qr'

/**
 * 二维码编码器的正确性判据（**不靠「看起来像二维码」**）。
 *
 * 为什么必须这样钉：二维码画错了不抛异常、不类型不匹配，只是手机扫不出来——而它的唯一
 * 用途就是把访问口令交给另一台设备，扫不出来等于这个功能不存在，且没有任何报错可循。
 *
 * 三层判据，缺一不可：
 * 1. **逐模块与独立实现一致**（`qr.fixtures.ts` 由 python-qrcode 生成，并用 ZXing 解码
 *    回读过）：数据编码 / RS 纠错 / 交错 / 排布 / 格式与版本信息任一处错，这里就红。
 * 2. **罚分与自动选掩码与参考实现一致**：选错掩码不影响可解码性，但会明显变难扫，
 *    而「扫不出来」恰恰是本模块唯一的使用场景。
 * 3. **容量边界与结构不变量**：版本按长度自动选、超长显式报错、定位图形 / 定位线 /
 *    恒深模块 / 静默区都在。
 *
 * 反向对照（已实测）：把 `drawFormatInfo` 里的掩码位写成 `levelBits << 3` 而不带 mask
 * → 第 1 组全红；把 `pickVersion` 的容量判据改成 `<= dataCodewords(v) * 8` 少算 4 位模式头
 * → 第 3 组的 `a(14)` / `a(15)` 边界红。
 */

/** 矩阵摊平成与 fixture 同形的行字符串。 */
const rowsOf = (modules: readonly (readonly boolean[])[]) =>
  modules.map((row) => row.map((b) => (b ? '1' : '0')).join(''))

describe('二维码 · 与独立实现逐模块一致', () => {
  it('强制掩码时每个模块都相同（数据编码/纠错/交错/排布/格式信息）', () => {
    expect(QR_FIXTURES.length).toBeGreaterThanOrEqual(5)
    for (const f of QR_FIXTURES) {
      const got = qrMatrix(f.text, { version: f.version, mask: f.mask })
      expect(got.version, `版本不符：${f.text.slice(0, 24)}`).toBe(f.version)
      expect(got.mask).toBe(f.mask)
      expect(rowsOf(got.modules), `矩阵不符：v${f.version} mask${f.mask}`).toEqual(f.rows)
    }
  })

  it('自动选掩码 = 参考实现的罚分 argmin，且矩阵与强制该掩码时相同', () => {
    for (const f of QR_FIXTURES) {
      const got = qrMatrix(f.text, { version: f.version })
      expect(got.mask, `选中的掩码不符：v${f.version}`).toBe(f.bestMask)
      expect(rowsOf(got.modules)).toEqual(
        rowsOf(qrMatrix(f.text, { version: f.version, mask: f.bestMask }).modules),
      )
      // fixture 自身一致性：bestMask 必须是 scores 的 argmin（防止 fixture 与断言漂移）
      expect(f.scores.indexOf(Math.min(...f.scores))).toBe(f.bestMask)
    }
  })

  it('fixture 覆盖了多版本与非 ASCII 载荷（否则上面两条只验证了 v1）', () => {
    const versions = new Set(QR_FIXTURES.map((f) => f.version))
    expect(versions.size).toBeGreaterThanOrEqual(5)
    expect(Math.max(...versions)).toBeGreaterThanOrEqual(10)
    // UTF-8 取字节这条路径必须被覆盖：非 ASCII 载荷走的是 TextEncoder 而不是 charCodeAt
    expect(QR_FIXTURES.some((f) => /[^\x00-\x7f]/.test(f.text))).toBe(true)
  })
})

describe('二维码 · 容量与版本选择', () => {
  const a = (n: number) => 'a'.repeat(n) // 1 字节/字符

  it('版本按字节长度自动选，边界逐档钉住（等级 M）', () => {
    expect(qrMatrix(a(1)).version).toBe(1)
    expect(qrMatrix(a(14)).version).toBe(1) // v1 容量 14 字节
    expect(qrMatrix(a(15)).version).toBe(2) // 第 15 个字节必须升到 v2
    expect(qrMatrix(a(26)).version).toBe(2)
    expect(qrMatrix(a(27)).version).toBe(3)
    expect(qrMatrix(a(213)).version).toBe(10) // v10 容量 213 字节
    expect(MAX_VERSION).toBe(10)
  })

  it('超长显式报错，不静默截断（截断出来的码能打开但登录失败）', () => {
    expect(() => qrMatrix(a(214))).toThrow(/过长/)
  })

  it('容量按 **UTF-8 字节数** 算，不是字符数', () => {
    expect(qrMatrix('中'.repeat(4)).version).toBe(1) // 4 汉字 = 12 字节
    expect(qrMatrix('中'.repeat(5)).version).toBe(2) // 5 汉字 = 15 字节
  })

  it('强制版本放不下时报错而不是产出坏的码', () => {
    expect(() => qrMatrix(a(15), { version: 1 })).toThrow(/放不进/)
  })
})

describe('二维码 · 结构不变量', () => {
  it('尺寸 = 4×版本 + 17，且定位图形 / 定位线 / 恒深模块都在', () => {
    for (const f of QR_FIXTURES) {
      const qr = qrMatrix(f.text, { version: f.version, mask: f.mask })
      const n = qr.size
      expect(n).toBe(f.version * 4 + 17)
      const dark = (x: number, y: number) => (qr.modules[y] as boolean[])[x]
      // 三个角的定位图形：四角深、内圈浅、中心 3×3 深
      for (const [ox, oy] of [[0, 0], [n - 7, 0], [0, n - 7]] as const) {
        for (const [dx, dy] of [[0, 0], [6, 0], [0, 6], [6, 6], [3, 3]] as const) {
          expect(dark(ox + dx, oy + dy), `定位图形缺失 (${ox + dx},${oy + dy}) v${f.version}`).toBe(true)
        }
        for (const [dx, dy] of [[1, 1], [5, 1], [1, 5], [5, 5]] as const) {
          expect(dark(ox + dx, oy + dy), `定位图形内圈应为浅色 (${ox + dx},${oy + dy})`).toBe(false)
        }
      }
      // 定位线：第 6 行 / 第 6 列，偶数坐标深色
      for (let i = 8; i <= n - 9; i++) {
        expect(dark(i, 6), `横向定位线 x=${i} v${f.version}`).toBe(i % 2 === 0)
        expect(dark(6, i), `纵向定位线 y=${i} v${f.version}`).toBe(i % 2 === 0)
      }
      // 恒深模块
      expect(dark(8, n - 8), '恒深模块必须为深色').toBe(true)
    }
  })

  it('qrPathData 只画深色模块，且整体偏移静默区', () => {
    const qr = qrMatrix('https://example.com')
    const margin = 4
    const path = qrPathData(qr.modules, margin)
    let darkCount = 0
    for (const row of qr.modules) for (const b of row) if (b) darkCount++
    // 每条子路径形如 `M<x> <y>h<len>v1h-<len>z`：只累加正方向的 h（反向那段是回笔）
    const runs = [...path.matchAll(/M(\d+) (\d+)h(\d+)v1h-\d+z/g)]
    expect(runs.length).toBeGreaterThan(0)
    const covered = runs.reduce((s, m) => s + Number(m[3]), 0)
    expect(covered, '路径覆盖的模块数应等于深色模块数').toBe(darkCount)
    expect(path.includes('M0 '), '带静默区时第一列不应落在 x=0').toBe(false)
    expect(path.includes(`M${margin} ${margin}h`), '左上角深色模块应从静默区偏移处起笔').toBe(true)
    // 静默区宽度必须真的改变坐标（否则粘在深色背景上会扫不出来）
    expect(qrPathData(qr.modules, 0)).not.toBe(qrPathData(qr.modules, 4))
  })
})
