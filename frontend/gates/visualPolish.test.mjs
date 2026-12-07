// 门禁：设置页的**视觉层级 + 可点尺寸 + 焦点可见**（静态，不启浏览器）。
//
// 为什么单列一条（与 `contrast` / `layoutContract` 的分工）：
// - `contrast` 只核对「文字色 × 表面色」的对比度，抓不到「两个同级标题只差 1.5px」；
// - `layoutContract` 只守「栅格 / 单位 / ⓘ / 弹窗底色」这些**结构**决定；
// - `narrowLayout` 只守「溢出与换行」。
// 本轮（2026-11 设置页打磨）修掉的那批缺陷**一条都不在上面三者的判据范围内**：
//   ① 六个分区是六块平铺文字，之间只有 16px 空白 —— 一屏下去要先读字才知道哪行是标题；
//   ② 页面标题 13px / 分区标题 11.5px / 字段标签 11.5px，三者差 1.5px 以内，层级读不出来；
//   ③ 17 个控件小于 24px 可点尺寸（关闭 ✕ 17×18、步进 22×22、开关 34×18、「浏览…」19 高）；
//   ④ `input:focus` 写了 `outline: none`，把全局 `:focus-visible` 环一起吃掉 ——
//      键盘用户在十几个字段间 Tab 时只有 1px 边框变色这一个线索；
//   ⑤ 字号滑块直接继承 `.u-input`，渲染成一个 1138×26 的**空输入框**外观；
//   ⑥ 导航选中态只有底色 + 文字色两档亮度（色觉障碍下不可辨）。
//
// 判据取向与既有门禁一致：只查**必须存在**的声明与**可计算的关系**（例如字号必须严格递减），
// 不锁具体像素值（取值会随设计调整漂移，锁死会让门禁变成一碰就红的脆弱断言）。
//
// 反向对照（逐条做过，见各用例末尾）：
//   ① 删 `.f-set__section` 的 `border` → ① 红；
//   ② 把 `.f-set__sec-title h3` 的 `--fs-13` 改回 `--fs-115` → ② 红；
//   ③ 把 `.u-btn--icon` 的 `24px` 改回 `22px` → ③ 红；
//   ④ 删 `.u-input:focus-visible` 整块 → ④ 红；
//   ⑤ 删 `.f-set__range` 的 `appearance: none` → ⑤ 红；
//   ⑥ 删 `.f-set__nav-item--active` 的 `border-left-color` → ⑥ 红。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCssStripped } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))

/** 剥注释：注释里的示例声明曾让 `narrowLayout` 与 `tokens` 假绿（本仓记过两次）。 */
const stripCssComments = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '')

const FEATURES = readFeatureCssStripped()
const UI = stripCssComments(readFileSync(join(ROOT, 'src/ui/ui.css'), 'utf8'))
const TOKENS_RAW = readFileSync(join(ROOT, 'src/styles/tokens.css'), 'utf8')
const TOKENS = stripCssComments(TOKENS_RAW)
const MODEL = readFileSync(join(ROOT, 'src/features/settings/settingsModel.ts'), 'utf8')
const SETTINGS_UI = readFileSync(join(ROOT, 'src/features/settings/ui.tsx'), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取一条规则的正文（找不到即红——判据失联必须当场暴露）。 */
function block(css, selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`${esc}\\s*\\{([^}]*)\\}`).exec(css)
  assert.ok(m, `找不到规则 ${selector} { … }——判据已失联，先修本门禁`)
  return m[1]
}

/**
 * 取**包含**该选择器的规则正文：扫所有 `选择器列表 { … }` 块，按逗号拆开逐个精确比对。
 *
 * 为什么需要它（本轮实测踩到）：`.f-set__card` 与 `.f-set__model` 共用同一块声明，
 * 文件里根本不存在 `.f-set__card {` 这个字面量。用 `block()` 会报「规则找不到」，
 * 而报的错看起来像「选择器改名了」——把人往错误方向带。
 * 按逗号拆开比正则里塞 `[^{}]*` 更可靠：后者会跨越无关文本匹配。
 */
