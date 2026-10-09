// subscribeRun 的 SSE 收尾回归：终态事件可重放或重复到达，但 onEnd 必须只执行一次。
import assert from 'node:assert/strict'
import { subscribeRun } from './api.js'

class FakeEventSource {
  static CLOSED = 2
  static instances = []

  constructor(url) {
    this.url = url
    this.readyState = 1
    FakeEventSource.instances.push(this)
  }

  close() {
    this.readyState = FakeEventSource.CLOSED
  }
}

const originalEventSource = globalThis.EventSource
globalThis.EventSource = FakeEventSource

try {
  let handled = 0
  let ended = 0
  const stream = subscribeRun('run id', () => { handled++ }, () => { ended++ }, { since: 7 })

  assert.equal(stream.url, '/api/runs/run id/events?since=7')
  stream.onmessage({ data: JSON.stringify({ type: 'done' }) })
  stream.onmessage({ data: JSON.stringify({ type: 'done' }) })
  await new Promise((resolve) => setTimeout(resolve, 0))

  assert.equal(handled, 2, '每个到达的终态事件仍应交给调用方处理')
  assert.equal(ended, 1, '重复终态事件不得重复执行 onEnd')
  console.log('✓ subscribeRun: duplicate terminal events finish once')
} finally {
  globalThis.EventSource = originalEventSource
}
