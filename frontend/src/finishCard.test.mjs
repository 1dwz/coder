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
  isTruncatedHtml, CONCLUSION_TOOLS, isConclusionTool, conclusionBodyOf, truncatedOf,
} from './finishCard.js'
import { GOAL_TOOL } from './goalCard.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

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
t('每个类名都在 styles.css 里有实际定义', () => {
  const missing = CONCLUSION_CLASS_NAMES.filter((c) => !definesClass(STYLES, c))
  assert.deepStrictEqual(missing, [], `styles.css 缺少这些结论卡类名：${missing.join(', ')}`)
})

t('每个类名都出现在后端 finish.rs 的 description 里（模型才知道有它）', () => {
  // 同样用边界匹配：`fcon-kpi` 是 `fcon-kpis` 的子串，子串判定会让「只留了长的那个」
  // 也误判为通过。
  const mentions = (s, name) => new RegExp(`(?:^|[^\\w-])${name}(?![\\w-])`).test(s)
  const missing = CONCLUSION_CLASS_NAMES.filter((c) => !mentions(FINISH_RS, c))
  assert.deepStrictEqual(missing, [], `finish.rs description 未提到：${missing.join(', ')}`)
})

t('后端提到的主题变量都被 styles.css 定义（否则配色拿不到值）', () => {
  // 只查 description 里显式列举的那批：从 finish.rs 的 "var(--" 里抽名字
  const vars = new Set([...FINISH_RS.matchAll(/var\(--[a-z0-9-]+\)/g)].map((m) => m[0].slice(4, -1)))
  assert.ok(vars.size > 0, 'description 里应列举主题变量（否则模型只能瞎猜颜色）')
  const missing = [...vars].filter((v) => !STYLES.includes(`${v}:`))
  assert.deepStrictEqual(missing, [], `styles.css 未定义这些变量：${missing.join(', ')}`)
})

t('类名清单自身无重复且都带 fcon- 前缀', () => {
  assert.equal(new Set(CONCLUSION_CLASS_NAMES).size, CONCLUSION_CLASS_NAMES.length,
    '清单内有重复项（CSS 会重复定义）')
  const bad = CONCLUSION_CLASS_NAMES.filter((c) => !c.startsWith('fcon-'))
  assert.deepStrictEqual(bad, [], `命名必须统一带 fcon- 前缀（避免与应用自身的类名互扰）：${bad.join(', ')}`)
})

/// 抽出某条选择器的**全部**规则体（用正则而非完整 CSS 解析——只需要能定位到那几条）。
/// 必须返回所有匹配：同一条选择器在本文件里可能被声明多次（例如 `.conclusion-body`
/// 先给内边距、后加横向滚动），只看第一条会漏掉真正生效的那条（反向对照实测）。
/// 找不到返回空数组，让调用方的断言失败可见。
function ruleBodies(css, selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  return [...css.matchAll(new RegExp(`${esc}\\s*\\{([^}]*)\\}`, 'g'))].map((m) => m[1])
}
/// 兼容旧用法：只要第一条（不存在时返回 null）。
function ruleBody(css, selector) {
  const all = ruleBodies(css, selector)
  return all.length ? all[0] : null
}

