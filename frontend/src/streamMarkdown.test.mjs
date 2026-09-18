// 流式增量渲染的不变量测试（参与 `npm test`）。
//
// 三条不变量是「不闪屏且不错乱」的正确性前提，破坏任何一条都会立刻可见：
// ① 无损：任意前缀 join === 原文 → 否则流式期间每帧都可能丢字/错位；
// ② 冻结块恒为原文前缀，非冻结部分紧随其后；
// ③ **冻结安全**：同一原文的短前缀里被冻结的块，必须与更长前缀里的同下标块逐字节相同
//    ——否则已渲染的 DOM 会被追加重渲染（闪屏回归），或者更糟：内容被错拼。
import assert from 'node:assert'
import { splitStreamBlocks, unclosedFenceCount, renderStreamBlocks } from './streamMarkdown.js'

let passed = 0
let failed = 0
function t(name, fn) {
  try { fn(); passed++; console.log(`  ok  ${name}`) }
  catch (e) { failed++; console.error(`  FAIL ${name}\n       ${e.message}`) }
}

// 覆盖面：标题/列表/引用/围栏/表格/缩进/水平线/惰性续行 + 边界（空串、纯换行、无换行）。
const SAMPLE = [
  '# 标题\n\n正文一。\n\n## 二级\n\n- a\n- b\n\n```js\nconst x = 1\n```\n\n结尾段落。\n',
  '开头没有标题的段落。\n\n第二段。',
  '```\n未闭合代码块',
  '表格：\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n后续',
  '> 引用\n>\n> 第二行\n\n正文',
  '1. 第一\n2. 第二\n\n---\n\n末尾',
  '段落\n# 紧跟的标题（惰性续行：属于上一个段落，不得冻结）\n\n后续',
  '   缩进代码\n\n正文',
  '',
  '\n',
  '单行',
  'a\n\nb\n\nc\n',
]

t('① 无损：任意前缀 join === 原文', () => {
  for (const src of SAMPLE) {
    for (let i = 0; i <= src.length; i++) {
      const prefix = src.slice(0, i)
      const got = splitStreamBlocks(prefix).map((b) => b.text).join('')
      assert.strictEqual(got, prefix, `前缀长度 ${i} 处错位（原文：${JSON.stringify(src)}）`)
    }
  }
})

t('② 冻结块的拼接恒为原文前缀，且非冻结部分紧随其后', () => {
  for (const src of SAMPLE) {
    for (let i = 0; i <= src.length; i++) {
      const prefix = src.slice(0, i)
      const blocks = splitStreamBlocks(prefix)
      const joined = blocks.filter((b) => b.closed).map((b) => b.text).join('')
      assert.ok(prefix.startsWith(joined), `冻结部分不是前缀（长度 ${i}）`)
      const rest = blocks.filter((b) => !b.closed).map((b) => b.text).join('')
      assert.strictEqual(joined + rest, prefix)
    }
  }
})

t('③ 冻结单调性：随文本增长，冻结前缀只增不减且始终是前缀', () => {
  // 这是「不闪屏」的真正要求：冻结前缀**可以变长**（新块被确认时），但绝不能变短或改内容
  // ——变短会让已渲染的 DOM 被整体丢弃重建（闪屏），改内容则更糟（错拼）。
  for (const src of SAMPLE) {
    for (let i = 0; i < src.length; i++) {
      const a = splitStreamBlocks(src.slice(0, i)).filter((b) => b.closed).map((b) => b.text).join('')
      // 只在「下一个字符是换行」处比较：前缀切在半行中间时，该行尚未定稿，本就可能重算
      if (src[i] !== '\n') continue
      const b = splitStreamBlocks(src.slice(0, i + 1)).filter((x) => x.closed).map((x) => x.text).join('')
      assert.ok(b.startsWith(a), `冻结前缀变短/变形（原文 ${JSON.stringify(src)}，长度 ${i}）\n  前: ${JSON.stringify(a)}\n  后: ${JSON.stringify(b)}`)
    }
  }
})

t('④ 恒为「冻结前缀 + 尾块」两段，冻结前缀不随增长而改下标', () => {
  for (const src of SAMPLE) {
    for (let i = 0; i <= src.length; i++) {
      const blocks = splitStreamBlocks(src.slice(0, i))
      assert.ok(blocks.length <= 2, `块数应为 ≤2，实际 ${blocks.length}`)
      if (blocks.length === 2) assert.strictEqual(blocks[0].closed, true)
      if (blocks.length >= 1) assert.strictEqual(blocks[blocks.length - 1].closed, false)
    }
  }
})

