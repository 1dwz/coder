// 「重试中」展示投影的用例。
//
// 反面示范的价值：这些断言直接写死在**旧实现会怎么错**上——
// 旧实现重试期一个事件都不发，阶段条停在「正在思考…」；goal 失败两次直接判死，
// 目标卡连「在等」这件事都没有。下面每条断言都对应「用户能看到什么」。
//
// 2026-10-19 补的一组（`next_at`）：重放是 `since=0` 全量，按「到达时刻 + delay_ms」
// 推算等待期会把一条历史事件变成「5 分钟后重试」——用户报的「重试显示跨会话」。
// 因此判据必须是**绝对**到期时刻，重放不出未来。
import assert from 'node:assert/strict'

import {
  retryKindLabel, formatWait, retryChipText, goalRetryLine, isGoalWaitingRetry,
  retryDeadline, retryWaiting,
} from './retryStatus.js'
import { runCases } from './testRunner.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('错误种类文案覆盖后端 LlmError::kind 的全部取值', () => {
  // 与 `crates/app/src/llm/mod.rs::LlmError::kind` 的九个分支逐字对应；
  // 后端新增一种时这里要同步加一条（否则会退化成「上游错误」，用户看不出原因）。
  const expected = [
    ['rate_limit', '请求频率受限'],
    ['server', '上游服务故障'],
    ['timeout', '请求超时'],
    ['network', '网络中断'],
    ['incomplete', '响应不完整'],
    ['auth', '认证失败'],
    ['overflow', '上下文溢出'],
    ['parse', '响应无法解析'],
    ['upstream', '上游返回错误'],
  ]
  for (const [kind, label] of expected) {
    assert.equal(retryKindLabel(kind), label, `${kind} 的文案漂了`)
  }
  // 未知值必须走中性兜底，不得显示英文键名或空白
  assert.equal(retryKindLabel('some_new_kind'), '上游错误')
  assert.equal(retryKindLabel(''), '上游错误')
  assert.equal(retryKindLabel(null), '上游错误')
})

t('等待时长说成人话：秒 / 分钟', () => {
  assert.equal(formatWait(3000), '3s')
  assert.equal(formatWait(60000), '1m')
  assert.equal(formatWait(90000), '1m30s')
  assert.equal(formatWait(300000), '5m')
  // 不足一秒向上取整：显示「0s 后重试」等于没告诉人任何事
  assert.equal(formatWait(200), '1s')
  assert.equal(formatWait(0), '0s')
  assert.equal(formatWait(-5), '0s')
})

t('阶段条文案：第 n/上限 次 + 等待 + 原因', () => {
  const T0 = Date.parse('2026-10-19T10:00:00Z')
  const at = (offsetMs) => new Date(T0 + offsetMs).toISOString()
  const ev = { attempt: 2, max_attempts: 6, delay_ms: 5000, kind: 'rate_limit', next_at: at(5000) }
  assert.equal(
    retryChipText(ev, T0),
    '⟳ 第 2/6 次重试，5s 后重试（请求频率受限）',
  )
  // 最后一档必须写成 5m 而不是 300s
  assert.equal(
    retryChipText(
      { attempt: 6, max_attempts: 6, delay_ms: 300000, kind: 'server', next_at: at(300000) },
      T0,
    ),
    '⟳ 第 6/6 次重试，5m 后重试（上游服务故障）',
  )
  // 剩余时间随**当下**推进：不是缓存初值（2s 后只剩 3s）
  assert.equal(
    retryChipText(ev, T0 + 2000),
    '⟳ 第 2/6 次重试，3s 后重试（请求频率受限）',
  )
  // 缺一侧计数 → 退化成不含残句的说法（绝不出现「第 2/ 次」）
  const partial = retryChipText({ attempt: 2, delay_ms: 3000, kind: 'timeout', next_at: at(3000) }, T0)
  assert.equal(partial, '⟳ 3s 后重试（请求超时）')
  assert.ok(!partial.includes('/'), `不得出现半截分数：${partial}`)
  // 无读数 → null（调用方保留原阶段文案，不要把阶段条清成空白）
  assert.equal(retryChipText(null), null)
})

