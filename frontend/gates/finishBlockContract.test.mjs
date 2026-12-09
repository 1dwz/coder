// 门禁：结论卡的**块清单**必须前后端逐字一致（结论卡 v4 DSL：`{status, blocks}`）。
//
// 为什么必须有：后端 `finish::BLOCK_TYPES` 是「模型能写哪些 t」的白名单，前端
// `FinishCard.tsx::BLOCK_RENDERERS` 是「哪些 t 有专门渲染器」。两边漂移的症状是
// **静默的**：
//   · 后端多一个 → 模型写得出，前端只显示「未识别的块」+ 原样文本，看着像半成品；
//   · 前端多一个 → 那个渲染器永远用不上（死代码），而没人知道后端其实不支持。
// 没有任何功能测试会红，因为两条路径单独看都「工作正常」。
//
// 判据（照 `askContract.test.mjs` 的范式：解析 Rust 源码，不靠人记得同步）：
//   ① `BLOCK_TYPES` 的字符串集合 == `BLOCK_RENDERERS` 的键集合
//   ② 两侧都解析到了足量结果（否则正则失配会让本门禁静默变绿）
//   ③ `report_contract`（模型读的唯一契约）必须与 `BLOCK_TYPES` 逐项一致——两个方向：
//      契约少一种 → 模型不会写；契约多一种 → 模型写出一个后端不认的渲染器名
//   ④ `files` 条目点开的预览窗口（`FilePeek`）：目标行两条通道、行号列不塌、
//      限高内滚、行号用后端给的绝对行号——这四条都是「不报错、只是显示不对」的静默退化。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCssStripped } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const RUST = join(ROOT, 'crates/app/src/finish.rs')
const TSX = join(ROOT, 'frontend/src/features/thread/FinishCard.tsx')

const cases = []
const t = (name, fn) => cases.push([name, fn])

const rust = readFileSync(RUST, 'utf8')
const tsx = readFileSync(TSX, 'utf8')

/** 剥注释：注释里的示例声明曾让 `narrowLayout` 与 `tokens` 假绿（本仓记过两次）。 */
const stripCssComments = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '')

const FEATURES_CSS = readFeatureCssStripped()
const PEEK_TSX = readFileSync(join(ROOT, 'frontend/src/features/thread/FilePeek.tsx'), 'utf8')
const UI_CSS = stripCssComments(readFileSync(join(ROOT, 'frontend/src/ui/ui.css'), 'utf8'))

/** 取一条规则的正文；找不到即红（改名/删掉都要当场暴露，不能静默放过）。 */
function cssRule(css, selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  // 只认「行首 selector {」：否则查 `.f-peek__line` 会命中 `.f-peek__line--target`。
  // 允许行首缩进：`ui.css` 整份包在 `@layer` 里，选择器带 2 空格缩进（写死不缩进会让
  // 查 `.u-modal--xl` 时报“改名或删掉”——而它明明在）。
  const m = new RegExp(`(?:^|\\n)[ \\t]*${esc}\\s*\\{([^}]*)\\}`, 'm').exec(css)
  assert.ok(m, `feature 树里找不到规则 ${selector}（改名或删掉都要同步本门禁）`)
  return m[1]
}

/** Rust 侧：`pub const BLOCK_TYPES: [&str; 9] = [ "text", … ];` */
function rustBlockTypes() {
  const m = /pub const BLOCK_TYPES:\s*\[&str;\s*\d+\]\s*=\s*\[([\s\S]*?)\];/.exec(rust)
  if (!m) return []
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1])
}

/** 从 `from` 起按大括号配对数出代码块边界（含大括号本身）。两处判据共用这一份。 */
function braceBody(src, from, what) {
  const open = src.indexOf('{', from)
  assert.ok(open >= 0, `${what} 里找不到 \`{\`——结构被改写？`)
  let depth = 0
  for (let i = open; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) return src.slice(open, i + 1)
    }
  }
  assert.fail(`${what} 的大括号没有配对——无法确定它的边界`)
}

/** 前端侧：`const BLOCK_RENDERERS: Record<string, …> = { text: …, list: … }` 的键。 */
function tsBlockRenderers() {
  const start = tsx.indexOf('const BLOCK_RENDERERS')
  if (start < 0) return []
  // 从声明处按大括号配对数到闭合位置——不能用贪婪正则，否则会把文件末尾的
  // 其它对象字面量一起吞进来（那样任何一个键都能「找到」）。
  const body = braceBody(tsx, start, 'BLOCK_RENDERERS')
  return [...body.matchAll(/^\s{2}([a-z][a-z0-9_]*):\s*\(/gm)].map((x) => x[1])
}

t('自检：两侧块清单都解析到了足量结果（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  const r = rustBlockTypes()
  const s = tsBlockRenderers()
  assert.ok(r.length >= 9, `后端 BLOCK_TYPES 只解析到 ${r.length} 项（期望 ≥9）——正则失配`)
  assert.ok(s.length >= 9, `前端 BLOCK_RENDERERS 只解析到 ${s.length} 项（期望 ≥9）——渲染器结构变了`)
})

