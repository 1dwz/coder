// 「工具清单并入设置页」的护栏（纯函数 + 静态读源码，不启浏览器）。
//   node frontend/src/catalogTab.test.mjs
//
// 钉住本轮的几件事，它们都属于**改一半就会静默坏掉**的形态：
//  ① 侧栏不得再有「工具」入口、不得再有工具弹窗 —— 清单是配置面，不该占一个一级入口。
//     留一处引用就会炸（`ToolsModalBody` 已从 sidebar.jsx 删除，Uncaught ReferenceError 白屏）。
//  ② 清单必须真的接进设置页分区（`settingsTab === 'catalog'`）——只删不接 = 功能凭空消失。
//  ③ 分组合并逻辑（`splitTools`）必须与后端 `GET /api/tools` 的三个数组同口径。
//  ④ 本分区已改为**纯只读清单**：不再有 policySource / 绿点 / 「可用·未启用」标记
//     （旧的 .coder/tools.json 工具开关机制已整份删除）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { stripNoise } from '../scripts/stripNoise.mjs'

import { splitTools, groupExternalTools, wildcardForGroup, groupToolNames } from './toolsCatalog.js'
import { isWildcardEntry } from './modeEditor.js'
import { SETTINGS_GROUPS, settingsItem } from './settingsModel.js'

import { runCases } from './testRunner.mjs'
const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
const SIDEBAR = readFileSync(new URL('./sidebar.jsx', import.meta.url), 'utf8')
const CATALOG = readFileSync(new URL('./settingsCatalog.jsx', import.meta.url), 'utf8')
const CARDS = readFileSync(new URL('./settingsCards.jsx', import.meta.url), 'utf8')
const MODES = readFileSync(new URL('./settingsModes.jsx', import.meta.url), 'utf8')
const AGENTS = readFileSync(new URL('./settingsAgents.jsx', import.meta.url), 'utf8')
// 选择器本体住在共享模块（两个分区各写一份已实测漂移）。
// 断言因此分两层写：**属性**扫 PICKER（唯一实现），**接线**扫两个分区——
// 只扫其中一个会让「另一个分区悄悄换回自带副本」永久静默。
const PICKER = readFileSync(new URL('./settingsToolPicker.jsx', import.meta.url), 'utf8')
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

t('清单已改为纯只读清单：不再有 policySource / 绿点 / 启用标记（旧 .coder/tools.json 机制已整份删除）', () => {
  // 本分区现在只回答「存在什么工具」，不再回答「它此刻能不能调用」——
  // 后者由「模式」分区里各模式的工具白名单决定，是另一条链。
  assert.doesNotMatch(CATALOG, /policySource/, '不得再有 policySource prop（后端已不再标注）')
  assert.doesNotMatch(CATALOG, /toolGateMark/, '不得再用旧的启用标记判据')
  assert.doesNotMatch(CATALOG, /gateDotClass/, '不得再画可用性圆点')
  assert.doesNotMatch(CATALOG, /gateMarkText/, '不得再渲染「可用 / 未启用」标记')
  // 不得再引用已删除的模块
  assert.doesNotMatch(CATALOG, /from '\.\/toolPolicy\.js'/, '不得再 import 已删除的 toolPolicy.js')
  assert.match(CATALOG, /from '\.\/toolsCatalog\.js'/, '必须从新模块取清单纯函数')
  assert.match(CATALOG, /defaultOpen/, '至少有一节默认展开，否则点进来看到的是一片折叠标题')
})

