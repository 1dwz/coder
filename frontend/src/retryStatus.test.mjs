// 「重试中」展示投影的用例。
//
// 反面示范的价值：这些断言直接写死在**旧实现会怎么错**上——
// 旧实现重试期一个事件都不发，阶段条停在「正在思考…」；goal 失败两次直接判死，
// 目标卡连「在等」这件事都没有。下面每条断言都对应「用户能看到什么」。
import assert from 'node:assert/strict'

import {
  retryKindLabel, formatWait, retryChipText, goalRetryLine, isGoalWaitingRetry,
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
  assert.equal(
    retryChipText({ attempt: 2, max_attempts: 6, delay_ms: 5000, kind: 'rate_limit' }),
    '⟳ 第 2/6 次重试，5s 后重试（请求频率受限）',
  )
  // 最后一档必须写成 5m 而不是 300s
  assert.equal(
    retryChipText({ attempt: 6, max_attempts: 6, delay_ms: 300000, kind: 'server' }),
    '⟳ 第 6/6 次重试，5m 后重试（上游服务故障）',
  )
  // 缺一侧计数 → 退化成不含残句的说法（绝不出现「第 2/ 次」）
  const partial = retryChipText({ attempt: 2, delay_ms: 3000, kind: 'timeout' })
  assert.equal(partial, '⟳ 正在等待重试（请求超时）')
  assert.ok(!partial.includes('/'), `不得出现半截分数：${partial}`)
  // 无读数 → null（调用方保留原阶段文案，不要把阶段条清成空白）
  assert.equal(retryChipText(null), null)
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
