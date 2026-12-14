// 门禁：**信息层级与排版规整度**的静态不变量（不启浏览器，读 CSS 与组件源码）。
//
// 为什么单列一条：本轮（2026-11）改的全是「不报错、只是难看/读不清」的东西——
// 表单挤成 4 列、说明文字平铺、单位拼在标签后、文件列表占满屏、弹窗与底同色。
// 这些失效形态**没有一个会让功能测试变红**，也不在 `narrowLayout`（只守溢出与换行）
// 或 `cssContrast`（只守同色前景背景）的判据范围内。
//
// 判据取向与 `narrowLayout` 一致：只查**必须存在**的声明，不锁具体取值
// （取值会随设计调整漂移，锁死会让门禁变成一碰就红的脆弱断言）。
//
// 反向对照（实测，逐条做过）：
//   ① 删掉 `.f-set__grid--fixed` 的 `grid-template-columns` → ① 红；
//   ② 把 `.u-field__unit` 的 `position: absolute` 改回 `static` → ② 红；
//   ③ 把 `.u-field__more > .u-field__hint` 的 `position: absolute` 删掉 → ③ 红；
//   ④ 删掉 `.f-finish__files` 的 `max-height` → ④ 红；
//   ⑤ 把 `.u-modal` 的 `background` 改回 `var(--panel)` → ⑤ 红；
//   ⑧ 把 `.f-msg--user` 的 `border` 改回只染左边的 `border-left-color` → ⑧ 红；
//   ⑧′ 把 `RowView.tsx` user 分支的 `<MessageImages>` 挪到 `.f-msg--user` 外（变成兄弟节点）→ ⑧′ 红。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { parse } from '@babel/parser'

import { runCases } from './testRunner.mjs'
import { readFeatureCssStripped } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))

/** 剥注释：注释里的示例声明曾让 `narrowLayout` 与 `tokens` 假绿（本仓记过两次）。 */
function stripCssComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '')
}

const UI = stripCssComments(readFileSync(join(ROOT, 'src/ui/ui.css'), 'utf8'))
const FEATURES = readFeatureCssStripped()
const TOKENS = stripCssComments(readFileSync(join(ROOT, 'src/styles/tokens.css'), 'utf8'))
const FIELD_TSX = readFileSync(join(ROOT, 'src/ui/Field.tsx'), 'utf8')
const SETTINGS_UI = readFileSync(join(ROOT, 'src/features/settings/ui.tsx'), 'utf8')
const FINISH_TSX = readFileSync(join(ROOT, 'src/features/thread/FinishCard.tsx'), 'utf8')
const COMPOSER_TSX = readFileSync(join(ROOT, 'src/features/composer/Composer.tsx'), 'utf8')
const THREAD_TSX = readFileSync(join(ROOT, 'src/features/thread/Thread.tsx'), 'utf8')
/**
 * 行渲染的唯一实现（`RowView.tsx`）。
 *
 * 2026-12 起 `.f-msg--user` / `.f-msg--inserted` 的 JSX 住这里：压缩后
 * 「查看被折叠的原文」展开的是同一批历史行，必须走同一份渲染器。
 * ⑧′ 的 AST 判据因此读这个文件——读 `Thread.tsx` 会「找不到元素」，
 * 而那正是判据失联（不是实现坏了）。
 */
const ROWVIEW_TSX = readFileSync(join(ROOT, 'src/features/thread/RowView.tsx'), 'utf8')
const APP_CSS = stripCssComments(readFileSync(join(ROOT, 'src/app/app.css'), 'utf8'))

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取一条规则体（找不到即红——判据失联必须当场暴露）。 */
function block(css, selector, what = 'CSS') {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`${esc}\\s*\\{([^}]*)\\}`).exec(css)
  assert.ok(m, `${what} 里找不到规则 ${selector} { … }——判据已失联，先修本门禁`)
  return m[1]
}

const has = (body, re) => re.test(body)

t('自检：四份 CSS 与四个组件源码都取到了足量内容（路径写错会让下面全绿）', () => {
  assert.ok(UI.length > 3000, `ui.css 只读到 ${UI.length} 字符——路径不对`)
  assert.ok(FEATURES.length > 20000, `feature 树（styles/feature/*.css）只读到 ${FEATURES.length} 字符——路径不对`)
  assert.ok(TOKENS.length > 2000, `tokens.css 只读到 ${TOKENS.length} 字符——路径不对`)
  for (const [name, src] of [
    ['Field.tsx', FIELD_TSX],
    ['settings/ui.tsx', SETTINGS_UI],
    ['FinishCard.tsx', FINISH_TSX],
    ['Composer.tsx', COMPOSER_TSX],
    ['Thread.tsx', THREAD_TSX],
    ['RowView.tsx', ROWVIEW_TSX],
  ]) {
    assert.ok(src.length > 800, `${name} 只读到 ${src.length} 字符——路径不对`)
  }
})

// ---------------------------------------------------------------------------
// ① 表单栅格必须能按**固定列数**排（否则宽窗口下挤成 4 列，行与行对不齐）
// ---------------------------------------------------------------------------

