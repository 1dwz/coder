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

t('CARD_HINTS 的键与后端 card_of 的字面值一致（跨语言契约）', () => {
  // 旧实现把字面值清单**抄在测试里**（`for (const card of ['terminal','diff',…])`），
  // 断言的是「CARD_HINTS 里有这几个键」——后端改字面值或新增形态时它当然还是绿的
  // （实测：把后端 `Card::Read => "read"` 改成 `"reading"`、以及新增一种形态，本文件照旧全过）。
  // 真漂移的症状：前端 `CARD_HINTS[card]` 取不到 → 静默回落 TOOL_META → 卡片形态不准（不报错）。
  // 改为解析 Rust 源码取真实字面值集合，与 CARD_HINTS 的键**双向**比对。
  const rs = readFileSync(new URL('../../crates/app/src/tools/presentation.rs', import.meta.url), 'utf8')
  const at = rs.indexOf('impl Card')
  assert.ok(at >= 0, '没找到 impl Card —— 后端改名了，先修这条守卫')
  const labelFn = rs.slice(at).match(/pub fn label\(self\)[\s\S]*?\n    \}/)
  assert.ok(labelFn, '解析不到 Card::label 的函数体')
  const backend = [...labelFn[0].matchAll(/Card::[A-Za-z]+\s*=>\s*"([a-z-]+)"/g)].map((m) => m[1])
  assert.ok(backend.length >= 4, `只解析到 ${backend.length} 个 card 字面值，断言已无意义: ${backend}`)

  const src = readFileSync(TOOL_CARDS, 'utf8')
  const block = src.match(/export const CARD_HINTS = \{([\s\S]*?)\n\}/)
  assert.ok(block, '解析不到 CARD_HINTS，它改名了要同步改这里')
  const feKeys = [...block[1].matchAll(/^\s*([a-z][a-z0-9-]*)\s*:/gm)].map((m) => m[1])
  assert.ok(feKeys.length >= 4, `只解析到 ${feKeys.length} 个 CARD_HINTS 键: ${feKeys}`)

  const missing = backend.filter((c) => !feKeys.includes(c))
  const dead = feKeys.filter((c) => !backend.includes(c))
  assert.deepStrictEqual(missing, [], `后端有但前端没有的 card 形态（会静默回落）：${missing.join(', ')}`)
  assert.deepStrictEqual(dead, [], `前端有但后端不产出的 card 键（永不命中）：${dead.join(', ')}`)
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
