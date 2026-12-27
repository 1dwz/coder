/**
 * 门禁：运行事件流归约（`frontend/src/api/sse.ts`）的横幅清理与重放幂等。
 *
 * 为什么值得门禁：这些全是状态转移，静态检查看不见——
 * - 上游重试成功后正文继续流出，但 `retry` 横幅不清会定格几十分钟；
 * - 断线后的 `streamError` 没有下一事件清回的机会，横幅永远挂着；
 * - 同一条 `notice` 在 `since=0` 重放时按 `blocks.length` 拼 id 会重复堆块。
 *
 * 直接 import 真实 `sse.ts`（纯函数 + 假 EventSource）。反向对照：
 * - 删掉 `RETRY_CLEARING` 清理 → ①② 红；
 * - 去掉 `streamError` 清理 → ③ 红；
 * - notice 改回 `blocks.length` 拼 id → ④ ⑤ 红；
 * - `started_at_ms` 不落到块的 `startedAtMs`（或 0 被当成有效起点）→ ⑧ 红。
 */
import assert from 'node:assert/strict'

import { applyEvent, emptyLive, liveBlockLanded, liveBlockVisible, openRun, withStreamError } from '../src/api/sse.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const retryEvent = (attempt = 1) => ({
  type: 'retry',
  kind: 'timeout',
  attempt,
  max_attempts: 6,
  next_at: '2030-01-01T00:00:00Z',
  message: '流式请求超时',
})

t('① [retry, block_delta] 后上游恢复，retry 横幅被清掉且正文继续累加', () => {
  let state = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 'b1',
    block_type: 'text',
    data: { content: '' },
  }).state
  state = applyEvent(state, retryEvent()).state
  assert.ok(state.retry, 'retry 事件应建立横幅')
  state = applyEvent(state, {
    type: 'block_delta',
    block_id: 'b1',
    data: { text: '恢复了' },
  }).state
  assert.equal(state.retry, null, '正文流出后 retry 横幅必须消失')
  const block = state.blocks[0]
  assert.equal(block?.kind === 'text' ? block.text : '', '恢复了')
})

t('② block_start / block_done / usage 都清 retry；retry 自身与无关事件不清', () => {
  let state = applyEvent(emptyLive('r1'), retryEvent()).state
  state = applyEvent(state, { type: 'session_title', session_id: 's1' }).state
  assert.equal(state.retry?.attempt, 1, '旁路事件不得清掉重试横幅')
  state = applyEvent(state, retryEvent(2)).state
  assert.equal(state.retry?.attempt, 2, '连续重试应替换为最后一次')

  const viaStart = applyEvent(state, {
    type: 'block_start',
    block_id: 't1',
    block_type: 'tool',
    data: { tool: 'x' },
  }).state
  assert.equal(viaStart.retry, null, 'block_start 清 retry')

  const withTool = applyEvent(viaStart, {
    type: 'block_done',
    block_id: 't1',
    block_type: 'tool',
    status: 'done',
    data: {},
  }).state
  const secondRetry = applyEvent(withTool, retryEvent()).state
  assert.ok(secondRetry.retry)
  const viaDone = applyEvent(secondRetry, {
    type: 'block_done',
    block_id: 't1',
    block_type: 'tool',
    status: 'done',
    data: {},
  }).state
  assert.equal(viaDone.retry, null, 'block_done 清 retry')

  const thirdRetry = applyEvent(viaDone, retryEvent()).state
  const viaUsage = applyEvent(thirdRetry, {
    type: 'usage',
    prompt_tokens: 1,
    completion_tokens: 1,
    prompt_tokens_billed: 1,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    current_prompt_tokens: 1,
  }).state
  assert.equal(viaUsage.retry, null, 'usage 清 retry')
})