function ruleBody(css, selector) {
  for (const m of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const sels = m[1]
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean)
    if (sels.includes(selector)) return m[2]
  }
  assert.fail(`找不到包含 ${selector} 的规则块——判据已失联，先修本门禁`)
}

/** 取某个 `@media` 块的正文（花括号配平）。 */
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

/** 令牌名 → 像素值（支持 `--fs-11: 11px;` 这种直接量）。 */
function tokenPx(name) {
  const m = new RegExp(`${name}\\s*:\\s*([\\d.]+)px`).exec(TOKENS)
  assert.ok(m, `tokens.css 里找不到 ${name} 的像素值`)
  return Number(m[1])
}

/** 从声明体里取某个属性声明（`font-size: var(--fs-13)` → `--fs-13`）。 */
function varOf(body, prop) {
  const m = new RegExp(`(?:^|;)\\s*${prop}\\s*:\\s*var\\((--[a-z0-9-]+)\\)`).exec(body)
  return m ? m[1] : null
}

/** 声明体里的数值型尺寸（`min-height: 24px` → 24；没有则 null）。 */
function pxOf(body, prop) {
  const m = new RegExp(`(?:^|;)\\s*${prop}\\s*:\\s*([\\d.]+)px`).exec(body)
  return m ? Number(m[1]) : null
}

// ---------------------------------------------------------------------------

t('自检：四份语料都取到了足量内容（路径写错会让下面几条全绿）', () => {
  assert.ok(FEATURES.length > 20000, `feature 树（styles/feature/*.css）只读到 ${FEATURES.length} 字符——路径不对`)
  assert.ok(UI.length > 3000, `ui.css 只读到 ${UI.length} 字符——路径不对`)
  assert.ok(TOKENS.length > 2000, `tokens.css 只读到 ${TOKENS.length} 字符——路径不对`)
  assert.ok(MODEL.length > 5000, `settingsModel.ts 只读到 ${MODEL.length} 字符——路径不对`)
})

// ---------------------------------------------------------------------------
// ① 分区必须是**卡片**（否则六个分区是一堵平铺的文字墙）
// ---------------------------------------------------------------------------