t('块清单前后端逐字一致（后端加一种而前端没渲染器 = 静默降级）', () => {
  const r = new Set(rustBlockTypes())
  const s = new Set(tsBlockRenderers())
  const onlyRust = [...r].filter((x) => !s.has(x))
  const onlyTs = [...s].filter((x) => !r.has(x))
  assert.deepEqual(
    { onlyRust, onlyTs },
    { onlyRust: [], onlyTs: [] },
    `块清单漂移：\n  仅后端有（模型写得出但前端只显示「未识别」）：${onlyRust.join(', ') || '无'}\n` +
      `  仅前端有（渲染器永远用不上）：${onlyTs.join(', ') || '无'}`,
  )
})

t('结构契约与 BLOCK_TYPES 逐项一致（模型只读 description，多余的类型同样有害）', () => {
  // `report_contract()` 是模型看到的唯一说明。漏一种它就不会写，多一种它就会写一个
  // 后端（以及前端）不认的渲染器名。所以这里要求**集合相等**，而不是「至少覆盖」。
  // 契约里每种块形如 `- text: {"t":"text",…}`；用行首的 `- name: {` 认，避免被正文里的普通单词误命中。
  //
  // **扫描面必须收窄到 `report_contract()` 的函数体**：整个文件里任何一处行首 `- x: {`
  // （例如将来在函数上方的说明里举例）都会被算成「契约多了一种」，让本门禁报一个
  // 与被测行为无关的红；反过来，函数体被绕开后也不会静默变绿。
  // 边界**按大括号配对取**，不用 `indexOf('\n}')`：后者依赖缩进格式，函数体里出现
  // 「行首 `}`」（多行字符串里很常见）就会提前截断——截断后词表项变少，报出来的却是
  // 「契约与白名单不一致」，把维护者引去查词表。
  const fnStart = rust.indexOf('pub fn report_contract()')
  assert.ok(fnStart >= 0, 'finish.rs 里找不到 report_contract()——改名要同步本门禁')
  const body = braceBody(rust, fnStart, 'report_contract()')
  // 块名用 `[\w]+` 而不是 `[a-z]+`：将来加 `repl_link` / `diff2` 这类名字时，后者会
  // 静默不匹配 → 词表少一项 → 报成「契约缺项」（假红指向错误的原因）。
  const listed = [...body.matchAll(/^\s*- ([\w]+): \{/gm)].map((m) => m[1])
  // 自检只拦「**一个都没解析到**」（那才是正则失配）。不能要求 ≥9：契约少写一种时，
  // 下面那条集合相等的断言才是该报的红；若这里先按「失配」失败，维护者会被引去查正则。
  assert.ok(
    listed.length > 0,
    `report_contract 里一个块类型都没解析到——函数体边界或正则失配（见本用例开头）`,
  )
  const a = [...new Set(rustBlockTypes())].sort()
  const b = [...new Set(listed)].sort()
  assert.deepEqual(b, a, `report_contract 与 BLOCK_TYPES 不一致：契约=${b.join(',')} 白名单=${a.join(',')}`)
})

t('前端只认 blocks 一种形状（连旧版判据也不留）', () => {
  // 真正的「只有一种」= 连「是不是旧版」这个函数都不存在。只要它还活着，
  // 下一个人就会顺手在它下面加分支，旧格式支持静默长回来。
  // 实测依据：线上 6/6 条 finish_* 工具结果全带 `report.blocks` 数组，旧形状零命中。
  const code = tsx.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/.*$/gm, '')
  assert.ok(!/\bisLegacyReport\b/.test(code), 'FinishCard 不得再有「旧版报告」判据与分支')
  assert.ok(!/\blegacy\b/.test(code), 'FinishCard 不得再有 legacy 变量/分支')
  assert.ok(
    !/\.sections\b/.test(code),
    'FinishCard 里出现了 .sections 访问 —— v2 的渲染分支不该存在（注释与展示文案里提到历史是允许的）',
  )
})

// ---------------------------------------------------------------------------
// `files` 条目点开的预览窗口（FilePeek）
//
// 这四条的退化形态全部是「不报错、只是看不见/看错」：
//   · 目标行只靠颜色 → 色觉障碍下等于没有高亮；
//   · 行号列在 flex 行里没有 `flex:none` → 窄屏被压成 0 宽（同 `.bar-hint` 事故）；
//   · 缺 `max-height` → 长文件把弹窗顶成整屏；
//   · 行号渲染成数组下标 → 窗口从第 80 行开始时用户对着错位行号看代码。
// 反向对照（已实测）：分别注掉 `box-shadow`、`flex: none`、`max-height`、
// 把 `{l.n}` 改成下标，对应用例逐条变红。
// ---------------------------------------------------------------------------

