// 端到端复现：用真实 fetch 打一个**没有进程监听**的端口（等同看门狗重启窗口），
// 断言 handleErr 的分类逻辑把它判为「失联」而不是普通错误。
//
// 这是对浏览器行为的真实验证：Node 18+ 的 fetch 与浏览器同为 WHATWG 实现，
// 失败时抛 TypeError('fetch failed')，与浏览器的 TypeError('Failed to fetch') 同类。
// 关键断言是「分类结果」而非具体文案——这正是修复的语义。
import assert from 'node:assert/strict'
import { OFFLINE_MESSAGE, isTransportError } from './connectivity.js'

const DEAD = 'http://127.0.0.1:7699/api/sessions'   // 无进程监听

let err
try {
  const res = await fetch(DEAD)
  // 若意外连上了（不该发生），也要按真实失败路径断言
  await res.json()
} catch (e) {
  err = e
}

assert.ok(err, '未监听的端口必须抛错')
console.log(`  真实 fetch 错误: name=${err.name} message=${err.message}`)
assert.equal(isTransportError(err), true, '重启窗口内的 fetch 失败必须判为「失联」')

// 反例：后端明确答复（有状态码）不得判为失联
const httpErr = Object.assign(new Error('该会话已有任务在运行中'), { status: 409 })
assert.equal(isTransportError(httpErr), false, '409 是业务错误，不得当失联')

// 失联文案必须让用户明白会自愈（而不是像旧横幅那样看起来是死错误）
assert.match(OFFLINE_MESSAGE, /自动重连/)

console.log('  ok  重启窗口 → 判为「失联」并显示自动重连文案')
console.log('  ok  409 业务错误 → 仍走真实错误路径')
console.log('\n端到端复现通过')
