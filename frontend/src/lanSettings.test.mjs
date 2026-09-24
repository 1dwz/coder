// lanSettings.js 的单测（无框架，node 直接跑）：
//   node frontend/src/lanSettings.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { tokenFromRotateResponse, hasToken } from './lanSettings.js'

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