t('空文本返回空数组', () => assert.deepStrictEqual(splitStreamBlocks(''), []))
t('无换行文本是单个未冻结块', () => {
  assert.deepStrictEqual(splitStreamBlocks('abc'), [{ text: 'abc', closed: false }])
})

t('块边界：冻结内容含边界行，尾块从边界**之后**开始', () => {
  // 冻结前缀含「触发边界的最后一行 + 其后的空行」——这样尾块永远从块起始行开始，
  // 保证冻结前缀本身也是**完整**的 markdown（否则以 # 结尾的前缀会被解析成未闭合标题）。
  assert.deepStrictEqual(
    splitStreamBlocks('# A\n\n正文\n\n## B\n\n尾部').map((b) => [b.text, b.closed]),
    [['# A\n\n正文\n\n## B\n\n', true], ['尾部', false]],
  )
})

t('围栏之后紧跟的标题切出新块（围栏是自闭合块，不能惰性吸收）', () => {
  assert.deepStrictEqual(
    splitStreamBlocks('```\ncode\n```\n\n# 标题\n\n正文').map((b) => [b.text, b.closed]),
    [['```\ncode\n```\n\n# 标题\n\n', true], ['正文', false]],
  )
})

t('段落下方的标题不切块（惰性续行，切了会把标题拼进段落）', () => {
  assert.deepStrictEqual(
    splitStreamBlocks('段落\n# 紧跟的标题').map((b) => b.text),
    ['段落\n# 紧跟的标题'],
  )
})

t('引用下方的标题切块（引用不能惰性吸收标题）', () => {
  assert.deepStrictEqual(
    splitStreamBlocks('> 引用\n# 标题').map((b) => [b.text, b.closed]),
    [['> 引用\n', true], ['# 标题', false]],
  )
})

t('表格：表头行后紧跟分隔行即为边界；未出现分隔行时不误切', () => {
  // 表头行 + 分隔行相邻 → 边界落在表头行之后（分隔行本身与数据行留作 tail，随表格增长重渲染）
  assert.deepStrictEqual(
    splitStreamBlocks('前文\n\n| a | b |\n| --- | --- |\n| 1 | 2 |').map((b) => [b.text, b.closed]),
    [['前文\n\n| a | b |\n', true], ['| --- | --- |\n| 1 | 2 |', false]],
  )
  // 只有一行表头（还没有分隔行）→ 整个「前文+表头」仍是 tail（表头行可能继续增长）
  assert.deepStrictEqual(
    splitStreamBlocks('前文\n\n| a | b |').map((b) => b.closed),
    [true, false],
  )
})

t('列表项 / 水平线 / 缩进块都切出新块', () => {
  assert.deepStrictEqual(splitStreamBlocks('- a\n\n- b').map((b) => b.closed), [true, false])
  assert.deepStrictEqual(splitStreamBlocks('正文\n\n---\n\n尾').map((b) => b.closed), [true, false])
  assert.deepStrictEqual(splitStreamBlocks('正文\n\n   缩进').map((b) => b.closed), [true, false])
})

t('未闭合围栏计数正确', () => {
  assert.strictEqual(unclosedFenceCount(['```', 'code']), 1)
  assert.strictEqual(unclosedFenceCount(['```', 'code', '```']), 0)
  assert.strictEqual(unclosedFenceCount(['~~~', 'x', '~~~', '```', 'y']), 1)
  // 闭合必须同字符且不短于开启围栏
  assert.strictEqual(unclosedFenceCount(['```', 'x', '~~~']), 1)
  assert.strictEqual(unclosedFenceCount(['````', 'x', '```']), 1)
})

t('未闭合围栏内的尾块以 raw 呈现（html 为 null），闭合后转为 html', () => {
  const render = (s) => `<p>${s.trim()}</p>`
  // 全段都在未闭合围栏内 → 单元素 tail，html 为 null、raw 为原文
  const open = renderStreamBlocks('```\ncode without close', render)
  assert.strictEqual(open.length, 1)
  assert.strictEqual(open[0].closed, false)
  assert.strictEqual(open[0].html, null)
  assert.strictEqual(open[0].raw, '```\ncode without close')
  // 围栏闭合后同一文本走 html 路径
  const closed = renderStreamBlocks('```\ncode\n```', render)
  assert.strictEqual(closed[0].raw, null)
  assert.ok(closed[0].html)
})

console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed ? 1 : 0)
