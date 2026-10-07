// finishCard 的契约测试（node 直接跑，无框架）：
//   node frontend/src/finishCard.test.mjs
//
// 为什么值得测（三条都是「不报错、只是慢慢不可信」的失效）：
//   1. 类名词表三方漂移 —— 后端 description 列了、CSS 里没有（或反之）时，模型写出的类名
//      只是「没有样式」，界面不报错。本文件用机械断言把三方钉在一起。
//   2. 内联 style 收口漏项 —— 模型写出 `position:fixed` 能把整页盖住，且刷新后依然如此。
//   3. 收尾判据与后端不一致 —— 只认 `ok` 时，参数校验失败的那次调用会被渲染成一张
//      空结论卡，把「没成功收尾」装成「结论」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  CONCLUSION_CLASS_NAMES, UNSAFE_STYLE_PROPS, unwrapCodeFence,
  isSuccessfulFinish, stripUnsafeStyleProps, findCollapsibleLiveTextIndexes,
} from './finishCard.js'

let passed = 0
let failed = 0
function test(name, fn) {
  try {
    fn()
    passed++
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.log(`FAIL  ${name}\n      ${e.message}`)
  }
}

const STYLES = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
const FINISH_RS = readFileSync(new URL('../../crates/app/src/finish.rs', import.meta.url), 'utf8')

/// 类名是否真的被定义：必须匹配**完整类名**，后面不能紧跟 `-`/字母/数字。
///
/// 为什么不能直接用 `styles.includes('.fcon-kpis')`（实测教训，2026-10-08）：
/// 把 `.fcon-kpis` 改名成 `.fcon-kpis-REMOVED` 后，子串判定**仍然通过**——
/// 于是「删掉一个类名定义」这种最该被拦住的改动不会让门禁变红，是标准的假绿。
/// 反向对照（临时改坏再确认变红）当场抓到了它。
const definesClass = (css, name) => new RegExp(`\\.${name}(?![-\\w])`).test(css)

console.log('finishCard: 三方一致（后端 description / 前端清单 / styles.css）')

// ── 反向对照：把清单里任一类名从 styles.css 里删掉/改名，下面这条必须红 ──────────
test('每个类名都在 styles.css 里有实际定义', () => {
  const missing = CONCLUSION_CLASS_NAMES.filter((c) => !definesClass(STYLES, c))
  assert.deepStrictEqual(missing, [], `styles.css 缺少这些结论卡类名：${missing.join(', ')}`)
})

test('每个类名都出现在后端 finish.rs 的 description 里（模型才知道有它）', () => {
  // 同样用边界匹配：`fcon-kpi` 是 `fcon-kpis` 的子串，子串判定会让「只留了长的那个」
  // 也误判为通过。
  const mentions = (s, name) => new RegExp(`(?:^|[^\\w-])${name}(?![\\w-])`).test(s)
  const missing = CONCLUSION_CLASS_NAMES.filter((c) => !mentions(FINISH_RS, c))
  assert.deepStrictEqual(missing, [], `finish.rs description 未提到：${missing.join(', ')}`)
})

test('后端提到的主题变量都被 styles.css 定义（否则配色拿不到值）', () => {
  // 只查 description 里显式列举的那批：从 finish.rs 的 "var(--" 里抽名字
  const vars = new Set([...FINISH_RS.matchAll(/var\(--[a-z0-9-]+\)/g)].map((m) => m[0].slice(4, -1)))
  assert.ok(vars.size > 0, 'description 里应列举主题变量（否则模型只能瞎猜颜色）')
  const missing = [...vars].filter((v) => !STYLES.includes(`${v}:`))
  assert.deepStrictEqual(missing, [], `styles.css 未定义这些变量：${missing.join(', ')}`)
})

test('类名清单自身无重复且都带 fcon- 前缀', () => {
  assert.equal(new Set(CONCLUSION_CLASS_NAMES).size, CONCLUSION_CLASS_NAMES.length,
    '清单内有重复项（CSS 会重复定义）')
  const bad = CONCLUSION_CLASS_NAMES.filter((c) => !c.startsWith('fcon-'))
  assert.deepStrictEqual(bad, [], `命名必须统一带 fcon- 前缀（避免与应用自身的类名互扰）：${bad.join(', ')}`)
})

