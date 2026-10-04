// 「工具清单并入设置页」的护栏（纯函数 + 静态读源码，不启浏览器）。
//   node frontend/src/catalogTab.test.mjs
//
// 钉住本轮的三件事，它们都属于**改一半就会静默坏掉**的形态：
//  ① 侧栏不得再有「工具」入口、不得再有工具弹窗 —— 清单是配置面，不该占一个一级入口。
//     留一处引用就会炸（`ToolsModalBody` 已从 sidebar.jsx 删除，Uncaught ReferenceError 白屏）。
//  ② 清单必须真的接进设置页分区（`settingsTab === 'catalog'`）——只删不接 = 功能凭空消失。
//  ③ 分组合并逻辑（`splitTools`）必须与后端 `GET /api/tools` 的三个数组同口径，
//     且「策略来源缺失时不画绿点」这条纪律在搬迁后**不得丢**（它是上一轮实测抓到的缺陷）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { gateDotClass, gateMarkText, splitTools, toolGateMark } from './toolPolicy.js'
import { SETTINGS_GROUPS, settingsItem } from './settingsModel.js'

const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
const SIDEBAR = readFileSync(new URL('./sidebar.jsx', import.meta.url), 'utf8')
const CATALOG = readFileSync(new URL('./settingsCatalog.jsx', import.meta.url), 'utf8')
const CSS = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- ① 旧入口与旧弹窗必须彻底消失 ----------------

t('侧栏不得再有「工具」入口（清单已并入设置页）', () => {
  assert.doesNotMatch(SIDEBAR, /ToolsModalBody/, 'sidebar.jsx 不再导出工具弹窗，引用即白屏')
  assert.doesNotMatch(SIDEBAR, /CollapsibleSection/, '旧的可折叠分区已由 settingsCatalog.jsx 的 CatalogGroup 取代')
  assert.doesNotMatch(APP, /ToolsModalBody/, 'App.jsx 不得再引用已删除的弹窗组件')
  assert.doesNotMatch(APP, /showTools/, '工具弹窗的开关状态已删除，残留引用即白屏')
  // 侧栏底部只留一个入口。断言的是「footer-btn 的出现次数」——
  // 直接找「工具」字样会误伤注释与分区文案。
  assert.equal(
    (SIDEBAR.match(/footer-btn/g) || []).length,
    0,
    'footer-btn 现在只在 App.jsx 的侧栏底部出现一次（sidebar.jsx 不渲染它）',
  )
  const footerBtns = APP.match(/className="footer-btn"/g) || []
  assert.equal(footerBtns.length, 1, `侧栏底部只该剩「设置」一个按钮，实际 ${footerBtns.length} 个`)
  // 侧栏底部的**标签文案**（不看注释）里不得再出现「工具」
  const labels = [...APP.matchAll(/<span className="fb-label">([^<]*)<\/span>/g)].map((m) => m[1])
  assert.deepEqual(labels, ['设置'], `侧栏底部只该有「设置」，实际 ${JSON.stringify(labels)}`)
})