/// 剥掉 CSS 注释再断言。
/// 为什么必须剥（实测，2026-10-08）：本文件大量用注释解释「为什么不用某个属性」，
/// 于是注释里的 `overflow: hidden` 会被子串判定命中，让**正确**的代码变红——
/// 是典型的假红。断言只应针对真实声明。
const stripCssComments = (css) => css.replace(/\/\*[\s\S]*?\*\//g, '')

console.log('\nfinishCard: 结论卡不再「裁掉内容」（2026-10-08 实测缺陷的机械护栏）')

// 为什么值得单独测：这三个属性漂移回旧值时的症状是**静默的**——
// 卡片照常渲染、没有报错，只是模型写的宽表/长路径/长代码被裁掉一截。
// 光看代码评审很容易放过，因此用机械断言钉住。
t('.conclusion-card 不再 overflow:hidden（它会静默裁掉超宽内容）', () => {
  const css = stripCssComments(STYLES)
  const body = ruleBody(css, '.conclusion-card')
  assert.ok(body, 'styles.css 必须定义 .conclusion-card')
  assert.ok(!/overflow\s*:\s*(hidden|clip)/.test(body),
    `.conclusion-card 不得用 overflow:hidden/clip：模型写出的超宽内容会被静默裁掉（实测缺陷）。当前规则：${body}`)
})

t('.conclusion-body 横向自动（超宽内容可滚动查看，而不是消失）', () => {
  const bodies = ruleBodies(stripCssComments(STYLES), '.conclusion-body')
  assert.ok(bodies.length > 0, 'styles.css 必须定义 .conclusion-body')
  // 同一条选择器可被声明多次，因此逐条看，只要有一条给出横向滚动即算实现
  assert.ok(bodies.some((b) => /overflow-x\s*:\s*(auto|scroll)/.test(b)),
    `.conclusion-body 必须 overflow-x:auto/scroll，否则超宽内容顶破卡片或消失。实测规则：${bodies.join(' | ')}`)
  assert.ok(bodies.some((b) => /min-width\s*:\s*0/.test(b)),
    `.conclusion-body 必须 min-width:0（flex/grid 子项默认 auto，会拒绝收缩）。实测规则：${bodies.join(' | ')}`)
})

t('.fcon-grid 的子项必须可收缩（两栏里放长路径是「缺一块」高发位置）', () => {
  const body = ruleBody(stripCssComments(STYLES), '.conclusion-body .fcon-grid')
  assert.ok(body, 'styles.css 必须定义 .conclusion-body .fcon-grid')
  assert.ok(/min-width\s*:\s*0/.test(body),
    `网格必须 min-width:0，否则长内容把整列撑破。当前规则：${body}`)
  const child = ruleBody(stripCssComments(STYLES), '.conclusion-body .fcon-grid > *')
  assert.ok(child && /min-width\s*:\s*0/.test(child),
    '网格子项必须 min-width:0（默认 auto 会撑破列宽）')
})

t('结论卡完整展开：正文不得限高/内滚，纵向溢出交给会话流', () => {
  // 需求（2026-10-10）：结论卡（`finish_task` 的「任务结论」与 `finish_goal` 的「目标达成」
  // 两张卡共用 `.conclusion-card .conclusion-body`）必须完整展开，读结论不该再滚一个小框。
  //
  // **「结论卡相关规则一律不得 max-height / overflow-y」由 `narrowLayout.test.mjs` 扫全量 CSS
  // 覆盖**（它按「选择器提到 conclusion」逐条扫，比这里按 `.conclusion-card` 前缀扫更宽，
  // 也记录了同一反向对照）。本文件只留那条判据**成立的前提**：会话流自己必须能滚。
  //
  // 少了这一条，「取消限高」就从「交给会话流」退化成「超出的部分谁都不管」——
  // 而 `.main` 是 `overflow:hidden`，那会变成静默裁掉（正是本仓最忌讳的失效形态）。
  const scroller = stripCssComments(STYLES)
  const msgs = ruleBody(scroller, '.messages')
  assert.ok(msgs, 'styles.css 必须定义 .messages')
  assert.ok(/overflow-y\s*:\s*(auto|scroll)/.test(msgs),
    `.messages 必须自己纵向滚动，结论卡才能靠它承载溢出（.main 是 overflow:hidden）。当前规则：${msgs}`)

  // 折叠态仍必须能收起：`display:none`（限高归零已随限高一起去掉，不再需要）
  const collapsed = ruleBodies(scroller, '.conclusion-card.collapsed .conclusion-body')
  assert.ok(collapsed.some((c) => /display\s*:\s*none/.test(c)),
    `折叠态必须 display:none，否则点标题栏收起后正文仍显示。实测规则：${collapsed.join(' | ')}`)
})

t('截断徽标有实际样式（否则「已截断」提示等于没说）', () => {
  // 必须定位到 `.trunc-badge` 的**规则体**，而不是「CSS 里出现过这个名字」：
  // 该名字还出现在 `.conclusion-head .trunc-badge + .meta` 这类相邻兄弟选择器里，
  // 用边界匹配的 definesClass 仍然会把「删掉样式、只剩兄弟选择器」判为通过（反向对照实测）。
  const bodies = ruleBodies(stripCssComments(STYLES), '.conclusion-head .trunc-badge')
  assert.ok(bodies.length > 0, 'styles.css 必须定义 .conclusion-head .trunc-badge 规则')
  assert.ok(bodies.some((b) => /background\s*:/.test(b) && /padding\s*:/.test(b)),
    `截断徽标必须有可见样式（背景 + 内边距）。实测规则：${bodies.join(' | ')}`)
})

console.log('\nfinishCard: 代码围栏剥壳')

t('剥掉整段包住内容的 ```html 外壳', () => {
  assert.equal(unwrapCodeFence('```html\n<div>a</div>\n```'), '<div>a</div>')
  assert.equal(unwrapCodeFence('```\n<p>x</p>\n```'), '<p>x</p>')
  assert.equal(unwrapCodeFence('```HTML\n<b>y</b>\n```'), '<b>y</b>')
})

t('只剥「整段一个围栏」；正文里另有代码块时不动', () => {
  const two = '前言\n\n```js\nconst a = 1\n```\n\n后记'
  assert.equal(unwrapCodeFence(two), two, '多个块时不得误伤')
  const bare = '<div>直接是 HTML</div>'
  assert.equal(unwrapCodeFence(bare), bare)
  assert.equal(unwrapCodeFence('```html\n<div>a</div>\n```\n\n尾注'), '```html\n<div>a</div>\n```\n\n尾注',
    '围栏之外还有内容 → 不是「整段被包住」，不得剥')
})

t('空值与缺字段安全', () => {
  assert.equal(unwrapCodeFence(''), '')
  assert.equal(unwrapCodeFence(null), '')
  assert.equal(unwrapCodeFence(undefined), '')
})

console.log('\nfinishCard: 内联样式收口')

t('剥掉会脱离卡片布局的声明，保留配色与排版', () => {
  const out = stripUnsafeStyleProps('position:fixed;inset:0;z-index:99999;background:#fff;color:var(--ok)')
  assert.ok(!out.includes('position'), `position 未被剥掉：${out}`)
  assert.ok(!out.includes('inset'), `inset 未被剥掉：${out}`)
  assert.ok(!out.includes('z-index'), `z-index 未被剥掉：${out}`)
  assert.ok(out.includes('background: #fff'), `不该误伤 background：${out}`)
  assert.ok(out.includes('color: var(--ok)'), `不该误伤 color：${out}`)
})

t('清掉 !important（内联样式本就优先，加了只会与卡片样式打架）', () => {
  assert.equal(stripUnsafeStyleProps('color: red !important'), 'color: red')
  assert.equal(stripUnsafeStyleProps('color:red!important'), 'color:red'.replace(':red', ': red'))
})

t('含 : 的值不被切坏（url / 自定义属性）', () => {
  const out = stripUnsafeStyleProps('background: url(https://x/y.png);--my-color:#123456;color:var(--my-color)')
  assert.ok(out.includes('url(https://x/y.png)'), `值被切坏了：${out}`)
  assert.ok(out.includes('--my-color: #123456'), `自定义属性被切坏了：${out}`)
})

t('UNSAFE_STYLE_PROPS 里的每一项都真的会被剥掉（逐项对照，防漏）', () => {
  for (const prop of UNSAFE_STYLE_PROPS) {
    const out = stripUnsafeStyleProps(`${prop}: 1px; color: red`)
    assert.ok(!out.includes(prop), `${prop} 在清单里却未被剥掉（清单与实现漂移）`)
    assert.ok(out.includes('color: red'), `剥 ${prop} 时误伤了 color`)
  }
})

t('非 `属性:值` 形态与空值被丢弃，不留空声明', () => {
  assert.equal(stripUnsafeStyleProps('color:'), '')
  assert.equal(stripUnsafeStyleProps(';;;  ;;'), '')
  assert.equal(stripUnsafeStyleProps('not-a-decl'), '')
  assert.equal(stripUnsafeStyleProps(''), '')
  assert.equal(stripUnsafeStyleProps(null), '')
})

t('大小写与前后空白归一（模型常写 `Position : Fixed`）', () => {
  const out = stripUnsafeStyleProps('  Position : Fixed ; color : red  ')
  assert.ok(!/position/i.test(out), `大小写变体绕过了过滤：${out}`)
  assert.equal(out, 'color: red')
})

console.log('\nfinishCard: 收尾判据（必须与后端同口径）')

// 跨语言契约（2026-10-15 补）：字段名 `ok` / `finished` 是**后端产物**，
// 前端只是副本。此前这里只有手写 JSON 的断言 —— 实测把后端 `finish.rs` 成功返回里的
// `"finished"` 改成 `"completed"` 后，本文件照旧全绿（假护栏）：真发生这种改名时，
// 结论卡会**静默消失**（`isSuccessfulFinish` 恒 false，回落成普通工具行），
// 而没有任何测试会红。做法与 runChanges / taskStatus / goalContract 同源：解析 Rust 源码。
t('判据用到的字段名必须真的由后端产出（跨语言契约）', () => {
  // `finish.rs::execute` 的成功分支是 `json!({ "ok": true, "finished": true, "summary": ... })`。
  const m = FINISH_RS.match(/json!\(\{\s*"ok":\s*true,\s*"finished":\s*true,([^}]*)\}\)/)
  assert.ok(m, '解析不到 finish.rs 成功返回的字段形状 —— 后端改了写法，先修这条守卫')
  // 列出的字段名供人类核对；关键断言是下面两条（必须真有这两个字段）。
  assert.match(m[0], /"ok"\s*:\s*true/, '成功结果必须带 ok:true')
  assert.match(m[0], /"finished"\s*:\s*true/, '成功结果必须带 finished:true')
  // 判据本身需要这两个字段同时为真 —— 用真实后端形状串回灌一次，确保不会「字段名对了但判据错」
  assert.equal(isSuccessfulFinish('{"ok":true,"finished":true,"summary":""}'), true,
    '后端真实成功形状必须被判为成功结束')
  // 目标侧的同一形状（goal::execute_finish）也必须是成功结束，否则目标结论卡不渲染
  assert.equal(isSuccessfulFinish(JSON.stringify({ ok: true, finished: true, goal: true, report: 'x' })), true,
    'finish_goal 的成功形状必须被判为成功结束')
  // 参数校验失败形状（只有 ok:false）必须**不**算成功 —— 否则空卡会把「没收尾」装成结论
  assert.equal(isSuccessfulFinish('{"ok":false,"error":"summary 必须是字符串"}'), false)
})

