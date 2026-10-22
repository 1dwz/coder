// 目标草稿审批卡的数据层（纯函数，不启浏览器）：
//   node frontend/src/goalDraft.test.mjs
//
// 为什么值得钉住：
//   1. 工具名 / 自动批准时限 / 反馈上限都是**前后端契约**（后端 `goal/draft.rs`）：
//      写错一个字，卡片就永远命中不了工具行（回落裸英文名、没有审批按钮），
//      用户只能干等 180 秒超时自动批准，且没有任何报错。跨语言断言在 `goalContract.test.mjs`。
//   2. 「反馈为空」与「批准」在后端是同一件事（无法区分，直接 400）——前端必须提前禁用按钮，
//      而不是让用户提交一份必然被拒的载荷。
//   3. 倒计时归零 ≠ 已批准：那是工具结果才能确认的事实。文案不得谎报。
import assert from 'node:assert/strict'

import {
  TOOL_NAME, REVIEW_TIMEOUT_SECS, MAX_FEEDBACK_CHARS,
  parseDraft, createReview, startFeedback, backToReview, setFeedback,
  canSubmitFeedback, buildApprove, buildFeedback, countdownText, approvedNotice,
} from './goalDraft.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

t('常量是契约值（跨语言同源断言在 goalContract.test.mjs）', () => {
  assert.equal(TOOL_NAME, 'submit_goal_draft')
  assert.equal(REVIEW_TIMEOUT_SECS, 180)
  assert.equal(MAX_FEEDBACK_CHARS, 2000)
})

t('parseDraft：只认本工具，且 instruction 必须是非空字符串', () => {
  assert.deepEqual(parseDraft(TOOL_NAME, { instruction: '  把登录修好  ' }), { instruction: '把登录修好', document: '' })
  // document 是可选参数（后端省略时读 .coder/goal.md）：给了就带上，空白视同没给
  assert.deepEqual(
    parseDraft(TOOL_NAME, { instruction: '摘要', document: '\n# 目标\n正文\n' }),
    { instruction: '摘要', document: '# 目标\n正文' },
  )
  assert.equal(parseDraft(TOOL_NAME, { instruction: '摘要', document: '   ' }).document, '')
  // 工具名不匹配 → null（其它工具的卡片不接管）
  assert.equal(parseDraft('finish_task', { instruction: 'x' }), null)
  // 非法形状一律 null：渲染半张点不动的卡片比退回通用工具行更糟
  assert.equal(parseDraft(TOOL_NAME, null), null)
  assert.equal(parseDraft(TOOL_NAME, {}), null)
  assert.equal(parseDraft(TOOL_NAME, { instruction: 42 }), null)
  assert.equal(parseDraft(TOOL_NAME, { instruction: '   ' }), null, '空白正文不得渲染成空卡片')
})

t('审批交互态：批准 / 写反馈 / 返回三步，且返回不清掉已写文本', () => {
  let r = createReview()
  assert.equal(r.mode, 'review')
  assert.equal(r.feedback, '')

  // 切到写反馈，文本保留（用户可能只是想再看一眼草稿）
  r = startFeedback(r)
  assert.equal(r.mode, 'feedback')
  r = setFeedback(r, '别动数据库迁移')
  assert.equal(r.feedback, '别动数据库迁移')
  r = startFeedback(r)
  assert.equal(r.feedback, '别动数据库迁移', '重复点「给反馈」不得重置已写内容')

  // 返回：回到待决定，但**不清文本**（返回常是误点）
  r = backToReview(r)
  assert.equal(r.mode, 'review')
  assert.equal(r.feedback, '别动数据库迁移', '返回不得丢掉已写的反馈')
})

t('反馈正文超上限时被截断（不静默丢整段）', () => {
  const r = setFeedback(createReview(), '字'.repeat(MAX_FEEDBACK_CHARS + 50))
  assert.equal(r.feedback.length, MAX_FEEDBACK_CHARS)
  assert.equal(canSubmitFeedback(r), true, '截断后正好在上限上，仍可提交')
})

t('canSubmitFeedback：空 / 纯空白不可提交（后端视空反馈为非法）', () => {
  assert.equal(canSubmitFeedback(createReview()), false)
  assert.equal(canSubmitFeedback({ mode: 'feedback', feedback: '   ' }), false, '纯空白等于空反馈')
  assert.equal(canSubmitFeedback({ mode: 'feedback', feedback: '按需改' }), true)
  assert.equal(canSubmitFeedback(null), false)
  // 边界：恰好等于上限可以提交，超一个字符不行
  assert.equal(canSubmitFeedback({ feedback: '字'.repeat(MAX_FEEDBACK_CHARS) }), true)
  assert.equal(canSubmitFeedback({ feedback: '字'.repeat(MAX_FEEDBACK_CHARS + 1) }), false)
})

t('提交载荷字段名与后端 draft::ReviewReq 同形', () => {
  // 批准：`{ approve: true, feedback: '' }`——后端按 approve 分流，feedback 不参与
  assert.deepEqual(buildApprove(), { approve: true, feedback: '' })
  // 反馈：approve=false + 去首尾空白的正文
  assert.deepEqual(
    buildFeedback({ feedback: '  边界写清  ' }),
    { approve: false, feedback: '边界写清' },
  )
  // 不得有 cancel/reject 这类后端不认识的动作（旧设计遗留的猜测）
  assert.deepEqual(Object.keys(buildApprove()).sort(), ['approve', 'feedback'])
  assert.deepEqual(Object.keys(buildFeedback(createReview())).sort(), ['approve', 'feedback'])
})

t('倒计时：分母是 REVIEW_TIMEOUT_SECS，归零说「即将」而不是「已批准」', () => {
  const now = 1_000_000
  // 整 180 秒
  assert.equal(countdownText(now + REVIEW_TIMEOUT_SECS * 1000, now), '还剩 3:00')
  assert.equal(countdownText(now + 61_000, now), '还剩 1:01')
  assert.equal(countdownText(now + 9_000, now), '还剩 0:09')
  // 归零 / 已过期 / 坏值：只能说「即将自动批准」——是否真的批准了只有工具结果知道
  for (const d of [now, now - 5_000, NaN, undefined]) {
    assert.equal(countdownText(d, now), '即将自动批准')
  }
  // 不得出现「已批准」这类谎报
  assert.doesNotMatch(countdownText(now - 1, now), /已批准/)
})

t('批准后本地提示：自动批准与人工批准措辞可区分', () => {
  assert.match(approvedNotice(false), /已批准/)
  assert.match(approvedNotice(true), /自动批准/)
  // 两种都必须指向「目标即将进入执行轮」——批准本身不是工作开始
  assert.match(approvedNotice(false), /执行轮/)
  assert.match(approvedNotice(true), /执行轮/)
})

await runCases(cases)
