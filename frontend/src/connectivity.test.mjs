// connectivity.js 的单测（无框架，node 直接跑）：
//   node frontend/src/connectivity.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { OFFLINE_MESSAGE, classifyRunStatus, isTransportError, isViewStale, isRunActive } from './connectivity.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('浏览器网络层失败判为传输错误（后端不可达）', () => {
  assert.equal(isTransportError(new TypeError('Failed to fetch')), true)
  assert.equal(isTransportError(new TypeError('Load failed')), true)
  assert.equal(isTransportError(new Error('NetworkError when attempting to fetch resource.')), true)
})

t('有 HTTP 状态码的错误不算传输错误（后端明确答复）', () => {
  const e = new Error('该会话已有任务在运行中')
  e.status = 409
  assert.equal(isTransportError(e), false)
  // 裸数字文案（api() 在无 body 时以状态码本身作 message）不是网络层失败特征
  assert.equal(isTransportError(new Error('429')), false)
})

t('主动取消（AbortError）不算故障', () => {
  const e = new Error('The user aborted a request.')
  e.name = 'AbortError'
  assert.equal(isTransportError(e), false)
})

t('普通业务错误不当成失联', () => {
  assert.equal(isTransportError(new Error('未找到该目录')), false)
  assert.equal(isTransportError(null), false)
  assert.equal(isTransportError(undefined), false)
})

t('失联文案说明会自愈，避免用户以为是死错误', () => {
  assert.match(OFFLINE_MESSAGE, /自动重连/)
  assert.doesNotMatch(OFFLINE_MESSAGE, /失败$/)
})

t('任务已终态 + 本端订阅过 + interrupted → 提示重发', () => {
  assert.equal(classifyRunStatus('interrupted', true), 'interrupted')
})

t('任务已终态 + 本端订阅过 + done/error/cancelled → 正常收尾（不弹错）', () => {
  assert.equal(classifyRunStatus('done', true), 'finished')
  assert.equal(classifyRunStatus('error', true), 'finished')
  assert.equal(classifyRunStatus('cancelled', true), 'finished')
})

t('任务已终态 + 本端从未订阅 → 直接呈现结果（另一处发起的任务）', () => {
  assert.equal(classifyRunStatus('done', false), 'reload')
  assert.equal(classifyRunStatus('error', false), 'reload')
  assert.equal(classifyRunStatus('cancelled', false), 'reload')
})

t('本端从未订阅但任务被中断 → 仍要提示（重启前是别处在跑）', () => {
  assert.equal(classifyRunStatus('interrupted', false), 'interrupted')
})

t('非终态 → 不做任何收尾', () => {
  assert.equal(classifyRunStatus('running', true), 'running')
  assert.equal(classifyRunStatus('running', false), 'running')
  assert.equal(classifyRunStatus('pending', true), 'running')
  assert.equal(classifyRunStatus(undefined, true), 'running')
})

t('isRunActive：只有 pending/running 算活跃', () => {
  assert.equal(isRunActive('pending'), true)
  assert.equal(isRunActive('running'), true)
  assert.equal(isRunActive('done'), false)
  assert.equal(isRunActive('error'), false)
  assert.equal(isRunActive('cancelled'), false)
  assert.equal(isRunActive('interrupted'), false)
  assert.equal(isRunActive(undefined), false)
})

// ---- 视为陈旧的判定（「切走再回来像卡住」的核心回归护栏）----

t('流已明确关闭 → 必然陈旧', () => {
  assert.equal(isViewStale({ streamClosed: true, serverSeq: 0, localSeq: 0 }), true)
})

t('流看似健康但后端 seq 已超前 → 陈旧（移动端掐断 TCP 不触发 onerror 的核心场景）', () => {
  // 这是真实缺陷的形状：EventSource 静默挂起于 CONNECTING，streamClosed 永远为 false，
  // 只有 seq 比对能发现漏事件。缺少这条判据时界面会永久停在旧进度。
  assert.equal(isViewStale({ streamClosed: false, serverSeq: 822476, localSeq: 12 }), true)
})

t('本地 seq 已追平后端 → 不陈旧（不重建流，避免无谓重放）', () => {
  assert.equal(isViewStale({ streamClosed: false, serverSeq: 100, localSeq: 100 }), false)
})

t('本地 seq 反超（重放竞态）→ 不判陈旧，不得反复重建', () => {
  assert.equal(isViewStale({ streamClosed: false, serverSeq: 99, localSeq: 100 }), false)
})

t('seq 缺失 / 非数字按 0 处理，不得因 NaN 误判', () => {
  assert.equal(isViewStale({ streamClosed: false, serverSeq: undefined, localSeq: 0 }), false)
  assert.equal(isViewStale({ streamClosed: false, serverSeq: null, localSeq: null }), false)
  assert.equal(isViewStale({ streamClosed: false, serverSeq: NaN, localSeq: NaN }), false)
  // 后端有事件、本地为 0（刚订阅还没消费）→ 需要重放
  assert.equal(isViewStale({ streamClosed: false, serverSeq: 1, localSeq: 0 }), true)
})

t('存量库场景：run_events.id 全局自增，健康流不得被误判为陈旧', () => {
  // 这是修复过程中实测到的坑：新 run 的首个事件 id 可能就是 827531 这种大数。
  // 只要 localSeq 已被订阅时的回放推进到最大值，就不该判定为陈旧——
  // 否则每个心跳都会重建事件流（请求风暴，比原缺陷更糟）。
  const HEALTHY = { streamClosed: false, serverSeq: 827623, localSeq: 827623 }
  assert.equal(isViewStale(HEALTHY), false)
  // 同一条 run 上，客户端确实漏了事件（本地停在较早游标）→ 必须重建
  assert.equal(isViewStale({ streamClosed: false, serverSeq: 827623, localSeq: 827540 }), true)
})

t('长任务静默期：seq 不再增长时不得反复重建（节流护栏）', () => {
  // wait_task 期间事件日志不增长，连续多次核对都必须得出「不陈旧」，
  // 这样才能保证调用方只需按键控频、而不会因为判定抖动而反复建流。
  const seq = 827623
  for (let i = 0; i < 5; i++) {
    assert.equal(isViewStale({ streamClosed: false, serverSeq: seq, localSeq: seq }), false)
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
