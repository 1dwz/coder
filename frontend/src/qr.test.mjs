// qr.js 的单测（无框架，node 直接跑）：
//   node frontend/src/qr.test.mjs
//
// 覆盖三件事，缺一不可：
//   1. 逐模块与独立实现（python-qrcode）一致 —— 数据编码 / RS 纠错 / 交错 / 排布 /
//      格式与版本信息任一处错，都会在这里红，而不是安静地生成一个扫不出来的方块。
//   2. 罚分与自动选掩码与参考实现一致 —— 选错掩码不影响可解码性，但会明显变难扫，
//      而「扫不出来」恰恰是本模块唯一的使用场景。
//   3. 容量边界与结构不变量 —— 版本按长度自动选、超长显式报错、定位图形/定位线/
//      恒深模块/静默区都在。基准矩阵是 ASCII 载荷，非 ASCII 的 UTF-8 路径由第 3 组覆盖。
import assert from 'node:assert/strict'
import { QR_FIXTURES } from './qr.fixtures.mjs'
import { qrMatrix, qrPathData, MAX_VERSION } from './qr.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 把矩阵摊平成与 fixture 同形的行字符串，便于直接比对。
const rowsOf = (modules) => modules.map((row) => row.map((b) => (b ? '1' : '0')).join(''))

t('逐模块与独立实现一致（强制掩码）', () => {
  for (const f of QR_FIXTURES) {
    const got = qrMatrix(f.text, { version: f.version, mask: f.mask })
    assert.equal(got.version, f.version, `版本不符：${f.text.slice(0, 24)}`)
    assert.equal(got.mask, f.mask)
    assert.deepEqual(rowsOf(got.modules), f.rows, `矩阵不符：v${f.version} mask${f.mask}`)
  }
})

t('按罚分自动选掩码 = 参考实现的 argmin，且矩阵与强制该掩码时相同', () => {
  for (const f of QR_FIXTURES) {
    const got = qrMatrix(f.text, { version: f.version })
    assert.equal(got.mask, f.bestMask, `选中的掩码不符：v${f.version}`)
    assert.deepEqual(rowsOf(got.modules), rowsOf(qrMatrix(f.text, { version: f.version, mask: f.bestMask }).modules))
    // 参考实现给的 8 个分数必须确认 argmin 就是 bestMask（防止 fixture 与断言漂移）
    const argmin = f.scores.indexOf(Math.min(...f.scores))
    assert.equal(f.bestMask, argmin, 'fixture 自身不一致：bestMask 不是 scores 的 argmin')
  }
})

t('版本按字节长度自动选，超长显式报错（不静默截断）', () => {
  const a = (n) => 'a'.repeat(n) // 1 字节/字符
  assert.equal(qrMatrix(a(1)).version, 1)
  assert.equal(qrMatrix(a(14)).version, 1, '等级 M / v1 的字节容量是 14')
  assert.equal(qrMatrix(a(15)).version, 2, '第 15 个字节必须升到 v2')
  assert.equal(qrMatrix(a(26)).version, 2)
  assert.equal(qrMatrix(a(27)).version, 3)
  assert.equal(qrMatrix(a(213)).version, 10, '等级 M / v10 的字节容量是 213')
  assert.throws(() => qrMatrix(a(214)), /过长/, '超出容量必须抛错')
  // 非 ASCII：容量按 **UTF-8 字节数** 算，不是按字符数
  assert.equal(qrMatrix('中'.repeat(4)).version, 1, '4 个汉字 = 12 字节，仍放得进 v1')
  assert.equal(qrMatrix('中'.repeat(5)).version, 2, '5 个汉字 = 15 字节，必须升到 v2')
  assert.equal(MAX_VERSION, 10)
})

t('结构不变量：尺寸、定位图形、定位线、恒深模块、掩码只作用于数据区', () => {
  for (const f of QR_FIXTURES) {
    const qr = qrMatrix(f.text, { version: f.version, mask: f.mask })
    const n = qr.size
    assert.equal(n, f.version * 4 + 17, '尺寸 = 4×版本 + 17')
    const dark = (x, y) => qr.modules[y][x]
    // 三个角的定位图形：四角深、内圈浅、中心 3×3 深
    for (const [ox, oy] of [[0, 0], [n - 7, 0], [0, n - 7]]) {
      for (const [dx, dy] of [[0, 0], [6, 0], [0, 6], [6, 6], [3, 3]]) {
        assert.ok(dark(ox + dx, oy + dy), `定位图形缺失 (${ox + dx},${oy + dy}) v${f.version}`)
      }
      for (const [dx, dy] of [[1, 1], [5, 1], [1, 5], [5, 5]]) {
        assert.ok(!dark(ox + dx, oy + dy), `定位图形内圈应为浅色 (${ox + dx},${oy + dy})`)
      }
    }
    // 定位线：第 6 行 / 第 6 列，偶数坐标深色
    for (let i = 8; i <= n - 9; i++) {
      assert.equal(dark(i, 6), i % 2 === 0, `横向定位线 x=${i} v${f.version}`)
      assert.equal(dark(6, i), i % 2 === 0, `纵向定位线 y=${i} v${f.version}`)
    }
    // 恒深模块
    assert.ok(dark(8, n - 8), '恒深模块必须为深色')
  }
})

t('qrPathData：只画深色模块，且整体偏移静默区', () => {
  const qr = qrMatrix('https://example.com')
  const margin = 4
  const path = qrPathData(qr.modules, margin)
  let darkCount = 0
  for (const row of qr.modules) for (const b of row) if (b) darkCount++
  // 每条子路径形如 `M<x> <y>h<len>v1h-<len>z`：只累加正方向的 h（反向那段是回笔）
  const runs = [...path.matchAll(/M(\d+) (\d+)h(\d+)v1h-\d+z/g)]
  assert.equal(runs.length > 0, true, '路径不应为空')
  const covered = runs.reduce((s, m) => s + Number(m[3]), 0)
  assert.equal(covered, darkCount, '路径覆盖的模块数应等于深色模块数')
  assert.ok(!path.includes('M0 '), '带静默区时第一列不应落在 x=0')
  assert.ok(path.includes(`M${margin} ${margin}h`), '左上角深色模块应从静默区偏移处起笔')
  // 静默区宽度必须真的改变坐标（否则粘在深色背景上会扫不出来）
  assert.notEqual(qrPathData(qr.modules, 0), qrPathData(qr.modules, 4))
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
