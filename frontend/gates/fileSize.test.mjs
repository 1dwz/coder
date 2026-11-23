// 门禁：**生产代码单文件不得超过 1200 行**（超长文件棘轮）。
//
// 为什么需要（这是 `.coder/rules/长期维护规程.md` 第二节那句「不把新逻辑塞进超长文件」
// 的机械化版本）：无人评审时，超长文件是架构腐化最直观的读数——它不改任何行为，
// 只是让下一次改动更难。本仓实测：`agent/mod.rs` 曾到 1566 行，而它的四个子模块
// （轮次循环 / 工具轮 / 流式 / 压缩）本来就是按关心点切好的，只有「配套判据」和
// 「system 装配」两段夹在中间——切出去后降到 1153 行，代码一行没改。
//
// 判据与边界：
// - 只数**生产代码**（排除 `tests.rs` / `test_support.rs` / `*_tests.rs` / `routes/tests/`）。
//   测试与实现同文件是 Rust 惯例，把它算进来会让这条门禁与「测试覆盖」直接冲突。
// - 越线时的可选修法（按优先级）：① 按关心点切出子模块（**语义一行不改**，切分与行为
//   改动不得混在一次提交里）；② 若确实无法切，把上限本身调大并写明理由——
//   但那时它就不再是棘轮了，所以更常见的做法是 ①。
//
// 反向对照：往任一生产文件追加空行至 1201 行 → 本门禁精确点名该文件。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'

const SRC_DIR = path.join(
  new URL('../../crates/app/src/', import.meta.url).pathname.replace(/^\//, ''),
  '',
)

/** 单个生产 `.rs` 的行数上限。 */
const MAX_LINES = 1200

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (e.name.endsWith('.rs')) out.push(p)
  }
  return out
}

const IS_TEST_FILE = (rel) =>
  /(^|\/)(tests\.rs|test_support\.rs|[^/]*_tests\.rs)$/.test(rel) || rel.startsWith('routes/tests/')

const prod = walk(SRC_DIR)
  .map((abs) => {
    const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
    // 行数口径与 `AGENTS.md` 一致：`(Get-Content $f).Count`（数换行，不跳过空行）。
    const lines = readFileSync(abs, 'utf8').split('\n').length - (readFileSync(abs, 'utf8').endsWith('\n') ? 1 : 0)
    return { rel, lines }
  })
  .filter((f) => !IS_TEST_FILE(f.rel))
  .sort((a, b) => b.lines - a.lines)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫到了足量生产文件（路径写错会让判据对着空集通过）', () => {
  assert.ok(prod.length >= 100, `只扫到 ${prod.length} 个生产 .rs——路径可能不对`)
  assert.ok(prod[0].lines > 200, `最大的文件只有 ${prod[0].lines} 行——行数统计可能失配`)
})

t(`生产代码单文件 ≤ ${MAX_LINES} 行（超长文件让下一次改动变难，且不改任何行为）`, () => {
  const over = prod.filter((f) => f.lines > MAX_LINES)
  assert.deepEqual(
    over.map((f) => `${f.rel}  ${f.lines} 行`),
    [],
    `这些生产文件超过 ${MAX_LINES} 行：\n  ` +
      over.map((f) => `${f.rel}（${f.lines} 行）`).join('\n  ') +
      '\n修法：按关心点切出子模块（**只改位置与可见性，语义一行不改**），' +
      '或把不相关的段落移进已有子模块。切分与行为改动不要混在同一次提交里。',
  )
})

await runCases(cases)
