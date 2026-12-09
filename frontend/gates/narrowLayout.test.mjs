// 门禁：**宽度与高度传导**的静态不变量（不启浏览器，读 CSS 原文）。
//
// 为什么这一类必须静态钉住：它们的失效形态全部是**静默**的——
// 没有横向滚动条、`document.scrollWidth` 不超标、页面上看不出任何异常，
// 只是某一块的右端永远够不到、或者「保存」按钮永远在折叠线以下。
// 本项目历史上在同一处踩过四次（`.bar-hint` 被压成 12px 竖条、`.model-head` 右端被裁
// 40px、`.undo-bar` 撑到 726px、设置弹窗高度抖 300px），每次都只有人眼能发现。
// （`.undo-bar` / `.f-undo` 属任务级撤销子系统，已于 2026-11-21 整份删除；此处留着它
// 作为「为什么这条判据必须存在」的历史证据，别当成现状去源码里找那个选择器。）
//
// 覆盖三条轴：
// ① **设置弹窗的三段式**（头 / 唯一滚动区 / 常驻底）：任一条声明缺失都会让它退化成
//    「整块滚动、动作条在视口外」或「高度跟着内容跳」；
// ② **窄屏的横向条**：`width: auto` 与 `grid-auto-flow: column` 必须成对（漏一条会
//    循环放大到 1484px，末项跑到屏幕左侧）；
// ③ **行内多按钮/多徽标的行必须允许换行**：不可收缩项之和在窄屏上超过整行宽。
//
// 判据取向：只查**必须存在**的声明（缺即红），不查具体取值（取值会随设计调整而漂移，
// 锁死会让门禁变成一碰就红的脆弱断言）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { FEATURE_PIECES, readFeatureCssStripped } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))

/**
 * 剥掉 CSS 注释再判。
 *
 * **不给这一步就会出假绿**（本轮反向对照实测）：规则注释里写了
 * `` `.f-set__nav-item { width: auto }` `` 作为示范，于是「窄屏项配了 width: auto」
 * 的判据靠**注释文本**就通过了——把真声明删掉，门禁照旧全绿。
 * 这是本仓记过的「断言扫错了语料」形态的又一个实例。
 */
function stripCssComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '')
}

const FEATURES = readFeatureCssStripped()
const UI = stripCssComments(readFileSync(join(ROOT, 'src/ui/ui.css'), 'utf8'))
const BASE = stripCssComments(readFileSync(join(ROOT, 'src/styles/base.css'), 'utf8'))
const APP = stripCssComments(readFileSync(join(ROOT, 'src/app/app.css'), 'utf8'))

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取一条规则（**含** `@media` 里的同名规则时取第一个匹配）。 */
function block(css, selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`${esc}\\s*\\{([^}]*)\\}`).exec(css)
  assert.ok(m, `找不到规则 ${selector} { … }`)
  return m[1]
}

/** 取某个 `@media` 块里的正文（条件 + 花括号配平）。 */
function mediaBody(css, cond) {
  const at = css.indexOf(`@media ${cond}`)
  assert.ok(at >= 0, `找不到 @media ${cond}`)
  const open = css.indexOf('{', at)
  let depth = 0
  for (let i = open; i < css.length; i++) {
    if (css[i] === '{') depth++
    else if (css[i] === '}') {
      depth--
      if (depth === 0) return css.slice(open + 1, i)
    }
  }
  throw new Error(`@media ${cond} 的块没有配平`)
}

/**
 * 剥掉**所有** `@media` 块，只留顶层规则。
 *
 * 为什么需要（2026-11 实测踩到）：`block()` 取的是**第一个**匹配，而窄屏
 * `@media (max-width: 720px)` 块在本文件里**排在桌面规则之前**（2950 vs 3553 行）。
 * 于是「断言 `.f-set__purpose` 是桌面栅格」时拿到的是窄屏那条单列规则——
 * 判据名不副实，而且反向对照（把桌面改回 flex）**不会变红**。
 * 断言「桌面形态」时必须先剥掉媒体查询。
 */
function withoutMedia(css) {
  let out = ''
  let i = 0
  while (i < css.length) {
    const at = css.indexOf('@media', i)
    if (at < 0) {
      out += css.slice(i)
      break
    }
    out += css.slice(i, at)
    const open = css.indexOf('{', at)
    if (open < 0) break
    let depth = 0
    let j = open
    for (; j < css.length; j++) {
      if (css[j] === '{') depth++
      else if (css[j] === '}') {
        depth--
        if (depth === 0) break
      }
    }
    i = j + 1
  }
  return out
}

const has = (body, re) => re.test(body)

// ---------------------------------------------------------------------------
// ① 设置弹窗的三段式高度传导
// ---------------------------------------------------------------------------