t('① 分区是卡片：有边框 + 有底色（只靠 16px 空白分隔等于没有分隔）', () => {
  /*
   * 真实形态（2026-11 截图）：通用分区的多个 section 依次平铺，而它们之间的唯一区别是
   * 16px 空白与一行略粗的 h3 —— 1440×900 截图上整块正文看起来是同一种东西的连续堆叠。
   *
   * 判据必须是「边框 + 底色」两者都要：只有边框时深色主题下 1px 线几乎看不见
   * （`--line` 与 `--panel` 的亮度只差 0.008）；只有底色时与 `.f-set__card` 那层
   * 分不出「分区」与「分区里的卡片」。
   */
  const sec = block(FEATURES, '.f-set__section')
  assert.ok(
    /(?:^|[;{\s])border:\s*1px solid var\(--line\)/.test(sec),
    `.f-set__section 必须有 1px 边框（否则分区之间只有空白，读不出「块」的边界）。实际：${sec.replace(/\s+/g, ' ').trim()}`,
  )
  assert.ok(
    /(?:^|[;{\s])background:\s*var\(--panel\)/.test(sec),
    `.f-set__section 必须有底色（否则只靠边框划线，深色下 1px 线几乎不可见）`,
  )
  // 分区标题与正文之间要有一条分隔线：h3 不然只是「一行加粗的字」，不是这一块的表头
  const head = block(FEATURES, '.f-set__sec-head')
  assert.ok(
    /border-bottom:\s*1px solid var\(--line\)/.test(head),
    '.f-set__sec-head 必须有下边框（标题 = 表头，不是「加粗的一行字」）',
  )
})

t('①′ 卡片底色必须与分区底色**不同**（同色时只剩 1px 边框，等于没有卡片）', () => {
  // 真实形态：分区是 --panel，卡片若也取 --panel，一屏 6 张模型卡看起来是一个长列表。
  const secBg = varOf(block(FEATURES, '.f-set__section'), 'background')
  // 卡片规则是**选择器列表**（`.f-set__card,\n.f-set__model { … }`）：
  // 逐个选择器取，任一个与分区同色即红（列表里只要一个没改，那一类卡片仍然是平的）。
  const cardBgs = ['.f-set__card', '.f-set__model'].map((sel) => [sel, varOf(ruleBody(FEATURES, sel), 'background')])
  assert.ok(secBg, '.f-set__section 的 background 必须是令牌（不能是字面量）')
  for (const [sel, bg] of cardBgs) {
    assert.ok(bg, `${sel} 的 background 必须是令牌`)
    assert.notEqual(
      bg,
      secBg,
      `${sel} 与分区取了同一个底色令牌（${bg}）——卡片会与容器糊成一片`,
    )
  }
})

// ---------------------------------------------------------------------------
// ② 标题层级必须**严格递减**（同字号 = 没有层级）
// ---------------------------------------------------------------------------

t('② 三级标题字号严格递减：页面标题 > 分区标题 > 字段标签', () => {
  /*
   * 真实形态（修前）：h2 = 13px、h3 = 11.5px、`.u-field__label` = 11.5px。
   * 分区标题与字段标签**同值**，而页面标题也只大 1.5px —— 一屏下去读不出
   * 「我在哪个分区 / 这一块叫什么 / 这个字段叫什么」，只能靠位置猜。
   *
   * 判据比的是**解析出来的像素值**，不是令牌名：令牌可以挑不同的名字却填同一个值
   * （那正是修前的形态之一），只有数值比较能抓住它。
   */
  const h2 = varOf(block(FEATURES, '.f-set__head-text h2'), 'font-size')
  const h3 = varOf(block(FEATURES, '.f-set__sec-title h3'), 'font-size')
  const label = varOf(block(UI, '.u-field__label'), 'font-size')
  assert.ok(h2 && h3 && label, `三级标题都要用令牌定字号（h2=${h2} h3=${h3} label=${label}）`)
  const [a, b, c] = [tokenPx(h2), tokenPx(h3), tokenPx(label)]
  assert.ok(
    a > b,
    `页面标题(${a}px) 必须大于分区标题(${b}px) —— 同值或更小时「我在哪个分区」读不出来`,
  )
  assert.ok(
    b > c,
    `分区标题(${b}px) 必须大于字段标签(${c}px) —— 修前两者都是 11.5px，层级不存在`,
  )
  // 相邻两级至少差 1px：11.5 → 12.5 这种「差半像素」在 100% 缩放下肉眼分不出
  assert.ok(a - b >= 1 && b - c >= 1, `相邻两级字号至少差 1px（实测 ${a}/${b}/${c}）`)
})

t('②′ 章节说明与提示文字**弱于**它所属的标题（不能反过来）', () => {
  // 说明用 --text-dim 或更弱：它比标题更亮/更深都会抢走层级
  const secTitle = varOf(block(FEATURES, '.f-set__sec-title h3'), 'color')
  const secDesc = varOf(block(FEATURES, '.f-set__sec-desc'), 'color')
  assert.ok(secTitle && secDesc, '分区标题与说明都必须用令牌取色')
  const weight = { '--bright': 3, '--text': 2, '--text-dim': 1, '--text-faint': 0 }
  assert.ok(
    weight[secDesc] < weight[secTitle],
    `说明文字(${secDesc}) 必须弱于标题(${secTitle})`,
  )
})

// ---------------------------------------------------------------------------
// ③ 可点尺寸下限（WCAG 2.5.8 Target Size Minimum = 24×24）
// ---------------------------------------------------------------------------

t('③ 所有可点控件的高度 ≥ 24px（实测修前有 17 个低于它）', () => {
  /*
   * 真实读数（修前，1440×900 设置弹窗内 27 个按钮）：
   *   `.u-modal__x` 17×18、`.u-btn--icon` 22×22（8 颗）、`.f-set__switch` 34×18（3 颗）、
   *   `.u-btn--sm` 19 高（浏览… / 还原 / 复制 / 重新生成 / 编辑 / 删除 共 6 颗）。
   *
   * 为什么这一条值得进门禁：这些都是**即时落盘**或**不可撤销**的动作 ——
   * 步进按钮改一位数字就写库，开关点空就改配置，「重新生成」会作废其它设备的登录。
   * 鼠标在触控板上手抖一下就点到隔壁，而界面上不会留下任何说明。
   *
   * 判据取 `min-height` 或 `height`（两者任一对即可）：`.u-btn--sm` 用 min-height
   * （内容多时还要能长高），`.u-btn--icon` 用固定 height（图标必须正方）。
   */
  const targets = [
    ['.u-btn--sm', UI],
    ['.u-btn--icon', UI],
    ['.u-modal__x', UI],
    ['.f-set__switch', FEATURES],
    ['.f-set__nav-suggest', FEATURES],
    /*
      工具栏里的会话模型选择器在 2026-11 之前是**原生 `<select>`**，实测只有 **19px** 高
      ——它不在上面任何一条规则的覆盖范围内，于是这条门禁一直是绿的。
      置灰后第一次点击不生效（实测 Playwright 报 `element is not enabled`）。

      现在它们与 `.u-btn--sm` 共用同一个触发按钮类，所以断言「那个类真的带 min-height」
      就够——**不要**在这里再写一条 `.app__model-select { min-height: 24px }`：
      两处各写一份高度，改一处漏一处的那天，按钮会用**别的**理由长得对，
      而门禁照样绿（本仓记过的「两处实现同一判据」形态）。
    */
  ]
  const bad = []
  for (const [sel, css] of targets) {
    const body = block(css, sel)
    const h = Math.max(pxOf(body, 'min-height') ?? 0, pxOf(body, 'height') ?? 0)
    if (h < 24) bad.push(`${sel} = ${h}px`)
  }
  assert.deepEqual(
    bad,
    [],
    `这些控件的可点高度低于 24px（WCAG 2.5.8）：\n  ${bad.join('\n  ')}\n` +
      '历史读数：关闭 ✕ 17×18、步进 22×22、开关 34×18、小按钮 19 高，共 17 个低于下限。',
  )
  // 宽也要够：`.u-btn--icon` 是正方形按钮，只抬高会变成「竖着的 24×14」
  const icon = block(UI, '.u-btn--icon')
  assert.ok((pxOf(icon, 'width') ?? 0) >= 24, '.u-btn--icon 的宽度也要 ≥ 24px')
  /*
    自检：`u-btn--sm` 的 min-height 必须**真的存在**。
    上一轮它被删掉时，上面的循环会因为 `pxOf` 返回 0 而报红——这条断言是给
    「有人把 `pxOf` 改成 `parseInt(...) || 0`」之类**让 0 与 NaN 同形**的写法兜底：
    那种写法下 19 会被 `||` 吃成 0，读数与「没有该声明」不可区分。
  */
  assert.ok(
    (pxOf(block(UI, '.u-btn--sm'), 'min-height') ?? 0) >= 24,
    '.u-btn--sm 必须有 min-height ≥ 24px（选择器的触发按钮靠它拿到可点下限）',
  )
})

t('③′ 开关的滑块行程跟着尺寸走（改轨道忘了改 translateX = 滑块跑出轨道）', () => {
  /*
   * 这条是**同一次改动的配套**：轨道从 34×18 改成 40×24、滑块从 12px 改成 16px，
   * 行程必须从 16px 改成 18px（= 40 − 2×1 border − 2×2 padding − 16）。
   * 漏改的症状不是「动画不对」，而是**开着的时候滑块画到轨道外**（截图上像 bug）。
   * 判据用几何关系而不是写死 18：轨道/内边距/滑块加起来必须等于 translateX。
   */
  const track = block(FEATURES, '.f-set__switch')
  const knob = block(FEATURES, '.f-set__knob')
  const on = block(FEATURES, '.f-set__switch--on .f-set__knob')
  const w = pxOf(track, 'width')
  const h = pxOf(track, 'height')
  const kw = pxOf(knob, 'width')
  const border = (/border:\s*(\d+)px/.exec(track) ?? [0, 0])[1]
  const pad = (/padding:\s*0 (\d+)px/.exec(track) ?? [0, 0])[1]
  assert.ok(w && h && kw, `轨道与滑块的尺寸都要是像素值（w=${w} h=${h} knob=${kw}）`)
  const expect = w - 2 * Number(border) - 2 * Number(pad) - kw
  const m = /translateX\((\d+)px\)/.exec(on)
  assert.ok(m, '.f-set__switch--on .f-set__knob 必须用 translateX(<px>) 定位')
  assert.equal(
    Number(m[1]),
    expect,
    `滑块行程应为 ${expect}px（轨道 ${w} − 2×border ${border} − 2×padding ${pad} − 滑块 ${kw}），` +
      `实际 translateX(${m[1]}px) —— 对不上时滑块会画到轨道外`,
  )
})

// ---------------------------------------------------------------------------
// ④ 键盘焦点必须有第二通道
// ---------------------------------------------------------------------------

t('④ 输入框的键盘焦点有实心描边（`:focus` 的 `outline: none` 不得是唯一形态）', () => {
  /*
   * 真实读数（修前，真实浏览器）：`input.focus()` 之后
   * `getComputedStyle(input).outlineStyle === 'none'`。
   * 成因：`.u-input:focus { outline: none }` 把 `base.css` 的全局
   * `:focus-visible { outline: 1px solid var(--accent) }` 一起吃掉了
   * （同特异性、源顺序在后），于是键盘用户在十几个字段之间 Tab 时，
   * 唯一的位置线索是 1px 边框由灰变蓝 —— 低亮屏与色觉障碍下几乎不存在。
   *
   * 判据：必须存在 `.u-input:focus-visible` 规则，且它给出可见的 `outline`。
   * 只查「有 outline 字样」不够（`outline: none` 也匹配），所以再挡一次样式。
   */
  const m = /\.u-input:focus-visible\s*\{([^}]*)\}/.exec(UI)
  assert.ok(
    m,
    '.u-input:focus-visible 必须有自己的规则 —— `.u-input:focus { outline: none }` 会吃掉全局焦点环，' +
      '键盘用户只剩 1px 边框变色这一个线索',
  )
  const body = m[1]
  assert.ok(/outline:\s*\d+px solid/.test(body), `焦点环必须是实心描边（实际：${body.replace(/\s+/g, ' ').trim()}）`)
  assert.ok(!/outline:\s*none/.test(body), '焦点环不得是 none')
  // 组件侧：滑块与自定义按钮也要有同一个环（它们是自绘控件，全局 :focus-visible 只管 outline 属性）
  assert.ok(
    /\.f-set__range:focus-visible\s*\{[^}]*outline:\s*\d+px solid/.test(FEATURES),
    '字号滑块必须有自己的 :focus-visible 环（自绘控件）',
  )
})

// ---------------------------------------------------------------------------
// ⑤ 字号滑块不能长成一个空输入框
// ---------------------------------------------------------------------------

t('⑤ 字号滑块是自绘滑轨，不继承输入框外观', () => {
  /*
   * 真实读数（修前）：`#set-font` 是 1138×26、`border: 1px solid #b9b9ac`、
   * `background: #efefec`、`appearance: auto`、`accent-color: auto` ——
   * 也就是说它渲染成一个**空的输入框**加一条系统默认滑轨。用户看到的是一个
   * 「看起来能打字但打不进去」的框（操作者截图里的第一眼困惑）。
   *
   * 三条都是必要的：去掉继承来的边框/底色、关掉原生外观、自绘拇指并染色。
   * 只做前两条时滑轨会变成透明的（原生外观关掉而没画轨道）——那更糟。
   */
  const body = block(FEATURES, '.f-set__range')
  assert.ok(/appearance:\s*none/.test(body), '.f-set__range 必须 appearance: none（否则三套主题各拿各的系统外观）')
  assert.ok(
    /(?:^|[;{\s])border:\s*0/.test(body),
    `.f-set__range 必须去掉 .u-input 继承来的 1px 边框（修前它就是个空输入框）。实际：${body.replace(/\s+/g, ' ').trim()}`,
  )
  assert.ok(
    /(?:^|[;{\s])background:\s*transparent/.test(body),
    '.f-set__range 的底色必须透明（继承来的 --bg 会让它看起来像输入框）',
  )
  // 自绘轨道与拇指：两个伪元素都要在，且拇指用强调色（跟随主题）
  for (const pseudo of ['::-webkit-slider-runnable-track', '::-webkit-slider-thumb']) {
    const r = new RegExp(`\\.f-set__range${pseudo.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\{([^}]*)\\}`).exec(FEATURES)
    assert.ok(r, `缺 .f-set__range${pseudo} —— 关掉原生外观后轨道/拇指会画不出来`)
  }
  const thumb = /\.f-set__range::-webkit-slider-thumb\s*\{([^}]*)\}/.exec(FEATURES)[1]
  assert.ok(
    /background:\s*var\(--accent\)/.test(thumb),
    `滑块拇指必须用 --accent（原生拇指在深色底上是个白点，且不跟随主题）。实际：${thumb.replace(/\s+/g, ' ').trim()}`,
  )
})

// ---------------------------------------------------------------------------
// ⑥ 选中态不得只靠颜色单通道
// ---------------------------------------------------------------------------

t('⑥ 导航选中态有形状通道（左侧强调条），不只换底色', () => {
  /*
   * 修前选中态 = `background: --panel-2` + `color: --bright` 两档亮度。
   * 在低亮屏上这两档差得很小，而色觉障碍用户读不出「哪个分区是当前的」——
   * 那是导航唯一需要传达的状态。
   *
   * 第二通道必须是**形状**（边框/竖条），不是另一个颜色：
   * `border-left-color` 在未选中态是 `transparent`（占位，不位移）。
   */
  const active = block(FEATURES, '.f-set__nav-item--active')
  assert.ok(
    /border-left-color:\s*var\(--accent\)/.test(active),
    `.f-set__nav-item--active 必须有左侧强调条（第二通道）。实际：${active.replace(/\s+/g, ' ').trim()}`,
  )
  const item = block(FEATURES, '.f-set__nav-item')
  assert.ok(
    /border-left:\s*2px solid transparent/.test(item),
    '.f-set__nav-item 必须有 2px transparent 左边框占位 —— 否则选中时整项右移 2px（点一下会跳）',
  )
  // 选中态不得是纯色差：背景之外还得有至少一项非颜色声明
  assert.ok(
    /border-left-color/.test(active),
    '选中态必须有颜色之外的区分（这里是边框，形状通道）',
  )
})

// ---------------------------------------------------------------------------
// ⑦ 导航图标不得是 emoji
// ---------------------------------------------------------------------------

t('⑦ 导航图标只用普通符号字形，不用 emoji（U+1F300+）', () => {
  /*
   * 真实读数（修前）：扩展/集成/运行/预览四项的图标是 🧩 🔌 📊 👁，
   * 而通用/模型是 ⚙ ✦ —— 两类字形**混排在同一列**，后果有三：
   *   ① emoji 是彩色位图，不跟随 `color`（悬停/选中染色对它无效）；
   *   ② 渲染宽度差一倍（实测 emoji 17.85px vs 符号 10.96px @13px），
   *      而图标格是 `width: 1.2em`（13.8px）—— emoji 溢出格子，把标签推偏；
   *   ③ 11px 的导航项里彩色 emoji 缩成一坨花斑，三套主题下亮度都不协调。
   *
   * 判据：注册表里每个 `ico` 的码点都必须 < 0x1F000。
   */
  const icons = [...MODEL.matchAll(/ico:\s*'([^']+)'/g)].map((m) => m[1])
  // 数字只守「解析没失联」：分区增删时跟着改这里，别让它变成分区数的第二作者。
  assert.ok(icons.length === 8, `应解析到 8 个图标，实际 ${icons.length}（判据已失联）`)
  const bad = icons.filter((c) => [...c].some((ch) => (ch.codePointAt(0) ?? 0) >= 0x1f000))
  assert.deepEqual(
    bad,
    [],
    `这些导航图标是 emoji（彩色位图、不跟随 color、宽度是符号的两倍）：${bad.join(' ')}`,
  )
  // 图标格必须容得下这一族最宽的字形（本机实测 13px @13px 字号 → 1.2em ≈ 13.8px）
  const grid = block(FEATURES, '.f-set__nav-ico')
  const w = /width:\s*([\d.]+)em/.exec(grid)
  assert.ok(w, '.f-set__nav-ico 的宽度必须是 em 单位（跟随字号）')
  assert.ok(Number(w[1]) >= 1.2, `图标格宽 ${w[1]}em，容不下实测 13px 宽的字形（需要 ≥1.2em）`)
})

// ---------------------------------------------------------------------------
// ⑧ 正文滚动条不得让内容横移
// ---------------------------------------------------------------------------

t('⑧ 设置正文预留滚动条槽位（切分区时内容不横跳）', () => {
  /*
   * 实测：六个分区的内容高度差很大（通用 1459px / 预览 536px，而可视区 536px），
   * 于是从长分区切到短分区时滚动条消失、正文整体右移 10px（本机 `::-webkit-scrollbar`
   * 宽 10px）—— 用户正盯着某个字段时它会左右移一下。
   * `scrollbar-gutter: stable` 让槽位常驻，代价是恒定 10px，比分区之间抖动好。
   */
  const body = block(FEATURES, '.f-set__body')
  assert.ok(
    /scrollbar-gutter:\s*stable/.test(body),
    `.f-set__body 必须 scrollbar-gutter: stable —— 否则短分区没有滚动条时正文横移 10px`,
  )
})

// ---------------------------------------------------------------------------
// ⑨ 窄屏：导航必须放得下，底栏不得吃掉可用高度
// ---------------------------------------------------------------------------

t('⑨ 窄屏隐藏导航图标与底栏说明（实测 390px 下末项被裁 18px、底栏占 86px）', () => {
  /*
   * 实测读数（修前 390×844）：
   *   - `.f-set__nav` 可用 324px，六项共需 342px → 末项「预览」右端 375 > 容器 357，
   *     被裁 18px；而 `overflow-x: auto` 在触控板上不显示滚动条，用户看不出右边还有一项。
   *   - `.u-modal__foot` 高 86px（占 844px 可用的 10%），因为说明句折成了三行。
   *
   * 两条修法都要在**同一个** `@media (max-width: 560px)` 块里（本仓规则：同一断点
   * 只留一处定义，否则 `mediaBody()` 只取到第一个匹配）。
   */
  const narrow = mediaBody(FEATURES, '(max-width: 560px)')
  assert.ok(
    /\.f-set__nav-ico\s*\{\s*display:\s*none/.test(narrow),
    '窄屏必须隐藏导航图标（六项 + 图标在 390px 下溢出 18px，末项被静默裁掉）',
  )
  assert.ok(
    /\.f-set__foot-note[\s\S]{0,80}display:\s*none/.test(narrow),
    '窄屏必须隐藏底栏说明句（它把底栏挤到 86px 高，占掉可用高度的 10%）',
  )
  // 隐藏说明句不等于砍掉功能：「完成」与回执必须仍在（它们不在媒体查询里被隐藏）
  assert.ok(
    !/\.f-set__saved\s*\{[^}]*display:\s*none/.test(narrow),
    '窄屏不得隐藏保存回执——它是「这一项到底落盘了吗」的唯一答案',
  )
})

// ---------------------------------------------------------------------------
// ⑩ 搜索空结果必须给下一步
// ---------------------------------------------------------------------------

t('⑩ 搜索无结果时给出可点的分区入口（不能只报「没有匹配」）', () => {
  /*
   * 搜索只匹配**分区级** label/key/keywords，而用户最容易输入的是具体**项**名
   * （「步进」「白名单」「超时」）。两者对不上时，只说「没有匹配」等于把人挡在门外——
   * 他不知道是自己打错了还是这个设置根本不存在。
   * 判据：空态里必须有真按钮（能点进去），且按钮来自注册表的 label（同源）。
   */
  assert.match(
    SETTINGS_UI,
    /f-set__nav-suggests/,
    '搜索空态必须有建议入口（f-set__nav-suggests）',
  )
  assert.match(
    SETTINGS_UI,
    /SUGGEST_TABS\.map/,
    '建议入口必须从一份声明过的清单渲染（不能散在 JSX 里）',
  )
  // 建议入口必须是 button（能点），不是一段文字
  const block = /<button[\s\S]{0,300}f-set__nav-suggest[\s\S]{0,300}onClick/.exec(SETTINGS_UI)
  assert.ok(block, '建议入口必须是可点的 <button>（渲染成文字等于没说）')
})

// ---------------------------------------------------------------------------
// ⑪ 长清单正文必须可收窄且能展开回全文
// ---------------------------------------------------------------------------

t('⑪ 清单里的长说明可收窄，且展开按钮是无障碍的真按钮', () => {
  /*
   * 实测：扩展分区「技能与命令」里每条 SKILL.md 的 description 都是一整段
   * （本机最长 8 行），六条就把正文撑到 2742px 里的 1800px ——
   * 用户要找「我加的技能在不在」得逐行读。
   *
   * 三条必须同时成立，少一条就退化成「藏起来且拿不回」：
   *   ① 收起态限行（`-webkit-line-clamp`）；
   *   ② 展开态把 `display` 换回 `block`（`line-clamp` 只在 `-webkit-box` 下生效，
   *      只写 `-webkit-line-clamp: unset` 在部分内核上关不掉——本仓在队列条上踩过）；
   *   ③ 展开/收起是带 `aria-expanded` 的 `<button>`（`title` 悬停对键盘与触屏不可达）。
   */
  const clamp = block(FEATURES, '.f-set__clamp')
  assert.ok(/-webkit-line-clamp:\s*var\(/.test(clamp), '收起态必须限行（-webkit-line-clamp）')
  const open = block(FEATURES, '.f-set__clamp--open')
  assert.ok(
    /display:\s*block/.test(open),
    '.f-set__clamp--open 必须 display: block —— 这是关掉 line-clamp 的唯一手段',
  )
  assert.match(SETTINGS_UI, /aria-expanded=\{open\}/, '展开按钮必须有 aria-expanded')
  // 「是否需要展开」必须**实测**（scrollHeight > clientHeight），不能按字符数猜：
  // 同一个说明在 1200px 里一行、在 280px 的栅格列里五行，字符阈值必错一半。
  assert.match(
    SETTINGS_UI,
    /scrollHeight\s*>\s*el\.clientHeight/,
    '是否溢出必须实测（scrollHeight > clientHeight），按字符数猜会在窄栅格里误判',
  )
})

await runCases(cases)
