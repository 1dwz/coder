// 子代理卡片活动归约的单测。
//
// 为什么必须有（本文件存在的全部理由）：子任务卡此前在运行期间**只有一个静态提示**
// （「Task is running」），用户看不到子代理在做什么；完成后也只有一坨纯文本。
// 归约逻辑一旦写错，界面上的表现是「工具调用行数不对 / 结果永远不出现 / 同一命令两行」，
// 而这些都发生在实时流里，肉眼很难分辨是「子代理确实只调了一次」还是「前端漏了一条」。
//
// 断言的是**行为**（列表形状、配对、截断计数），不是实现细节。
// 反向对照：把 `reduceActivity` 的 tool_result 配对分支改成无条件 append，本用例即红。

import assert from 'node:assert/strict'
import test from 'node:test'
import {
  EMPTY_ACTIVITY, MAX_ACTIVITY_ITEMS, reduceActivity, isActivityEvent,
  activityToolLabel, activityResultText, activityFailed, subagentResultText,
} from './subagentActivity.js'

/// 折一串事件（测试用的小助手，不是产品逻辑的副本）。
const fold = (events, start = EMPTY_ACTIVITY) =>
  events.reduce((acc, ev) => reduceActivity(acc, ev), start)

test('tool_start 追加一行且标记为运行中', () => {
  const s = fold([{ type: 'tool_start', call_id: 'c1', tool: 'read_file', args: { path: 'a.rs' } }])
  assert.equal(s.items.length, 1)
  assert.equal(s.items[0].tool, 'read_file')
  assert.equal(s.items[0].running, true)
  assert.deepEqual(s.items[0].args, { path: 'a.rs' })
})

test('tool_result 按 call_id 就地配对，不新增行（核心回归点）', () => {
  const s = fold([
    { type: 'tool_start', call_id: 'c1', tool: 'read_file', args: { path: 'a.rs' } },
    { type: 'tool_result', call_id: 'c1', tool: 'read_file', result: { ok: true, output: '内容' }, elapsed_ms: 12 },
  ])
  assert.equal(s.items.length, 1, '结果必须配对到开始行，而不是新增第二行')
  assert.equal(s.items[0].running, false)
  assert.equal(s.items[0].result.output, '内容')
  assert.equal(s.items[0].elapsed_ms, 12)
})

test('缺少配对 tool_start 的 tool_result 仍要落地（宁多一行不静默丢弃）', () => {
  const s = fold([{ type: 'tool_result', call_id: 'gone', tool: 'list_dir', result: { ok: true, output: 'x' } }])
  assert.equal(s.items.length, 1)
  assert.equal(s.items[0].tool, 'list_dir')
  assert.equal(s.items[0].running, false)
})

test('同一 call_id 重复 tool_start 只保留一行（SSE 重放 + 实时推的常见形态）', () => {
  const s = fold([
    { type: 'tool_start', call_id: 'c1', tool: 'read_file' },
    { type: 'tool_start', call_id: 'c1', tool: 'read_file' },
  ])
  assert.equal(s.items.length, 1)
})

test('delta 累积正文，且不产生工具行', () => {
  const s = fold([
    { type: 'delta', text: '第一段' },
    { type: 'delta', text: '第二段' },
  ])
  assert.equal(s.text, '第一段第二段')
  assert.equal(s.items.length, 0)
})

test('无关事件与空 delta 返回原引用（调用方可据此跳过 setState）', () => {
  const base = fold([{ type: 'tool_start', call_id: 'c1', tool: 'read_file' }])
  for (const ev of [
    { type: 'usage' }, { type: 'reasoning' }, { type: 'block_delta' },
    { type: 'delta', text: '' }, null, undefined, {},
  ]) {
    assert.equal(reduceActivity(base, ev), base, `无变化必须返回原引用: ${JSON.stringify(ev)}`)
  }
})

test('isActivityEvent 只认三类事件', () => {
  assert.equal(isActivityEvent({ type: 'tool_start' }), true)
  assert.equal(isActivityEvent({ type: 'tool_result' }), true)
  assert.equal(isActivityEvent({ type: 'delta' }), true)
  for (const t of ['done', 'error', 'usage', 'reasoning', 'block_start', 'subagent_start']) {
    assert.equal(isActivityEvent({ type: t }), false)
  }
})