t('① 固定列栅格存在，且 `Grid` 的 cols 走同一个令牌（改一处要改两处）', () => {
  // 为什么必须有固定列档：`auto-fit` 的列数随容器宽度变，于是同一个分区的字段
  // 在 1440px 弹窗里排 4 列、在 1100px 里排 3 列——行与行的对齐关系每次都不同。
  // 操作者截图里「强行挤了 4 列」就是这么来的（260px 下限刚好放得下 4 列）。
  const body = block(FEATURES, '.f-set__grid--fixed')
  assert.ok(
    has(body, /grid-template-columns:\s*repeat\(\s*var\(--f-set-grid-cols/),
    '.f-set__grid--fixed 必须按列数令牌排（repeat(var(--f-set-grid-cols), …)）',
  )
  // 令牌必须在 tokens.css 里定义过（tokens.test 也查「引用了没定义」，这里再钉一次
  // 是因为**默认值**会被静默继承：内联没给时它必须有一个语义明确的缺省）
  assert.match(
    TOKENS,
    /--f-set-grid-cols:\s*\d+;/,
    'tokens.css 必须给 --f-set-grid-cols 一个缺省值（否则 var() 落到无效值，整条声明失效）',
  )
  assert.match(
    TOKENS,
    /--f-set-grid-min:\s*[^;]+;/,
    'tokens.css 必须给 --f-set-grid-min 一个缺省值',
  )
  // 组件侧：固定列档必须真的被用在表单分区里
  assert.match(SETTINGS_UI, /cols\?:\s*1\s*\|\s*2\s*\|\s*3/, 'Grid 必须支持 cols 档位')
  assert.match(SETTINGS_UI, /f-set__grid--fixed/, 'Grid 必须在 cols 存在时挂上 --fixed 类')
})

t('①′ 固定列栅格必须提供窄屏单列（否则 2 列在 390px 屏上挤成两条竖线）', () => {
  const narrow = /@media \(max-width: 720px\)\s*\{[\s\S]*?\.f-set__grid--fixed\s*\{([^}]*)\}/.exec(FEATURES)
  assert.ok(narrow, '找不到 @media (max-width: 720px) 里的 .f-set__grid--fixed 规则')
  assert.ok(
    has(narrow[1], /grid-template-columns:\s*minmax\(0,\s*1fr\)/),
    '窄屏必须退成单列（minmax(0, 1fr)）',
  )
})

// ---------------------------------------------------------------------------
// ② 单位住在输入框**内部**（不拼在标签里）
// ---------------------------------------------------------------------------

t('② 单位渲染在输入框内右端，且输入框给单位留位', () => {
  // 判据两条都要：单位绝对定位（不参与流式高度）+ 输入框右侧内边距（不压住数字）。
  // 少了后一条时，长数字会被单位盖住最后几位，而截图上看起来「只是有点挤」。
  const unit = block(UI, '.u-field__unit')
  assert.ok(has(unit, /position:\s*absolute/), '.u-field__unit 必须绝对定位（不撑高标签行）')
  assert.ok(has(unit, /pointer-events:\s*none/), '.u-field__unit 必须不吃点击（它不是控件）')
  const input = block(UI, '.u-input--suffix')
  assert.ok(has(input, /padding-right:/), '.u-input--suffix 必须给单位留出右侧内边距')
  // 组件侧：单位在控件行内部（`.u-field__control` 里），不在标签里
  assert.match(
    FIELD_TSX,
    /u-field__control[\s\S]{0,400}u-field__unit/,
    '单位必须渲染在 .u-field__control 内部（与 input 同级）',
  )
})

// ---------------------------------------------------------------------------
// ③ 字段说明收进 ⓘ（点开是浮层，不参与栅格排版）
// ---------------------------------------------------------------------------

t('②′ 主按钮的**禁用态**退回中性外观（浅灰字压在主色底上实测只有 3.09:1）', () => {
  // 真实缺陷（本轮真实浏览器验收抓到的）：`.u-btn:disabled { color: var(--text-faint) }`
  // 会与 `.u-btn--primary { background: var(--accent) }` 叠加，于是「输入框空着」这个
  // **最常见**的状态下，主按钮是浅灰字压在深蓝底上——浅色主题实测 3.09:1，不达 AA。
  // 弹窗里的对比度判据管不到「两个不同规则块叠加」的情形，所以必须单钉一条。
  const disabled = /\.u-btn--primary:disabled\s*\{([^}]*)\}/.exec(UI)
  assert.ok(disabled, '.u-btn--primary:disabled 必须有独立规则（否则禁用态会继承主色底）')
  const body = disabled[1]
  assert.ok(
    has(body, /background:\s*var\(--panel-2\)|background:\s*var\(--panel\)/),
    '禁用的主按钮必须退回中性底（保留 --accent 蓝底 + 灰字 = 读不清）',
  )
  assert.ok(
    has(body, /color:\s*var\(--text-faint\)/),
    '禁用的主按钮必须用工整的一档文字色（不能留反色字压在中性底上）',
  )
})

t('②″ 主按钮有尺寸下限（实测 size="sm" 只有 19px 高，低于可点目标下限）', () => {
  // `size="sm"` 的 11px 字号 + `line-height: 1.4` 只有 19px；主操作是动作行里
  // 最重要的可点目标，不该是最矮的一个。
  //
  // 判据取**全部** `.u-btn--primary` 规则块的并集：同一条选择器在本文件里出现多次
  // （基础色 + 尺寸下限分开写），只看 `block()` 取到的第一块会漏掉 `min-height`
  // ——第一次写这条判据时就此假红过一次。
  const bodies = [...UI.matchAll(/\.u-btn--primary\s*\{([^}]*)\}/g)].map((m) => m[1])
  const all = bodies.join('\n')
  assert.ok(bodies.length >= 2, `只找到 ${bodies.length} 块 .u-btn--primary 规则——结构变了？`)
  assert.match(
    all,
    /min-height:\s*(2[4-9]|[3-9]\d)px/,
    '.u-btn--primary 必须有 min-height ≥ 24px（实测 sm 档只有 19px 高）',
  )
})

