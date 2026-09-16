// 端到端复现②：横幅的「出现 → 自动消失」生命周期。
//
// 复现真实场景：看门狗重启服务器后，前端的心跳/轮询在重启窗口内失败（横幅出现），
// 服务器回来后的第一次成功请求必须把横幅收掉——用户不需要按 F5，也不需要手动点关闭。
//
// 做法：起一个最小 HTTP 服务监听一个临时端口，模拟「后端」：
//   阶段 1（宕机）：端口无监听 → 失败 → 按 handleErr 的分类，横幅内容 = OFFLINE_MESSAGE
//   阶段 2（恢复）：同一端口有服务 → 成功 → 按 clearOffline 的逻辑，横幅被清空
// 两段都用**真实的 fetch**，不是桩。
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { OFFLINE_MESSAGE, isTransportError } from './connectivity.js'

const PORT = 7691
const URL = `http://127.0.0.1:${PORT}/api/sessions`

// —— 拟真的横幅状态机（与 App.jsx 里 banner + 两个函数逐行同构）——
let banner = ''
const offline = { current: false }
function handleErr(e) {
  if (isTransportError(e)) {
    if (!offline.current) { offline.current = true; banner = OFFLINE_MESSAGE }
    return
  }
  banner = String(e?.message || e)
}
function clearOffline() {
  if (!offline.current) return false
  offline.current = false
  if (banner === OFFLINE_MESSAGE) banner = ''
  return true
}

// 阶段 1：无监听 → 失败
try {
  await fetch(URL)
  assert.fail('阶段 1 不该成功：端口此时无监听')
} catch (e) {
  handleErr(e)
}
assert.equal(banner, OFFLINE_MESSAGE, '重启窗口内横幅应显示「失联」并能自愈')
console.log(`  阶段1 宕机 → 横幅: ${banner}`)

// 阶段 2：服务上线，同一 URL 成功 → 横幅自动收起
const server = createServer((req, res) => {
  res.writeHead(200, { 'Content-Type': 'application/json' })
  res.end('[]')
})
await new Promise((r) => server.listen(PORT, '127.0.0.1', r))
try {
  const res = await fetch(URL)
  assert.equal(res.ok, true)
  const cleared = clearOffline()
  assert.equal(cleared, true, '从失联恢复时必须报告「已恢复」以便重载数据')
} finally {
  await new Promise((r) => server.close(r))
}
assert.equal(banner, '', '服务器回来后横幅必须自动消失（无需 F5、无需手点）')
console.log('  阶段2 恢复 → 横幅: (空)')

// 反例：真实业务错误不得被自动清掉（用户需要看到它并决定怎么办）
banner = ''
handleErr(Object.assign(new Error('该目录不存在'), { status: 400 }))
assert.equal(banner, '该目录不存在')
assert.equal(clearOffline(), false, '非失联状态下不得误报「已恢复」')
assert.equal(banner, '该目录不存在', '真实业务错误必须留在屏幕上')
console.log('  反例 业务错误 → 横幅保留（不被自动清理）')

console.log('\n横幅生命周期端到端通过')