test('超过上限时保留最后 N 条，且如实累计被挤掉的条数', () => {
  const many = []
  for (let i = 0; i < MAX_ACTIVITY_ITEMS + 7; i++) {
    many.push({ type: 'tool_start', call_id: `c${i}`, tool: 'read_file', args: { path: `${i}` } })
  }
  const s = fold(many)
  assert.equal(s.items.length, MAX_ACTIVITY_ITEMS)
  assert.equal(s.dropped, 7, '被挤掉的条数必须可见，否则界面给出假读数')
  // 保留的是最后 N 条（最新的才有用）
  assert.equal(s.items[s.items.length - 1].args.path, String(MAX_ACTIVITY_ITEMS + 6))
})

test('截断后仍能正确配对（配对不受窗口影响）', () => {
  const many = []
  for (let i = 0; i < MAX_ACTIVITY_ITEMS + 3; i++) {
    many.push({ type: 'tool_start', call_id: `c${i}`, tool: 'read_file' })
  }
  const s = fold([
    ...many,
    { type: 'tool_result', call_id: `c${MAX_ACTIVITY_ITEMS + 2}`, tool: 'read_file', result: { ok: true, output: 'ok' } },
  ])
  assert.equal(s.items.length, MAX_ACTIVITY_ITEMS)
  assert.equal(s.items[s.items.length - 1].result.output, 'ok')
})

test('activityResultText：output 优先，其次 error，最后 JSON 化', () => {
  assert.equal(activityResultText({ result: { ok: true, output: 'o' } }), 'o')
  assert.equal(activityResultText({ result: { ok: false, error: 'e' } }), 'e')
  assert.equal(activityResultText({ result: 'raw' }), 'raw')
  // 外部工具只回结构化内容时整体 JSON 化，而不是渲染空白
  assert.match(activityResultText({ result: { structuredContent: { a: 1 } } }), /structuredContent/)
  assert.equal(activityResultText({ result: null }), '')
  assert.equal(activityResultText({}), '')
})

test('activityFailed：仅 ok===false 判失败，缺 ok 不谎报失败', () => {
  assert.equal(activityFailed({ result: { ok: false } }), true)
  assert.equal(activityFailed({ result: { ok: true } }), false)
  assert.equal(activityFailed({ result: { structuredContent: {} } }), false)
  assert.equal(activityFailed({ result: 'text' }), false)
  assert.equal(activityFailed({}), false)
})

test('activityToolLabel：未知工具回落字面值，绝不返回空串', () => {
  assert.equal(activityToolLabel({ tool: 'read_file' }), 'read_file')
  assert.equal(activityToolLabel({ tool: '' }), '工具')
  assert.equal(activityToolLabel({}), '工具')
  assert.equal(activityToolLabel(null), '工具')
})

/// 卡片正文取值的优先级：这是「已有输出却被显示成『（子代理未返回正文输出）』」的回归点。
///
/// 线上实测（2026-10-10）：一批 3 个子任务，idx=2 已 done 且结论完整（2487 字节），
/// 但它的正文只出现在终态事件（`summary`）里，而整批因兄弟项卡死从未收拢 →
/// 卡片只读 `result.result` 就显示「未返回正文输出」。
/// 反向对照：把 `subagentResultText` 删掉 `summary` / `activityText` 两档（只留 result），
/// 本用例的第 2、3 条断言即红。
test('subagentResultText：正文按 result→summary→activity 取第一个非空', () => {
  // 1. 整批结果优先（最完整）
  assert.equal(
    subagentResultText({
      result: { result: '整批正文' },
      summary: '终态摘要',
      activityText: '流式正文',
    }),
    '整批正文',
  )
  // 2. 整批结果缺失 → 用终态事件的 summary（**本用例的主回归点**）
  assert.equal(
    subagentResultText({ result: undefined, summary: '终态摘要', activityText: '流式正文' }),
    '终态摘要',
  )
  assert.equal(
    subagentResultText({ result: { status: 'failed' }, summary: '终态摘要' }),
    '终态摘要',
    '结果条目存在但没有正文时，也要能回落到 summary',
  )
  // 3. 前两者都没有 → 用运行期累积的流式正文
  assert.equal(subagentResultText({ activityText: '流式正文' }), '流式正文')
  // 4. 全空 → 空串（由调用方显示「未返回正文输出」）
  assert.equal(subagentResultText({}), '')
  assert.equal(subagentResultText(), '')
  assert.equal(subagentResultText({ result: {}, summary: '', activityText: '' }), '')
  // 5. 空串不得被当成有效值（否则会渲染出一个空白正文块）
  assert.equal(
    subagentResultText({ result: { result: '' }, summary: '终态摘要' }),
    '终态摘要',
  )
})