t('MCP 工具不再逐个列出（按 server 的启用开关在「MCP」分区）', () => {
  // 一个 server 动辄几百个工具，逐个铺开是清单里最大的噪音；启用/禁用按 server 在
  // 「MCP」分区完成，本分区不再重复列出。反向对照：把 MCP 分组加回即红。
  assert.match(CATALOG, /splitTools/, '内置 / 插件两类来源仍走 splitTools')
  assert.doesNotMatch(CATALOG, /mcp\.map\(/, 'MCP 工具不得再逐条渲染')
  assert.doesNotMatch(CATALOG, /title="MCP 工具"/, 'MCP 工具分组不得回退')
  assert.doesNotMatch(CATALOG, /const \{ builtin, mcp, plugin \}/, '不得再解构 mcp 分组')
  assert.match(CATALOG, /「MCP」分区/, '要指向开关所在的分区')

  // MCP 卡片同样只留「共 N 个工具」一行，不列工具名。
  const mcpCard = /export function McpCard\([\s\S]*?\n\}/.exec(CARDS)
  assert.ok(mcpCard, 'McpCard 必须存在')
  assert.doesNotMatch(mcpCard[0], /tools\.join/, 'MCP 卡片不得再列出工具名')
  assert.match(mcpCard[0], /个工具/, '保留工具数一行（0 个工具是真实故障信号）')
  // whenUse（配置里手写的适用场景）必须**条件渲染**：非空才多一行，空则不留空行。
  // 界面上看不到它就是「字段名写错了」的唯一反馈（字段闭集对未知键静默忽略）。
  // 反向对照：去掉 `s.whenUse &&` 改成恒渲染 → 本条即红。
  assert.match(mcpCard[0], /s\.whenUse &&/, 'whenUse 必须条件渲染（未配置不得留空行/空标签）')
  assert.match(mcpCard[0], /className="mcp-when"/, '提示行必须挂 mcp-when 类（单行省略样式在 styles.css）')
})

// ---------------- ③′ 共享纯逻辑不得再长出副本 ----------------
//
// `normalizeNames` 曾在 `toolsCatalog.js` / `modeEditor.js` / `agentEditor.js` 各存一份、
// **逐字节相同**。它与 `dupfind.ps1` 的默认窗口擦肩而过：那个实现是 10 行，而扫描窗口是 12 行
// ——「跨位置重复块」检查看不见它，所以这类副本能长期存在且无人发觉。
// 判据只能是「实现只许有一处」，不能指望体积扫描。

t('normalizeNames 只有一份实现，另外两处必须是转出', () => {
  const def = /export function normalizeNames\(/
  const reexport = /export \{ normalizeNames \}/
  const cat = readFileSync(new URL('./toolsCatalog.js', import.meta.url), 'utf8')
  const modes = readFileSync(new URL('./modeEditor.js', import.meta.url), 'utf8')
  const agents = readFileSync(new URL('./agentEditor.js', import.meta.url), 'utf8')
  assert.match(cat, def, '唯一实现必须留在 toolsCatalog.js（它是零 import 的叶子模块）')
  assert.doesNotMatch(cat, reexport, 'toolsCatalog.js 不该转出（它就是实现那一处）')
  for (const [src, why] of [[modes, 'modeEditor.js'], [agents, 'agentEditor.js']]) {
    assert.doesNotMatch(src, def, `${why}不得再自带一份实现（三份副本已实测存在过）`)
    assert.match(src, reexport, `${why}必须转出共享实现，否则调用方拿不到这个符号`)
    // 转出之外还得**本地导入**：只写 `export { x } from` 时文件内部用不了它，
    // 而内部调用点（modePayload / agentDirty 等）是真实存在的。
    //
    // 断言**不锁 import 的成员列表**：该文件还会从同一个叶子模块导入别的共享件
    // （如 `isExternalToolName` / `nameShapeError`），把成员写死会在合法的加导入时假红
    // （2026-10-15 实测踩到）。判据是「有这一条 import 语句且它带进了 normalizeNames」。
    assert.match(
      src, /import \{[^}]*\bnormalizeNames\b[^}]*\} from '\.\/toolsCatalog\.js'/,
      `${why}必须 import 后再 export（内部调用点仍按原名用它）`,
    )
  }
})

// ---------------- ④ 外部工具按提供方分组（模式白名单整组勾选用） ----------------

t('groupExternalTools：按 server / 插件分组，组名从前缀剥出', () => {
  const g = groupExternalTools([
    { name: 'mcp__github__list_issues', mcp: true },
    { name: 'mcp__github__create_issue', mcp: true },
    { name: 'mcp__web__search', mcp: true },
    { name: 'ex__demo__ping', plugin: true },
    { name: 'read_file' },
  ])
  // 内置条目不进组（它由另一条链渲染）
  assert.equal(g.length, 3, JSON.stringify(g.map((x) => x.provider)))
  const github = g.find((x) => x.provider === 'github')
  assert.equal(github.kind, 'mcp')
  assert.deepEqual(groupToolNames(github), ['mcp__github__create_issue', 'mcp__github__list_issues'])
  // 不同 kind 同名提供方必须分开（github 的 MCP 与 github 插件是两回事）
  const demo = g.find((x) => x.provider === 'demo')
  assert.equal(demo.kind, 'plugin')
  assert.deepEqual(groupToolNames(demo), ['ex__demo__ping'])
})