t('① 大弹窗有**固定高度**（不是只有 max-height），否则切分区时高度跟着内容跳', () => {
  const xl = block(UI, '.u-modal--xl')
  // 历史读数：只写 max-height 时两个分区从 814 掉到 514（抖动 300px）
  assert.ok(
    has(xl, /(?:^|[;{\s])height:\s*[^;]+/),
    '.u-modal--xl 必须写死 height（只写 max-height 会让弹窗高度跟着内容变）',
  )
})

t('①′ 弹窗正文是**唯一滚动区**（min-height:0 + overflow:auto），底栏常驻', () => {
  const body = block(UI, '.u-modal__body')
  assert.ok(has(body, /min-height:\s*0/), '.u-modal__body 必须 min-height: 0（flex 子项默认 auto 会被内容撑高）')
  assert.ok(has(body, /overflow:\s*auto/), '.u-modal__body 必须自己滚')
  const foot = block(UI, '.u-modal__foot')
  assert.ok(has(foot, /flex:\s*none/), '.u-modal__foot 必须 flex: none（否则它跟着正文滚出视口）')
  const modal = block(UI, '.u-modal')
  assert.ok(has(modal, /min-height:\s*0/), '.u-modal 也要 min-height: 0（否则内部滚不起来）')
})

t('①″ 设置弹窗内部两层（布局 / 右栏）都必须 min-height:0，否则正文滚不动', () => {
  for (const sel of ['.f-set__layout', '.f-set__main', '.f-set__body']) {
    const b = block(FEATURES, sel)
    assert.ok(has(b, /min-height:\s*0/), `${sel} 缺 min-height: 0（整页溢出会被静默裁掉）`)
  }
  assert.ok(has(block(FEATURES, '.f-set__body'), /overflow:\s*auto/), '.f-set__body 必须是正文的滚动区')
})

// ---------------------------------------------------------------------------
// ② 窄屏横向条：两句必须成对
// ---------------------------------------------------------------------------

t('② 窄屏把左栏搬成横向条时，`width: auto` 与 `grid-auto-flow: column` 必须成对', () => {
  const narrow = mediaBody(FEATURES, '(max-width: 900px)')
  assert.ok(
    has(narrow, /\.f-set__nav\s*\{[^}]*grid-auto-flow:\s*column/),
    '窄屏导航必须改成横向流（grid-auto-flow: column）',
  )
  assert.ok(
    has(narrow, /\.f-set__nav-item\s*\{[^}]*width:\s*auto/),
    '窄屏导航项必须显式 width: auto —— 桌面的 width: 100% 在横向条里会让项宽与内容' +
      '互相决定、循环放大（实测 scrollWidth 膨胀到 1484px，末项跑到屏幕左侧 -269px）',
  )
  // 标签必须能完整显示：`overflow: hidden` 在横向条里会把标签吃成省略号（实测宽度塌到 0）
  assert.ok(
    has(narrow, /\.f-set__nav-label\s*\{[^}]*overflow:\s*visible/),
    '窄屏标签必须恢复 overflow: visible（否则被省略号吃掉）',
  )
})

t('②′ 窄屏导航必须可横滚（末项够得到）', () => {
  const narrow = mediaBody(FEATURES, '(max-width: 900px)')
  assert.ok(
    has(narrow, /\.f-set__nav\s*\{[^}]*overflow-x:\s*auto/),
    '窄屏导航必须 overflow-x: auto（否则末项被裁在屏幕外，回滚也回不来）',
  )
})

// ---------------------------------------------------------------------------
// ③ 行内多按钮/多徽标的行必须允许换行（所有宽度，不只在窄屏断点）
// ---------------------------------------------------------------------------

t('③ 多按钮行必须在**所有宽度**允许换行（只在窄屏断点加 flex-wrap 会留下静默溢出档）', () => {
  // 注意：多个选择器共用同一块声明（`.f-set__card-head, .f-set__model-main { …）`），
  // 所以这里按**选择器列表**匹配，而不是要求单独一块。
  const rows = [
    ['.f-set__card-head', /\.f-set__card-head[^{}]*\{[^}]*flex-wrap:\s*wrap/],
    ['.f-set__model-main', /\.f-set__model-main[^{}]*\{[^}]*flex-wrap:\s*wrap/],
    // `.f-set__purpose` **不在本表**（2026-11 改版）：用途行从「一行 flex 挤四段」
    // 改成了按列对齐的栅格，`flex-wrap` 在 grid 上无效——留着这条断言会变成永远红的
    // 噪声，或者迫使人把 grid 改回 flex（那正是本次要修的对不齐）。
    // 它的溢出防线换成 ③″：栅格列必须能在窄屏收成单列。判据没被放宽，只是跟着实现换了一条。
    // 端点行的副标题（协议 · 主机 · 上游 id）：三段加起来在 390px 下超过整行，
    // 不换行会把最右端的 Model ID 推出容器——而它恰恰最需要完整可读。
    ['.f-set__model-sub', /\.f-set__model-sub\s*\{[^}]*flex-wrap:\s*wrap/],
    ['.f-set__sec-head', /\.f-set__sec-head\s*\{[^}]*flex-wrap:\s*wrap/],
    ['.f-set__head', /\.f-set__head\s*\{[^}]*flex-wrap:\s*wrap/],
    ['.f-set__foot', /\.f-set__foot\s*\{[^}]*flex-wrap:\s*wrap/],
    // 待执行队列的头部（「N 条待执行」+ 提示语）与行尾三按钮行：窄屏上两者都会超出
    // 320px。`.f-queue__head` 已带 `flex-wrap`，`.f-queue__item` 靠 `flex: none` 的
    // 按钮列 + 可收缩的正文，判据在 ⑥′ 与 ⑨ 里各有一半。
    ['.f-queue__head', /\.f-queue__head\s*\{[^}]*flex-wrap:\s*wrap/],
  ]
  const bad = rows.filter(([, re]) => !re.test(FEATURES)).map(([sel]) => sel)
  assert.deepEqual(
    bad,
    [],
    `这些多按钮行没有 flex-wrap: wrap：${bad.join(', ')}\n` +
      '历史事故：.model-head 在 390px 屏上整行需要 430px，右端 40px（「删除」的右半截）被静默裁掉，' +
      '而 901px 是全绿的——这类溢出只在更窄处暴露',
  )
})

t('③′ 分区内的两列栅格必须夹住 100%，否则窄屏上 260px 下限会溢出', () => {
  const b = block(FEATURES, '.f-set__grid')
  // 不拿嵌套括号写正则（那层 `min(…)` 里的括号让正则很容易写错、变成永真判据）：
  // 直接查两个片段同时在场，并把整行原文一起打出来。
  assert.ok(
    b.includes('repeat(auto-fit') && b.includes('100%'),
    `.f-set__grid 的列定义必须是 minmax(min(var(--f-set-grid-min), 100%), 1fr)（夹住 100% 才能窄屏堆叠）。` +
      `实际：${b.replace(/\s+/g, ' ').trim()}`,
  )
})

t('③″ 用途表是**一套共享列定义**，且窄屏必须收成单列（否则四段的下限把状态徽标推出容器）', () => {
  /*
   * 本节守的是「行与行对齐」这件事，它由**两个互相依赖的决定**构成：
   *
   * ① 列定义只允许有一份，且挂在外层 `.f-set__purposes` 上。每行各自成栅格时，
   *    `auto`/`fr` 列按**该行自己的内容**算宽——实测两行分别得到 290/451/387/22 与
   *    另一组不同值，「绑定」下拉的左右缘逐行不同。这就是操作者报的「不对称」。
   * ② 每行必须 `display: contents`，让四个单元格直接参与外层那套列。
   *    若改回 `display: grid`，行会重新长出自己的一套列，#1 立刻失效——
   *    而只查 `.f-set__purposes` 有 `grid-template-columns` 是查不出来的
   *    （反向对照：把 `.f-set__purpose` 改成 `display: grid` 必须变红）。
   *
   * 窄屏另有两条（`grid` 不会像 `flex-wrap` 那样自己换行，四列下限在 390px 下溢出）：
   * 外层收成 `minmax(0, 1fr)`，表头隐藏（单列下「列」已不存在）。
   *
   * **必须用 `withoutMedia` 取桌面形态**：窄屏块在本文件里排在桌面规则之前时，
   * `block()` 取第一个匹配会拿到窄屏那条，判据名不副实。
   */
  const deskCss = withoutMedia(FEATURES)
  const table = block(deskCss, '.f-set__purposes')
  assert.ok(
    has(table, /display:\s*grid/),
    `.f-set__purposes 必须是 grid（列定义挂在这一层）。实际：${table.replace(/\s+/g, ' ').trim()}`,
  )
  assert.ok(
    has(table, /grid-template-columns:\s*minmax/),
    `.f-set__purposes 必须有多列定义。实际：${table.replace(/\s+/g, ' ').trim()}`,
  )
  const row = block(deskCss, '.f-set__purpose')
  assert.ok(
    has(row, /display:\s*contents/),
    `.f-set__purpose 必须是 display: contents（否则每行长出自己的列，#1 的对齐立刻失效）。` +
      `实际：${row.replace(/\s+/g, ' ').trim()}`,
  )

  const narrow = mediaBody(FEATURES, '(max-width: 720px)')
  const tableNarrow = /\.f-set__purposes\s*\{([^}]*)\}/.exec(narrow)
  assert.ok(tableNarrow, '找不到 @media (max-width: 720px) 里的 .f-set__purposes 规则——窄屏会横向溢出')
  assert.ok(
    has(tableNarrow[1], /grid-template-columns:\s*minmax\(0,\s*1fr\)/),
    `窄屏的用途表必须收成单列（minmax(0, 1fr)）：${tableNarrow[1].replace(/\s+/g, ' ').trim()}`,
  )
  // 表头在单列形态下与内容对不上：留着会让人以为「用途」这一列是空的
  assert.ok(
    /\.f-set__purpose--head\s*\{[^}]*display:\s*none/.test(narrow),
    '窄屏必须隐藏用途表头（单列下它只会误导：表头四段与内容一一对应已不成立）',
  )
  /*
   * **窄屏规则必须排在桌面规则之后**（2026-11 实测抓到的真实缺陷，静态判据当时是绿的）。
   *
   * 两条规则特异性相同，而**媒体查询不加特异性**：窄屏规则写在前面时，后面的桌面
   * `grid-template-columns` 会把它整条覆盖掉——窄屏从未收列。实测表现是 390px 下
   * `.f-set__body` 的 `scrollWidth 406 / clientWidth 340`，最右端的「跟随」徽标被顶出
   * 容器 66px，而 `overflow: auto` 会静默裁掉它、**不产生滚动条**。
   *
   * 反向对照：把 720px 块搬回桌面规则之前 → 本用例红（已实测）。
   */
  const desktopAt = deskCss.indexOf('.f-set__purposes {')
  const narrowAt = FEATURES.indexOf('@media (max-width: 720px)')
  assert.ok(
    desktopAt >= 0 && narrowAt >= 0 && narrowAt > desktopAt,
    `@media (max-width: 720px) 必须排在 .f-set__purposes 桌面规则**之后**（媒体查询不加特异性，` +
      `写在前面会被桌面规则覆盖：desktop=${desktopAt} narrow=${narrowAt}）。` +
      '实测后果：390px 下用途表不收列，最右端徽标被 overflow 静默裁掉。',
  )
})

