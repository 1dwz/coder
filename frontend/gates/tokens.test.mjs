// 门禁：设计令牌是**唯一**的颜色来源（ADR-10）。
//
// 为什么需要：终端风格的观感由「色带 + 层级」定义，颜色一旦散落到组件里，
// 换主题（dark / light / paper）必然漏掉某处——而漏掉的症状是「浅色主题下有一块是黑的」，
// 肉眼要一屏一屏找。三条判据：
//   ① 除 `styles/tokens.css` 外不得出现颜色字面量（#hex / rgb() / hsl()）；
//   ② 任何 `var(--x)` 引用的令牌必须在 tokens.css 里定义（否则该样式静默失效）；
//   ③ tokens.css 必须覆盖一组**核心令牌**（少一个就有组件拿不到颜色）。
//
// 反向对照（实测）：往 `src/app/app.css` 写一行 `color: #ff0000` → ① 红；
// 把 tokens.css 里 `--fg` 改名 → ② 与 ③ 同时红。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')
const TOKENS = join(SRC, 'styles/tokens.css')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 递归收集 src 下指定扩展名（跳过测试与夹具）。 */
function walk(dir, exts, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) {
      walk(p, exts, out)
    } else if (exts.some((x) => e.name.endsWith(x)) && !/\.test\.(ts|tsx)$/.test(e.name)) {
      out.push(p)
    }
  }
  return out
}

const rel = (p) => relative(ROOT, p).replace(/\\/g, '/')
const tokensSrc = readFileSync(TOKENS, 'utf8')
const styleFiles = walk(SRC, ['.css']).filter((p) => p !== TOKENS)
const codeFiles = walk(SRC, ['.ts', '.tsx']).filter((p) => !p.endsWith('.d.ts'))

/** tokens.css 里定义的令牌名（冒号左边那条）。 */
const defined = new Set([...tokensSrc.matchAll(/^\s*(--[a-z0-9-]+)\s*:/gm)].map((m) => m[1]))

/**
 * 组件**局部**自定义属性：在自己所在的那条规则块里就地定义，不在 tokens.css 里。
 *
 * 为什么允许这一类（而不是一律搬进 tokens.css）：它们是**排版尺寸**而不是全局度量，
 * 只对一棵子树有意义（例：`.f-tool` 的读数栅格三档列宽——换到别处毫无意义，而放进
 * `:root` 会让每个组件都能继承到它们）。判据因此从「必须在 tokens.css 定义」改成
 * 「引用之前必须在**同一文件**的某个规则块里声明过」。后者仍能抓住「拼错令牌名 →
 * 样式静默失效」这个真事故（拼错的名字在全文里没有声明），而不会逼人为一个局部尺寸
 * 去污染全局命名空间。
 *
 * 反向对照（实测）：把 `.f-tool` 里的 `--f-tool-c1` 改名成 `--f-tool-cX` 但保留引用
 * → 本用例点名 `--f-tool-c1`（全文里找不到它的声明）。
 */
function localPropsDeclared(src) {
  const local = new Set()
  for (const m of src.matchAll(/\{([^{}]*)\}/g)) {
    for (const d of m[1].matchAll(/(--[a-z0-9-]+)\s*:/g)) local.add(d[1])
  }
  return local
}

t('除 tokens.css 外没有颜色字面量', () => {
  const bad = []
  for (const f of [...styleFiles, ...codeFiles]) {
    const src = readFileSync(f, 'utf8')
    for (const m of src.matchAll(/#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/g)) {
      // `#root` / `#main` 这类 id 选择器不是颜色：要求十六进制长度 ≥3 且全为十六进制字符
      const text = m[0]
      if (text.startsWith('#') && !/^#[0-9a-fA-F]{3,8}$/.test(text)) continue
      bad.push(`${rel(f)}: ${text}`)
    }
  }
  assert.deepEqual(bad, [], `颜色必须走令牌，不得写字面量：\n  ${bad.join('\n  ')}`)
})

/**
 * 剥掉 CSS 注释再判。
 *
 * **不给这一步就会出假红**（本轮实测）：`features.css` 里有一句解释性注释
 * 「要求每个 `var(--x)` 都在 tokens.css 里定义过」，那条正则把注释里的
 * `var(--x)` 当成了真引用，报一个不存在的令牌 `--x`。
 * （同一类问题也让 `narrowLayout` 假绿过：读 CSS 的判据必须先剥注释。）
 */
function stripCssComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '')
}

t('所有 var(--x) 都指向 tokens.css 或同一文件里声明过的令牌', () => {
  const missing = []
  for (const f of [...styleFiles, ...codeFiles, TOKENS]) {
    const raw = readFileSync(f, 'utf8')
    // TS/TSX 用 `//` 行注释，CSS 用块注释：两种都剥（注释里的示例文本不是引用）
    const src = stripCssComments(raw).replace(/^\s*\/\/[^\n]*$/gm, '')
    // 组件局部的自定义属性只在本文件内有意义（`--f-tool-c1` 不跨文件、不进 tokens）
    const local = localPropsDeclared(src)
    for (const m of src.matchAll(/var\((--[a-z0-9-]+)/g)) {
      if (!defined.has(m[1]) && !local.has(m[1])) missing.push(`${rel(f)}: ${m[1]}`)
    }
  }
  assert.deepEqual([...new Set(missing)], [], `引用了未定义的令牌：\n  ${missing.join('\n  ')}`)
})

t('核心令牌齐全（缺一个就有组件拿不到颜色）', () => {
  const required = [
    '--bg',
    '--panel',
    '--band',
    '--line',
    '--line2',
    '--fg',
    '--bright',
    '--dim',
    '--faint',
    '--amber',
    '--mag',
    '--blue',
    '--green',
    '--red',
    '--text',
    '--text-dim',
    '--text-faint',
    '--accent',
    '--ok',
    '--err',
    '--warn',
    '--border',
    '--font-mono',
    '--read-width',
  ]
  const missing = required.filter((r) => !defined.has(r))
  assert.deepEqual(missing, [], `tokens.css 缺少核心令牌：${missing.join(', ')}`)
})

t('三套主题都覆盖同一批语义令牌（否则切主题会掉回深色）', () => {
  // 按 `:root[data-theme='x'] { … }` 切块，逐块核对核心语义键。
  const themes = ['light', 'paper']
  const core = ['--bg', '--panel', '--band', '--line', '--fg', '--dim', '--bright']
  const problems = []
  for (const name of themes) {
    const start = tokensSrc.indexOf(`:root[data-theme='${name}']`)
    assert.ok(start >= 0, `tokens.css 缺少 ${name} 主题块`)
    const body = tokensSrc.slice(start, tokensSrc.indexOf('\n  }', start))
    const keys = new Set([...body.matchAll(/^\s*(--[a-z0-9-]+)\s*:/gm)].map((m) => m[1]))
    for (const k of core) if (!keys.has(k)) problems.push(`${name} 缺 ${k}`)
  }
  assert.deepEqual(problems, [], problems.join('; '))
})

t('自检：扫描面足够大（路径写错会让上面几条全绿）', () => {
  assert.ok(styleFiles.length >= 2, `只扫到 ${styleFiles.length} 个 css 文件——目录结构变了`)
  assert.ok(codeFiles.length >= 2, `只扫到 ${codeFiles.length} 个 ts/tsx 文件——目录结构变了`)
  assert.ok(defined.size >= 30, `只解析到 ${defined.size} 个令牌——解析器与文件格式失配`)
})

await runCases(cases)
