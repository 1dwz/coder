// 门禁：**同一条规则里 `color` 与 `background` 用了同一个令牌** = 文字不可见。
//
// 为什么单写一条：2026-10-27 操作者截图里，侧栏删除按钮的「确认删除」变成一个**空的红色圆角块**
// —— 确认态把 `color` 设成 `--err`，`:hover` 又把 `background` 设成 `--err`，红字落在红底上。
// 这类缺陷不会让任何功能测试变红（按钮能点、aria-label 也在），只有人眼能发现，
// 而且往往只在一个交互态里出现（要恰好把鼠标停在那个按钮上）。
//
// 判据（静态、可机械核）：解析每个 `选择器 { … }` 块，若同一块内
// `color: var(--X)` 与 `background: var(--X)` / `background-color: var(--X)` 取同一个令牌 → 红。
//
// 边界（有意不判）：
// - 跨块的组合（正常态 color + hover 态 background）**不在此判据内**——那需要级联求解，
//   静态做不到且会大量误报。本门禁只抓「同一块内自相矛盾」这一种，它恰好是本轮的真实形态
//   （`.f-sidebar__item--confirm .f-sidebar__del:hover` 一个块里两个 --err）。
// - `background` 与 `color` 都取自继承/未声明时不判。
//
// 反向对照（实测）：把 `.f-sidebar__item--confirm .f-sidebar__del:hover` 的 `color`
// 改回 `var(--err)` → 本条立刻红并点名该选择器；还原即绿。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCss } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')

const cases = []
const t = (name, fn) => cases.push([name, fn])

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (e.name.endsWith('.css')) out.push(p)
  }
  return out
}

const rel = (p) => relative(ROOT, p).replace(/\\/g, '/')
const cssFiles = walk(SRC)

/** 去注释后按 `}` 切块，返回 `{ selector, body }`。 */
function blocks(src) {
  const clean = src.replace(/\/\*[\s\S]*?\*\//g, '')
  const out = []
  for (const m of clean.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    out.push({ selector: m[1].trim().replace(/\s+/g, ' '), body: m[2] })
  }
  return out
}

/** 从块体里取某个属性的 `var(--x)` 令牌名（没有则 null）。 */
function tokenOf(body, prop) {
  const re = new RegExp(`(?:^|;)\\s*${prop}\\s*:\\s*var\\((--[a-z0-9-]+)\\)`, 'i')
  return re.exec(body)?.[1] ?? null
}

t('同一声明块内 color 与 background 不得取同一个令牌（红字红底 = 看不见）', () => {
  const bad = []
  for (const f of cssFiles) {
    for (const b of blocks(readFileSync(f, 'utf8'))) {
      const fg = tokenOf(b.body, 'color')
      if (!fg) continue
      for (const bgProp of ['background', 'background-color']) {
        const bg = tokenOf(b.body, bgProp)
        if (bg && bg === fg) {
          bad.push(`${rel(f)}  «${b.selector}»  color 与 ${bgProp} 同为 ${fg}`)
        }
      }
    }
  }
  assert.deepEqual(bad, [], `文字与背景同色（内容不可见）：\n  ${bad.join('\n  ')}`)
})

t('每个 CSS 文件都能被解析出块（解析器失配会让上一条空转）', () => {
  // 自检：正则写错时 blocks() 会返回空数组，上一条便对着空集通过——本仓记录过多次这种假绿。
  const empty = cssFiles.filter((f) => blocks(readFileSync(f, 'utf8')).length === 0)
  assert.deepEqual(empty.map(rel), [], `这些 CSS 解析不出任何规则块：${empty.map(rel).join(', ')}`)
  const total = cssFiles.reduce((n, f) => n + blocks(readFileSync(f, 'utf8')).length, 0)
  assert.ok(total >= 50, `只解析到 ${total} 个规则块——判据可能已失效`)
})

t('删除按钮的确认态存在可读的 hover 覆盖（本轮的回归点）', () => {
  // 判据不是「样式表里出现过某选择器」，而是「确认态的 hover 把文字色换成了与背景不同的一档」。
  const css = readFeatureCss()
  const m = /\.f-sidebar__item--confirm \.f-sidebar__del:hover\s*\{([^}]*)\}/.exec(css)
  assert.ok(m, '缺少确认态 hover 规则：红底上的文字会沿用确认态的 --err，变成看不见的红字')
  const body = m[1]
  const bg = tokenOf(body, 'background') ?? tokenOf(body, 'background-color')
  const fg = tokenOf(body, 'color')
  assert.ok(bg, '确认态 hover 必须显式设背景色')
  assert.ok(fg, '确认态 hover 必须显式设文字色')
  assert.notEqual(fg, bg, `确认态 hover 的字与底同色（${fg}）`)
})

await runCases(cases)