t('预览窗口目标行有两条识别通道（整行底色 + 左侧色条，不单靠颜色）', () => {
  const body = cssRule(FEATURES_CSS, '.f-peek__line--target')
  assert.match(body, /background\s*:/, '目标行缺少整行底色')
  assert.match(
    body,
    /box-shadow\s*:\s*inset\s+[^;]*0/,
    '目标行缺少左侧色条（inset 阴影是第二条通道，只靠底色在色觉障碍下等于没有）',
  )
})

t('预览窗口行号列不得被压缩、正文列可换行（flex 行里的已知塌陷形态）', () => {
  const n = cssRule(FEATURES_CSS, '.f-peek__n')
  assert.match(n, /flex\s*:\s*none/, '行号列必须 flex:none，否则窄屏被压成 0 宽/竖条')
  const body = cssRule(FEATURES_CSS, '.f-peek__t')
  assert.match(body, /min-width\s*:\s*0/, '正文列必须 min-width:0，长行才能换行而不是把弹窗撑宽')
})

/*
 * 限高判据的**上界住在哪**（2026-12 版式改造后的口径）。
 *
 * 旧版式：预览直接挂在会无限长高的弹窗正文里，所以判据要求 `.f-peek__code` 自己带
 * `max-height`。新版式：预览弹窗是 `.u-modal--xl`（`height: calc(86vh / var(--ui-scale, 1))`
 * **固定**），代码区 `flex: 1; min-height: 0` 在父级高度里分配，“长文件不许把弹窗顶成
 * 整屏”因此由父级把守。
 * 判据改成两条通道，任一成立即可——**两条都真能失效**：
 *   · A：代码区自己有 `max-height`；
 *   · B：代码区 `flex: 1` + `min-height: 0`（缺了 `min-height: 0`，flex 子项按内容
 *        撑高、根本不滚），且 `.u-modal--xl` 宣布了固定 `height`。
 *
 * 反向对照（2026-12 实测）：删 `min-height: 0` → 红（“没有上界”）；
 * 把 `.u-modal--xl` 的 `height` 改回 `max-height` → 红（弹窗高度会跟着内容长）。
 *
 * 2026-12（界面缩放）：固定高度从裸 `86vh` 改成 `calc(86vh / var(--ui-scale, 1))`——
 * `vh` 不随 `zoom` 折算，露出来会让 125%/150% 档的弹窗高过视口（真机实测
 * top=-130 bottom=1031 / 视口 900）。判定随之接受两种写法，**仍要求是带 vh 的固定高度**：
 * 改成 `height: 100%` 或删掉 `height` 一样红。
 */
t('预览窗口有上界且内滚、保留缩进（不得把弹窗顶成整屏）', () => {
  const code = cssRule(FEATURES_CSS, '.f-peek__code')
  assert.match(code, /overflow\s*:\s*auto/, '缺少 overflow:auto：窗口内滚不动')
  const selfCap = /max-height\s*:/.test(code)
  const modalFixedHeight = /(?:^|[\s;])height\s*:\s*(?:\d+(?:\.\d+)?vh|calc\(\s*\d+(?:\.\d+)?vh\s*\/\s*var\(--ui-scale)/.test(
    cssRule(UI_CSS, '.u-modal--xl'),
  )
  const flexCap = /flex\s*:\s*1/.test(code) && /min-height\s*:\s*0/.test(code) && modalFixedHeight
  assert.ok(
    selfCap || flexCap,
    '代码区没有任何上界：要么自己写 max-height，要么 flex:1 + min-height:0 且弹窗有固定 height',
  )
  const line = cssRule(FEATURES_CSS, '.f-peek__line')
  assert.match(
    line,
    /white-space\s*:\s*pre-wrap/,
    '缺 white-space:pre-wrap：缩进会塌掉、超长行也不会换行',
  )
})

t('预览窗口的行号取后端给的绝对行号，不用数组下标', () => {
  const src = PEEK_TSX.replace(/\/\*[\s\S]*?\*\//g, '')
  assert.match(src, /l\.n\s*===\s*q\.data\.line/, '目标行判据必须比较绝对行号 l.n')
  assert.match(src, /className="f-peek__n"\s*>\s*\{l\.n\}/, '行号列必须渲染 l.n')
  assert.match(src, /key=\{l\.n\}/, 'key 也必须是行号（下标做 key 会在窗口滑动时复用错行）')
  assert.doesNotMatch(
    src,
    /\.map\(\s*\(\s*l\s*,\s*\w+\s*\)/,
    'lines.map 不得再取下标——它一旦被拿去渲染行号，窗口不从第 1 行起就全错位',
  )
})

await runCases(cases)