t('⑥″ 单复选框与输入框竖直居中对齐（原生 margin + inline-flex 基线会让方块下沉）', () => {
  /*
   * 真实缺陷（2026-11 操作者截图「ui 不对称」）：能力组一行三个字段，
   * 「视觉输入」的勾选框比左右两个输入框**低 2~8px**。两处成因叠加：
   *
   * ① 原生 `input[type=checkbox]` 带 `margin: 3px 3px 3px 4px`——那 3px 上边距
   *    直接把方块推下去；
   * ② `.f-set__check` 若写成 `inline-flex`，行内元素按**基线**定位，行框底部预留
   *    descender 空间，方块再偏 2px。
   *
   * 实测修法（两处都要）：margin 归零；`.f-set__check` 用 `flex`（块级子项，
   * 由 `.u-field__row` 的 `align-items: center` 精确居中）。
   * 修后实测：勾选框中心 476、输入框中心 476，偏差 0（修前 465/18 vs 462/28）。
   *
   * 反向对照：把 `.f-set__check` 改回 `inline-flex` → 本用例红（已实测）；
   * 去掉 checkbox 的 `margin: 0` → 本用例红。
   */
  const chk = block(FEATURES, '.f-set__check')
  assert.ok(
    /display:\s*flex/.test(chk),
    `.f-set__check 必须是 flex（inline-flex 会按基线定位，方块下沉 2px）。实际：${chk.replace(/\s+/g, ' ').trim()}`,
  )
  assert.ok(
    !/display:\s*inline-flex/.test(chk),
    '.f-set__check 不得用 inline-flex（基线定位会让勾选框比输入框低）',
  )
  const box = /\.f-set__check\s+input\[type='checkbox'\]\s*\{([^}]*)\}/.exec(FEATURES)
  assert.ok(box, "找不到 `.f-set__check input[type='checkbox']` 规则（原生 margin 的归零点在这里）")
  assert.ok(
    /margin:\s*0/.test(box[1]),
    `复选框必须 margin: 0（原生 3px 上边距是下沉的直接来源）。实际：${box[1].replace(/\s+/g, ' ').trim()}`,
  )
  // 控件行要有固定最小高度，否则复选框所在行比输入框行矮，居中基准自然不同
  const row = block(UI, '.u-field__row')
  assert.ok(
    /min-height:\s*2[4-9]px/.test(row),
    `.u-field__row 必须有 min-height ≥ 24px，让单复选框与输入框等高。实际：${row.replace(/\s+/g, ' ').trim()}`,
  )
})

t('③ 字段说明走 `<details>` 浮层，且不参与流式排版（否则行与行仍对不齐）', () => {
  // 只把说明「藏起来」不够：若展开的正文是 `position: static`，它会把后续行推下去，
  // 于是「点开一个说明，整片表单跳一下」——比原来更糟。
  const hint = /\.u-field__more\s*>\s*\.u-field__hint\s*\{([^}]*)\}/.exec(UI)
  assert.ok(hint, '找不到 .u-field__more > .u-field__hint 的规则（说明浮层的定位在这里）')
  assert.ok(has(hint[1], /position:\s*absolute/), '展开的说明必须绝对定位（不推动排版）')
  assert.ok(has(hint[1], /max-height:/), '展开的说明必须限高（规则类说明可能很长）')
  assert.ok(has(hint[1], /overflow:\s*auto/), '展开的说明必须自己滚（限高之后不滚 = 内容被裁掉）')
  // **限宽必须靠定位基准**，不能靠 `max-width: 70vw` 这种与父容器无关的值：
  // 旧实现以 14px 宽的 ⓘ 图标为基准（`left: -4px` + `max-width: 70vw`），
  // 在 390px 视口把设置正文顶到 scroll=385/client=340（**多出 45px**，真实浏览器实测）。
  // 现在基准是 `.u-field`，`left:0;right:0` 让它与字段同宽，结构上无法溢出。
  assert.ok(has(hint[1], /left:\s*0/), '说明浮层必须 left: 0（与字段左缘对齐）')
  assert.ok(has(hint[1], /right:\s*0/), '说明浮层必须 right: 0（与字段同宽——这是「不横向溢出」的结构保证）')
  const field = block(UI, '.u-field')
  assert.ok(
    has(field, /position:\s*relative/),
    '.u-field 必须是定位基准（挂在 14px 宽的 ⓘ 上会让浮层在窄屏横向溢出）',
  )
  const more = /\.u-field__more\s*\{([^}]*)\}/.exec(UI)
  assert.ok(more, '找不到 .u-field__more 规则')
  assert.ok(
    !has(more[1], /position:\s*relative/),
    '.u-field__more 不得自己成为定位基准（那会让上面的 left/right:0 相对图标算）',
  )
  // 组件侧：必须是 details/summary（原生键盘与展开语义），不是 button + 自管 state
  assert.match(FIELD_TSX, /<details className="u-field__more"/, '说明必须用 <details>')
  assert.match(FIELD_TSX, /<summary[\s\S]{0,200}u-field__info/, '说明的开关必须是 <summary>')
  // 读屏仍要拿得到：aria-describedby 必须指向说明正文的 id
  assert.match(
    FIELD_TSX,
    /aria-describedby|describedBy/,
    'Field 必须把 aria-describedby 接到说明（收起不等于对读屏隐藏）',
  )
})

t('③′ 安全语义类说明允许一直显示（`hintMode="inline"`），不得被一刀切藏起来', () => {
  // 把「工作目录不是沙箱」收进 tooltip 是净损失：用户根本不会想到去点那个 ⓘ。
  // 所以 Field 必须提供 inline 档，而它必须仍然渲染出可见正文。
  assert.match(FIELD_TSX, /hintMode\?:\s*'collapse'\s*\|\s*'inline'/, 'Field 必须支持 hintMode')
  assert.match(
    FIELD_TSX,
    /hint && !collapsed[\s\S]{0,200}u-field__hint/,
    'inline 档必须渲染可见的说明正文（与 collapse 档的浮层是两处）',
  )
})

// ---------------------------------------------------------------------------
// ④ 长列表必须可折叠且限高
// ---------------------------------------------------------------------------