t('后端两个 finish 工具的字段名与前端判据一致（改名即红）', () => {
  // `agent/mod.rs::last_finish_summary` 是后端侧的同一判据（读 finished 与 ok 两个字段）。
  const AGENT_RS = readFileSync(new URL('../../crates/app/src/agent/mod.rs', import.meta.url), 'utf8')
  const at = AGENT_RS.indexOf('fn last_finish_summary')
  assert.ok(at >= 0, '没找到 last_finish_summary —— 后端改名了，先修这条守卫')
  const body = AGENT_RS.slice(at, at + 2000)
  for (const field of ['finished', 'ok', 'summary']) {
    assert.ok(body.includes(`"${field}"`),
      `后端 last_finish_summary 不再读 "${field}"：前端 isSuccessfulFinish 的判据需要同步`)
  }
})

t('只有 ok 与 finished 双真才算成功结束', () => {
  assert.equal(isSuccessfulFinish('{"ok":true,"finished":true,"summary":"x"}'), true)
  assert.equal(isSuccessfulFinish({ ok: true, finished: true }), true)
  // 参数校验失败：不得当作结论
  assert.equal(isSuccessfulFinish('{"ok":false,"finished":true,"error":"summary 必须是字符串"}'), false)
  assert.equal(isSuccessfulFinish('{"ok":true}'), false)
  assert.equal(isSuccessfulFinish('{"ok":true,"finished":false}'), false)
})