console.log('\nfinishCard: 代码围栏剥壳')

test('剥掉整段包住内容的 ```html 外壳', () => {
  assert.equal(unwrapCodeFence('```html\n<div>a</div>\n```'), '<div>a</div>')
  assert.equal(unwrapCodeFence('```\n<p>x</p>\n```'), '<p>x</p>')
  assert.equal(unwrapCodeFence('```HTML\n<b>y</b>\n```'), '<b>y</b>')
})

test('只剥「整段一个围栏」；正文里另有代码块时不动', () => {
  const two = '前言\n\n```js\nconst a = 1\n```\n\n后记'
  assert.equal(unwrapCodeFence(two), two, '多个块时不得误伤')
  const bare = '<div>直接是 HTML</div>'
  assert.equal(unwrapCodeFence(bare), bare)
  assert.equal(unwrapCodeFence('```html\n<div>a</div>\n```\n\n尾注'), '```html\n<div>a</div>\n```\n\n尾注',
    '围栏之外还有内容 → 不是「整段被包住」，不得剥')
})

test('空值与缺字段安全', () => {
  assert.equal(unwrapCodeFence(''), '')
  assert.equal(unwrapCodeFence(null), '')
  assert.equal(unwrapCodeFence(undefined), '')
})

console.log('\nfinishCard: 内联样式收口')

test('剥掉会脱离卡片布局的声明，保留配色与排版', () => {
  const out = stripUnsafeStyleProps('position:fixed;inset:0;z-index:99999;background:#fff;color:var(--ok)')
  assert.ok(!out.includes('position'), `position 未被剥掉：${out}`)
  assert.ok(!out.includes('inset'), `inset 未被剥掉：${out}`)
  assert.ok(!out.includes('z-index'), `z-index 未被剥掉：${out}`)
  assert.ok(out.includes('background: #fff'), `不该误伤 background：${out}`)
  assert.ok(out.includes('color: var(--ok)'), `不该误伤 color：${out}`)
})

test('清掉 !important（内联样式本就优先，加了只会与卡片样式打架）', () => {
  assert.equal(stripUnsafeStyleProps('color: red !important'), 'color: red')
  assert.equal(stripUnsafeStyleProps('color:red!important'), 'color:red'.replace(':red', ': red'))
})

test('含 : 的值不被切坏（url / 自定义属性）', () => {
  const out = stripUnsafeStyleProps('background: url(https://x/y.png);--my-color:#123456;color:var(--my-color)')
  assert.ok(out.includes('url(https://x/y.png)'), `值被切坏了：${out}`)
  assert.ok(out.includes('--my-color: #123456'), `自定义属性被切坏了：${out}`)
})

test('UNSAFE_STYLE_PROPS 里的每一项都真的会被剥掉（逐项对照，防漏）', () => {
  for (const prop of UNSAFE_STYLE_PROPS) {
    const out = stripUnsafeStyleProps(`${prop}: 1px; color: red`)
    assert.ok(!out.includes(prop), `${prop} 在清单里却未被剥掉（清单与实现漂移）`)
    assert.ok(out.includes('color: red'), `剥 ${prop} 时误伤了 color`)
  }
})

test('非 `属性:值` 形态与空值被丢弃，不留空声明', () => {
  assert.equal(stripUnsafeStyleProps('color:'), '')
  assert.equal(stripUnsafeStyleProps(';;;  ;;'), '')
  assert.equal(stripUnsafeStyleProps('not-a-decl'), '')
  assert.equal(stripUnsafeStyleProps(''), '')
  assert.equal(stripUnsafeStyleProps(null), '')
})

test('大小写与前后空白归一（模型常写 `Position : Fixed`）', () => {
  const out = stripUnsafeStyleProps('  Position : Fixed ; color : red  ')
  assert.ok(!/position/i.test(out), `大小写变体绕过了过滤：${out}`)
  assert.equal(out, 'color: red')
})

console.log('\nfinishCard: 收尾判据（必须与后端同口径）')
test('只有 ok 与 finished 双真才算成功结束', () => {
  assert.equal(isSuccessfulFinish('{"ok":true,"finished":true,"summary":"x"}'), true)
  assert.equal(isSuccessfulFinish({ ok: true, finished: true }), true)
  // 参数校验失败：不得当作结论
  assert.equal(isSuccessfulFinish('{"ok":false,"finished":true,"error":"summary 必须是字符串"}'), false)
  assert.equal(isSuccessfulFinish('{"ok":true}'), false)
  assert.equal(isSuccessfulFinish('{"ok":true,"finished":false}'), false)
})

