// styles.css 的注释边界不变量（静态读文件，不启浏览器）。
//
// 2026-10-21 实测缺陷：一条注释的正文里写了「title/****/列表混排」，
// 其中的星号加斜杠组合**提前结束了注释**。按 CSS 规范，残留文本被当成下一条规则的
// 选择器；而「选择器列表里含无效选择器 → 整条规则被丢弃」，于是紧随其后的
// `.conclusion-body h1, h2, h3, h4` 规则**在浏览器 CSSOM 里完全不存在**。
// 实测读数：修前 `h1RuleCount: 0`、h1 的 fontSize 是浏览器默认的 27px；
// 修后 `h1RuleCount: 1`、fontSize 14.5px。
//
// 最危险的地方是它**不报错**：esbuild 只给一条 warning、退出码 0，
// `npm run build` 也照过，人只能靠在浏览器里逐条看 CSSOM 才发现。
//
// 判据：用**浏览器语义**剥掉注释与字符串字面量（第一个 `*/` 就结束注释，
// 这正是浏览器的行为），剩余部分必须没有 CJK 字符。
// 为什么这个判据精确且零误报：本文件的 CSS 代码全是 ASCII，所有中文都在注释里；
// `content: '…'` 这种合法中文已被「剥字符串」排除。作者若以为某个 `*/` 还在
// 注释内，泄漏出来的中文就会立刻命中。

import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const css = readFileSync(fileURLToPath(new URL('./styles.css', import.meta.url)), 'utf8')

/** 按浏览器语义剥掉注释与字符串字面量，返回「会被当作 CSS 代码」的文本。 */
function stripCommentsAndStrings(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    // 注释：第一个 `*/` 就结束（不是「最后一个」——这是浏览器语义，也是事故成因）
    if (src[i] === '/' && src[i + 1] === '*') {
      const end = src.indexOf('*/', i + 2)
      if (end === -1) {
        // 未闭合注释：浏览器把它吃到文件末尾，等同没有代码
        return out
      }
      i = end + 2
      out += ' '
      continue
    }
    // 字符串字面量：整段不算代码
    if (src[i] === '"' || src[i] === "'") {
      const quote = src[i]
      let j = i + 1
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2
          continue
        }
        if (src[j] === quote) {
          j += 1
          break
        }
        j += 1
      }
      i = j
      out += ' "" '
      continue
    }
    out += src[i]
    i += 1
  }
  return out
}

const code = stripCommentsAndStrings(css)

// CJK 统一表意文字 + 中文全角标点。`content: '·'` 这类在字符串里，已被排除。
const CJK = /[\u4e00-\u9fff\u3000-\u303f\uff01-\uff60]/

const leaked = code
  .split('\n')
  .map((line, idx) => ({ line: idx + 1, text: line }))
  .filter(({ text }) => CJK.test(text))

assert.deepEqual(
  leaked.map((l) => `…${l.text.trim().slice(0, 80)}`),
  [],
  `styles.css 里有中文落在注释之外——多半是某条注释里的 */ 提前结束了注释。\n` +
    `按 CSS 规范，残留文本会被当成下一条规则的选择器，导致那条规则被浏览器整条丢弃。\n` +
    `修法：把注释正文里的星号序列改写掉（不要出现星号紧跟斜杠）。\n` +
    `命中的行：\n${leaked.map((l) => `  ${l.line}: ${l.text.trim().slice(0, 100)}`).join('\n')}`,
)

// 自检：剥离器本身要能抓住事故形态，否则上面的断言就是空转。
assert.ok(
  CJK.test(stripCommentsAndStrings('/* 说明 title/****/列表 */ .a{color:red}')),
  '自检失败：剥离器放过了「注释被提前结束」的形态',
)
assert.equal(
  CJK.test(stripCommentsAndStrings("/* 注释 */ .a::before{content:'中文'}")),
  false,
  '自检失败：字符串字面量里的中文不该被报',
)

// 规则块数量 sanity：防止剥离器把整个文件吃掉后「零命中」变成假绿。
assert.ok(
  code.includes('{') && code.split('{').length > 500,
  '自检失败：剥离后的代码量异常少，剥离器可能吞掉了整个文件（那样上面的断言就是假绿）',
)

console.log('全部 3 个用例通过')