t('带换行的 pretty JSON 能解析（persist_tool_results 会 to_string_pretty）', () => {
  const pretty = '{\n  "duration_ms": 12,\n  "finished": true,\n  "ok": true,\n  "summary": "a\\nb"\n}'
  assert.equal(isSuccessfulFinish(pretty), true)
})

t('缺失 / 非法 / 非对象一律按「非成功」处理（回落普通工具行）', () => {
  for (const v of [null, undefined, '', 'not json', '123', '[1,2]', 'null']) {
    assert.equal(isSuccessfulFinish(v), false, `${JSON.stringify(v)} 不该被认作成功结束`)
  }
})

console.log('\nfinishCard: 截断检测（结论卡「只渲染一半」的根因）')

// 为什么必须测：后端按**字符**截断 summary（finish.rs::MAX_SUMMARY_CHARS），
// 截断后 HTML 末尾标签不闭合。浏览器会照常解析、只是尾部整块消失，界面上没有任何报错——
// 用户看到的就是「结论卡渲染不完整」。组件据此显示显式提示，判据必须准。
t('标签配平的 HTML 不算截断', () => {
  assert.equal(isTruncatedHtml('<div><p>hi</p></div>'), false)
  assert.equal(isTruncatedHtml('<section><div class="fcon-h">A</div><p>x</p></section>'), false)
  assert.equal(isTruncatedHtml('<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>b</td></tr></tbody></table>'), false)
})

