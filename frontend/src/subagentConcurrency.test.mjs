// 子代理并发上限的前后端契约：前端设置页的默认值 / 范围必须与后端常量一致。
//
// 为什么需要：`settingsGoal.jsx` 里写着 `?? 8` / `min={1}` / `max={64}`，这些字面量
// 是 `subagent/mod.rs` 里 `GLOBAL_CONCURRENCY` / `GLOBAL_CONCURRENCY_MIN` /
// `GLOBAL_CONCURRENCY_LIMIT` 的**副本**。副本没有门禁时的失效形态（本仓反复踩过）：
// 后端把默认值改成 12、或把硬顶降到 32，前端仍显示 8 / 允许填 64 ——
// 用户看到「默认 8」而后端实际跑 12；或者填 64 后端静默钳到 32，
// 界面显示 64、`/api/health` 报 32，两边各说一套。**两边单测都还是绿的。**
//
// 做法照本仓铁律 6：解析权威源（Rust 常量）再断言投影一致，而不是把同一份字面量
// 在测试里再抄一遍。→ 「解析失败必须 FAIL」（找不到常量就红，不许空循环恒真）。
//
// 运行：node frontend/src/subagentConcurrency.test.mjs（已登记进 npm test 链）
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const RS = new URL('../../crates/app/src/subagent/mod.rs', import.meta.url)
const src = readFileSync(RS, 'utf8')
const GOAL_JSX = new URL('./settingsGoal.jsx', import.meta.url)
const jsx = readFileSync(GOAL_JSX, 'utf8')

/** 解析 `pub const NAME: usize = N;`（解析失败即 FAIL —— 否则改名后断言会静默失效）。 */
function rustUsize(name) {
  const m = new RegExp(`pub const ${name}: usize = (\\d+);`).exec(src)
  assert.ok(m, `解析不到后端常量 ${name}（它改名/换类型了？契约断言已失效，必须先修这里）`)
  return Number(m[1])
}

t('前端默认值必须等于后端的 GLOBAL_CONCURRENCY', () => {
  const backend = rustUsize('GLOBAL_CONCURRENCY')
  // 设置页的读数来源是 `settings.subagent_max_concurrency`；`??` 后面的字面量是默认值副本。
  const m = /\?\?\s*(\d+)\s*\}/.exec(jsx.slice(jsx.indexOf('subagent_max_concurrency')))
  assert.ok(m, '找不到设置页里 subagent_max_concurrency 的默认值（`?? N`），断言已无意义')
  assert.equal(
    Number(m[1]),
    backend,
    `前端默认值 ${m[1]} 与后端 GLOBAL_CONCURRENCY=${backend} 不一致：用户会看到「默认 N」而实际跑另一个数`,
  )
})

t('前端 input 的 min/max 必须覆盖后端的钳制范围', () => {
  const min = rustUsize('GLOBAL_CONCURRENCY_MIN')
  const limit = rustUsize('GLOBAL_CONCURRENCY_LIMIT')
  const at = jsx.indexOf('subagent_max_concurrency')
  // 该 input 的 min/max 在字段引用之前（JSX 属性写在 value 之前）。
  const before = jsx.slice(Math.max(0, at - 400), at)
  const minM = /min=\{(\d+)\}/.exec(before)
  const maxM = /max=\{(\d+)\}/.exec(before)
  assert.ok(minM, '找不到该输入框的 min 属性')
  assert.ok(maxM, '找不到该输入框的 max 属性')
  assert.equal(
    Number(minM[1]),
    min,
    `前端 min=${minM[1]} 与后端 GLOBAL_CONCURRENCY_MIN=${min} 不一致`,
  )
  assert.equal(
    Number(maxM[1]),
    limit,
    `前端 max=${maxM[1]} 与后端 GLOBAL_CONCURRENCY_LIMIT=${limit} 不一致` +
      '（填得到后端静默钳掉的值 = 界面说 64、实际跑 32）',
  )
})

t('提示文案里的范围与默认值必须与后端同源', () => {
  const backend = rustUsize('GLOBAL_CONCURRENCY')
  const min = rustUsize('GLOBAL_CONCURRENCY_MIN')
  const limit = rustUsize('GLOBAL_CONCURRENCY_LIMIT')
  // 说明段落是用户唯一能看到的「合法取值」来源，写错比没有更糟。
  assert.ok(
    jsx.includes(`范围 ${min}–${limit}`),
    `文案里必须写「范围 ${min}–${limit}」（与后端钳制范围同源）`,
  )
  assert.ok(
    jsx.includes(`默认 ${backend}`),
    `文案里必须写「默认 ${backend}」（与后端默认值同源）`,
  )
})

t('界面文案不得把 markdown 记号当正文', () => {
  // 这条与 uiCopy.test.mjs 同口径，但只查本分区新增的说明段：
  // 渲染后字面 `**` 会直接显示给用户（本仓真实出现过两次）。
  const at = jsx.indexOf('子代理：全进程并发上限')
  assert.ok(at > 0, '找不到新增的说明段')
  const seg = jsx.slice(at, jsx.indexOf('</p>', at))
  assert.ok(!seg.includes('**'), `说明段里出现了字面 markdown 加粗记号: ${seg.slice(0, 120)}`)
})

await runCases(cases)
