/**
 * 门禁：设计令牌是**唯一颜色来源**。
 *
 * 判据：
 * ① `tokens.css` 之外不出现颜色字面量（`#hex` / `rgb(` / `hsl(`）——颜色散落在组件里时，
 *    换主题必然漏掉一两处，而漏掉的那处看起来"只是没变"，不会报错；
 * ② 每个 `var(--x)` 都在 `tokens.css` 里定义过——CSS 没有「引用了不存在的变量就报错」，
 *    它会静默落到继承值，界面上表现为某一块突然变成透明/黑色；
 * ③ 每套主题覆盖同一批语义颜色令牌（从 `tokens.css` 动态发现 `:root` 与全部
 *    `html[data-theme='…']` 块）——少一个就会在该主题下掉回深色值。
 *
 * 为什么住在 node 而不引测试框架：这三条是**纯文本判据**，跑一次 30ms。
 */
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    const st = statSync(p)
    if (st.isDirectory()) walk(p, out)
    else if (/\.(css|tsx?|mjs)$/.test(name)) out.push(p)
  }
  return out
}

const stripComments = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|\n)\s*\/\/[^\n]*/g, '$1')

const files = walk(SRC)
const tokensPath = join(SRC, 'styles', 'tokens.css')
const tokensRaw = readFileSync(tokensPath, 'utf8')
const tokens = stripComments(tokensRaw)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：源码扫描面足够大（路径写错会让下面几条全绿）', () => {
  assert.ok(files.length >= 12, `只扫到 ${files.length} 个文件`)
  assert.ok(tokens.length > 1500, `tokens.css 只读到 ${tokens.length} 字符`)
})

t('① 除 tokens.css 外没有颜色字面量', () => {
  const bad = []
  for (const f of files) {
    if (f === tokensPath) continue
    const text = stripComments(readFileSync(f, 'utf8'))
    for (const m of text.matchAll(/#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/g)) {
      // 允许 data URL 里的 `#`（不常见）与 `#root` / `#id` 选择器：只判后面跟 3/6/8 位十六进制
      const v = m[0]
      if (v.startsWith('#') && !/^#[0-9a-fA-F]{3,8}$/.test(v)) continue
      if (v === '#root') continue
      bad.push(`${f.replace(ROOT, '')}: ${v}`)
    }
  }
  assert.deepEqual(bad, [], `颜色必须走令牌：\n  ${bad.join('\n  ')}`)
})

t('② 每个 var(--x) 都在 tokens.css 里定义过', () => {
  const defined = new Set([...tokens.matchAll(/(--[a-z0-9-]+)\s*:/g)].map((m) => m[1]))
  const missing = []
  for (const f of files) {
    const text = stripComments(readFileSync(f, 'utf8'))
    for (const m of text.matchAll(/var\(\s*(--[a-z0-9-]+)/g)) {
      const name = m[1]
      if (!defined.has(name)) missing.push(`${f.replace(ROOT, '')}: ${name}`)
    }
  }
  assert.deepEqual([...new Set(missing)], [], `引用了未定义的令牌：\n  ${missing.join('\n  ')}`)
})

t('③ 每套主题覆盖同一批语义令牌', () => {
  const themeNames = [
    'dark',
    ...[...tokens.matchAll(/html\[data-theme='([a-z0-9-]+)'\](?:[^{\n]*)\{/g)].map((m) => m[1]),
  ]
  const unique = [...new Set(themeNames)]
  assert.ok(unique.length >= 5, `只发现 ${unique.length} 套主题（新增主题必须能被本节发现并校验）`)
  const blockOf = (name) => {
    const re =
      name === 'dark'
        ? /:root\s*\{([\s\S]*?)\n\}/m
        : new RegExp(`html\\[data-theme='${name}'\\][^{\\n]*\\{([\\s\\S]*?)\\n\\}`, 'm')
    const m = re.exec(tokens)
    assert.ok(m, `找不到主题块 ${name}`)
    return m[1]
  }
  const colorTokens = (block) =>
    new Set(
      [...block.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/g)]
        .filter((m) => /#[0-9a-fA-F]{3,8}|rgba?\(|color-mix\(/.test(m[2]))
        .map((m) => m[1]),
    )
  const rootSet = colorTokens(blockOf('dark'))
  assert.ok(rootSet.size >= 20, `:root 只解析出 ${rootSet.size} 个颜色令牌`)
  const missingAll = []
  for (const name of unique) {
    const set = colorTokens(blockOf(name))
    const missing = [...rootSet].filter((k) => !set.has(k))
    const extra = [...set].filter((k) => !rootSet.has(k))
    if (missing.length > 0) missingAll.push(`${name} 缺: ${missing.join(', ')}`)
    if (extra.length > 0) missingAll.push(`${name} 多出（:root 没有）: ${extra.join(', ')}`)
  }
  assert.deepEqual(missingAll, [], `主题间语义令牌集合不一致：\n  ${missingAll.join('\n  ')}`)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`tokens: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`tokens: 全部 ${cases.length} 个用例通过`)
