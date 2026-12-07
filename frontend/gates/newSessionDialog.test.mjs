// 门禁：新建会话弹窗的**设计契约**（静态读源码与 CSS，不启浏览器）。
//
// 为什么需要它——这一批全部是「单元测试全绿、界面上也看不出问题」的形态：
//
// ① **判据分叉**：弹窗曾自己按 cwd 去重、直接显示原始路径，于是同一个目录在侧栏叫
//    `rust/coder`、在弹窗里叫 `D:\MyFiles\workspace\rust\coder`。两处对「这是哪个工作区」
//    给出不同答案，没有任何断言会红（各测各的）。现在两侧共用 `workspaceModel`，
//    本用例把「弹窗必须经那三个函数取数」钉住。
// ② **只能鼠标点**：候选区做成 `<button>` 列表时功能完全正常，只有键盘用户没法完成
//    「↑↓ 选 → Enter 建」——而那是这个弹窗最快的路径（`＋ → Enter`）。
// ③ **安全文案被收进 ⓘ**：`uiCopy` 只判「文案里有没有说到『相对路径』『起始目』」，
//    它**不判这句话是否在屏幕上**。把 `hintMode="inline"` 去掉，文案还在源码里、
//    门禁照旧绿，而用户看到的是一个要点开才知道的 tooltip——「工作目录不是沙箱」
//    这类话收起来等于没写。
// ④ **首焦点回落到 ✕**：`autoFocus` 与 Modal 的 effect 竞争，最终落在头部关闭按钮上
//    （React 先按 autoFocus 聚一次，effect 随后又聚一次）。界面上唯一的症状是
//    「想打字先按一次 Tab」，没有断言会红。所以 `initialFocus` 必须在**两侧**接线。
// ⑤ **候选区不再限高**：历史一多，弹窗被顶高、底栏「创建会话」掉出视口。
//
// 反向对照（已实测）：逐条注掉被守的那一行，本文件对应用例即红；还原即绿
// （`setCwd` 回填、`listbox`/`option`、`initialFocus`、`hintMode`、CSS 的 max-height 五处）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCssStripped } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

/** 剥掉注释再判：注释里举例的代码会让判据靠注释文本通过（本仓记录过的假绿形态）。 */
const stripJs = (s) =>
  s
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, ' ')
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:'"`\\])\/\/[^\n]*$/gm, '$1 ')
const stripCss = (s) => s.replace(/\/\*[\s\S]*?\*\//g, '')

const DIALOG = stripJs(read('src/features/sidebar/NewSessionDialog.tsx'))
const MODEL = stripJs(read('src/features/sidebar/workspaceModel.ts'))
const MODAL = stripJs(read('src/ui/Modal.tsx'))
const SIDEBAR = stripJs(read('src/features/sidebar/Sidebar.tsx'))
const CSS = readFeatureCssStripped()

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取一条规则体（去注释后的 CSS）。 */
function cssBlock(selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`${esc}\\s*\\{([^}]*)\\}`).exec(CSS)
  assert.ok(m, `找不到 CSS 规则 ${selector} { … }`)
  return m[1]
}

t('自检：三份源码都读到足量内容（路径写错会让下面全部空转）', () => {
  assert.ok(DIALOG.length > 3_000, `NewSessionDialog.tsx 只读到 ${DIALOG.length} 字符——路径不对？`)
  assert.ok(MODEL.length > 2_000, `workspaceModel.ts 只读到 ${MODEL.length} 字符——路径不对？`)
  assert.ok(MODAL.length > 2_000, `Modal.tsx 只读到 ${MODAL.length} 字符——路径不对？`)
  // 剥注释不能把真代码吃掉（否则后面的断言会对空串通过）
  assert.ok(DIALOG.includes('recentWorkspaces'), '剥注释后 NewSessionDialog 里没有 recentWorkspaces——剥太狠了')
})

