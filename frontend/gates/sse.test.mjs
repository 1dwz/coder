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
 * - `started_at_ms` 不落到块的 `startedAtMs`（或 0 被当成有效起点）→ ⑧ 红；
 * - `liveForRun` 不看 `active_run.status` 一律返回 null（或终态也算活跃）→ ⑩ 红；
 * - `useRun` 退回 `return { live, ... }`、App 只传 `session?.active_run?.id` → ⑪ 红；
 * - 侧栏退回手写的 `active_run?.status === 'running'` 列表、对话区空态不排除占位 live → ⑫ 红。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import {
  applyEvent,
  emptyLive,
  liveBlockLanded,
  liveBlockVisible,
  liveForRun,
  openRun,
  runIsActive,
  withStreamError,
} from '../src/api/sse.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 读源文件并剥掉注释（保留换行为 LF）：接线检查只看真实代码，不看注释里的字面量。 */
const readSrc = (rel) =>
  readFileSync(new URL(rel, import.meta.url), 'utf8')
    .replace(/\r\n/g, '\n')
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/(^|[^:])\/\/[^\n]*/g, '$1')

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

t('⑩ 服务端 active_run 还在跑而 SSE 首帧未到：先给空的运行中占位；终态/无 run 不得冒充', () => {
  assert.equal(runIsActive('pending'), true)
  assert.equal(runIsActive('running'), true)
  assert.equal(runIsActive('connecting'), true)
  for (const s of ['done', 'error', 'cancelled', 'interrupted', null, undefined]) {
    assert.equal(runIsActive(s), false, `${String(s)} 不是活跃状态`)
  }

  // 2026-12-28 的真实缺陷：新会话首条消息的首个 SSE 帧等待 27.8s，期间 live 为 null，
  // Chat 的 running=false → 只剩用户气泡、没有状态行与停止按钮（看起来像没发出去）。
  const pending = liveForRun(null, 'r1', 'running')
  assert.ok(pending, 'active_run 仍在跑而 SSE 首帧未到时必须有占位 live（否则 Chat 的 running 是 false）')
  assert.equal(pending.runId, 'r1')
  assert.equal(pending.status, 'running', '占位必须是运行中：列尾状态行与停止按钮都从 live.status 派生')
  assert.deepEqual(pending.blocks, [])
  assert.ok(liveForRun(null, 'r1', 'pending'), 'pending（run 已建未开跑）同样算运行中')
  assert.equal(liveForRun(null, 'r1', 'done'), null, '终态 run 不得被画成运行中')
  assert.equal(liveForRun(null, 'r1', 'interrupted'), null)
  assert.equal(liveForRun(null, null, 'running'), null, '没有 run id 就没有 live')

  // 真实 SSE 状态优先：已 done 之后会话列表可能还残留 running（3s 轮询晚一拍），不得被覆盖回运行中。
  const done = applyEvent(emptyLive('r1'), { type: 'done', text: '' }).state
  assert.equal(liveForRun(done, 'r1', 'running'), done, 'SSE 已终态时必须以 SSE 状态为准，不拿旧 active_run 覆盖')
})

t('⑪ 接线：useRun 经 liveForRun 返回 live，App 把 active_run 的 status 一起传进来', () => {
  const hooks = readSrc('../src/state/hooks.ts')
  const app = readSrc('../src/app/App.tsx')

  const spec = /import\s*\{([^}]*)\}\s*from\s*['"]\.\.\/api\/sse['"]/.exec(hooks)
  assert.ok(spec, 'hooks.ts 必须从 ../api/sse 导入 liveForRun / runIsActive')
  const names = spec[1].split(',').map((s) => s.trim())
  for (const name of ['liveForRun', 'runIsActive']) {
    assert.ok(names.includes(name), `hooks.ts 必须导入 ${name}，实际: ${names.join(', ')}`)
  }

  const start = hooks.indexOf('export function useRun')
  assert.ok(start >= 0, '找不到 useRun')
  const end = hooks.indexOf('\n}\n', start)
  assert.ok(end > start, 'useRun 没有正常闭合')
  const body = hooks.slice(start, end)
  assert.match(
    body,
    /liveForRun\(\s*live\s*,\s*runId\s*,\s*runStatus\s*\)/,
    'useRun 必须经 liveForRun 返回 live（退回 entry?.live 就会在首帧未到时没有运行中状态）',
  )
  assert.match(body, /runIsActive\(\s*r\.run\.status\s*\)/, '活跃探测必须用同一个 runIsActive 判据')

  assert.match(
    app,
    /useRun\(\s*session\?\.active_run\s*\?\?\s*null\s*,/,
    'App 必须把整个 active_run（含 status）传给 useRun——只传 id 时 liveForRun 永远拿不到活跃判据',
  )
})

t('⑫ 判据只有一份：侧栏运行点与对话区空态都读 runIsActive（不得手写状态列表 / 不得让占位 live 与空态同屏）', () => {
  const sidebar = readSrc('../src/features/sidebar/Sidebar.tsx')
  assert.match(
    sidebar,
    /import\s*\{[^}]*\brunIsActive\b[^}]*\}\s*from\s*['"]\.\.\/\.\.\/api\/sse['"]/,
    'Sidebar 必须从 api/sse 导入 runIsActive',
  )
  assert.match(
    sidebar,
    /runIsActive\(\s*s\.active_run\?\.status\s*\)/,
    '侧栏运行点必须用 runIsActive（手写状态列表会漏 pending、与 sse.ts 分叉）',
  )
  assert.ok(
    !/active_run\?\.status\s*===\s*['"](?:running|connecting)['"]/.test(sidebar),
    '侧栏不得再手写 active_run.status 的活跃比较——判据只有 sse.ts::runIsActive 一份',
  )

  const chat = readSrc('../src/features/chat/Chat.tsx')
  assert.match(
    chat,
    /import\s*\{[^}]*\brunIsActive\b[^}]*\}\s*from\s*['"]\.\.\/\.\.\/api\/sse['"]/,
    'Chat 必须从 api/sse 导入 runIsActive',
  )
  const emptyCond = chat.split('\n').find((l) => l.includes('rows.length === 0'))
  assert.ok(emptyCond, '找不到对话区空态判据（rows.length === 0）')
  assert.match(
    emptyCond,
    /!runIsActive\(\s*live\?\.status\s*\)/,
    '空态必须排除活跃/占位 live：否则「开始对话」与「正在生成 + 停止」会同时挂在一屏上',
  )
})

t('⑬ goal_state 事件触发 goal 重拉；旧事件名 goal_updated 已废弃', () => {
  const step = applyEvent(emptyLive('r1'), {
    type: 'goal_state',
    snapshot: { v: 2, goal: null, activity: 'idle' },
    cause: 'create',
  })
  assert.deepEqual(step.effects, ['goal'], 'goal_state 必须触发 goal 重拉（快照是唯一事实源）')
  const old = applyEvent(emptyLive('r1'), { type: 'goal_updated', goal: null })
  assert.deepEqual(old.effects, [], '旧事件名 goal_updated 已由 goal_state 替换，不得再触发重拉')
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