test('带换行的 pretty JSON 能解析（persist_tool_results 会 to_string_pretty）', () => {
  const pretty = '{\n  "duration_ms": 12,\n  "finished": true,\n  "ok": true,\n  "summary": "a\\nb"\n}'
  assert.equal(isSuccessfulFinish(pretty), true)
})

test('缺失 / 非法 / 非对象一律按「非成功」处理（回落普通工具行）', () => {
  for (const v of [null, undefined, '', 'not json', '123', '[1,2]', 'null']) {
    assert.equal(isSuccessfulFinish(v), false, `${JSON.stringify(v)} 不该被认作成功结束`)
  }
})

console.log('\nfinishCard: 流式路径的折叠判据（必须与 messageDecorate 同一条边界）')

// 为什么这条值得单独测：两条渲染路径若判据不一致，用户会看到「实时两条正文 / 刷新后折叠」，
// 那是本仓最忌讳的一类不一致（会让人以为折叠是随机行为）。下面用与
// decorateMessages.test.mjs 完全相同的形态，断言两条路径给出同样的结论。
const OK_RESULT = JSON.stringify({ ok: true, finished: true, summary: '<div>x</div>' })
const tblock = (text) => ({ type: 'text', id: 't', data: { content: text } })
const toolblock = (tool, result, status = 'done') => ({
  type: 'tool', id: 'k', status, data: { tool, args: {}, result },
})

test('形态1：收尾正文隔着空 tool 块也算（tool 块 crossedTool 但正文在它之前）', () => {
  // 正文直接紧邻 finish → 收
  const s = findCollapsibleLiveTextIndexes([tblock('结论正文'), toolblock('finish_task', OK_RESULT)])
  assert.deepStrictEqual([...s], [0])
})

test('形态3：隔着工具块的正文不折叠（与 DB 路径同一条 conservative 规则）', () => {
  const blocks = [
    tblock('过程简报'),
    toolblock('run_command', '{}'),
    tblock('收尾正文'),
    toolblock('finish_task', OK_RESULT),
  ]
  const s = findCollapsibleLiveTextIndexes(blocks)
  assert.ok(s.has(2), '收尾正文（紧邻）必须折叠')
  assert.ok(!s.has(0), '隔着工具块的过程简报不得折叠')
})

test('相邻多段正文都折叠（与 DB 路径一致）', () => {
  const s = findCollapsibleLiveTextIndexes([
    tblock('第一段'), tblock('第二段'), toolblock('finish_task', OK_RESULT),
  ])
  assert.deepStrictEqual([...s].sort(), [0, 1])
})

test('失败的 finish 不触发折叠（与 isSuccessfulFinish 同口径）', () => {
  const bad = JSON.stringify({ ok: false, finished: true, error: 'x' })
  const s = findCollapsibleLiveTextIndexes([tblock('正文'), toolblock('finish_task', bad)])
  assert.equal(s.size, 0)
})

test('没有 finish 时不折叠任何文本块', () => {
  const s = findCollapsibleLiveTextIndexes([tblock('甲'), tblock('乙')])
  assert.equal(s.size, 0)
})

test('多轮收尾：每轮各自的文本块都折叠（不能只看最后一次）', () => {
  const s = findCollapsibleLiveTextIndexes([
    tblock('任务一叙述'), toolblock('finish_task', OK_RESULT),
    tblock('任务二叙述'), toolblock('finish_task', OK_RESULT),
  ])
  assert.deepStrictEqual([...s].sort(), [0, 2])
})

test('空文本块与非 text 块安全', () => {
  assert.equal(findCollapsibleLiveTextIndexes(null).size, 0)
  assert.equal(findCollapsibleLiveTextIndexes(undefined).size, 0)
  assert.equal(findCollapsibleLiveTextIndexes([]).size, 0)
  // 空正文的 text 块不计入
  const s = findCollapsibleLiveTextIndexes([tblock('   '), toolblock('finish_task', OK_RESULT)])
  assert.equal(s.size, 0)
})

console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed === 0 ? 0 : 1)
