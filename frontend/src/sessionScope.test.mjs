// 会话切换视图归属判据的单测（`sessionScope.js`）。
//
// 这两条判据的价值全在「反常输入」上：key 相同 ⇒ 旧 DOM 不被卸载（残留就回来了）；
// 失联时清横幅 ⇒ 失联提示永久消失。因此断言集中在这些边界，而不是「函数能跑」。
import assert from 'node:assert/strict'
import { messagesPaneKey, shouldClearSessionError } from './sessionScope.js'

// ① 换会话必须换 key —— 否则消息区只做就地 diff，上一个会话的 DOM 会留在新会话里。
const a = messagesPaneKey('e6559724-20261004-011135910-0007')
const b = messagesPaneKey('5b145ecd-20261004-011028329-0006')
assert.notEqual(a, b, '不同会话必须得到不同的 key（否则旧会话 DOM 不会被卸载）')

// ② 同一会话必须稳定 —— 否则每次重渲染都重建 DOM：滚动位置会跳、流式渲染被打断。
assert.equal(messagesPaneKey('s1'), messagesPaneKey('s1'), '同一会话的 key 必须稳定')
assert.equal(a, messagesPaneKey('e6559724-20261004-011135910-0007'))

// ③ 无会话（未打开任何任务）也要有一个稳定的键，且不得与任何真实会话 id 相撞。
assert.equal(messagesPaneKey(null), messagesPaneKey(undefined), '无会话时 key 必须稳定')
assert.equal(messagesPaneKey(''), messagesPaneKey(null), '空 id 与 null 同义（都是「无会话」）')
assert.notEqual(messagesPaneKey(null), messagesPaneKey('no-session'),
  '无会话键不得与真实会话 id 相撞（撞了就是「沿用无会话的 DOM」）')
assert.match(messagesPaneKey(null), /\S/, 'key 不得为空串/纯空白')

// ④ 错误条：失联横幅绝不能被外部清掉（状态机只在首次失败时写文案，清掉就不会回来）。
assert.equal(shouldClearSessionError({ offline: true }), false, '失联中不得清错误条')
assert.equal(shouldClearSessionError({ offline: false }), true, '非失联：上一个会话的业务错误应清掉')

console.log('  ok  换会话换 key / 同会话稳定 / 无会话不与真实 id 相撞')
console.log('  ok  失联中不清错误条，非失联才清')
console.log('\nsessionScope 测试通过')
