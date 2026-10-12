// toolCards 纯逻辑单测：外部工具名解析 + block 结果归一化。
//
// 为什么必须补这两条（本文件存在的全部理由）：
// 1. `parseExternalToolName` —— 外部工具（MCP / 插件）此前标题直出裸全名
//    `mcp__browser__browser_status`，用户读不出「哪个 server 的哪个工具」。
// 2. `blockResult` —— `BlockDone.data.result` 已是**序列化好的字符串**，旧实现无条件
//    `JSON.stringify` 造成二次编码，`parseJson` 拿到字符串 → `res.output` 为 undefined
//    → 卡片正文渲染成 `""`（实测线上缺陷）。此断言即为该缺陷的回归护栏。
//
// 纯 Node（无 DOM）：`blocks.js` 承载纯函数，使本测试不需要 JSX 转译。
// `messages.jsx` 与 `toolCards.jsx` 里的实现都改为从该模块导入，保证测的就是线上那份逻辑。

import assert from 'node:assert/strict'
import test from 'node:test'
import { parseExternalToolName, blockResult, mergePendingInputs } from './blocks.js'

test('parseExternalToolName：MCP 全名拆成来源与工具', () => {
  const r = parseExternalToolName('mcp__browser__browser_status')
  assert.equal(r.namespace, 'mcp')
  assert.equal(r.source, 'browser')
  assert.equal(r.tool, 'browser_status')
  assert.equal(r.label, 'browser · browser_status')
})

test('parseExternalToolName：插件全名同样适用（前缀不同、结构相同）', () => {
  const r = parseExternalToolName('ex__demo__do_thing')
  assert.equal(r.namespace, 'ex')
  assert.equal(r.source, 'demo')
  assert.equal(r.tool, 'do_thing')
})

test('parseExternalToolName：工具名自身含 __ 时要保持完整', () => {
  const r = parseExternalToolName('mcp__srv__a__b')
  assert.equal(r.source, 'srv')
  assert.equal(r.tool, 'a__b')
})

test('parseExternalToolName：内置工具名与非法输入返回 null（调用方回落原行为）', () => {
  for (const bad of ['read_file', 'mcp__onlyserver', 'mcp__srv__', '__x__y', '', null, undefined]) {
    assert.equal(parseExternalToolName(bad), null, `应判为非外部工具: ${String(bad)}`)
  }
})

test('blockResult：已序列化字符串**不得**二次编码（线上 "" 缺陷的回归护栏）', () => {
  const serialized = '{"ok":true,"output":"hello"}'
  const out = blockResult(serialized, 'done')
  assert.equal(out, serialized)
  // 二次编码的判据：结果以引号开头即说明被当成了普通字符串
  assert.notEqual(out[0], '"')
  // 再走一次前端实际解析路径，必须还原成对象
  const parsed = JSON.parse(out)
  assert.equal(parsed.output, 'hello')
})

test('blockResult：对象形态必须序列化（subagent 进度块走这条）', () => {
  const out = blockResult({ ok: true, output: 'x' }, 'done')
  assert.equal(typeof out, 'string')
  assert.equal(JSON.parse(out).output, 'x')
})

test('mergePendingInputs：标记待生效输入且不重复已有消息', () => {
  const existing = [{ id: 1, role: 'user', content: '已有' }]
  const pending = [
    { id: -2, role: 'user', content: '待生效' },
    { id: 1, role: 'user', content: '重复' },
  ]
  const result = mergePendingInputs(existing, pending)
  assert.equal(result.length, 2)
  assert.equal(result[1].id, -2)
  assert.equal(result[1].pending, true)
  assert.equal(result[1].content, '待生效')
  assert.equal(existing[0].pending, undefined)
  // 必须同时打 `mid_turn`：它们是**本轮之后**的上下文（真正生效要等下一次轮边界）。
  // 不标记的话 `ThreadPane` 会把最后一条当成「本轮用户输入」，本轮已产生的输出被截断在它之前，
  // 而 DB 里它明明排在那一轮输出之后。
  assert.equal(result[1].mid_turn, true, '不打 mid_turn 会把本轮输出截断在它之前')
})

test('mergePendingInputs：空输入保持原数组引用', () => {
  const existing = [{ id: 1 }]
  assert.equal(mergePendingInputs(existing, []), existing)
  assert.equal(mergePendingInputs(existing, undefined), existing)
})

test('blockResult：结果缺失时按状态区分 undefined 与空串', () => {
  // 未完成 → undefined（调用方据此显示「运行中」）
  assert.equal(blockResult(null, 'streaming'), undefined)
  // 已完成但结果缺失 → 空串（表示「无结果」，不是「还在跑」）
  assert.equal(blockResult(null, 'done'), '')
})