t('④ 结论卡的 files 块可折叠、限高内滚，且收起态仍给出汇总', () => {
  // 三件都要：`<details>`（可折叠）、限高（展开也不撑爆）、标题栏汇总（收起也读得到）。
  // 少最后一件时，折叠等于把「改了多少」藏起来——用户得多点一次才能知道。
  assert.match(FINISH_TSX, /<details className="f-finish__fold"/, 'files 块必须用 <details>')
  const files = block(FEATURES, '.f-finish__files')
  assert.ok(has(files, /max-height:/), '.f-finish__files 必须限高（60 个文件不能撑成几千像素）')
  assert.ok(has(files, /overflow:\s*auto/), '.f-finish__files 必须自己滚')
  assert.match(
    FINISH_TSX,
    /f-finish__sec-sum/,
    '标题栏必须渲染汇总（f-finish__sec-sum）——收起态下它是「改了多少」的唯一来源',
  )
  // 开合文案必须是**两段**（按状态显示），不是按条目数写死一句
  assert.match(FINISH_TSX, /f-finish__fold-more/, '开合文案必须有「展开」那一段')
  assert.match(FINISH_TSX, /f-finish__fold-less/, '开合文案必须有「收起」那一段')
  assert.match(
    FEATURES,
    /\.f-finish__fold\[open\][\s\S]{0,120}f-finish__fold-more/,
    '展开态必须隐藏「展开」那一段（否则两句话同时显示）',
  )
})

t('④′ 警示卡（note）有语气徽标，正文走块级 Markdown', () => {
  // 旧形态 `<p>{文字}</p>` 会把列表的 `-` 与分段一起压成一段；
  // 而语气只能靠颜色分辨（色盲用户读不出「这是问题还是说明」）。
  assert.match(FINISH_TSX, /f-finish__note-tag/, 'note 必须有语气徽标')
  assert.match(FINISH_TSX, /NOTE_TAG/, 'note 必须把语气映射成文字（不能只靠颜色）')
  assert.match(
    FINISH_TSX,
    /function Markdown[\s\S]{0,200}renderMarkdown/,
    'note 正文必须走 renderMarkdown（块级排版）',
  )
})

// ---------------------------------------------------------------------------
// ⑤ 浮层观感：弹窗用独立令牌 + 阴影，不与容器同色
// ---------------------------------------------------------------------------

t('⑤ 弹窗用 `--surface-raised` + 阴影，不与容器同色（否则只有 1px 边框分得开）', () => {
  const modal = block(UI, '.u-modal')
  assert.ok(
    has(modal, /background:\s*var\(--surface-raised\)/),
    '.u-modal 必须用 --surface-raised（弹窗与容器同色时只有 1px 边框分得开，低亮屏看不见）',
  )
  assert.ok(has(modal, /box-shadow:\s*var\(--shadow-modal\)/), '.u-modal 必须带 --shadow-modal')
  // 三套主题都必须给出这两项（否则切到浅色时阴影没了、浮层又糊回背景）
  for (const theme of ["'light'", "'paper'"]) {
    const at = TOKENS.indexOf(`:root[data-theme=${theme}]`)
    assert.ok(at >= 0, `tokens.css 缺少 ${theme} 主题块`)
    const body = TOKENS.slice(at, TOKENS.indexOf('\n  }', at))
    assert.match(body, /--surface-raised:/, `${theme} 缺 --surface-raised（浮层会掉回深色值）`)
    assert.match(body, /--shadow-modal:/, `${theme} 缺 --shadow-modal`)
  }
})

// ---------------------------------------------------------------------------
// ⑥ 输入区：整理动作与提交动作分排
// ---------------------------------------------------------------------------

