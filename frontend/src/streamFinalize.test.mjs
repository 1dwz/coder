// streamFinalize.js 的单测（纯逻辑，无需浏览器/React）。
//
// 回归背景（真实缺陷，已实测复现）：任务结束后输出展示不全，F5 刷新才完整。
// 成因：终态收尾依赖可变指针 turnRef.current.assistantId，指针失效时 findIndex 返回 -1，
// 写入被静默丢弃，气泡停在打字机最后一次 tick 的部分文本上。实测同一会话
// DB=3413 字符 / DOM=1629 字符（全部 delta 已到达，done 也带完整文本）。
// 本文件钉住「退化为末条 assistant 气泡」与「权威全文优先」两条不变量。

import assert from 'node:assert/strict'
import {
  findAssistantTargetIndex,
  finalizeAssistantContent,
  applyFinalize,
} from './streamFinalize.js'

let passed = 0
function ok(name, fn) {
  fn()
  passed++
  console.log(`  ✓ ${name}`)
}

const A = 'a-1-init'
const msgs = [
  { id: 'u1', role: 'user', content: '问题' },
  { id: A, role: 'assistant', content: '前半', streaming: true },
]

console.log('findAssistantTargetIndex')

ok('指针有效 → 命中该气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, A), 1)
})

// 核心回归：指针失效（null / 已不存在 / 指向旧气泡）时不得返回 -1
ok('assistantId 为 null → 退化为末条 assistant 气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, null), 1)
})
ok('assistantId 已不在列表中 → 退化为末条 assistant 气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, 'a-gone'), 1)
})
ok('多条 assistant 时取最后一条（不看较早那条）', () => {
  const many = [
    { id: 'a1', role: 'assistant', content: '旧' },
    { id: 't1', role: 'tool' },
    { id: 'a2', role: 'assistant', content: '新', streaming: true },
  ]
  assert.equal(findAssistantTargetIndex(many, null), 2)
})
ok('无 assistant 气泡 → -1', () => {
  assert.equal(findAssistantTargetIndex([{ id: 'u', role: 'user' }], null), -1)
})
ok('空数组 / 非法输入 → -1', () => {
  assert.equal(findAssistantTargetIndex([], A), -1)
  assert.equal(findAssistantTargetIndex(null, A), -1)
  assert.equal(findAssistantTargetIndex(undefined, A), -1)
})

console.log('finalizeAssistantContent')

ok('有权威全文 → 直接采用（丢弃打字机进度）', () => {
  assert.equal(finalizeAssistantContent('一半', '剩下的', '完整全文'), '完整全文')
})

// 核心回归：权威全文比已渲染内容短或长都必须采用它，不得按长度取舍
ok('权威全文与已渲染内容不同长度 → 仍采用权威全文', () => {
  assert.equal(finalizeAssistantContent('很长的一段已渲染内容', '', '短'), '短')
})

ok('无权威全文 → 已渲染 + 队列剩余（不丢字）', () => {
  assert.equal(finalizeAssistantContent('一半', '剩下的', null), '一半剩下的')
  assert.equal(finalizeAssistantContent('一半', '剩下的', undefined), '一半剩下的')
  assert.equal(finalizeAssistantContent('一半', '剩下的', ''), '一半剩下的')
})
ok('无权威全文且队列为空 → 保持已渲染内容', () => {
  assert.equal(finalizeAssistantContent('一半', '', null), '一半')
})
ok('全部为空 → 空串（不是 undefined）', () => {
  assert.equal(finalizeAssistantContent('', '', null), '')
})

console.log('applyFinalize')

ok('目标气泡写入终态内容并清 streaming', () => {
  const out = applyFinalize(msgs, 1, '完整全文')
  assert.equal(out[1].content, '完整全文')
  assert.equal(out[1].streaming, false)
})

// 核心回归：指针失效（index 由兜底逻辑给出）时也必须写入，不能只在 index === assistantId 时写
ok('经兜底得到的 index 同样写入（不依赖指针命中）', () => {
  const idx = findAssistantTargetIndex(msgs, null)
  const out = applyFinalize(msgs, idx, '完整全文')
  assert.equal(out[1].content, '完整全文')
})

ok('全部消息清掉 streaming / running / mid_turn', () => {
  const out = applyFinalize(
    [
      { id: 'a', role: 'assistant', content: 'x', streaming: true, mid_turn: true },
      { id: 't', role: 'tool', running: true, mid_turn: true },
      { id: 'u', role: 'user', mid_turn: true },
    ],
    0,
    'y',
  )
  assert.equal(out[0].streaming, false)
  assert.equal(out[0].mid_turn, false)
  assert.equal(out[1].running, false)
  assert.equal(out[1].mid_turn, false)
  assert.equal(out[2].mid_turn, false)
})

ok('index 为 -1 → 只清标记不写内容（不误写别的消息）', () => {
  const out = applyFinalize(msgs, -1, '完整全文')
  assert.equal(out[1].content, '前半')
  assert.equal(out[1].streaming, false)
})

ok('finalContent 为空串 → 不覆盖已有内容', () => {
  const out = applyFinalize(msgs, 1, '')
  assert.equal(out[1].content, '前半')
})

ok('不修改入参（纯函数）', () => {
  const src = [{ id: A, role: 'assistant', content: '前半', streaming: true }]
  const out = applyFinalize(src, 0, '完整')
  assert.equal(src[0].content, '前半')
  assert.equal(src[0].streaming, true)
  assert.notEqual(out, src)
})

console.log(`\n全部通过：${passed} 项`)
