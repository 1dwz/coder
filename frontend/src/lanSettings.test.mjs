// lanSettings.js 的单测（无框架，node 直接跑）：
//   node frontend/src/lanSettings.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { tokenFromRotateResponse, hasToken, loginUrl, tokenFromHash } from './lanSettings.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('轮换响应里的新口令原样取出（首尾空白被清理）', () => {
  assert.equal(tokenFromRotateResponse({ token: 'a'.repeat(32) }), 'a'.repeat(32))
  assert.equal(tokenFromRotateResponse({ token: '  c2  ' }), 'c2')
})

t('轮换未返回口令时必须显式失败', () => {
  // 旧口令此刻已在服务端失效。若这里容忍空值，界面会继续显示旧口令，
  // 用户拿它去配设备只会得到「口令明明对却连不上」。
  for (const bad of [{}, { token: '' }, { token: '   ' }, { token: null }, null, undefined]) {
    assert.throws(() => tokenFromRotateResponse(bad), /未返回新口令/, `应拒绝: ${JSON.stringify(bad)}`)
  }
  assert.throws(() => tokenFromRotateResponse({ token: 42 }), /未返回新口令/, '非字符串应拒绝')
})

t('hasToken：只有非空字符串算就绪', () => {
  assert.equal(hasToken({ lan_token: 'a'.repeat(32) }), true)
  assert.equal(hasToken({ lan_token: '' }), false)
  assert.equal(hasToken({ lan_token: '  ' }), false)
  assert.equal(hasToken({}), false, '老库/老后端没有该字段')
  assert.equal(hasToken(undefined), false)
})

t('扫码链接：口令进哈希（不发给服务端），末尾斜杠不重复', () => {
  const token = 'a1b2c3d4'.repeat(4)
  assert.equal(loginUrl('http://192.168.1.5:7610', token), `http://192.168.1.5:7610/#t=${token}`)
  assert.equal(loginUrl('http://192.168.1.5:7610/', token), `http://192.168.1.5:7610/#t=${token}`)
  assert.equal(loginUrl(' http://192.168.1.5:7610// ', token), `http://192.168.1.5:7610/#t=${token}`)
  // 哈希不进查询串：URL 里不得出现 `?`
  assert.ok(!loginUrl('http://192.168.1.5:7610', token).includes('?'), '口令不得进查询串')
  assert.ok(!loginUrl('http://192.168.1.5:7610', token).includes('t=' + token + '&'), '不拼接其它参数')
})

t('扫码链接：缺地址或缺口令都不生成半截链接', () => {
  const token = 'a1b2c3d4'.repeat(4)
  for (const bad of ['', '   ', null, undefined]) {
    assert.equal(loginUrl(bad, token), '', `地址为空应返回空串: ${JSON.stringify(bad)}`)
  }
  for (const bad of ['', '   ', null, undefined]) {
    assert.equal(loginUrl('http://192.168.1.5:7610', bad), '', `口令为空应返回空串: ${JSON.stringify(bad)}`)
  }
})

t('tokenFromHash：从哈希取口令，非扫码进来返回空串', () => {
  const token = 'a1b2c3d4'.repeat(4)
  assert.equal(tokenFromHash(`#t=${token}`), token)
  assert.equal(tokenFromHash(`  #t=  ${token}  `), token, '首尾空白应清理')
  for (const bad of ['', '#', '#t=', '#t=   ', '#other=1', '#/', null, undefined, '#t']) {
    assert.equal(tokenFromHash(bad), '', `不应取出口令: ${JSON.stringify(bad)}`)
  }
})

t('扫码链接 → 哈希 → 口令 往返一致（手机上走的就是这一条路径）', () => {
  const token = 'e963ffea02f331f100564611b7ff444e'
  for (const base of ['http://192.168.1.5:7610', 'http://10.0.0.7:7610/', 'http://127.0.0.1:7610']) {
    const link = loginUrl(base, token)
    const hash = new URL(link).hash // 浏览器解析后的片段
    assert.equal(tokenFromHash(hash), token, `往返丢失口令: ${link}`)
  }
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