t('⑥ 输入区的工具栏在输入框上方、动作行在下方（四类语义不再挤一行）', () => {
  // 误触代价不同：点错「优化指令」只多花一次上游调用，点错「停止」会打断正在跑的任务。
  //
  // **判据必须走 AST，不能用 `indexOf('优化指令')`**（本轮反向对照实测出的假绿）：
  // 那个按钮上方的长注释里也写着「优化指令」四个字，于是 `indexOf` 命中的是注释，
  // 把按钮真的搬出 `<Toolbar>` 也照样通过——正是本仓反复记过的「断言扫错语料」。
  // JSXText 只包含会进 DOM 的文本，注释是 JSXEmptyExpression，结构上不可能误命中。
  const ast = parse(COMPOSER_TSX, {
    sourceType: 'module',
    plugins: ['jsx', 'typescript'],
    errorRecovery: true,
  })

  /** 递归收集所有 JSXElement，附带「祖先里有哪个元素的 className / 标签名」。 */
  const found = { toolbar: null, actions: null, box: null }
  const walk = (node, stack = []) => {
    if (!node || typeof node !== 'object') return
    if (Array.isArray(node)) {
      for (const n of node) walk(n, stack)
      return
    }
    let nextStack = stack
    if (node.type === 'JSXElement' && node.openingElement) {
      const name = node.openingElement.name?.name
      const attrs = node.openingElement.attributes ?? []
      const cls = attrs.find((a) => a.name?.name === 'className')
      const clsText = cls?.value?.value ?? ''
      if (name === 'Toolbar' && !found.toolbar) found.toolbar = node
      if (clsText.includes('f-composer__actions') && !found.actions) found.actions = node
      if (clsText.includes('f-composer__box') && !found.box) found.box = node
      nextStack = [...stack, { name, clsText, node }]
    }
    for (const k of Object.keys(node)) {
      if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
      walk(node[k], nextStack)
    }
  }
  walk(ast.program)

  assert.ok(found.toolbar, '在 Composer.tsx 里找不到 <Toolbar> 元素——结构判据已失联')
  assert.ok(found.actions, '找不到 className 含 f-composer__actions 的元素——结构判据已失联')
  assert.ok(found.box, '找不到 className 含 f-composer__box 的元素')

  /**
   * 某个 JSX 子树里所有**会作为可见文字渲染**的字。
   *
   * 两类节点都要取，但**必须跳过属性位置**：
   * - `JSXText`：标签之间的字（`＋`、`插入`）；
   * - `StringLiteral`：写在表达式里的字（`{polishing ? '优化中…' : '优化指令'}`）——
   *   只取 JSXText 时 `优化指令` 落在三元表达式里，判据会报「工具栏里没有它」（假红）；
   * - **属性值不算**：`title="…（只回填输入框，不发送）"` 里就有「发送」二字，
   *   把它算进来会让「发送不得出现在工具栏」这条判据永远红（本轮实测踩到）。
   *   判据问的是「用户在界面上看到的文字」，不是悬浮提示。
   *
   * 注释（`JSXExpressionContainer` 里的 `JSXEmptyExpression`）结构上不可能命中——
   * 这正是走 AST 而非 `indexOf` 的理由。
   */
  const textsOf = (node) => {
    const out = []
    const rec = (n) => {
      if (!n || typeof n !== 'object') return
      if (Array.isArray(n)) {
        n.forEach(rec)
        return
      }
      if (n.type === 'JSXText') out.push(n.value)
      if (n.type === 'StringLiteral') out.push(n.value)
      for (const k of Object.keys(n)) {
        // `attributes` 是属性数组：里面的 StringLiteral 是 title / aria-label 的值，
        // 不是可见文字。跳过它，但**继续**处理 `children`（那才是可见文字）。
        if (k === 'attributes') continue
        if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
        rec(n[k])
      }
    }
    rec(node)
    return out.join('')
  }

  const toolbarText = textsOf(found.toolbar)
  const actionsText = textsOf(found.actions)
  assert.ok(toolbarText.includes('优化指令'), '「优化指令」必须渲染在 <Toolbar> 内（它是整理草稿，不是提交）')
  assert.ok(toolbarText.includes('压缩上下文'), '「压缩上下文」必须渲染在 <Toolbar> 内')
  assert.ok(actionsText.includes('发送'), '「发送」必须渲染在动作行内')
  assert.ok(!actionsText.includes('优化指令'), '「优化指令」不得出现在动作行（那会把它混进会中断任务的按钮里）')
  assert.ok(!toolbarText.includes('发送'), '「发送」不得出现在工具栏（提交动作不能与整理动作同排）')

  // 顺序：工具栏在 textarea 之前、动作行在它之后（DOM 顺序 = 视觉上下关系）
  const order = []
  const collectOrder = (node) => {
    if (!node || typeof node !== 'object') return
    if (Array.isArray(node)) {
      node.forEach(collectOrder)
      return
    }
    if (node.type === 'JSXElement') {
      const name = node.openingElement.name?.name
      const cls = (node.openingElement.attributes ?? []).find((a) => a.name?.name === 'className')
      const clsText = cls?.value?.value ?? ''
      if (name === 'Toolbar') order.push('toolbar')
      if (clsText.includes('f-composer__input')) order.push('input')
      if (clsText.includes('f-composer__actions')) order.push('actions')
    }
    for (const k of Object.keys(node)) {
      if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
      collectOrder(node[k])
    }
  }
  collectOrder(found.box)
  assert.deepEqual(order, ['toolbar', 'input', 'actions'], `三段的渲染顺序必须是 工具栏 → 输入框 → 动作行，实际 ${order.join(' → ')}`)

  // 容器样式：工具栏与动作行各有一条分隔线（否则分排只是「换行」，看不出层次）
  assert.ok(
    has(block(FEATURES, '.f-composer__box > .u-toolbar'), /border-bottom:/),
    '工具栏必须有下边框（分排靠线条表达，不靠空隙）',
  )
  const act = block(FEATURES, '.f-composer__actions')
  assert.ok(has(act, /border-top:/), '动作行必须有上边框')
  assert.ok(has(act, /flex-wrap:\s*wrap/), '动作行必须允许换行（窄屏不可静默溢出）')
})

t('⑥′ 发送是主操作：实心色底 + 反色字，且箭头不进可访问名', () => {
  const primary = block(UI, '.u-btn--primary')
  assert.ok(
    has(primary, /background:\s*var\(--accent\)/),
    '.u-btn--primary 必须是实心色底（旧实现只染描边，在深色背景上与普通按钮无差别）',
  )
  assert.ok(
    has(primary, /color:\s*var\(--accent-ink\)/),
    '.u-btn--primary 的文字必须用 --accent-ink（对比度由 contrast.test 核对）',
  )
  // 箭头 aria-hidden：可访问名必须仍是「发送」（e2e 用 `name: /^(发送|排队)$/` 定位）
  assert.match(
    COMPOSER_TSX,
    /aria-hidden="true">↑<\/span>\s*发送|aria-hidden="true"\s*>\s*↑/,
    '发送按钮的箭头必须 aria-hidden（否则可访问名变成「↑ 发送」，e2e 定位静默失效）',
  )
})

/**
 * ⑦ 正文不折叠（2026-11 操作者要求）。
 *
 * 旧规则钉的是「折叠行与正文同字号」。现在折叠本身被删除：模型写出来的过程就是
 * 内容，收成一行会让「输出了一大段最后变成一小点」。这条守住删除结果——样式表里
 * 不得再出现 `.f-msg--folded`（组件与 `cut` 也已不再产出它），否则那套视觉会以
 * 死规则的形式长回来，下一次有人按它接线就会把折叠带回来。
 *
 * 反向对照：在 `features.css` 里加回一条 `.f-msg--folded > summary { … }` → 本用例红。
 */
t('⑦ 正文不再有折叠样式（`.f-msg--folded` 必须已删除）', () => {
  assert.ok(
    !/\.f-msg--folded\b/.test(FEATURES),
    'feature 树里还有 .f-msg--folded 规则——折叠已删除，留着它只会让下一个人按它接线',
  )
  const thread = readFileSync(join(ROOT, 'src/features/thread/Thread.tsx'), 'utf8')
  // 正文渲染在 2026-12 搬进 `RowView.tsx`（与「查看被折叠的原文」共用），
  // 两边都要查：只看一处会让折叠样式从另一处悄悄长回来。
  for (const [name, src] of [
    ['Thread.tsx', thread],
    ['RowView.tsx', ROWVIEW_TSX],
  ]) {
    assert.ok(
      !/f-msg--folded|processText/.test(src),
      `${name} 里还有折叠分支——正文必须原样渲染`,
    )
  }
})