t('③ onErr 的 streamError 在新 live 上也能记录，并在下一条成功事件清空', () => {
  const errored = withStreamError(null, 'r1', '事件流中断，正在自动重连…')
  assert.equal(errored.runId, 'r1')
  assert.equal(errored.streamError, '事件流中断，正在自动重连…')
  assert.equal(errored.status, 'running')

  const recovered = applyEvent(errored, {
    type: 'block_delta',
    block_id: 'none',
    data: { text: 'x' },
  }).state
  assert.equal(recovered.streamError, null, '成功事件到达后 streamError 必须清回 null')

  const retryable = applyEvent(emptyLive('r1'), {
    type: 'error',
    message: '读取事件失败（将重试）',
  }).state
  assert.equal(retryable.streamError, '读取事件失败（将重试）')
  assert.equal(retryable.status, 'running', '非终态 error 不把任务判成失败')
  assert.equal(
    applyEvent(retryable, { type: 'block_start', block_id: 'b1', block_type: 'text', data: {} }).state
      .streamError,
    null,
  )
})

t('④ done / cancelled 终态不残留 retry 与 streamError 横幅', () => {
  let state = applyEvent(emptyLive('r1'), retryEvent()).state
  state = withStreamError(state, 'r1', '断线')
  const done = applyEvent(state, { type: 'done', text: '' }).state
  assert.equal(done.status, 'done')
  assert.equal(done.retry, null)
  assert.equal(done.streamError, null)
  assert.deepEqual(applyEvent(state, { type: 'done', text: '' }).effects, ['refetch', 'sessions'])

  const cancelled = applyEvent(state, { type: 'cancelled' }).state
  assert.equal(cancelled.status, 'cancelled')
  assert.equal(cancelled.retry, null)
  assert.equal(cancelled.streamError, null)
})

t('⑤ notice 按事件序号去重（重放同一 seq 不重复建块，不同 seq 各建一块）', () => {
  let state = emptyLive('r1')
  state = applyEvent(state, { type: 'notice', text: 'Goal paused: x' }, 7).state
  state = applyEvent(state, { type: 'notice', text: 'Goal paused: x' }, 7).state
  assert.equal(state.blocks.length, 1, '重放同一 seq 的 notice 不得重复')
  state = applyEvent(state, { type: 'notice', text: 'Goal paused: x' }, 8).state
  assert.equal(state.blocks.length, 2)
  assert.deepEqual(
    state.blocks.map((b) => b.id),
    ['notice-7', 'notice-8'],
  )
})

t('⑥ openRun 把 SSE id 当 seq 传入：notice 幂等、onerror 上报且下一事件清 streamError', () => {
  class FakeEventSource {
    constructor(url) {
      this.url = url
      this.closed = false
      FakeEventSource.last = this
    }
    close() {
      this.closed = true
    }
    emit(data, id = '') {
      this.onmessage?.({ data: JSON.stringify(data), lastEventId: id })
    }
    fail() {
      this.onerror?.()
    }
  }
  const prev = globalThis.EventSource
  globalThis.EventSource = FakeEventSource
  const steps = []
  const errs = []
  try {
    const stop = openRun(
      'r1',
      (step) => steps.push(step),
      (msg) => errs.push(msg),
    )
    const es = FakeEventSource.last
    assert.ok(es, 'openRun 应创建 EventSource')
    assert.equal(es.url, '/api/runs/r1/events?since=0')
    es.emit({ type: 'notice', text: '同一提示' }, '4')
    es.emit({ type: 'notice', text: '同一提示' }, '4')
    assert.equal(steps.at(-1).state.blocks.length, 1, '同 seq 重放不得堆出两块 notice')

    es.fail()
    assert.equal(errs.at(-1), '事件流中断，正在自动重连…')
    assert.ok(steps.at(-1).state.streamError, '断线后 live 应带回 streamError')

    es.emit({ type: 'block_start', block_id: 'b1', block_type: 'text', data: {} }, '5')
    assert.equal(steps.at(-1).state.streamError, null, '重连后第一条事件应清掉断线横幅')
    stop()
    assert.equal(es.closed, true)
  } finally {
    globalThis.EventSource = prev
  }
})

