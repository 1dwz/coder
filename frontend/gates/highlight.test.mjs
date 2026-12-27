/**
 * 门禁：语法高亮词法切分（`src/text/highlight.ts`）。
 *
 * Node 26 直接能 import `.ts`（类型剥离），所以跑的是**真实实现**。
 * 守三件事：
 * ① 不丢字符 —— 把 token 按顺序拼回去必须逐字等于输入（高亮只加 span，不改正文）；
 * ② 分类不能退化成「全上色」或「全不上色」——关键字 / 注释 / 字符串 / 变量 / 数字 / 运算符各有命中；
 * ③ TS 用的 `.hl-*` 类名在 `chat.css` 里真的有规则（名字对不上 = 高亮静默不生效）；
 * ④ `highlightHtml` 必须转义用户/模型文本（`<script>` 不得原样进 HTML）。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { highlightHtml, isScriptLang, tokenize } from '../src/text/highlight.ts'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const CHAT_CSS = readFileSync(join(ROOT, 'src/styles/chat.css'), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

const SAMPLE = [
  '# 列出工作区文件',
  'if [ -f "$HOME/a.txt" ]; then',
  "  $env:FOO = 'bar & <baz>'",
  '  Get-ChildItem -Recurse | Where-Object { $_.Length -gt 42 }',
  '  ... "unclosed',
  'fi',
].join('\n')

t('① 识别脚本语言标签（sh/bash/powershell/pwsh/ps1）', () => {
  for (const l of ['sh', 'bash', 'zsh', 'shell', 'console', 'powershell', 'pwsh', 'ps1', 'PS1', 'sh -s']) {
    assert.equal(isScriptLang(l), true, `${l} 应识别为脚本语言`)
  }
  for (const l of ['', undefined, 'ts', 'rust', 'json', 'text', 'js', 'python']) {
    assert.equal(isScriptLang(l), false, `${JSON.stringify(l)} 不应被当成脚本语言`)
  }
})

t('② 拼回去逐字等于输入（不丢字符、不插字符）', () => {
  const tokens = tokenize(SAMPLE)
  assert.equal(tokens.map((x) => x.t).join(''), SAMPLE)
})

t('③ 各 token 类别都有命中（不是全 txt 也不是全上色）', () => {
  const tokens = tokenize(SAMPLE)
  const kinds = new Set(tokens.map((x) => x.k))
  for (const k of ['kw', 'com', 'str', 'var', 'num', 'op']) {
    assert.ok(kinds.has(k), `样本里应出现 ${k} token，实际 kinds=${[...kinds].join(',')}`)
  }
  // 关键字是「单词」不是「任意含关键字的字面量」
  const kw = tokens.filter((x) => x.k === 'kw').map((x) => x.t)
  assert.ok(kw.includes('if') && kw.includes('fi') && kw.includes('then'))
  assert.ok(!kw.includes('Where-Object'), 'cmdlet 不是关键字（不应上关键字色）')
  // `#` 只在词首是注释：`$#` / `a#b` 不做注释吞掉整行
  const dollarHash = tokenize('echo $# a#b')
  assert.ok(dollarHash.every((x) => x.k !== 'com'), '$# / a#b 不是注释')
})

t('④ 运算符合并：&& 与 || 是一个 token', () => {
  const ops = tokenize('a && b || c').filter((x) => x.k === 'op').map((x) => x.t)
  assert.deepEqual(ops, ['&&', '||'])
})

t('⑤ highlightHtml 转义 < > & 并按类别包 span', () => {
  const html = highlightHtml("echo '<script>alert(1)</script>'", 'sh')
  assert.ok(!html.includes('<script>'), '未转义：模型/用户文本不得原样进 HTML')
  assert.ok(html.includes('&lt;script&gt;'))
  assert.ok(html.includes('class="hl-kw"'))
  assert.ok(html.includes('class="hl-str"'))
  // 非脚本语言不猜：按纯文本转义返回
  assert.equal(highlightHtml('echo <x>', 'ts'), 'echo &lt;x&gt;')
})

t('⑥ TS 产出的 .hl-* 类在 chat.css 里都有规则（名字漂移 = 静默不上色）', () => {
  for (const k of ['kw', 'str', 'com', 'var', 'num', 'op']) {
    const re = new RegExp(`\\.hl-${k}\\s*\\{`)
    assert.match(CHAT_CSS, re, `chat.css 缺少 .hl-${k} 规则`)
  }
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
  console.error(`highlight: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`highlight: 全部 ${cases.length} 个用例通过`)
