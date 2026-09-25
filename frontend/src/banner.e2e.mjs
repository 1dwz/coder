// 端到端复现②：横幅的「出现 → 自动消失」生命周期。
//
// 复现真实场景：看门狗重启服务器后，前端的心跳/轮询在重启窗口内失败（横幅出现），
// 服务器回来后的第一次成功请求必须把横幅收掉——用户不需要按 F5，也不需要手动点关闭。
//
// 做法：起一个最小 HTTP 服务监听一个临时端口，模拟「后端」：
//   阶段 1（宕机）：端口无监听 → 失败 → 按横幅状态机的分类，横幅内容 = OFFLINE_MESSAGE
//   阶段 2（恢复）：同一端口有服务 → 成功 → 状态机把横幅清空并回报「已恢复」
// 两段都用**真实的 fetch**，不是桩；横幅规则直接 import 产品实现（`createBannerMachine`），
// 本文件不再抄一份——抄的那份会随 App 改动静默失真，测试绿着却测不到产品逻辑。
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { OFFLINE_MESSAGE, createBannerMachine } from './connectivity.js'

const PORT = 7691
const URL = `http://127.0.0.1:${PORT}/api/sessions`

// 与 App.jsx 一样用「值或 updater」两种入参的 setter，这里用手写 state 扮演 React 的 error。
let banner = ''
let setTextCalls = 0
const setText = (v) => { setTextCalls++; banner = typeof v === 'function' ? v(banner) : v }
const machine = createBannerMachine(setText)

// 阶段 1：无监听 → 失败
try {
  await fetch(URL)
  assert.fail('阶段 1 不该成功：端口此时无监听')
} catch (e) {
  machine.onError(e)
}
assert.equal(banner, OFFLINE_MESSAGE, '重启窗口内横幅应显示「失联」并能自愈')
console.log(`  阶段1 宕机 → 横幅: ${banner}`)

// 重启窗口内的第二次失败不得重复刷横幅（否则用户以为错误在更新）
const callsAfterFirst = setTextCalls
try {
  await fetch(URL)
  assert.fail('端口仍无监听')
} catch (e) {
  machine.onError(e)
}
assert.equal(machine.isOffline(), true)
assert.equal(setTextCalls, callsAfterFirst, '连续失联失败不得重复 setError 同一句话')

// 阶段 2：服务上线，同一 URL 成功 → 横幅自动收起
const server = createServer((req, res) => {
  res.writeHead(200, { 'Content-Type': 'application/json' })
  res.end('[]')
})
await new Promise((r) => server.listen(PORT, '127.0.0.1', r))
try {
  const res = await fetch(URL)
  assert.equal(res.ok, true)
  const cleared = machine.onRecover()
  assert.equal(cleared, true, '从失联恢复时必须报告「已恢复」以便重载数据')
} finally {
  await new Promise((r) => server.close(r))
}
assert.equal(banner, '', '服务器回来后横幅必须自动消失（无需 F5、无需手点）')
console.log('  阶段2 恢复 → 横幅: (空)')

// 反例：真实业务错误不得被自动清掉（用户需要看到它并决定怎么办）
banner = ''
machine.onError(Object.assign(new Error('该目录不存在'), { status: 400 }))
assert.equal(banner, '该目录不存在')
assert.equal(machine.onRecover(), false, '非失联状态下不得误报「已恢复」')
assert.equal(banner, '该目录不存在', '真实业务错误必须留在屏幕上')
console.log('  反例 业务错误 → 横幅保留（不被自动清理）')

// 失联之后才出现的业务错误：恢复时只能清掉失联文案，不能把真实错误一起藏掉
banner = ''
machine.onError(new TypeError('Failed to fetch'))
assert.equal(banner, OFFLINE_MESSAGE)
machine.onError(Object.assign(new Error('配额不足'), { status: 507 }))
assert.equal(banner, '配额不足', '业务错误要覆盖失联文案显示出来')
assert.equal(machine.onRecover(), true, '仍在失联态，恢复时要回报已恢复')
assert.equal(banner, '配额不足', '恢复时只清失联横幅，真实错误必须留下')
console.log('  失联+业务错误 → 恢复后业务错误仍在')

console.log('\n横幅生命周期端到端通过')
