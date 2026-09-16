// sessionRunning.js 的单测（纯逻辑，无需浏览器/React）。
//
// 回归背景（真实缺陷）：侧栏「运行中」标记只看 `active_run`，于是后端在
// `finalize_run`（旧 run 标 done）与 `promote_queued_run`（创建新 run）之间的
// 瞬间窗口里，标记会熄灭/闪烁 —— 用户看到「任务完成后标记还亮着/忽明忽暗」。
// 修法是让队列待执行数（`queued`）也点亮标记。本文件钉住该行为与两侧边界。

import assert from 'node:assert/strict'
import { isSessionRunning, sessionRunningPhase, hasAnyRunningSession } from './sessionRunning.js'

let passed = 0
function ok(name, fn) {
  fn()
  passed++
  console.log(`  ✓ ${name}`)
}

const doneRun = { active_run: { status: 'done', phase: 'thinking' }, queued: 0 }
const runningRun = { active_run: { status: 'running', phase: 'tool' }, queued: 0 }
const pendingRun = { active_run: { status: 'pending', phase: 'thinking' }, queued: 0 }

console.log('isSessionRunning')

ok('running → true', () => assert.equal(isSessionRunning(runningRun), true))
ok('pending → true', () => assert.equal(isSessionRunning(pendingRun), true))
ok('done 且无队列 → false', () => assert.equal(isSessionRunning(doneRun), false))

// 核心回归：交接窗口 —— 旧 run 已 done，但队列里还有待执行的
ok('done 但有队列待执行 → true（交接窗口不熄灭）', () => {
  assert.equal(isSessionRunning({ active_run: { status: 'done' }, queued: 2 }), true)
})
ok('无 active_run 但有队列 → true（下一个任务刚被提升）', () => {
  assert.equal(isSessionRunning({ active_run: null, queued: 1 }), true)
})
ok('无 active_run 且无队列 → false', () => {
  assert.equal(isSessionRunning({ active_run: null, queued: 0 }), false)
})
ok('active_run 缺失字段时按无 run 处理', () => {
  assert.equal(isSessionRunning({}), false)
  assert.equal(isSessionRunning({ queued: 0 }), false)
})
// 假阳性护栏：不能把 null/undefined 会话判成在跑（列表渲染初期可能拿到空项）
ok('null / undefined → false', () => {
  assert.equal(isSessionRunning(null), false)
  assert.equal(isSessionRunning(undefined), false)
})

console.log('sessionRunningPhase')

ok('running 用后端 phase', () => {
  assert.equal(sessionRunningPhase(runningRun), 'tool')
})
ok('running 但 phase 缺失 → 兜底 thinking', () => {
  assert.equal(sessionRunningPhase({ active_run: { status: 'running' } }), 'thinking')
})
ok('仅有队列 → thinking（尚未有 run 的 phase）', () => {
  assert.equal(sessionRunningPhase({ active_run: { status: 'done' }, queued: 3 }), 'thinking')
})
ok('既无 run 也无队列 → null', () => {
  assert.equal(sessionRunningPhase(doneRun), null)
  assert.equal(sessionRunningPhase(null), null)
})

console.log('hasAnyRunningSession')

ok('存在运行中会话 → true', () => {
  assert.equal(hasAnyRunningSession([doneRun, runningRun]), true)
})
ok('仅有队列待执行的会话也算 → true（否则轮询降到慢节奏）', () => {
  assert.equal(hasAnyRunningSession([doneRun, { active_run: null, queued: 1 }]), true)
})
ok('全部空闲 → false', () => {
  assert.equal(hasAnyRunningSession([doneRun, { active_run: null, queued: 0 }]), false)
})
ok('非数组 / 空数组 → false', () => {
  assert.equal(hasAnyRunningSession(null), false)
  assert.equal(hasAnyRunningSession([]), false)
})

console.log(`\n全部通过：${passed} 项`)