t('void 元素与自闭合标签不参与配平（否则每张正常卡片都会被误判）', () => {
  assert.equal(isTruncatedHtml('<p>a<br>b</p>'), false)
  assert.equal(isTruncatedHtml('<p><img src="x.png"></p>'), false)
  assert.equal(isTruncatedHtml('<hr>'), false)
  assert.equal(isTruncatedHtml('<div><br/></div>'), false)
  assert.equal(isTruncatedHtml('<span />'), false)
})

t('未闭合标签判为「结构不完整」（真截断时也是这个形状，但成因不同）', () => {
  // 注意：本函数只回答「标签是否配平」，**不**回答「是否被后端截断」。
  // 后者由 `truncatedOf` 读后端字段判定（见下方那一组用例）。
  // 早期标题写作「判为截断」，导致组件把两者混用、把 3.4KB 的正常卡片
  // 说成「超过后端长度上限」——2026-10-21 实测修掉。
  assert.equal(isTruncatedHtml('<div><p>hi'), true)
  assert.equal(isTruncatedHtml('<section><div class="fcon-h">A</div><p>截断在'), true)
  // 被截断在最典型的位置：一张 fcon-section 里刚写到一半
  assert.equal(isTruncatedHtml('<div class="fcon-section"><div class="fcon-h">关键指标</div><div class="fcon-kpis"><div class="fcon-kpi">'), true)
})

t('闭合标签错序不再单独判截断（改为只看未闭合开标签）', () => {
  // 合法 HTML：`<p>` 会被浏览器隐式闭合，模型也常省略 `<li>` 的结束标签
  assert.equal(isTruncatedHtml('<ul><li>a<li>b</ul>'), false)
  // 但「多出一个闭合标签、且没有对应开标签」不代表截断（尾部是完整的）
  assert.equal(isTruncatedHtml('<div>x</div></span>'), false)
})

// 为什么必须测这组：HTML 允许省略 `<li>`/`<p>`/`<td>` 的结束标签，模型写清单与表格时
// **就是这么写的**。若判据改成「严格按栈顶配对」，这三种正常写法全部会被误报成「已截断」
// （实测对照见 `.tmp/probe-vector.mjs` 的 strict 列）。所以隐式闭合的容错必须保留。
t('省略结束标签的合法写法不算截断（li / p / td 隐式闭合）', () => {
  assert.equal(isTruncatedHtml('<ul class="fcon-list"><li class="fcon-li">A<li class="fcon-li">B</ul>'), false)
  assert.equal(isTruncatedHtml('<div class="fcon-section"><p>一句<div class="fcon-h">标题</div></div>'), false)
  assert.equal(isTruncatedHtml('<table><tr><td>a<td>b</table>'), false)
})

// 反向约束：隐式闭合的容错**不得**吃掉 raw-text 元素——`</pre>` 漏写时，
// `lastIndexOf('div')` 会把 `[div, pre]` 里的 pre 一并弹掉、把损坏的卡片判成正常。
t('隐式闭合不得吞掉未闭合的 raw-text 元素', () => {
  assert.equal(isTruncatedHtml('<div><pre>a < b</div>'), true)
  assert.equal(isTruncatedHtml('<div><code>x</div>'), true)
})

// 为什么必须测这条（2026-10-08 真实浏览器实测抓到，Node 单测当时漏了）：
// 正文里**提及** `<style>` / `<script>` 是高频写法（禁词清单），它们会被当成开标签压栈，
// 而紧接着的 `</p>` / `</div>` 的 `lastIndexOf` 之后恰好坐着这两项 —— 保护就把
// **合法的闭合标签**也拦了，栈永远清不掉 → 一张完全配平的卡片被判「已截断」。
// 修法：只有真的开了块级内容的 pre/code 才拦；script/style 若没有对应闭合标签（只是被提及）不拦。
t('正文里提及 style / script 标签名不得拦下合法闭合（曾把它误报为截断）', () => {
  assert.equal(isTruncatedHtml('<p>不要写 <style> / <script></p>'), false)
  assert.equal(isTruncatedHtml('<div class="fcon-note">禁止 <style> 与 <script>，也不要用 position</div>'), false)
  // 真的开了块级 style 仍须能正常闭合
  assert.equal(isTruncatedHtml('<div><style>a{b:c}</style></div>'), false)
  // 真块级 style 后面的 div 漏写时仍必须报
  assert.equal(isTruncatedHtml('<div><style>a{b:c}</style>'), true)
})