/**
 * ⑧ 用户输入必须是**四边方框（气泡）**，且图片住在框里。
 *
 * 真实缺陷（2026-11 操作者要求）：「用户输入的内容在消息流里显示的时候 用方框框住 并且
 * 有图片的话把图片显示出来」，随后明确范围：「我指的不是输入框 而是消息显示」、
 * 「包括任务执行中插入」。
 *
 * 旧实现只染左侧一条边：`.f-msg { border-left: 2px solid var(--line) }` +
 * `.f-msg--user { border-left-color: var(--user-bar) }`，而深色主题里
 * `--user-bar: #2a2a2a` 落在 `--bg: #121214` 上，对比度约 1.1:1 —— 那条边在屏幕上
 * **不存在**。所以判据不是「有没有 border-left」（旧实现有，永远绿），而是：
 * **四边同宽**、有圆角、有底色、宽度收成内容宽。这四条一起才叫「框」。
 *
 * 四边可以是 `border` shorthand，也可以是四条 `border-*` 单写（2026-12 重写改成了
 * 右对齐气泡：`border: 1px solid transparent` + 底色），但**不许可只有一边有边框**。
 *
 * 图片那条走 **AST**：`MessageImages` 必须在 `.f-msg--user` / `.f-msg--inserted`
 * 元素**内部**。用 `indexOf` 判不了——把组件挪到框外面（变成兄弟节点）时，
 * 文件里的字符一个都没变，字符串判据照样绿，而界面上的图已经跟框分家了。
 *
 * 气泡的**对齐方向不锁**：2026-12 起用户输入是右对齐（参考稿形态），
 * 而「框住 + 收成内容宽 + 圆角 + 有底色」四条不变。
 *
 * 反向对照（实测）：把 `.f-msg--user` 改成只有 `border-left` → ⑧ 红并点名缺哪条；
 * 把 `RowView.tsx` user 分支的 `<MessageImages>` 挪出框 → ⑧′ 红。
 */
