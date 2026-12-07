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


/**
 * 前端生产 **TypeScript 源码**（`.ts` / `.tsx`）同样受「单文件 ≤ MAX_LINES」约束。
 *
 * 为什么需要（2026-11-24）：上面的判据只扫 `crates/app/src` 的 `.rs`，而前端
 * `frontend/src` 一个文件都没被约束。实测当时的分布：`Models.tsx` 1075 行、
 * `client.ts` 994、`Composer.tsx` 910——**最大的那个离上限只剩 125 行**，
 * 而「再往里塞一点」正是超长文件的形成方式，没有任何门禁会拦。
 *
 * 取向与 Rust 侧一致：只数生产代码（排除 `*.test.ts(x)` 与 `*.d.ts`），
 * 上限同 `MAX_LINES`（同一份数值，不另设——两套上限只会让人记错该看哪个）。
 *
 * **射程的真实边界（2026-12 核对）**：只收 `.ts` / `.tsx`。当时说明里写的「前端生产文件
 * 同样不超过」是**夸大的**——`frontend/src` 下的 `.css` 一个都不在 `walkFe` 的过滤里，
 * 于是 `styles/features.css` 涨到上限的 4.77 倍也没有任何提示。CSS 纳入射程是独立的
 * 一件事（要先按关心点切分到受约束的粒度），不在这条说明的口径里；在那之前，这条门禁
 * **不许**被读成「前端所有生产文件都 ≤ 1200 行」。
 *
 * 已知边界：`.mjs`（`frontend/gates/` 下的门禁自身）不在射程内——那些是判据脚本，
 * 体积由「一个文件守一个关注点」自然约束，且它们的长度本身不增加产品复杂度。
 *
 * 反向对照（2026-11-24 实测）：往 `frontend/src/text/qr.ts` 追加空行至 1201 行 →
 * 红并点名该文件；还原即绿。
 */
t('前端生产 TS 源码（.ts/.tsx）不超过 MAX_LINES 行', () => {
  const feRoot = path.join(
    new URL('../../frontend/', import.meta.url).pathname.replace(/^\//, ''),
    '',
  )
  const files = []
  const walkFe = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name)
      if (e.isDirectory()) {
        if (['node_modules', 'dist'].includes(e.name)) continue
        walkFe(p)
      } else if (
        /\.(ts|tsx)$/.test(e.name) &&
        !/\.test\.(ts|tsx)$/.test(e.name) &&
        !e.name.endsWith('.d.ts')
      ) {
        files.push(p)
      }
    }
  }
  walkFe(path.join(feRoot, 'src'))
  assert.ok(files.length >= 50, `只扫到 ${files.length} 个前端生产文件（<50）——路径或过滤变了`)

  const over = files
    .map((abs) => ({
      rel: path.relative(feRoot, abs).split(path.sep).join('/'),
      lines: readFileSync(abs, 'utf8').split('\n').length,
    }))
    .filter((f) => f.lines > MAX_LINES)
    .sort((a, b) => b.lines - a.lines)

  assert.deepEqual(
    over.map((f) => `${f.rel}（${f.lines} 行）`),
    [],
    `这些前端生产文件超过 ${MAX_LINES} 行：\n  ` +
      over.map((f) => `${f.rel}（${f.lines} 行）`).join('\n  ') +
      '\n修法：按关心点切开（语义一行不改），或合并进已有模块。',
  )
})

await runCases(cases)