// 注：`<div><style>a{b:c}</div>`（style 自身漏闭）与「正文里提及 <style>」在文本上无法区分，
// 而 <style> 在本应用里是被禁用的标签（DOMPurify 会剥掉、description 明确禁止），
// 实际出现的是「提及」而非「真开块」——因此判据选择不报后者。此处记下这个有意的取舍，
// 避免后人把它当缺陷“修”成误报。

t('空值与无标签文本不算截断（纯文本走 Markdown 兜底）', () => {
  assert.equal(isTruncatedHtml(''), false)
  assert.equal(isTruncatedHtml(null), false)
  assert.equal(isTruncatedHtml(undefined), false)
  assert.equal(isTruncatedHtml('就是一段纯文本，没有标签'), false)
})

// 为什么必须测这组：结论卡的正文里带尖括号是**正常**写法——模型写 Java 泛型（`Vec<String>`）、
// 写禁词清单（`<style>` / `<script>`）、写命令与比较表达式（`<pre>a<b</pre>`）。
// 旧实现把这些里的 `<String>` / `<b` 当成开标签，导致**完整配平的正常卡片被判「已截断」**
// （2026-10-08 真实交付现场复现）。这是「护栏误报」，会让用户
// 以为结论坏掉了。
t('正文里的泛型与比较表达式不算截断（旧实现误报的两例）', () => {
  assert.equal(isTruncatedHtml('<p>用 Vec&lt;String&gt; 即可</p>'), false)
  assert.equal(isTruncatedHtml('<div class="fcon-note">不要写 &lt;style&gt; / &lt;script&gt; / &lt;link&gt;</div>'), false)
  assert.equal(isTruncatedHtml('<pre>if (a&lt;b) { x }</pre>'), false)
  // 误报的真实模样：栈里多出一个伪标签，末尾只有一个合法结束标签
  assert.equal(isTruncatedHtml('<div><code>cargo test -p app --bins</code></div>'), false)
})

t('raw-text 元素（pre/code）的内容整段跳过，不参与配平', () => {
  // 未转义的尖括号在 pre/code 里是字面文本（且 `<` 一律不是标签开始）
  assert.equal(isTruncatedHtml('<pre>a < b</pre>'), false)
  assert.equal(isTruncatedHtml('<code>Vec<String></code>'), false)
  assert.equal(isTruncatedHtml('<pre>echo "<div>"</pre>'), false)
  // 但 pre 自己没闭合，仍必须判为不完整
  assert.equal(isTruncatedHtml('<div><pre>a < b</div>'), true)
})

t('后端两个 finish 工具都产出 truncated 字段（前端判据的跨语言契约）', () => {
  // 为什么需要这条：`truncated` 是前端「已截断」提示的**唯一**依据（见 `truncatedOf`）。
  // 后端若把它改名或漏在某一路径上，前端会静默退回「未截断」——症状是
  // 「真被砍了尾部却只说『标签未闭合、内容未丢失』」，比误报更难发现。
  // 做法与上面 `ok`/`finished` 的守卫同源：解析 Rust 源码，不靠人工同步。
  assert.match(
    FINISH_RS,
    /"truncated":\s*parsed\.truncated/,
    'finish.rs::execute 的成功返回必须带 truncated 字段',
  )
  const GOAL_RS = readFileSync(new URL('../../crates/app/src/goal/mod.rs', import.meta.url), 'utf8')
  assert.match(
    GOAL_RS,
    /"truncated":\s*report\.truncated/,
    'goal::execute_finish 的成功返回必须带 truncated 字段',
  )
  // 两个工具共用同一套规范化/截断实现：`parse_report` 必须经 finish 模块，不得各写一份。
  assert.match(
    GOAL_RS,
    /crate::finish::normalize_body_html/,
    'goal::parse_report 必须复用 finish 的规范化与截断实现（否则两份报告的上限会漂移）',
  )
})

t('正文里写 `</div>` 举例不算截断（多余的闭合标签）', () => {
  assert.equal(isTruncatedHtml('<div>举例：</div></p>'), false)
  // 真正被字符切掉尾部的形状仍必须红
  assert.equal(isTruncatedHtml('<div><p>x'), true)
  assert.equal(isTruncatedHtml('<div class="fcon-section"><p>写到一半'), true)
})

console.log('\nfinishCard: 「真被截断」与「模型少写结束标签」必须是两条判据')

