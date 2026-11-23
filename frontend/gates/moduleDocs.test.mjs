// 门禁：**每个生产模块必须有模块级文档（`//!`），且首行说清职责**。
//
// 为什么需要（无人评审场景）：`rustdoc` 不报缺失的模块文档，编译器也不报。
// 一个没有 `//!` 的模块在半年后就是「没人知道它为什么存在、什么时候会被调用」——
// 而这时也没有人可以问。本仓的既有模块全部有 `//!`（这是它一直可维护的主因），
// 这道门禁只是把那个事实变成可判定的。
//
// 判据（两条，都可机械判定）：
// 1. 每个非测试 `.rs` 的首个非空行必须是 `//!`（模块文档紧贴文件开头）；
// 2. 模块文档必须**至少 20 个字符**——`//! TODO` 这种不算。
//
// 有意排除：`lib.rs` / `main.rs` 也照查（它们本来就有），测试文件不查。
// 反向对照（2026-11-15 实测）：把 `text.rs` 的首个 `//!` 块改成 `//` → 「每个生产模块都以
// `//!` 开头」变红并点名；再换成 `//! TODO` → 「不是占位符」变红（报「文档只有 4 字符」）。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'

const SRC_DIR = path.join(new URL('../../crates/app/src/', import.meta.url).pathname.replace(/^\//, ''), '')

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

const MIN_DOC_CHARS = 20

const cases = []
const t = (name, fn) => cases.push([name, fn])

const files = walk(SRC_DIR)
  .map((abs) => ({
    rel: path.relative(SRC_DIR, abs).split(path.sep).join('/'),
    src: readFileSync(abs, 'utf8'),
  }))
  .filter((f) => !IS_TEST_FILE(f.rel))

t('自检：扫到了足量生产文件（路径写错会让规则对着空集通过）', () => {
  assert.ok(files.length >= 80, `只扫到 ${files.length} 个生产 .rs——路径可能不对`)
})

t('每个生产模块都以 `//!` 模块文档开头', () => {
  const bad = []
  for (const { rel, src } of files) {
    const firstLine = src.split(/\r?\n/).find((l) => l.trim() !== '')
    if (!firstLine || !firstLine.trimStart().startsWith('//!')) {
      bad.push(`${rel}  首行是：${(firstLine ?? '(空文件)').slice(0, 60)}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '模块文档是"这个文件为什么存在"的唯一入口（没有评审时，它就是唯一的交接说明）。\n' +
      '修法：在文件最顶部加 `//! 一句话说清职责与边界`。\n  ' +
      bad.join('\n  '),
  )
})

t('模块文档不是占位符（至少 20 字符）', () => {
  const bad = []
  for (const { rel, src } of files) {
    const lines = src.split(/\r?\n/)
    let doc = ''
    let started = false
    for (const l of lines) {
      const t2 = l.trim()
      if (!started && t2 === '') continue
      if (!t2.startsWith('//!')) break
      started = true
      doc += t2.replace(/^\/\/!\/?/, '')
    }
    if (doc.trim().length < MIN_DOC_CHARS) {
      bad.push(`${rel}  文档只有 ${doc.trim().length} 字符：${doc.trim().slice(0, 40)}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    `模块文档至少要 ${MIN_DOC_CHARS} 个字符——「TODO」「工具函数」这种占位等于没有。\n  ` +
      bad.join('\n  '),
  )
})

await runCases(cases)