t('① 弹窗与侧栏共用同一份工作区判据（不得各自去重/各自排序）', () => {
  /*
   * 判据是**取数路径**而不是「代码里有这个词」：弹窗必须经 `groupByWorkspace` +
   * `recentWorkspaces` 两个函数得到候选，而不是自己 `new Map()` 去重、自己 sort。
   * 侧栏同理（它也要经 `groupByWorkspace`），否则两处显示的短名/顺序会分叉。
   */
  const imports = [...DIALOG.matchAll(/from\s+'@\/features\/sidebar\/workspaceModel'/g)]
  assert.equal(imports.length, 1, '弹窗必须从 workspaceModel import（那里是判据的唯一实现）')
  /*
   * 判据必须取**调用形态**（带括号），不能只取标识符：import 语句里就有那一串名字，
   * 于是「把 `recentWorkspaces(...)` 换成自己算的一套」时，名字仍在 import 行里 ——
   * 反向对照实测：只用 `\brecentWorkspaces\b` 时那条改坏**照样全绿**。
   */
  for (const fn of ['groupByWorkspace(', 'recentWorkspaces(']) {
    assert.ok(
      DIALOG.includes(fn),
      `弹窗必须**调用** ${fn}…)（自己算一套 = 与侧栏分叉：同目录两处显示不同名字/顺序）`,
    )
  }
  // 所有去重与排序只能在 workspaceModel 里：弹窗自己 sort / new Map 就是第二套判据
  assert.ok(!/\.sort\s*\(/.test(DIALOG), '弹窗不得自己做排序（顺序是 recentWorkspaces 的职责）')
  assert.ok(!/new Map</.test(DIALOG), '弹窗不得自建「按 cwd 去重」的 Map（旧实现的形态）')
  assert.ok(
    /groupByWorkspace/.test(SIDEBAR),
    '侧栏必须经 groupByWorkspace（它是判据本体，弹窗依赖它）',
  )
})

t('② 候选区是 listbox/option，且选项里不得套交互元素（键盘能独立完成创建）', () => {
  /*
   * 判据三件，缺任一件键盘用户就走不通：
   *   · `role="listbox"` 的容器 + `role="option"` 的行（否则读屏读成散装文本）；
   *   · 选中态走 `aria-selected`（不是只有一个 class——读屏拿不到）；
   *   · 输入框用 `aria-activedescendant` 指向当前项（焦点留在输入框里打字，候选不占 Tab 序）。
   * 另加一条结构禁令：option 里不得嵌 `<button>`（非法嵌套，浏览器会拆 DOM，
   * 「点行新建」与「点按钮」会各命中一半）。
   */
  assert.match(DIALOG, /role="listbox"/, '候选区必须是 listbox')
  assert.match(DIALOG, /role="option"/, '每个候选必须是 option')
  assert.match(DIALOG, /aria-selected=\{?/, '候选必须给出 aria-selected（否则读屏不知道选中了哪个）')
  assert.match(DIALOG, /aria-activedescendant=/, '输入框必须用 aria-activedescendant 指向当前候选')
  assert.match(DIALOG, /aria-controls=/, '输入框必须用 aria-controls 关联候选区')
  assert.match(DIALOG, /role="combobox"/, '输入框是组合框（既有值又有候选）')
  // 结构禁令：option 的 JSX 里不得出现 <button。
  // 窗口取 4000 字符（一行 option 的 JSX 带徽标与时间，实测约 1.6k；取太短会解析不到
  // 而下面的循环零次迭代 → 用例恒绿，本仓反复记过的假绿形态）。
  const optBodies = [...DIALOG.matchAll(/role="option"[\s\S]{0,4000}?<\/li>/g)].map((m) => m[0])
  assert.ok(optBodies.length >= 1, '解析不到 option 的 JSX 片段——正则失配（下面的断言会假绿）')
  for (const body of optBodies) {
    assert.ok(!/<button\b/.test(body), 'option 里不得嵌 <button>（非法嵌套：浏览器会把它拆出去）')
  }
  // 键盘两条：↑↓ 与 Enter 都必须在输入框的 onKeyDown 里真的接上（不是只在注释里写）
  assert.match(DIALOG, /'ArrowDown'/, '输入框必须接 ArrowDown')
  assert.match(DIALOG, /'ArrowUp'/, '输入框必须接 ArrowUp')
  assert.match(DIALOG, /'Enter'/, '输入框必须接 Enter（否则最快路径「＋ → Enter」不成立）')
})

t('③ 安全文案必须常驻屏幕（`hintMode="inline"`），不得收进 ⓘ', () => {
  /*
   * `gates/uiCopy.test.mjs` 只判「源码里有没有说到『相对路径』『起始目』」——把
   * `hintMode="inline"` 删掉，那句话仍在源码里、那条门禁照旧绿，而用户看到的是一个
   * 要点开才知道的 tooltip。工作目录不是沙箱这件事必须在打开弹窗的第一眼就在屏幕上。
   */
  assert.match(
    DIALOG,
    /hintMode="inline"/,
    '工作区说明必须 hintMode="inline"（收进 ⓘ = 用户不会点，等于没写）',
  )
  // 且说明里必须明说「不是沙箱」（正向宣称「是沙箱」由 uiCopy 的另一条守住）
  assert.match(DIALOG, /不是沙箱/, '说明里必须明说「它不是沙箱」')
})

t('④ 首焦点必须在输入框：`initialFocus` 两侧接线（只写 autoFocus 会被 Modal 的 effect 踢掉）', () => {
  /*
   * 实测形态：React 先按 `autoFocus` 聚一次，`Modal` 的 effect 随后又聚焦「面板里第一个
   * 可聚焦控件」——那永远是头部的 ✕。于是 autoFocus **看起来生效过一瞬**，最终焦点在 ✕ 上。
   * 所以 `Modal` 必须实现 `initialFocus`，弹窗必须把它指向那个输入框，两处缺一即红。
   */
  assert.match(MODAL, /initialFocus\?:/, 'Modal 必须提供 initialFocus 口子（否则调用方只能与 effect 竞争）')
  assert.match(
    MODAL,
    /panel\?\.querySelector<HTMLElement>\(initialFocus\)/,
    'Modal 必须真的去面板内查 initialFocus 指定的元素',
  )
  assert.match(
    MODAL,
    /preferred \?\?/,
    'Modal 必须把 initialFocus 的结果**优先**于首可聚焦件（否则指定了也白指定）',
  )
  assert.match(
    DIALOG,
    /initialFocus="#new-session-cwd"/,
    '弹窗必须把 initialFocus 指向工作区目录输入框（那个弹窗只有一个输入项，落在 ✕ 上等于要用户先按 Tab）',
  )
  // 输入框的 id 与 Field 的 id 必须是同一个（拆开就指向不存在的元素，Modal 静默回落）
  assert.match(DIALOG, /id="new-session-cwd"/, 'Field 的 id 必须是 new-session-cwd')
})

t('⑤ 候选区限高内滚（历史再多也不能把「创建会话」推出视口）', () => {
  const list = cssBlock('.f-newsession__list')
  assert.match(list, /max-height:/, '候选区必须限高（否则弹窗高度随历史增长，底栏动作条掉出视口）')
  assert.match(list, /overflow:\s*auto/, '限高之后必须自己滚（不滚 = 后面的候选永远看不到）')
  // 行本身不得横向溢出：长路径必须靠 ellipsis 收进来，而不是把整行撑宽
  const item = cssBlock('.f-newsession__item')
  assert.match(item, /min-width:\s*0/, '行必须 min-width: 0（栅格子项默认 min-width:auto，会拒绝收缩）')
  const path = cssBlock('.f-newsession__path')
  assert.match(path, /text-overflow:\s*ellipsis/, '完整路径必须 ellipsis（长路径不许撑宽整行）')
  assert.match(path, /min-width:\s*0/, '路径必须 min-width: 0')
})

t('⑥ 选中态不只靠颜色（左侧强调条 + 底色两条通道）', () => {
  /*
   * 只改底色的选中态在低亮屏/色弱下几乎看不出（本仓记过「红色圆角块」那类事故）。
   * 判据：选中态规则里同时出现 `background` 与 `border-left-color`。
   */
  const active = cssBlock('.f-newsession__item--active')
  assert.match(active, /background:/, '选中态必须有底色')
  assert.match(active, /border-left-color:/, '选中态必须有左侧强调条（颜色单通道在低亮屏下看不出）')
})

t('⑦ 行是两行式：短名与完整路径是两个独立元素（不是一条被截断的长路径）', () => {
  /*
   * 这是本轮重设计的**核心**：旧版一行一条 `D:\MyFiles\workspace\rust\coder`，六行前缀
   * 完全相同，只有末尾几个字不同——眼睛要逐字比对。判据取 DOM 结构：
   * 短名与路径必须是两个不同的元素，且路径单独占一行（CSS `grid-column: 1 / -1`）。
   */
  assert.match(DIALOG, /className="f-newsession__name"/, '候选行必须有短名元素')
  assert.match(DIALOG, /className="f-newsession__path"/, '候选行必须有完整路径元素（弱化的第二行）')
  const path = cssBlock('.f-newsession__path')
  assert.match(path, /grid-column:\s*1\s*\/\s*-1/, '路径必须独占一行（否则会与短名抢同一行的宽度）')
  // 短名来自 label（别名优先 / 同名目录补后缀），不是自己再切一次路径
  assert.match(MODEL, /parts\.slice\(-depth\)/, '短名必须由 groupByWorkspace 生成（与侧栏同源）')
})

t('⑧ 目录已不存在时必须提前标注（读的是服务端 cwd_exists，不是前端猜）', () => {
  assert.match(DIALOG, /r\.exists/, '候选行必须读 exists（否则用户点了才读到后端 400「工作目录不存在」）')
  assert.match(DIALOG, /目录不存在/, '必须有一句可见的「目录不存在」')
  assert.match(MODEL, /cwd_exists/, 'exists 必须来自 SessionRow.cwd_exists（服务端 stat 的结果）')
})

await runCases(cases)