// 为什么必须分开（2026-10-21 真实会话实测的误报，本次修的缺陷）：
// 旧实现只有一个 `isTruncatedHtml` 布尔值，而组件把它的 true 一律渲染成
// 「摘要超过后端长度上限，尾部内容已被截断」。实测 5 张 3.3~3.6KB 的卡片
// （后端上限 8000，远未触发）全部命中该布尔值，于是每一张都被说成「超过上限」。
//
// 两者是**独立成因**：
//   - 真截断：后端按 MAX_SUMMARY_CHARS 砍了尾部 → 内容确实少了；
//   - 标签不闭合：模型少写结束标签 → 内容一个字都没丢，浏览器容错补全。
// 实测取证：对那 5 份真实 summary 跑 marked.parse，正文逐字比对 4 份全部 lost=0。
//
// 判据分工（唯一实现）：
//   `truncatedOf(result)` 读后端给的 `truncated` 字段 —— 「内容少了」的权威事实；
//   `isTruncatedHtml(body)` 只看标签配平 —— 「结构不完整」的可观测事实。
// 组件据两者组合出三种提示，**不得**用后者去断言前者。
t('truncatedOf 只认后端给的 truncated 字段（不在前端猜上限）', () => {
  // 后端真实成功形状（finish::execute）里的两种取值
  assert.equal(truncatedOf(JSON.stringify({ ok: true, finished: true, summary: 'x', truncated: false })), false)
  assert.equal(truncatedOf(JSON.stringify({ ok: true, finished: true, summary: 'x', truncated: true })), true)
  // finish_goal 的同源字段（goal::execute_finish）
  assert.equal(truncatedOf(JSON.stringify({ ok: true, finished: true, goal: true, report: 'x', truncated: true })), true)
})

t('truncatedOf 对缺失/异常形状一律 false（旧记录按未截断处理）', () => {
  // 旧记录没有这个键：按未截断处理是安全的一侧——它们的正文本来就完整，
  // 且「标签未闭合」另有独立提示兜底，不会变成「什么都不提示」。
  for (const v of [
    JSON.stringify({ ok: true, finished: true, summary: 'x' }),
    JSON.stringify({ ok: true, finished: true, summary: 'x', truncated: 'yes' }),
    JSON.stringify({ ok: true, finished: true, summary: 'x', truncated: 1 }),
    null, undefined, '', 'not json', '{"ok":true,"finished"',
  ]) {
    assert.equal(truncatedOf(v), false, `${JSON.stringify(v)} 不该被认作已截断`)
  }
})

t('标签不闭合但未超限：判为「结构不完整」而不是「被截断」', () => {
  // 真实缺陷的形状：32 个 <div> 只关了 30 个，长度 3454 字符（上限 8000）
  const real = '<div class="fcon-section"><div class="fcon-h">结论</div><p>正文</p></div></p>'
    + '<div class="fcon-section"><div class="fcon-h">删了什么</div><table><tr><td>x</td></tr></table>'
  assert.equal(isTruncatedHtml(real), true, '结构确实不完整')
  // 但后端说没截断 → 前端不得声称「超过长度上限」
  assert.equal(truncatedOf(JSON.stringify({ ok: true, finished: true, summary: real, truncated: false })), false)
})