// ---------------------------------------------------------------------------
// ④ 提示条：与输入区同列同宽，绝不绝对定位铺底
// ---------------------------------------------------------------------------
t('④ 提示条宽度口径与输入区同源，且不得 position:absolute', () => {
  const b = block(FEATURES, '.f-notice')
  assert.ok(has(b, /width:\s*100%/), '.f-notice 必须 width: 100%（单写 margin:auto 会按内容定宽）')
  assert.ok(
    has(b, /max-width:\s*var\(--read-width\)/),
    '.f-notice 的 max-width 必须与输入区同源（--read-width）',
  )
  assert.ok(!has(b, /position:\s*absolute/), '.f-notice 不得绝对定位（旧实现铺底盖住输入区）')
})

t('④′ 提示条正文可选中复制且自身限高', () => {
  const b = block(FEATURES, '.f-notice__text')
  assert.ok(has(b, /user-select:\s*text/), '.f-notice__text 必须可选中（否则复制错误文案时会关掉提示）')
  assert.ok(has(b, /max-height:/), '.f-notice__text 必须限高（长错误不许吃掉半个屏幕）')
})

// ---------------------------------------------------------------------------
// ④″ 「↓ 跳到最新」：不得浮在正文上（它出现的时刻恰恰是「有内容你看不到」）
// ---------------------------------------------------------------------------

t('④″ 「↓ 跳到最新」按钮必须在流内，不得绝对定位遮正文', () => {
  const b = block(FEATURES, '.f-thread__jump')
  // 真实事故（2026-10-31 操作者截图报「滚动重叠」）：旧实现
  // `position: absolute; left: 50%; bottom: 72px` 压住了一行工具行文字——
  // 实测相交 76×7px，`elementsFromPoint` 确认胶囊是**最上层**。
  // 而**改成靠右也躲不开**：`--read-width` 是 `100%`，每一行都铺满宽度，
  // 屏幕上不存在「右侧空白带」可钻。所以它必须先流内（`position: static`）。
  //
  // 判据分两条，缺一条都能静默退回旧形态：
  assert.ok(!has(b, /position:\s*absolute/), '.f-thread__jump 不得绝对定位（实测压住工具行文字）')
  assert.ok(!has(b, /position:\s*fixed/), '.f-thread__jump 不得 fixed（会跟到输入区上方）')
  // 反向：不是「随便加个 position: relative 就算过」——流内占位的证据是它不脱离排版，
  // 也不需要 left/transform 去定位。写了这些就说明仍是浮层思路，当场红。
  assert.ok(!has(b, /\bleft:/), '.f-thread__jump 不应有 left 定位（浮层残留）')
  assert.ok(!has(b, /translateX/), '.f-thread__jump 不应靠 transform 居中（浮层残留）')
})

// ---------------------------------------------------------------------------
// ④″′ 主区不得被内部长内容撑宽（2026-11 真实缺陷：右栏看起来「遮住」正文）
// ---------------------------------------------------------------------------

