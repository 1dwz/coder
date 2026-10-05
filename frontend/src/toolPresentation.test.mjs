// 展示词汇（`card` 渲染意图）接线的契约测试（无框架，node 直接跑）：
//   node frontend/src/toolPresentation.test.mjs
//
// 为什么值得单独测：卡片形态的**唯一判据在后端**（`crates/app/src/tools/presentation.rs::card_of`）。
// 前端若自己再写一份「哪个工具是哪种卡片」，两边必然漂移；而漂移的症状是「界面上显示错卡片」，
// 不报错、不白屏，只是慢慢变得不可信。这里钉住三件事：
//   1. 后端下发的 card 真的被读进去（`ToolRow` 消费 `msg.presentation`）；
//   2. 键名与后端字面值一致（terminal/diff/search/read/generic）；
//   3. 缺失/未知 card 时逐字回落，不渲染坏卡片。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const TOOL_CARDS = new URL('./toolCards.jsx', import.meta.url)
const MESSAGES = new URL('./messages.jsx', import.meta.url)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('messages.jsx：工具块把后端的 presentation 传进 ToolRow（漏传=卡片形态永远不生效）', () => {
  const src = readFileSync(MESSAGES, 'utf8')
  assert.match(src, /presentation:\s*d\.presentation/, '必须把 data.presentation 透传给 ToolRow')
})

t('toolCards.jsx：ToolRow 消费 msg.presentation（读了才算接线）', () => {
  const src = readFileSync(TOOL_CARDS, 'utf8')
  assert.match(src, /mergePresentation\(/, '必须有合并步骤')
  assert.match(src, /msg\.presentation/, 'ToolRow 必须读 msg.presentation')
})

t('CARD_HINTS 的键与后端 card_of 的字面值一致', () => {
  const src = readFileSync(TOOL_CARDS, 'utf8')
  // 后端 card_of 产出的字面值集合（见 crates/app/src/tools/presentation.rs）
  for (const card of ['terminal', 'diff', 'search', 'read', 'generic']) {
    assert.match(src, new RegExp(`\\b${card}:`), `CARD_HINTS 缺少 ${card}`)
  }
})

t('未知/缺失 card 必须回落而不是报错（render 坏卡片比形态不准更糟）', () => {
  const src = readFileSync(TOOL_CARDS, 'utf8')
  assert.match(src, /if \(!hint\) return meta/, '未识别的 card 必须原样返回 meta')
  assert.match(src, /generic:\s*null/, 'generic 必须映射为 null（即“不覆盖”）')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