t('空值与无标签文本不算截断（纯文本走 Markdown 兜底）', () => {
  assert.equal(isTruncatedHtml(''), false)
  assert.equal(isTruncatedHtml(null), false)
  assert.equal(isTruncatedHtml(undefined), false)
  assert.equal(isTruncatedHtml('就是一段纯文本，没有标签'), false)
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

t('形态1：收尾正文隔着空 tool 块也算（tool 块 crossedTool 但正文在它之前）', () => {
  // 正文直接紧邻 finish → 收
  const s = findCollapsibleLiveTextIndexes([tblock('结论正文'), toolblock('finish_task', OK_RESULT)])
  assert.deepStrictEqual([...s], [0])
})

t('形态3：隔着工具块的正文不折叠（与 DB 路径同一条 conservative 规则）', () => {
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

t('相邻多段正文都折叠（与 DB 路径一致）', () => {
  const s = findCollapsibleLiveTextIndexes([
    tblock('第一段'), tblock('第二段'), toolblock('finish_task', OK_RESULT),
  ])
  assert.deepStrictEqual([...s].sort(), [0, 1])
})

t('失败的 finish 不触发折叠（与 isSuccessfulFinish 同口径）', () => {
  const bad = JSON.stringify({ ok: false, finished: true, error: 'x' })
  const s = findCollapsibleLiveTextIndexes([tblock('正文'), toolblock('finish_task', bad)])
  assert.equal(s.size, 0)
})

t('没有 finish 时不折叠任何文本块', () => {
  const s = findCollapsibleLiveTextIndexes([tblock('甲'), tblock('乙')])
  assert.equal(s.size, 0)
})

t('多轮收尾：每轮各自的文本块都折叠（不能只看最后一次）', () => {
  const s = findCollapsibleLiveTextIndexes([
    tblock('任务一叙述'), toolblock('finish_task', OK_RESULT),
    tblock('任务二叙述'), toolblock('finish_task', OK_RESULT),
  ])
  assert.deepStrictEqual([...s].sort(), [0, 2])
})

t('空文本块与非 text 块安全', () => {
  assert.equal(findCollapsibleLiveTextIndexes(null).size, 0)
  assert.equal(findCollapsibleLiveTextIndexes(undefined).size, 0)
  assert.equal(findCollapsibleLiveTextIndexes([]).size, 0)
  // 空正文的 text 块不计入
  const s = findCollapsibleLiveTextIndexes([tblock('   '), toolblock('finish_task', OK_RESULT)])
  assert.equal(s.size, 0)
})

// ── 结论卡工具表（`finish_task` 与 `finish_goal` 走同一套逻辑）───────────────────
// 背景（实测取证，2026-10-09）：目标收尾调 `finish_goal(report)`，后端把 report 另落一条
// assistant 消息；前端若只认 `finish_task`，report 就「卡片 + 气泡」渲染两遍
// （实测 7538 字报告两遍）。本组用例钉住「工具 → 正文字段」这张唯一取值表。
t('结论卡工具表：finish_task→summary、finish_goal→report', () => {
  assert.deepEqual(CONCLUSION_TOOLS, { finish_task: 'summary', [GOAL_TOOL]: 'report' })
  assert.equal(isConclusionTool('finish_task'), true)
  assert.equal(isConclusionTool('finish_goal'), true)
  // 非结论卡工具不得被当成结论卡（否则普通工具行会被误折叠/误藏）
  for (const t of ['run_command', 'read_file', 'finish', 'finishGoal', '', null, undefined]) {
    assert.equal(isConclusionTool(t), false)
  }
})

t('conclusionBodyOf：按工具取正文字段并剥壳 trim，字段不得串台', () => {
  const S = '<div class="fcon-section"><h3 class="fcon-h">结论</h3></div>'
  // finish_task 只认 summary
  assert.equal(conclusionBodyOf('finish_task', JSON.stringify({ ok: true, summary: S })), S)
  // finish_goal 只认 report
  assert.equal(conclusionBodyOf(GOAL_TOOL, JSON.stringify({ ok: true, report: S })), S)
  // 串台保护：finish_task 带 report 不算正文、finish_goal 带 summary 不算正文
  assert.equal(conclusionBodyOf('finish_task', JSON.stringify({ ok: true, report: S })), '')
  assert.equal(conclusionBodyOf(GOAL_TOOL, JSON.stringify({ ok: true, summary: S })), '')
  // 围栏剥壳同口径（结论卡渲染的就是剥壳后那一段）
  assert.equal(conclusionBodyOf('finish_task', JSON.stringify({ summary: '```html\n' + S + '\n```' })), S)
  // 非结论卡工具 / 结果不可解析 / 无正文字段 → 空串（调用方据此「一条都不藏」）
  assert.equal(conclusionBodyOf('run_command', JSON.stringify({ report: S })), '')
  assert.equal(conclusionBodyOf('finish_task', '{"ok":true'), '')
  assert.equal(conclusionBodyOf('finish_task', null), '')
  assert.equal(conclusionBodyOf('finish_task', JSON.stringify({ ok: true })), '')
  assert.equal(conclusionBodyOf('finish_task', JSON.stringify({ ok: true, summary: '' })), '')
})

t('finish_goal 的收尾文本块同样折叠（与 finish_task 同一判据）', () => {
  const goalRes = JSON.stringify({ ok: true, finished: true, goal: true, report: '<div>x</div>' })
  // 反向对照：把 `findCollapsibleLiveTextIndexes` 的 `isConclusionTool(...)` 改回
  // `!== 'finish_task'`，本用例立刻红（目标轮的过场正文不再折叠）。
  const s = findCollapsibleLiveTextIndexes([tblock('目标过程叙述'), toolblock(GOAL_TOOL, goalRes)])
  assert.deepStrictEqual([...s], [0])
})

await runCases(cases)