t('④″′ 网格容器必须显式夹住列（只写 rows 时隐式 auto 轨会被 min-content 撑开）', () => {
  /*
   * 真实缺陷（2026-11，操作者报「右侧状态面板覆盖主聊天流内容」）：
   *
   * 队列里有一条 767 字符的指令，`.f-queue__text` 当时是 `white-space: nowrap`，
   * 于是它占宽 6567px（`scrollWidth == clientWidth`，省略号根本没生效），
   * 一路把 `.app__main` 的**隐式**栅格列从 680px 顶到 **6672px** ——
   * 主区横向伸到右栏底下，正文与工具行看起来像被右栏浮层盖住。
   *
   * 关键：那一刻 `document.documentElement.scrollWidth == innerWidth`（整页不横滚），
   * 因为父级 `.app__body` 的 `minmax(0,1fr)` 把轨道夹住了——溢出是在 `.app__main`
   * **内部**被裁掉的。所以拿「整页不横滚」或「`box.scrollWidth`」做判据都会假绿：
   * 当时 `ui-polish-check` 的 `composer.scrollWidth > clientWidth` 就是绿的。
   *
   * 判据只能落在「网格容器是否显式声明了列」。`min-width: 0` 拦不住这条路径
   * （它约束本元素的盒子，不参与网格轨道的尺寸计算），所以必须查 `grid-template-columns`。
   */
  const grids = [
    ['app.css 的 .app__main', APP, '.app__main'],
    ['feature 树 的 .f-thread', FEATURES, '.f-thread'],
    ['feature 树 的 .f-composer', FEATURES, '.f-composer'],
    ['feature 树 的 .f-queue', FEATURES, '.f-queue'],
    ['feature 树 的 .f-queue__list', FEATURES, '.f-queue__list'],
  ]
  const bad = []
  for (const [name, css, sel] of grids) {
    const b = block(css, sel)
    const m = /grid-template-columns:([^;]+)/.exec(b)
    if (!m) {
      bad.push(`${name} 缺 grid-template-columns`)
      continue
    }
    // 必须真的夹住：`minmax(0, …)` / `min(…)` 任一种都行，`auto` / `max-content` / `1fr` 不行
    if (!/minmax\(\s*0\s*,/.test(m[1])) bad.push(`${name} 的列未被夹住：${m[1].trim()}`)
  }
  assert.deepEqual(
    bad,
    [],
    `这些网格容器没有显式夹住列：\n  ${bad.join('\n  ')}\n` +
      '历史读数：一条 767 字符的排队指令把 .app__main 的隐式列从 680px 顶到 6672px，' +
      '主区伸到右栏底下、正文看起来被「浮层」遮住。而 min-width: 0 救不了（它不管轨道尺寸），' +
      '整页也不横滚（父级已夹住，溢出在 .app__main 内部被静默裁掉）。',
  )
})

t('④″″ 排队 / 回执类长文本必须折行，不得 nowrap+ellipsis（它会撑宽父级而不是被截断）', () => {
  /*
   * 反向对照：注掉 `.f-queue__text` 的 `white-space: normal`（改回 `nowrap`）
   * → 上面那条不一定红（列已夹住时 nowrap 只会溢出后被裁），但**这一条必红**。
   * 两条互补：一条守「容器不能长出去」，一条守「文字要能读全」。
   */
  const q = block(FEATURES, '.f-queue__text')
  assert.ok(
    /white-space:\s*normal/.test(q),
    '.f-queue__text 必须 white-space: normal —— nowrap 时它撑宽父级（实测 6567px）而不是被自己截断，' +
      'text-overflow: ellipsis 完全不生效',
  )
  assert.ok(
    !/text-overflow:\s*ellipsis/.test(q),
    '.f-queue__text 不得靠 text-overflow: ellipsis（同上：它撑宽父级，省略号根本没机会出现）',
  )
  assert.ok(
    /overflow-wrap:\s*anywhere/.test(q),
    '.f-queue__text 必须 overflow-wrap: anywhere —— 指令里常出现 crates/app/src/… 这种长路径',
  )
  // 折叠态是行夹，展开态必须放开行夹但仍限高（一条指令可以上万字符）
  const open = block(FEATURES, '.f-queue__text--open')
  assert.ok(/max-height:/.test(open), '.f-queue__text--open 必须限高（长指令不许吃掉整屏）')
  assert.ok(/overflow:\s*auto/.test(open), '.f-queue__text--open 必须自己滚')
  /*
   * 解除行夹必须靠 `display` 回到 `block`，**不靠** `-webkit-line-clamp: unset`。
   *
   * 反向对照实测（本条判据的第一版就是这么假绿的）：两道机制并存时，`display: block`
   * 单独就能关掉 `-webkit-line-clamp`（后者只在 `-webkit-box` 成立时生效），
   * 于是把 `-webkit-line-clamp: unset` 删掉——门禁仍然全绿。
   * 判据只认单一机制，才能被单次改动证伪。
   */
  assert.ok(
    /display:\s*block/.test(open),
    '.f-queue__text--open 必须 display: block（这是关掉 -webkit-line-clamp 的**唯一**手段：' +
      'line-clamp 只在 display:-webkit-box 时生效）',
  )
  assert.ok(
    !/-webkit-line-clamp/.test(open),
    '.f-queue__text--open 不得再写 -webkit-line-clamp（与 display: block 重复，且会让反向对照测不出东西）',
  )
})

t('⑪ 手机端（<640px）工具行必须降级为两行式，且短词列不得交给 `auto`', () => {
  /*
   * 真实缺陷（2026-11 手机实测，390×844 @DPR3）：一行五列要占
   * 10 + 52 + 8 + 35 + 8 + 96 + 8 + 66 + 8 + 46 ≈ 337px，而容器只有 357px，
   * 于是**目标列（工具名 / 路径）只剩 35px** —— 屏幕上全是 `B…` `对…` `测…`。
   * 手机上信息量最大的那一格反而变成最短的。
   *
   * 为什么断言是「短词列必须给具体长度而不是 `auto`」：
   * `.f-tool__verb` 带着 `overflow: hidden`（防字画到下一列，见 toolCardLayout ⑧），
   * 列宽给 `auto` 时溢出部分被**裁成零可见宽度**——实测屏幕上三条命令行的短词
   * 叠成一个黑团，而 `scrollWidth == clientWidth`、所有溢出探针全报绿。
   * 这一层必须钉住一个能装下四字词的长度（`4.5em`≈52px）。
   *
   * 反向对照：把 640px 块整段删掉 → 本用例红（找不到 `@media (max-width: 640px)`
   * 里的 `.f-tool__head`）；把 `--f-verb: 4.5em` 改成 `auto` → 本用例红。
   */
  const mobile = mediaBody(FEATURES, '(max-width: 640px)')
  assert.ok(
    /\.f-tool__head\s*\{[^}]*grid-template-rows:\s*auto\s+auto/.test(mobile),
    '手机端 `.f-tool__head` 必须给两行（`grid-template-rows: auto auto`），否则五列挤在一行里目标列又被压成 35px',
  )
  for (const sel of ['.f-tool__meter', '.f-tool__state']) {
    assert.ok(
      new RegExp(`${sel.replace(/\./g, '\\.')}\\s*\\{[^}]*grid-row:\\s*2`).test(mobile),
      `${sel} 在手机端必须落到底 2 行（读数/胶囊不跟工具名争第一行的宽度）`,
    )
  }
  const verbM = /--f-verb:\s*([^;]+);/.exec(mobile)
  assert.ok(verbM, '手机端的 `.f-tool` 必须重新声明 --f-verb（不得继承桌面的五列值，也不得删了事）')
  assert.doesNotMatch(
    verbM[1],
    /auto/,
    '手机端 --f-verb 不得写 auto：`.f-tool__verb` 是 overflow: hidden，' +
      'auto 列宽下文字被裁成零可见宽度（实测屏幕上叠成黑团，而所有溢出探针都是绿的）',
  )
})

// ---------------------------------------------------------------------------
// ⑤ 最低宽度兜底（整页横滚而不是继续压碎）
// ---------------------------------------------------------------------------）
// ---------------------------------------------------------------------------

t('⑤ html 与 body 都有最低宽度兜底（窄于 360px 时整页横滚，而不是继续压碎）', () => {
  /*
   * 判据接受两种写法：裸 `360px`，或 `calc(360px / var(--ui-scale, 1))`。
   *
   * 2026-12（界面缩放）为什么要后一种：`min-width` 是布局长度，`<html>` 上的 `zoom`
   * 会把它视觉放大一次——写死 360px 时 110% 档的视觉下限变成 396px，390px 视口于是
   * 永远多出 6px 横滚（线上实测 `scrollWidth=396 / clientWidth=390`）。除一次之后四档的
   * 视觉下限都还是 360px，「360 是窄屏布局的可用下限」这个语义一个字没变。
   *
   * 反向对照（已实测）：把除法去掉改回裸 `360px` → 本条**仍然绿**（两种写法都收），
   * 但 `ui-polish-check` / `dom-check` 的 390px 判据会红；把 360 改成 320 → 本条红。
   * 也就是说这条守的是「有 360 这个数」，视觉放大那件事由浏览器探针取证——
   * 静态门禁证明不了 `zoom` 的折算，只能证明兜底值在场。
   */
  for (const sel of ['html', 'body']) {
    const b = block(BASE, sel)
    assert.ok(
      has(b, /min-width:\s*(?:360px|calc\(\s*360px\s*\/\s*var\(--ui-scale)/),
      `${sel} 缺 min-width: 360px 兜底（或它的缩放折算形式）：窗口更窄时布局会被压碎，` +
        '而不是整页横滚。360px = 手机端 1080×2420 @DPR3 的 CSS 宽度，也是窄屏布局的实际可用下限',
    )
  }
  // `body { overflow: hidden }`（滚动交给内部区域）会阻止 body 自己出滚动条，
  // 所以窄屏横滚必须由 html 承担——缺这一条时超宽内容被直接裁掉且无法滚。
  assert.ok(
    has(block(BASE, 'html'), /overflow-x:\s*auto/),
    'html 缺 overflow-x: auto（body 是 overflow:hidden，整页横滚只能由 html 承担）',
  )
})

t('⑦ 会话模型选择器必须 flex:none + 限宽，不得成为可收缩项', () => {
  /*
   * 2026-11 起选择器从顶栏搬到输入区工具栏、并从原生 <select> 换成 button + 向上菜单，
   * 但这两条 CSS 约束仍成立：工具栏是 flex 行（可换行），选择器若默认 `flex: 0 1 auto`，
   * 窄屏时可能被压成竖条或与相邻按钮抢宽度。实测过：`.bar-hint` 在 901px 被压成 12px
   * 竖条、整条溢出 118px 被裁。
   *
   * 两条断言缺一不可：
   * ① `flex: none` —— 不允许被压（模型名写不清比“占得宽”严重）；
   * ② `max-width` + `nowrap` + `overflow: hidden` —— 长模型名靠自身截断而不是去抢宽度。
   * `.app__model-select` 现在是触发按钮（原先是 select），这两条约束对它同样适用。
   *
   * 反向对照：把 `.app__model` 的 `flex: none` 删掉，本用例红。
   */
  const wrap = block(APP, '.app__model')
  assert.ok(
    /flex:\s*none/.test(wrap),
    `.app__model 必须 flex: none —— 否则它在 flex 行里会成可收缩项，窄屏被压成竖条。实际：${wrap.replace(/\s+/g, ' ').trim()}`,
  )
  const sel = block(APP, '.app__model-select')
  assert.ok(
    /max-width:/.test(sel),
    '.app__model-select 必须有 max-width —— 模型名（如 deepseek-v4.1-flash）会把整行推宽',
  )
  assert.ok(
    /white-space:\s*nowrap/.test(sel) && /overflow:\s*hidden/.test(sel),
    '.app__model-select 必须 nowrap + overflow: hidden，配合 text-overflow 才能真正截断',
  )
})

t('⑦′ 会话模型菜单必须向上展开（输入区贴底，向下会被视口裁掉）', () => {
  /*
   * 2026-11 操作者要求：「这个选择器应该向上展开」。原生 <select> 的方向 CSS 管不到，
   * 故换成自定义菜单。输入区固定在屏幕底部，菜单向下弹会被裁掉，所以必须 `bottom: 100%`。
   *
   * 两条断言缺一不可：
   * ① `.app__model-menu` 有 `bottom: 100%`（锚在触发按钮上方）；
   * ② `.app__model`（定位基准）有 `position: relative`——否则 bottom:100% 相对更外层算，
   *    菜单会飘到别处（这正是「注释说向上、实际飘走」的静默失效形态）。
   *
   * 反向对照：把 `.app__model-menu` 的 `bottom: 100%` 改成 `top: 100%` → 本用例红。
   */
  const menu = block(APP, '.app__model-menu')
  assert.ok(
    /bottom:\s*100%/.test(menu),
    `.app__model-menu 必须 bottom: 100%（向上展开）。实际：${menu.replace(/\s+/g, ' ').trim()}`,
  )
  assert.ok(
    !/top:\s*100%/.test(menu),
    '.app__model-menu 不得 top: 100%（向下展开会被贴底的输入区视口裁掉）',
  )
  const anchor = block(APP, '.app__model')
  assert.ok(
    /position:\s*relative/.test(anchor),
    '.app__model 必须 position: relative（向上菜单的定位基准，缺失会让菜单相对更外层算）',
  )
})

t('⑦″ 工具栏里的模型选择器必须使用共用骨架（原生 select 只有 19px，且会尾随换行）', () => {
  /*
   * 真实缺陷（2026-11，真浏览器 1280×900 实测）：
   *
   *   添加图片 ＋   25×24   ← 合格
   *   会话模型     64×19   ← 整条工具栏里**唯一**低于 24px 的可点目标
   *
   * 成因是原生 `<select>`：`line-height: normal` 由 UA 定，配 `1px 4px` padding
   * 只有 19px。而置灰的原生 select
   * **第一次点击根本不生效**（实测 Playwright 点击超时：`element is not enabled`）
   * ——用户只会觉得「点了没反应」。
   *
   * 另一个同源缺陷：「默认」在多行布局 + 中文回退字体下会尾随换行成第二行
   * （操作者截图里灰块中「默认」下面那行孤字）。
   *
   * 判据（两条缺一不可）：
   * ① 触发按钮带 `u-btn--sm`（它在 `ui.css` 里有 `min-height: 24px`）——这条由
   *    `visualPolish ③` 守它的高度，这里守它**真的被用上了**；
   * ② `.app__model-select` 必须 `white-space: nowrap`，否则会折行。
   *
   * 反向对照：把触发按钮的 `u-btn--sm` 去掉 / 把 `white-space: nowrap` 删掉 → 本用例红。
   */
  const PICKER = join(ROOT, 'src/ui/ListPicker.tsx')
  const picker = readFileSync(PICKER, 'utf8')
  assert.match(
    picker,
    /className=\{`u-btn u-btn--sm app__model-select/,
    '`ui/ListPicker` 的触发按钮必须带 `u-btn u-btn--sm`：`u-btn--sm` 的 min-height 是\n' +
      '24px 可点下限的唯一来源，去掉后它会掉回原生按钮的 19px（实测读数）',
  )
  assert.ok(
    /white-space:\s*nowrap/.test(block(APP, '.app__model-select')),
    '`.app__model-select` 必须 white-space: nowrap —— 原生 select 时代「默认」会折到第二行',
  )
})

t('⑦‴「跟随默认」旁的模型名必须给够宽度（16ch 装不下 deepseek-v4.1-flash）', () => {
  /*
   * 实测读数（1280×900，11px Cascadia Mono）：`deepseek-v4.1-flash` 自然宽 **122.5px**，
   * 而 `max-width: 16ch` 只有 **103px** → `scrollWidth 122 / clientWidth 103`，
   * 省略号落在第 9 个字形上，等宽字体下屏幕上就是两个杂点（操作者截图的 `deepseek-v4.1-…`
   * 变形）。而这一格的全部价值就是「现在到底在用什么」，截断等于没写。
   *
   * 判据用 **em** 而不是 px：`--fs-11` 是 11px，但字号会随「正文字号」缩放；
   * `12em` = 132px（>122.5px），并且在任何字号下都与字宽同比例。
   * 同时仍要求 `nowrap` + `ellipsis`：更长的自定义模型名最多被截，不会推宽工具栏。
   *
   * 反向对照：把 `max-width: 12em` 改回 `16ch` → 本用例红。
   */
  const hint = block(APP, '.app__model-hint')
  const m = /max-width:\s*([\d.]+)em/.exec(hint)
  assert.ok(m, `.app__model-hint 的宽度上限必须用 em（ch 量的是「0」的宽度，装不下等宽模型名）。实际：${hint.replace(/\s+/g, ' ').trim()}`)
  assert.ok(
    Number(m[1]) >= 12,
    `.app__model-hint 的 max-width 必须 ≥ 12em（11px 下 132px）——实测 deepseek-v4.1-flash 要 122.5px`,
  )
  assert.ok(
    /white-space:\s*nowrap/.test(hint) && /text-overflow:\s*ellipsis/.test(hint),
    '.app__model-hint 必须单行 + ellipsis 兜极端长名（不能折行挤坏工具栏）',
  )
})

t('⑥′ flex 行里的文本子项不得是唯一不可收缩项（否则窄屏静默裁掉右端）', () => {
  // 真实缺陷（2026-11-02，真实浏览器 781px / 600px 实测；当时的长文本项是撤销条里的
  // 文件名 `.f-undo__name`，该子系统已于 2026-11-21 整份删除——判据本身仍成立，
  // 换成现行同形态的三处长文本项继续钉住）：
  // 那个名字写了 `flex: none` 且长 174px，属于**不可收缩项**——222px 的容器装不下
  // 「36 + 174 + 47」，清单 `scrollWidth` 溢出 51px，同一行里目录列被压到宽 0 但
  // `scrollWidth` 仍 393px。页面没有任何横向滚动条，`document.scrollWidth` 也不超标
  // （它只溢出在自己的滚动容器里）——除非真去量那个 `scrollWidth`，否则完全看不出来。
  //
  // 判据：这几处「flex 行里的长文本项」必须 `min-width: 0`（可收缩的前提），
  // 且不得同时是 `flex: none`。
  const longTextItems = [
    // 排队任务正文：767 字符指令单行占宽 6567px 的同一形态（见 features.css 的注释）
    ['.f-queue__text', FEATURES],
    // 提示 / 错误条正文：长错误文案会把整条撑到比输入区宽
    ['.f-notice__text', FEATURES],
    // 排队项的行内编辑框：指令可以是上万字符
    ['.f-queue__input', FEATURES],
  ]
  const bad = []
  for (const [sel, css] of longTextItems) {
    const body = block(css, sel)
    if (!/min-width:\s*0/.test(body)) bad.push(`${sel} 缺 min-width: 0（flex 行里会被 min-content 撑开）`)
    if (/(?:^|[;{\s])flex:\s*none/.test(body)) bad.push(`${sel} 写了 flex: none（它就不能收缩了）`)
  }
  assert.deepEqual(bad, [], bad.join('\n  '))
})

// ---------------------------------------------------------------------------
// ⑧ CSS 分层必须**结构上**成立（这一条守的是「整站布局静默失效」这个形态）
// ---------------------------------------------------------------------------

t('⑧ 每份 CSS 的花括号必须配平（未闭合的 `@layer` 会静默让整个文件降级为层内样式）', () => {
  /*
   * 真实缺陷（2026-11 实测，本轮修掉的那条）：
   *
   * `features.css` 第 1 行写了 `@layer feature {`，而**文件末尾没有闭合它**。
   * 后果不是「少了一条规则」，而是三个层次的连锁误判：
   *   ① 文件末尾那段「响应式覆盖」注释声称「故意不放进 @layer，因此一定生效」，
   *      实际上整份文件都在层内 —— 注释与实现相反；
   *   ② `app.css` 的基规则是**未分层**的，而 CSS 规定「未分层样式恒胜于任何层」，
   *      于是那三档 `grid-template-columns` 覆盖一条都没生效；
   *   ③ 失效形态完全静默：整页 `scrollWidth` 不超标、页面上也看不出东西被裁，
   *      只有去量 `.app__main` 的宽度才看得见 —— 实测 390px 下主区 **252px**
   *      （正好等于侧栏宽度），901px 下 381px，正文被挤成一条。
   *
   * 判据只能是**结构性的**（花括号配平）。查「某条规则是否存在」永远绿：
   * 规则确实在文件里，只是被层压住了。
   *
   * 反向对照（已实测）：把 `features.css` 末尾的收尾 `}` 删掉，本用例红。
   */
  const files = [
    // feature 树是七片，逐片配平：漏一片等于放过一整块（每片都自带 `@layer feature {`）
    ...FEATURE_PIECES.map((rel) => [
      `src/${rel}`,
      stripCssComments(readFileSync(join(ROOT, 'src', rel), 'utf8')),
    ]),
    ['src/ui/ui.css', UI],
    ['src/app/app.css', APP],
    ['src/styles/base.css', BASE],
    ['src/styles/tokens.css', stripCssComments(readFileSync(join(ROOT, 'src/styles/tokens.css'), 'utf8'))],
  ]
  const bad = []
  for (const [name, css] of files) {
    // 注释已剥掉：注释里写 `{` / `}` 是常见现象（示例代码、伪类说明），
    // 拿原文配平会在「注释里有个花括号」时假红。
    let depth = 0
    let minDepth = 0
    for (const ch of css) {
      if (ch === '{') depth++
      else if (ch === '}') {
        depth--
        if (depth < minDepth) minDepth = depth
      }
    }
    if (depth !== 0) bad.push(`${name} 花括号不配平（末尾 depth=${depth}）`)
    if (minDepth < 0) bad.push(`${name} 中途出现了多余的 \`}\`（minDepth=${minDepth}）`)
  }
  assert.deepEqual(
    bad,
    [],
    `${bad.join('\n')}\n` +
      '一个未闭合的 `@layer … {` 会让其后的所有规则**整体**落进那一层，' +
      '于是未分层的基础规则（如 `.app__body` 的列宽）把它们全部压掉。' +
      '表现是布局静默退化，没有任何报错。',
  )
})

t('⑧′ feature 树的 import 顺序与门禁读取顺序逐项相同', () => {
  /*
   * 为什么这条必须单独守：切分后每片都挂同一个 `@layer feature`，同名层的规则按
   * **出现顺序**累积 —— 于是「哪一片先加载」直接决定同权重声明的胜负（后声明的赢），
   * 而切换点恰恰是原文件里的段边界。这件事的失效形态完全静默：样式仍然全部加载、
   * 选择器仍然都在，只是某几条覆盖反了过来，页面上表现为「某块的间距 / 宽度不对」，
   * ⑧ 只查花括号配平、⑨ 只查 `.app__body` 不跨层，两条都不会红。
   *
   * 判据：`main.tsx` 里 `@/styles/feature/*.css` 的 import 序列 === `FEATURE_PIECES`。
   * 两边只有一个真相——门禁的读取顺序就是浏览器真实的加载顺序。
   *
   * 反向对照（已实测）：把 `main.tsx` 里 thread 与 toolview 两行对调 → 本用例红并点名两处。
   */
  const main = readFileSync(join(ROOT, 'src/main.tsx'), 'utf8')
  const imported = [...main.matchAll(/^import\s+'@\/(styles\/feature\/[^']+\.css)'/gm)].map((m) => m[1])
  assert.ok(imported.length >= 2, `main.tsx 里只找到 ${imported.length} 条 feature 分片 import——写法变了`)
  assert.deepEqual(
    imported,
    FEATURE_PIECES,
    'main.tsx 的 feature 分片 import 顺序与 gates/featureCss.mjs 的读取顺序不一致。\n' +
      '同名 @layer 的规则按出现顺序累积，顺序变了同权重声明的胜负就变了，而没有任何视觉断言会因此变红。\n' +
      '修法：**两边一起改**（这一句是唯一真相，不要给门禁另铺一套顺序）。',
  )
  // 每片都必须存在且非空：片被删/被清空而 FEATURE_PIECES 没跟，会让整片规则从门禁语料里静默消失。
  const empty = FEATURE_PIECES.filter((rel) => {
    const src = readFileSync(join(ROOT, 'src', rel), 'utf8')
    return stripCssComments(src).trim().length < 200
  })
  assert.deepEqual(empty, [], `这些分片几乎是空的（规则没搬过来？）：${empty.join('、')}`)
})

t('⑨ `.app__body` 的三档列宽必须与基规则在**同一份文件**（跨文件必然被层压掉）', () => {
  /*
   * 为什么「同一份文件」是硬判据而不是风格要求：
   *
   * 三档列宽原本一半在 `app.css`（未分层，基规则），一半在 `features.css`（现已切成 feature 树）
   * 的 `@layer feature` 里。层优先级**高于源顺序**，所以无论 import 顺序如何，
   * 层内的那三档都赢不了 —— 不是「某次抖动」，是必然。
   *
   * 因此判据写成：feature 树**不得**出现 `.app__body` 的列宽声明，
   * 而 `app.css` 必须同时含基规则与两档 `@media` 覆盖。
   *
   * 反向对照（已实测）：把 1180px 那一档挪到 feature 树的任一分片里，本用例红。
   */
  assert.ok(
    !/\.app__body[^{}]*\{[^}]*grid-template-columns/.test(FEATURES),
    'feature 树不得声明 .app__body 的 grid-template-columns —— 它在 @layer feature 里，' +
      '会被 app.css 的未分层基规则压掉（实测 390px 下主区只有 252px，等于侧栏宽度）',
  )
  const base = block(APP, '.app__body')
  assert.ok(
    /grid-template-columns:/.test(base),
    'app.css 的 .app__body 必须有基规则（三栏）',
  )
  for (const cond of ['(max-width: 1180px)', '(max-width: 900px)']) {
    // 用 mediaBody 取**整块**再判，而不是 `indexOf('\n}\n')` 那种启发式切片：
    // 后者在「块里嵌套了别的规则」或「块是文件最后一个」时会切错位置，
    // 切空之后断言仍可能因为别处的 `.app__body` 而假绿。
    const body = mediaBody(APP, cond)
    assert.ok(
      /\.app__body[^{}]*\{[^}]*grid-template-columns/.test(body),
      `app.css 的 @media ${cond} 里必须声明 .app__body 的 grid-template-columns` +
        `（否则那一档仍按三列排，主区被挤到侧栏宽度）`,
    )
  }
})

t('⑩ 窄屏侧栏是**覆盖抽屉**，不是「隐藏后无处可达」', () => {
  /*
   * 真实现状（本轮修掉）：<900px 时 `.f-sidebar { display: none }`，而 ☰ 只是切换
   * 「要不要渲染 Sidebar」——渲染了也一样被 CSS 藏起来。于是窄屏**完全没有会话入口**，
   * 按钮看起来「点了没反应」。这不是外观问题：没有会话列表就没有换会话、没有新建入口。
   *
   * 三条断言各守一件事：
   *   ① CSS 有抽屉与遮罩（`width` 必须有上限，否则 390 屏上盖住大半个正文）；
   *   ② 抽屉层级**低于**设置弹窗（同值会按源顺序决胜，实测表现为「设置打不开」）；
   *   ③ 接线在 App.tsx，且断点与 CSS 同值 —— 判据两处必须同源，否则又出现
   *      「JS 认为是窄屏、CSS 认为是宽屏」的空档。
   */
  const drawer = block(APP, '.app__drawer')
  assert.ok(/position:\s*fixed/.test(drawer), '.app__drawer 必须是 fixed 覆盖层')
  assert.ok(
    /width:\s*min\(/.test(drawer),
    '.app__drawer 的宽度必须有上限（固定 252px 在 390 屏上会盖住三分之二正文）',
  )
  assert.ok(/overflow-y:\s*auto/.test(drawer), '.app__drawer 必须自己滚（会话多时不能撑出屏幕）')
  const zOf = (sel) => {
    const m = /z-index:\s*(\d+)/.exec(block(APP, sel))
    return m ? Number(m[1]) : null
  }
  const dz = zOf('.app__drawer')
  const sz = zOf('.app__scrim')
  assert.ok(dz !== null && sz !== null, '.app__drawer / .app__scrim 都要写 z-index')
  assert.ok(dz > sz, `.app__drawer 的 z-index(${dz}) 必须高于遮罩(${sz})`)
  assert.ok(
    dz < 40,
    `.app__drawer 的 z-index(${dz}) 必须低于设置弹窗（.u-modal-scrim 是 40）——` +
      '同值会按源顺序决胜，而 app.css 在 ui.css 之前，结果是「设置弹窗被抽屉盖住」',
  )
  const mq = /\.u-modal-scrim\s*\{[^}]*z-index:\s*(\d+)/.exec(UI)
  assert.ok(mq, '找不到 .u-modal-scrim 的 z-index —— 判据失效')
  assert.ok(dz < Number(mq[1]), `.app__drawer 必须低于 .u-modal-scrim（${mq[1]}）`)

  const app = readFileSync(join(ROOT, 'src/app/App.tsx'), 'utf8')
  /*
   * 类名断言必须**带边界**。
   *
   * 原来写 `assert.match(app, /app__drawer/)`——子串匹配，把类名改成
   * `app__drawerX`（等于不再命中 CSS 里的 `.app__drawer` 规则，抽屉退化成一个
   * 没有定位、没有层级的裸 div）时它**照样通过**。本轮反向对照实测踩到：
   * 五条注入里唯这一条是假绿。
   *
   * 判据要的是「真的有元素挂上这个类」，所以锚定到 `className="…"` 的完整类名。
   * `app__scrim` 同理（它同样只有 CSS 与一条渲染，缺了就没有关闭入口）。
   */
  assert.match(
    app,
    /className="app__drawer"/,
    'App.tsx 必须真的渲染抽屉（只有 CSS 等于没有入口）',
  )
  assert.match(app, /useMediaQuery\('\(max-width: 900px\)'\)/, 'App.tsx 必须用与 CSS 同值的断点判定窄屏')
  assert.match(app, /className="app__scrim"/, 'App.tsx 必须渲染遮罩（点空白处关闭）')
  // 抽屉关闭态不得渲染（未点开就挂一个 fixed 覆盖层会挡住整个正文）
  assert.match(
    app,
    /narrow \? \(\s*\n\s*drawer \? \(/,
    'App.tsx 的抽屉必须受 narrow && drawer 双条件控制（否则宽屏/未打开时会盖住正文）',
  )
})

// ---------------------------------------------------------------------------
// 自检：解析器别失联
// ---------------------------------------------------------------------------

t('自检：三条 CSS 都取到了足量规则（路径写错会让上面全绿）', () => {
  assert.ok(FEATURES.length > 20000, `feature 树（styles/feature/*.css）只读到 ${FEATURES.length} 字符——路径不对`)
  assert.ok(UI.length > 3000, `ui.css 只读到 ${UI.length} 字符——路径不对`)
  assert.ok(APP.length > 1500, `app.css 只读到 ${APP.length} 字符——路径不对`)
  assert.ok((FEATURES.match(/\.f-set__/g) ?? []).length >= 60, 'feature 树里 f-set 规则过少（设置弹窗样式没写进这棵树？）')
})

await runCases(cases)