t('⑧ 用户提问 / 运行中插入都是四边方框（不只染左边一条边）', () => {
  const boxes = [
    ['`.f-msg--user`', block(FEATURES, '.f-msg--user')],
    ['`.f-msg--inserted`', block(FEATURES, '.f-msg--inserted')],
  ]
  for (const [name, body] of boxes) {
    // 四边：shorthand 或四条单写都行，但**不许只有左边一条**。
    const shorthand = /(?:^|;)\s*border:\s*\d+px\s+solid\s/.test(body)
    const fourSides = ['top', 'right', 'bottom', 'left'].every((s) =>
      new RegExp(`(?:^|;)\\s*border-${s}:\\s*\\d+px\\s+solid\\s`).test(body),
    )
    assert.ok(
      shorthand || fourSides,
      `${name} 必须写四边边框（\`border:\` shorthand 或四条 \`border-*\`）—— 只染 \`border-left\` 时` +
        '深色主题下的边对比度约 1.1:1，屏幕上等于没有框（这正是操作者要求加框的起因）',
    )
    assert.ok(has(body, /border-radius:/), `${name} 必须有圆角（无圆角是「表格单元格」，不是气泡）`)
    assert.ok(has(body, /background:\s*var\(--/), `${name} 必须有底色（只有描边的框在长会话里与正文难以区分）`)
    assert.ok(has(body, /(?:^|;)\s*padding:/), `${name} 必须有内边距（贴边的字看着像被裁掉）`)
    // 一句话不该被拉成整行：宽度收成内容宽 + `align-self` 抵消父级 flex 列的 stretch
    assert.ok(
      has(body, /width:\s*fit-content/),
      `${name} 必须 \`width: fit-content\`（否则「好」「继续」这种一行的输入会变成整行宽的横条）`,
    )
    assert.ok(
      has(body, /align-self:\s*flex-(start|end)/),
      `${name} 必须显式 \`align-self\` —— \`.f-thread__scroll\` 是 flex 列，` +
        '默认 stretch 会把框拉满，`width: fit-content` 单靠自己撑不住',
    )
    // `max-width` 不得在这里另写一份：`.f-msg` 已经用 `var(--read-width)` 约束过，
    // 抄一份 `100%` 就等于把「阅读宽度」这个旋钮复制成两份。
    // `max-width` 不得在这里另写一份 `100%`：`.f-msg` 已经用 `var(--read-width)` 约束过，
    // 抄一份 `100%` 就等于把「阅读宽度」这个旋钮复制成两份。给一个更窄的上限（气泡不占满整行）是允许的。
    assert.ok(
      !/max-width:\s*(100%|var\(--read-width\))/.test(body),
      `${name} 不得重写 max-width: 100% —— 宽度上限由 \`.f-msg\` 的 \`var(--read-width)\` 统一管`,
    )
  }
})

t('⑧′ 图片渲染在方框**内部**（不是兄弟节点），否则「框住的内容」与图会分家', () => {
  // 2026-12：user / inserted 两条分支随行渲染一起搬进 `RowView.tsx`（压缩后
  // 「查看被折叠的原文」要复用同一份渲染器，见 `RowView.tsx` 文件头）。
  // 判据跟着**实现所在文件**走，不是跟着文件名走——对着旧文件断言会让这条静默失联。
  const ast = parse(ROWVIEW_TSX, {
    sourceType: 'module',
    plugins: ['jsx', 'typescript'],
    errorRecovery: true,
  })

  /**
   * 找 className 精确含某串的 JSXElement，并返回它的子树里所有元素的 className 列表。
   *
   * 用 AST 而非字符串：判据问的是「`MessageImages` 是不是这个 div 的孩子」，
   * 这是结构关系，字符串层面把组件挪出框时文件内容可以完全相同。
   */
  const findBox = (cls) => {
    let hit = null
    const rec = (n) => {
      if (!n || typeof n !== 'object' || hit) return
      if (Array.isArray(n)) {
        for (const c of n) rec(c)
        return
      }
      if (n.type === 'JSXElement') {
        const attrs = n.openingElement.attributes ?? []
        const clsAttr = attrs.find((a) => a.name?.name === 'className')
        const clsText = clsAttr?.value?.value ?? ''
        if (clsText.split(/\s+/).includes(cls)) hit = n
      }
      for (const k of Object.keys(n)) {
        if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
        rec(n[k])
      }
    }
    rec(ast.program)
    return hit
  }

  /** 子树里出现的组件名 / className（含深层）。 */
  const namesIn = (node) => {
    const out = { components: new Set(), classes: new Set() }
    const rec = (n) => {
      if (!n || typeof n !== 'object') return
      if (Array.isArray(n)) {
        for (const c of n) rec(c)
        return
      }
      if (n.type === 'JSXElement') {
        const name = n.openingElement.name?.name
        if (name) out.components.add(name)
        const attrs = n.openingElement.attributes ?? []
        const clsAttr = attrs.find((a) => a.name?.name === 'className')
        for (const c of String(clsAttr?.value?.value ?? '').split(/\s+/)) if (c) out.classes.add(c)
      }
      for (const k of Object.keys(n)) {
        if (k === 'openingElement' || k === 'closingElement') continue
        if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
        rec(n[k])
      }
    }
    rec(node)
    return out
  }

  for (const [cls, label] of [
    ['f-msg--user', '用户提问'],
    ['f-msg--inserted', '任务执行中插入'],
  ]) {
    const box = findBox(cls)
    assert.ok(box, `RowView.tsx 里找不到 className 含 \`${cls}\` 的 JSX 元素——结构判据已失联`)
    const inside = namesIn(box)
    assert.ok(
      inside.components.has('MessageImages'),
      `${label}行（\`${cls}\`）里必须渲染 <MessageImages> —— ` +
        '图片不进 content 列，不渲染这一列就等于图从来没被发出去（操作者报过「没有图片反馈」）',
    )
    // 正文同理：`f-msg__body` 必须在框内，否则框里只剩图
    assert.ok(
      inside.classes.has('f-msg__body'),
      `${label}行（\`${cls}\`）的正文容器 \`.f-msg__body\` 必须在框内`,
    )
  }

  // 插入行还要保住徽标：它是「这是运行中插进来的」的唯一可见线索。
  const inserted = namesIn(findBox('f-msg--inserted'))
  assert.ok(
    inserted.classes.has('f-msg__meta'),
    '插入行（`.f-msg--inserted`）的角标容器 `.f-msg__meta` 必须在框内',
  )
})

/*
 * ⑫ 散文与代码的宽度必须**分开**（2026-11-19，学 Claude Code 的 `maxProseWidth`）。
 *
 * 两条都各自对应一个真实现象：
 *
 * 1. **散文不收窄**：宽屏下行长轻松破 100 字符，回读时眼睛要横向大幅扫视，
 *    读完一行容易串行。`--read-width` 是 `100%`，它管的是「行的容器别在右侧留空带」
 *    —— 那是另一个问题（2026-10-27 操作者截图的正是那个），两者不能共用一个值。
 * 2. **代码被一起收窄**：给 `.f-md` 整块加 `max-width` 会连 `pre` 与 `table` 一起收，
 *    而它们**越宽越好读**（多 20px 就是少折一次行）。所以判据必须要求
 *    「收窄规则点名了散文元素，且**没有**波及 pre/table」。
 *
 * 反向对照（实测）：
 * - 删掉 `:where(.f-md > p, …)` 那条规则 → ⑫ 红（散文宽度不再受约束）；
 * - 把它的选择器改成裸 `.f-md` → ⑫ 红（`pre` / `table` 被连带收窄）；
 * - 把 `--prose-width` 从 tokens.css 删掉 → `tokens.test` 会先红（引用了未定义的令牌）。
 */
t('⑫ 散文收窄到 --prose-width，而代码块与表格保持满宽', () => {
  // ① 令牌必须在场，且必须与 `--read-width` 是两个不同的名字（否则等于没拆）
  assert.ok(
    /--prose-width\s*:/.test(TOKENS),
    'tokens.css 必须有 --prose-width：散文行长与行容器宽度是两件事，共用一个令牌就退化成改前',
  )
  assert.ok(
    /--read-width\s*:/.test(TOKENS),
    'tokens.css 的 --read-width 不得删除（它是核心令牌，管行容器）',
  )

  // ② 散文元素必须被点名收窄。逐个点名而不是靠 `.f-md` 整体：
  //    整体收会把 pre / table 一起带走。
  const proseRule = /:where\(([^)]*)\)\s*\{([^}]*)\}/.exec(FEATURES)
  assert.ok(
    proseRule,
    'feature 树缺 `:where(...)` 散文收窄规则——散文会铺满整行（宽屏下超过可读行长）',
  )
  const selectors = proseRule[1]
  for (const el of ['p', 'ul', 'ol', 'blockquote']) {
    assert.ok(
      new RegExp(`\\.f-md\\s*>\\s*${el}\\b`).test(selectors),
      `散文收窄规则必须点名 \`.f-md > ${el}\`（当前选择器：${selectors.trim()}）`,
    )
  }
  assert.ok(
    /max-width:\s*var\(--prose-width\)/.test(proseRule[2]),
    '散文收窄规则的 max-width 必须取 var(--prose-width)',
  )

  // ③ 反向：收窄规则**不得**把 pre / table 圈进去（那是拆分的目的所在）
  for (const el of ['pre', 'table']) {
    assert.ok(
      !new RegExp(`\\.f-md\\s*>\\s*${el}\\b`).test(selectors),
      `散文收窄规则不得包含 \`.f-md > ${el}\`：代码块与表格越宽越好读，` +
        '把它们一起收窄与这条改动的目的正好相反',
    )
  }

  // ④ `.f-md` 本身不带 max-width：带了就会连 pre/table 一起收，
  //    而且上面 ② 的点名就失去意义（等于两处各管一半）。
  const mdBody = block(FEATURES, '.f-md', 'feature 树')
  assert.ok(
    !has(mdBody, /max-width\s*:/),
    '`.f-md` 自身不得设 max-width —— 那会把 pre / table 一起收窄，' +
      '宽度只该在散文元素上收敛（见 ⑫ 的注释）',
  )

  // ⑤ 取值必须用 `em`，不得用 `ch`（2026-11-19 实测两次踩到，代价是正文只占一半宽度）。
  //    `ch` = 「0」的宽度 = 本机 7.01px，而一个中文字是 13px —— 它描述的是西文数字，
  //    与中文正文的字宽无关。用它算行长必然偏小，且 `min(72ch, 46em)` 会专挑小的那个。
  const proseVal = /--prose-width\s*:\s*([^;]+);/.exec(TOKENS)
  assert.ok(proseVal, 'tokens.css 缺 --prose-width 的取值')
  assert.ok(
    !/\d\s*ch\b/.test(proseVal[1]),
    `--prose-width 不得用 ch（当前值 ${proseVal[1].trim()}）：ch 是西文「0」的宽度` +
      '（实测 7.01px），与中文字宽（13px）无关，算出来会偏小一半',
  )
  assert.ok(
    /\d\s*em\b/.test(proseVal[1]),
    `--prose-width 应当用 em（1em = 一个中文字宽，跟随字号）：当前值 ${proseVal[1].trim()}`,
  )
})