t('groupExternalTools：前缀不匹配的条目回落「未知来源」而不是被丢掉', () => {
  // 丢掉会让一个已存在的工具在界面上凭空消失，用户无从得知原因。
  const g = groupExternalTools([{ name: 'not_prefixed', mcp: true }])
  assert.equal(g.length, 1)
  assert.equal(g[0].provider, '（未知来源）')
  assert.deepEqual(groupToolNames(g[0]), ['not_prefixed'])
  // 且它没有可靠前缀 → 不给通配按钮
  assert.equal(wildcardForGroup(g[0]), '')
})

t('groupExternalTools：任何输入都返回数组（调用方直接 .map）', () => {
  for (const bad of [undefined, null, 'x', 0, {}]) {
    assert.deepEqual(groupExternalTools(bad), [], `输入 ${JSON.stringify(bad)}`)
  }
  assert.deepEqual(groupExternalTools([null, {}, { name: 'read_file' }]), [])
})

t('wildcardForGroup：组 → 白名单通配项，形态与后端 validate_tools 一致', () => {
  assert.equal(wildcardForGroup({ kind: 'mcp', provider: 'github' }), 'mcp__github__*')
  assert.equal(wildcardForGroup({ kind: 'plugin', provider: 'demo' }), 'ex__demo__*')
  // 生成的值必须是前端自己也认可的通配项（前后端判据同口径，否则会出现
  // 「界面写进去、后端 400」这类按钮亮着却存不下的界面）
  assert.equal(isWildcardEntry(wildcardForGroup({ kind: 'mcp', provider: 'github' })), true)
  assert.equal(wildcardForGroup({ kind: 'mcp', provider: '' }), '')
})

// ---------------- ⑤ 模式编辑器里的外部工具接线（静态护栏） ----------------

t('模式编辑器必须真的渲染外部来源分组与通配清单', () => {
  // 纯函数测通 ≠ 界面接上了：漏掉接线时工具不显示、通配无从添加，而所有单测照绿。
  assert.match(MODES, /groupExternalTools\(externalTools\)/, '必须按提供方分组渲染外部工具')
  assert.match(PICKER, /wildcardForGroup/, '组头必须能写通配规则')
  assert.match(PICKER, /ExternalGroup/, '外部来源要有独立的分组组件（含整组动作）')
  assert.match(PICKER, /WildcardList/, '通配项要有独立的可见/可删清单')
  assert.match(APP, /externalTools=/, 'App 必须把 MCP / 插件工具传给模式分区')
  // 两个分区都必须把「内置分组 + 外部来源分组」交给共享选择器：
  // 漏传 extGroups 时外部工具整块不显示，而所有单测照绿（它们只测纯函数）。
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /groups=\{groups\}/, `${why}必须把内置分组传进选择器`)
    assert.match(src, /extGroups=\{extGroups\}/, `${why}必须把外部来源分组传进选择器（漏传 = 那一整块不显示）`)
  }
})

// ---------------- ⑤′ 共享选择器：属性在唯一实现里，两个分区都必须接线 ----------------
//
// 两个分区的工具白名单控件曾各写一份（`ToolRow` / `ExternalGroup` / `WildcardList` 各两套），
// 漂移已实测发生：模式侧后来补的两句说明没同步到子代理侧，同一串非法输入因此在两个分区
// 得到不同提示。现在主体住在 `settingsToolPicker.jsx`，本组用例分两层把守：
//   ① 属性（复选框绑哪个状态、通配怎么写）扫唯一实现；
//   ② 接线（导入 + 渲染）扫**两个**分区，且断言它们不得再自带一份实现。

t('共享选择器：两个分区都导入并渲染它，且都不再自带一份实现', () => {
  assert.match(PICKER, /export function ToolPickerBody\(/, '共享入口组件必须存在且具名导出')
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(
      src, /import \{ ToolPickerBody \} from '\.\/settingsToolPicker\.jsx'/,
      `${why}必须导入共享选择器（各写一份必然漂移）`,
    )
    // 边界匹配：`<ToolPickerBodyX` 这种改名/占位必须也算「没渲染」——
    // 用裸子串判定时它照样通过，是一条实测出来的假绿（反向对照 ⑥ 抓到的）。
    assert.match(
      src, /<ToolPickerBody(?![A-Za-z0-9_])/,
      `${why}必须真的渲染它（只导入不渲染 = 控件凭空消失）`,
    )
    // 「搬走的那份不得复活」：残留副本会让两处再次分叉，而界面照常工作、不报任何错。
    for (const fn of ['ToolRow', 'ExternalGroup', 'WildcardList']) {
      assert.doesNotMatch(
        src, new RegExp(`function ${fn}\\(`),
        `${why}不得再自带 ${fn}（已迁到 settingsToolPicker.jsx）`,
      )
    }
  }
})