t('弹窗关闭逻辑整体删除（不只是隐藏入口）', () => {
  // 残留的 `setShowTools(false)` 会引用一个不存在的 setter → 运行时 ReferenceError。
  assert.doesNotMatch(APP, /setShowTools/, '弹窗状态与 setter 都已删除')
  assert.doesNotMatch(APP, /modal-mask" onClick=\{\(\) => setShowTools/, '弹窗 DOM 已删除')
})

// ---------------- ② 必须真的接进设置页 ----------------

t('清单已注册为设置分区，且 App 里真的有对应的渲染分支', () => {
  const it = settingsItem('catalog')
  assert.ok(it, 'settingsModel.js 必须登记 catalog 分区')
  assert.ok(it.label.includes('工具'), `分区名要能让人找得到：${it.label}`)
  assert.ok(it.desc.length > 0)
  assert.equal(it.group, '集成', '它管理的是「模型能用什么」，与 MCP / 插件同组')
  // 搜索别名要覆盖用户可能用的说法（清单里的四类各至少一个词）
  for (const kw of ['技能', '子代理', '规则', 'mcp']) {
    assert.ok(it.keywords.toLowerCase().includes(kw), `搜索别名缺「${kw}」：${it.keywords}`)
  }
  assert.match(APP, /settingsTab === 'catalog' && \(/, 'App.jsx 必须有该分区的渲染分支')
  assert.match(APP, /<CatalogSection/, '必须渲染新组件')
  assert.match(APP, /from '\.\/settingsCatalog\.jsx'/, '必须 import 新组件')
  // 分区目录与渲染分支必须**同时**存在：只登记不渲染 = 点进去空白，只渲染不登记 = 进不去。
  const keys = SETTINGS_GROUPS.flatMap((g) => g.items.map((i) => i.key))
  assert.ok(keys.includes('catalog'))
})

t('组件模块只导出展示层所需，且自带折叠交互', () => {
  assert.match(CATALOG, /export function CatalogSection/, '正文组件要具名导出')
  // 折叠头用 <button>：键盘可达（原弹窗用 div onClick，Tab 走不过去）。
  assert.match(CATALOG, /className="catalog-group-head"/, '分组头类名')
  assert.match(CATALOG, /aria-expanded=\{open\}/, '折叠状态必须如实上报给无障碍层')
  assert.match(CATALOG, /<button[\s\S]{0,200}catalog-group-head/, '折叠头必须是 button')
  assert.doesNotMatch(CATALOG, /<div className="catalog-group-head"/, '不得退回 div onClick')
})

// ---------------- ③ 分组与标注判据 ----------------

t('splitTools：三类来源各自归位，且任何输入都返回三个数组', () => {
  const out = splitTools([
    { name: 'read_file' },
    { name: 'mcp__web__search', mcp: true },
    { name: 'ex__demo__ping', plugin: true },
  ])
  assert.deepEqual(out.builtin.map((x) => x.name), ['read_file'])
  assert.deepEqual(out.mcp.map((x) => x.name), ['mcp__web__search'])
  assert.deepEqual(out.plugin.map((x) => x.name), ['ex__demo__ping'])
  // 判据是后端打的标记位，**不是名字前缀**：一个带 `mcp__` 前缀但没打标记位的条目
  // 属于内置数组（服务端说了算），照着前缀猜会让条目在界面上凭空换组。
  assert.deepEqual(splitTools([{ name: 'mcp__looks_like_mcp' }]).builtin.length, 1)
  // 缺字段 / 非数组都必须活着（调用方直接 .length 与 .map，兜底缺失会让整页空白）
  for (const bad of [undefined, null, 'x', 0, {}]) {
    const r = splitTools(bad)
    assert.deepEqual([r.builtin, r.mcp, r.plugin], [[], [], []], `输入 ${JSON.stringify(bad)} 时必须三个空数组`)
  }
  // 条目为 null 时不得抛（后端加了新数组把 null 塞进来也不该炸掉整页）
  assert.equal(splitTools([null]).builtin.length, 0)
})

t('策略来源缺失时不得画绿点、也不得标「可用」（搬迁不得丢这条纪律）', () => {
  // 这条是上一轮真实浏览器点验抓到的缺陷：未标注时画绿点 = 图形化宣称「这个工具能调用」，
  // 而本次请求根本没比对过开关。
  assert.equal(toolGateMark({ name: 'run_command', gated: true, enabled: true }, null), null)
  assert.equal(gateDotClass(toolGateMark({ name: 'run_command', gated: true, enabled: true }, null)), 'dot')
  assert.ok(!gateDotClass(null).includes('ok'))
  assert.equal(gateMarkText(null), '')
  // 有标注时才出结论
  assert.equal(toolGateMark({ name: 'run_command', gated: true, enabled: false }, 'project'), 'off')
  assert.equal(gateDotClass('off'), 'dot off')
  assert.equal(gateMarkText('off'), '未启用')
  // 组件必须真的用这套判据（否则纯函数的正确性传不到界面上）
  assert.match(CATALOG, /toolGateMark\(t, policySource\)/, '工具条目必须按 policySource 取标记')
  assert.match(CATALOG, /gateDotClass\(mark\)/, '圆点必须走 gateDotClass')
  assert.match(CATALOG, /gateMarkText\(mark\)/, '标记文案必须走 gateMarkText')
  assert.match(CATALOG, /defaultOpen/, '至少有一节默认展开，否则点进来看到的是一片折叠标题')
})

t('未启用条目的压暗样式仍在（搬迁时把 .tool-card.gated-off 换成了 .catalog-item.gated-off）', () => {
  assert.match(CSS, /\.catalog-item\.gated-off\s*\{/, '未启用条目要有独立样式钩子')
  assert.match(CSS, /\.catalog-item\.gated-off \.catalog-item-head b code/, '名字要划掉（折叠列表里扫得出来）')
  // 旧的弹窗类名必须清干净：留着只是死样式，但会让人以为弹窗还在
  assert.doesNotMatch(CSS, /\.tool-card/, '旧弹窗样式已删')
  assert.doesNotMatch(CSS, /\.tool-section/, '旧弹窗折叠样式已删')
  assert.doesNotMatch(CSS, /\.tool-head/, '旧弹窗卡片样式已删')
  // `.dot.off` 是新清单在用的类名，**不得**被清掉
  assert.match(CSS, /\.dot\.off \{ background: var\(--text-faint\); \}/)
})

t('窄屏下清单不得横向溢出（折叠头与条目都是块级，不产生 nowrap 撑宽）', () => {
  // 清单里唯一 nowrap 的是条目名与说明行，两者都必须允许收缩，否则长工具名/长描述
  // 会把整行顶宽、被 .settings-panel 的 overflow-x:hidden 裁掉。
  const item = /\.catalog-item-desc \{([^}]*)\}/.exec(CSS)
  assert.ok(item, '说明行样式必须存在')
  assert.match(item[1], /overflow: hidden/)
  assert.match(item[1], /text-overflow: ellipsis/)
  const head = /\.catalog-item-head code \{([^}]*)\}/.exec(CSS)
  assert.ok(head, '条目名样式必须存在')
  assert.match(head[1], /text-overflow: ellipsis/)
  // 规则预览这类「整段就是全部信息」的内容必须能换行铺开
  const spread = /\.catalog-item-desc\.spread \{([^}]*)\}/.exec(CSS)
  assert.ok(spread, '需要有换行铺开的变体')
  assert.match(spread[1], /white-space: pre-wrap/)
  assert.match(spread[1], /overflow-wrap: anywhere/)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