t('⑦ 实时 block_persisted 等历史重拉跨过那一行才摘 live；快照直接摘', () => {
  let live = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 't1',
    block_type: 'tool',
    data: { tool: 'x' },
  }).state
  live = applyEvent(live, {
    type: 'block_persisted',
    message_id: 42,
    block_ids: ['t1'],
  }).state
  assert.equal(live.persisted.has('t1'), false, '实时落库不得在历史重拉到该行之前直接摘掉 live 副本')
  assert.equal(live.pendingPersist.get('t1'), 42)
  assert.equal(liveBlockLanded(live, 't1', [{ id: 41 }]), false, '历史还停在落库行之前时 live 必须留着')
  assert.equal(liveBlockLanded(live, 't1', [{ id: 42 }]), true, '历史已包含该行')
  assert.equal(liveBlockLanded(live, 't1', [{ id: 50 }]), true, '该行已被压缩取代（历史已跨过它）')

  const snapshot = applyEvent(emptyLive('r2'), {
    type: 'blocks_persisted',
    blocks: { t9: 7 },
  }).state
  assert.equal(liveBlockLanded(snapshot, 't9', []), true, '订阅起点快照直接判为由历史承载')
})

t('⑧ block_start 的 started_at_ms 落到 startedAtMs（缺失/非法为 undefined，不编造起点）', () => {
  const tool = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 't1',
    block_type: 'tool',
    data: { tool: 'background_wait', started_at_ms: 1798370000123 },
  }).state.blocks[0]
  assert.equal(
    tool?.kind === 'tool' ? tool.startedAtMs : null,
    1798370000123,
    '工具卡实时计时的起点必须来自服务端 started_at_ms（拿客户端挂载时刻会让 F5 后从头计时）',
  )

  const reasoning = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 'b1',
    block_type: 'reasoning',
    data: { content: '', started_at_ms: 1798370000456 },
  }).state.blocks[0]
  assert.equal(
    reasoning?.kind === 'reasoning' ? reasoning.startedAtMs : null,
    1798370000456,
    '思考卡片的计时起点必须来自服务端 started_at_ms',
  )

  // 缺字段 / 0（旧事件、时钟异常）：没有起点就不显示计时，绝不退回客户端此刻。
  const legacy = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 't2',
    block_type: 'tool',
    data: { tool: 'background_wait', started_at_ms: 0 },
  }).state.blocks[0]
  assert.equal(
    legacy?.kind === 'tool' ? legacy.startedAtMs : 'missing',
    undefined,
    'started_at_ms=0 是时钟异常哨兵，不得被当成有效起点',
  )
})

t('⑨ 空白思考（后端归一成 None 不落库）不渲染：live 层不许留一条摘不掉的空「思考过程」', () => {
  // 实测形状（2026-12-27）：模型只回了一个空格的 reasoning，后端 `reasoning_text_or_none`
  // 把它当成没有思考→不落库、也不发 block_persisted；live 侧就永远留着那条胶囊，
  // 与历史行里的「思考过程」并排出现两遍。
  let live = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 'blank',
    block_type: 'reasoning',
    data: { content: '' },
  }).state
  live = applyEvent(live, { type: 'block_done', block_id: 'blank', data: { content: ' ', elapsed_ms: 2554 } }).state
  const blank = live.blocks[0]
  assert.equal(blank?.kind === 'reasoning' && blank.done, true, '先确认块确实走到 done')
  assert.equal(liveBlockVisible(live, blank, []), false, '空白思考完成后不得留在 live 层')

  // 流式中的空白块（还没 done）保留——那是「正在思考」的中间态，不是残留。
  const streaming = applyEvent(emptyLive('r1'), {
    type: 'block_start',
    block_id: 's1',
    block_type: 'reasoning',
    data: { content: '' },
  }).state.blocks[0]
  assert.equal(liveBlockVisible(live, streaming, []), true, '未完成的思考块照常渲染')

  // 有内容的思考仍由「是否已落库」决定去留，不因本条判据被误杀。
  let real = applyEvent(emptyLive('r2'), {
    type: 'block_start',
    block_id: 'real',
    block_type: 'reasoning',
    data: { content: '' },
  }).state
  real = applyEvent(real, { type: 'block_done', block_id: 'real', data: { content: '想想看', elapsed_ms: 900 } }).state
  const realBlock = real.blocks[0]
  assert.equal(liveBlockVisible(real, realBlock, []), true, '有内容的思考在落库声明到达前必须留着')
  real = applyEvent(real, { type: 'block_persisted', message_id: 12, block_ids: ['real'] }).state
  assert.equal(liveBlockVisible(real, realBlock, [{ id: 12 }]), false, '历史已跨过该行后仍由落库判据摘掉')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`sse: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`sse: 全部 ${cases.length} 个用例通过`)