t('重放的**历史**重试事件不得造出未来（跨会话显示的根因）', () => {
  const T0 = Date.parse('2026-10-19T10:00:00Z')
  // 5 分钟前收到的一条末档重试（300s 等待，早已过去）：重放它时
  // 旧实现按「现在 + 300s」推出一个未来 → 界面坚持说「5 分钟后重试」。
  const stale = {
    attempt: 6, max_attempts: 6, delay_ms: 300000, kind: 'server',
    next_at: new Date(T0 - 300000).toISOString(),
  }
  assert.equal(retryWaiting(stale, T0), false, '已到期的历史事件不得判成「仍在等待」')
  assert.equal(retryDeadline(stale), T0 - 300000, '到期时刻必须原样解析，不能被现在覆盖')
  // 文案仍要说「在重试」，但不得再给一个假的剩余时长
  assert.ok(!retryChipText(stale, T0).includes('后重试'), retryChipText(stale, T0))

  // 同一事件在**发生当时**是等待中；过期后转为就绪——两个方向的判据都钉住
  const fresh = { ...stale, next_at: new Date(T0 + 300000).toISOString() }
  assert.equal(retryWaiting(fresh, T0), true)
  // 缺 `next_at`（旧服务 / 旧事件）→ **不 arm**：宁可交给后端 phase，也不猜一个时长
  assert.equal(retryWaiting({ attempt: 1, delay_ms: 3000 }, T0), false)
  assert.equal(retryDeadline({ next_at: 'not-a-date' }), 0)
})

t('目标卡重试行：倒计时随当前时间推进，到期显示「正在重试」', () => {
  const base = Date.parse('2026-10-19T10:00:00Z')
  const goal = {
    status: 'active',
    retry_attempt: 3,
    next_retry_at: new Date(base + 252000).toISOString(), // +4m12s
  }
  const at0 = goalRetryLine(goal, base, 6)
  assert.equal(at0.text, '⟳ 等待重试（第 3/6 次，剩余 4m12s）')
  assert.equal(at0.remainingMs, 252000)
  assert.equal(at0.overdue, false)

  // 每秒推进：剩余时间必须读**实时**差值，不是缓存的初值
  const at1 = goalRetryLine(goal, base + 120000, 6)
  assert.equal(at1.text, '⟳ 等待重试（第 3/6 次，剩余 2m12s）')

  // 到期：不能说「剩余 0s」（那读起来像卡住），要说正在重试
  const overdue = goalRetryLine(goal, base + 300000, 6)
  assert.equal(overdue.text, '⟳ 等待重试（第 3/6 次，正在重试…）')
  assert.equal(overdue.overdue, true, '到期要能被判出来（常驻任务 2s 内接手是正常的）')

  // 无上限信息：只说第 n 次，不编分母
  assert.equal(
    goalRetryLine(goal, base).text,
    '⟳ 等待重试（第 3 次，剩余 4m12s）',
  )
  // 没有重试计数 → 不显示该行（正常推进中的目标不该有这一行）
  assert.equal(goalRetryLine({ status: 'active', retry_attempt: 0 }, base, 6), null)
  assert.equal(goalRetryLine(null, base, 6), null)
  // `next_retry_at` 缺失：仍要说「在等」，但不编剩余时间
  const noAt = goalRetryLine({ status: 'active', retry_attempt: 2 }, base, 6)
  assert.equal(noAt.text, '⟳ 等待重试（第 2/6 次）')
  assert.equal(noAt.overdue, true)
})

t('只有 active 且带 next_retry_at 的目标才显示重试行', () => {
  assert.equal(isGoalWaitingRetry({ status: 'active', next_retry_at: '2026-10-19T10:00:00Z' }), true)
  // 终态残留字段不得让卡片继续喊「在等重试」
  assert.equal(isGoalWaitingRetry({ status: 'failed', next_retry_at: '2026-10-19T10:00:00Z' }), false)
  assert.equal(isGoalWaitingRetry({ status: 'completed', next_retry_at: '2026-10-19T10:00:00Z' }), false)
  assert.equal(isGoalWaitingRetry({ status: 'active' }), false)
  assert.equal(isGoalWaitingRetry(null), false)
})

await runCases(cases)