// ---------------------------------------------------------------------------
// ⑬ 主界面的**小图标按钮**同样受 24×24 下限约束（WCAG 2.5.8）
// ---------------------------------------------------------------------------

/**
 * 为什么需要这一条：`visualPolish` ③ 只守设置弹窗里的五类控件，而主界面（侧栏 /
 * 顶栏 / 右栏）从来没有被判过。2026-11-25 真机扫描（1440 + 390 两档）实测出一批：
 *
 *   `.f-sidebar__ren` 18×11  改名（会话行的唯一改名入口）
 *   `.f-sidebar__ws-ren` 18×11  工作区改名
 *   `.f-sidebar__ws-add` 20×20  在该工作区新建会话
 *   `.f-sidebar__pin` 20×20     置顶
 *   `.app__title-edit` 17×24    顶栏改名
 *   `.f-panels__diag > summary` 225×17.6  右栏「诊断」折叠条
 *
 * 全部**不会让任何现有用例变红**：功能是对的，只是点在 11px 的高度上极易点空，
 * 而其中三个是「改名 / 新建 / 置顶」这类高频动作。
 *
 * 判据取 `min-height`/`height` 与 `min-width`/`width` 的较大者，两轴都要 ≥ 24：
 * 只有一轴达标时命中区仍是一条细缝（`.app__title-edit` 修前正是 17×24）。
 * `::after` 扩大命中区的写法（`.u-field__info`）在这里不算数——那是特例，
 * 它必须保持 14px 的字形盒子才能与标签基线对齐，见 `ui.css` 那段注释。
 */
t('⑬ 主界面小图标按钮的命中区 ≥ 24×24（实测修前 5 个低于下限）', () => {
  const targets = [
    ['.f-sidebar__ren', FEATURES],
    ['.f-sidebar__ws-ren', FEATURES],
    ['.f-sidebar__ws-add', FEATURES],
    ['.f-sidebar__pin', FEATURES],
    ['.f-sidebar__clear', FEATURES],
    /* 删除按钮：最容易漏的一颗——它默认 `opacity: 0`（悬停才显形），
       截图与「可见元素」扫描都看不到它，而它是**不可撤销**的动作。 */
    ['.f-sidebar__del', FEATURES],
    ['.app__title-edit', APP_CSS],
  ]
  const px = (body, prop) => {
    const m = new RegExp(`(?:^|[;{\\s])${prop}:\\s*([\\d.]+)px`).exec(body)
    return m ? Number(m[1]) : 0
  }
  const bad = []
  for (const [sel, css] of targets) {
    const body = block(css, sel)
    const w = Math.max(px(body, 'width'), px(body, 'min-width'))
    const h = Math.max(px(body, 'height'), px(body, 'min-height'))
    if (w < 24 || h < 24) bad.push(`${sel} = ${w}×${h}`)
  }
  assert.deepEqual(
    bad,
    [],
    '这些主界面图标的命中区低于 24×24（WCAG 2.5.8）：\n  ' +
      bad.join('\n  ') +
      '\n修法：加 width/height（或 min-width/min-height）到 24px，' +
      '**字号不要跟着放大**——变大的是命中区，不是图标。',
  )

  // 右栏「诊断」折叠条：`summary` 的行高由 `min-height` 决定
  const diag = block(FEATURES, '.f-panels__diag > summary')
  assert.ok(
    px(diag, 'min-height') >= 24,
    `右栏「诊断」折叠条的命中高度必须 ≥ 24px（修前实测 17.6）。实际：${diag.replace(/\s+/g, ' ').trim()}`,
  )

  /*
   * 设置弹窗里还有两颗**文字型**跨行按钮同样低于下限（2026-11-25 实测）：
   *   `.f-set__fold-head` 1120×20.4（「▸ 4 个工具」整行是开关）
   *   `.f-set__link` 285×20.4（任务历史里「打开那个会话」）
   * 它们没有固定宽高，只能靠 `min-height` 抬命中区。
   */
  for (const sel of ['.f-set__fold-head', '.f-set__link', '.f-set__clamp-btn']) {
    const body = block(FEATURES, sel)
    assert.ok(
      px(body, 'min-height') >= 24,
      `${sel} 必须有 min-height ≥ 24px（修前实测 20.4 / 17.6 高）。实际：${body.replace(/\s+/g, ' ').trim()}`,
    )
  }
})

await runCases(cases)