t('共享选择器：`intro` / `outro` 由调用方给，两分区各自保留自己的补充说明', () => {
  // 两个分区在这段之外要说的话不同（模式侧提醒「不加载外部资源是另一条开关」、
  // 子代理侧提醒「这份名单与运行模式无关」），因此它们只能是插槽，不能并进共享正文。
  assert.match(PICKER, /\{intro\}/, '共享正文必须留出 intro 插槽')
  assert.match(PICKER, /\{outro\}/, '共享正文必须留出 outro 插槽')
  assert.match(MODES, /intro=\{\(/, '模式分区必须通过 intro 传它那段「绝对名单 / 另一条开关」说明')
  assert.match(AGENTS, /outro=\{\(/, '子代理分区必须通过 outro 传它那段「与运行模式无关」说明')
})

// ---------------- ⑥ 编辑器控件的可操作性（静态护栏） ----------------
//
// 这一类缺陷不报错、也不改坏任何数据，症状只是「按了没反应」——最难被发现的一种。
// 实测形态：工具行的复选框曾绑在「是否被通配覆盖」上，写着 `mcp__github__*` 时整列都是勾的，
// 用户点一下取消，名字被移除而通配仍在 → 该工具**依然可用** → 界面毫无变化。
// 因此：复选框必须只绑「名字被字面写进白名单」，覆盖态用**只读**标记（`通配`）表达。

t('工具行：复选框只绑「字面写入」，覆盖态用只读标记', () => {
  assert.match(PICKER, /checked=\{listed\}/, '复选框必须绑 listed（字面写入），不得绑「是否被覆盖」')
  assert.doesNotMatch(
    PICKER,
    /checked=\{on\}/,
    '不得再把复选框绑在合并后的 `on`（covered 时点取消不会有任何效果）',
  )
  assert.match(PICKER, /covered=\{/, '覆盖态必须单独传给行组件')
  assert.match(
    PICKER,
    /tool-policy-flag ok"[^>]*>通配</,
    '覆盖态要有「通配」标记（纯文本 span，不是又一个关不掉的控件）',
  )
})

t('工具权限区：三个入口齐备，且「不加载外部」是另一条轴', () => {
  assert.match(PICKER, /ToolRow/, '逐条勾选')
  assert.match(PICKER, /ExternalGroup/, '外部来源按提供方分组（整组启用 / 整组通配）')
  assert.match(PICKER, /WildcardList/, '通配项必须单独可见可删（看不见的权限最危险）')
  // 旧文案说「MCP 与插件工具不受本白名单管辖」，与后端契约相反：
  // 白名单是绝对名单，外部工具同样要显式放行（`apply_pipeline` 对 defs 一视同仁）。
  // 两个分区与共享模块都不得出现这句过时文案。
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区'], [PICKER, '共享选择器']]) {
    assert.doesNotMatch(
      src,
      /不受本白名单管辖/,
      `${why}：外部工具**受**白名单管辖，必须显式放行`,
    )
  }
})

t('模式编辑器的外部工具分组 CSS 必须允许换行（781–1250px 档曾静默溢出）', () => {
  const head = /\.modes-tools-group-head \{([^}]*)\}/.exec(CSS)
  assert.ok(head, '组头样式必须存在')
  assert.match(head[1], /flex-wrap: wrap/, '组头必须在所有宽度可换行')
  const actions = /\.modes-tools-group-actions \{([^}]*)\}/.exec(CSS)
  assert.ok(actions, '动作条样式必须存在')
  assert.match(actions[1], /flex-wrap: wrap/)
  const row = /\.modes-wildcard-row code \{([^}]*)\}/.exec(CSS)
  assert.ok(row, '通配行的名字样式必须存在')
  assert.match(row[1], /text-overflow: ellipsis/, '长规则名不得把行顶宽')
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

// ---------------- 「读不到」不得显示成「没有」（2026-10-21 实测缺陷） ----------------

t('工具 / 技能三节必须区分「读不到」与「没有」（否则失败被渲染成事实陈述）', () => {
  // 实测缺陷：拦住 `/api/skills` 一次后，技能节徽标是 `0`、正文是「技能目录下暂无可加载技能」，
  // 而同一时刻后端返回 **10** 个技能；拦住 `/api/tools` 时「内置工具」写「（无）」，
  // 而内置工具恒有 17 个（它们编译期内嵌，不依赖任何外部服务）。
  //
  // 判据分两层：
  //   · 判「标识符/分支」（countOf、toolsUnknown、skillsUnknown）→ 扫剥壳骨架（铁律 10′）；
  //   · 判「文案」（读取失败那两句）→ 扫原文（文案是字面量，剥壳会把它抹掉）。
  const CODE = stripNoise(CATALOG)
  assert.match(CODE, /const countOf = /, '缺少 countOf（计数的唯一实现：读不到 → —）')
  assert.match(CODE, /toolsUnknown/, '工具节没有「来源未知」标记')
  assert.match(CODE, /skillsUnknown/, '技能节没有「来源未知」标记')
  // 三节的徽标都必须经 countOf；工具那两节还要带 unknown 标记
  assert.match(CODE, /countOf\(\s*builtin\s*,\s*toolsUnknown\s*\)/, '内置工具计数没带未知标记（失败时会显示 0）')
  assert.match(CODE, /countOf\(\s*plugin\s*,\s*toolsUnknown\s*\)/, '插件工具计数没带未知标记')
  assert.match(CODE, /countOf\(\s*skills\s*\)/, '技能计数没经 countOf')
  // 空态文案必须**先**判未知，再判空
  assert.match(CODE, /!toolsUnknown && builtin\.length === 0/, '内置工具空态没有「未知优先」的判据')
  assert.match(CODE, /!skillsUnknown && skills\.length === 0/, '技能空态没有「未知优先」的判据')
  // 读不到时的说明必须真的在场（原文层）
  assert.match(CATALOG, /工具清单读取失败（见浏览器控制台），并非「这个环境没有工具」/)
  assert.match(CATALOG, /技能清单读取失败（见浏览器控制台），并非「没有技能」/)
  // 渲染列表本身也不能对 null 直接 .map
  assert.match(CODE, /\(skills \|\| \[\]\)\.map/, 'skills 可能为 null，直接 .map 会 TypeError 白屏')
})

t('`tools` / `skills` 的「未知」哨兵必须是 null，且失败分支真的写它', () => {
  const APP_CODE = stripNoise(APP)
  assert.match(APP_CODE, /const \[tools, setTools\] = useState\(null\)/, 'tools 初值必须是 null（不是 []）')
  assert.match(APP_CODE, /const \[skills, setSkills\] = useState\(null\)/, 'skills 初值必须是 null（不是 []）')
  // 两处 tools 失败分支（启动刷新 + 会话级刷新）都要落 null
  assert.equal((APP_CODE.match(/setTools\(null\)/g) || []).length, 2,
    'setTools(null) 应出现两次（refreshTools 与 refreshToolsForSession 的失败分支）')
  assert.match(APP_CODE, /setSkills\(null\)/, 'refreshSkills 的失败分支必须落 null')
  assert.doesNotMatch(APP_CODE, /setTools\(\[\]\)/, '失败分支不得写 []（那会被渲染成「没有任何工具」）')
  // null 会流到派生处：.filter 必须先经 `tools || []`，否则 TypeError 白屏
  assert.equal((APP_CODE.match(/tools\.filter/g) || []).length, 0,
    '不得再有裸 `tools.filter(...)`：tools 可能是 null，漏一处就是白屏（统一走 toolRows）')
})

t('技能清单必须有「打开分区即重取」的自愈入口（首拉失败不能只能靠 F5）', () => {
  const APP_CODE = stripNoise(APP)
  // 旧实现只在 ensureBaseData() 里拉一次：服务器重启窗口内加载的页面永远没有技能。
  const scope = APP_CODE.slice(APP_CODE.indexOf('function refreshCatalogScope'))
  assert.ok(scope.length > 0, '解析失配：找不到 refreshCatalogScope')
  const body = scope.slice(0, 600)
  assert.match(body, /refreshSkills\(\)/, 'refreshCatalogScope 没重取技能：一次首拉失败后整页都不再有技能')
  assert.match(body, /refreshTools\(\)/, 'refreshCatalogScope 应同时重取工具（与既有行为一致）')
})

await runCases(cases)
