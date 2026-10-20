// 「外部工具改动必须同步刷新工具清单」的护栏（静态读源码，不启浏览器）。
//
// 为什么值得钉：MCP / 插件都是**外部工具来源**——它们提供什么工具由外部进程决定，
// 前端手里那份工具清单（`tools` state，经 `refreshTools()` 重取）与「server 连接状态」
// 是两份独立的数据。改连接状态（重连 / 断开 / 启停）或改插件定义（新增 / 编辑 / 删除）后
// 只刷清单不刷工具，就会得到**两份自相矛盾的状态**：设置页说「已连接」，
// 而模型下发的 `tools` 里没有它的工具（后端 `tool_defs()` 只取 Connected，
// 但前端工具清单是另一份缓存）。
//
// 这个错**不报任何错**：没有异常、没有红色提示、没有控制台警告，只是模型突然说
// 「我没有这个工具」。2026-10-20 把这 8 个 handler 从 App.jsx 抽进 useMcpPlugins.js
// 时正是最容易漏的地方——静态检查（imports / unused / undefined / tdz）对漏写 `refreshTools()`
// 零命中（已实测：删掉一处后四项全绿）。因此用本文件把口径钉住。
//
// 判据不看行数、不看调用顺序，只看「每个**改动成功率**结尾是否触及工具刷新」：
// 逐个 handler 切出函数体，要求体内出现 `refreshTools()`。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { navBadgeCount } from './settingsModel.js'

import { runCases } from './testRunner.mjs'

const SRC = readFileSync(new URL('./useMcpPlugins.js', import.meta.url), 'utf8')

/// 切出一个顶层 `async function` 的完整函数体（花括号配平）。
/// 不用正则截到下一个 `async function`：函数体内可以有嵌套箭头函数与对象字面量，
/// 配平花括号是唯一可靠的做法。
function bodyOf(name) {
  const head = `async function ${name}(`
  const from = SRC.indexOf(head)
  assert.ok(from >= 0, `useMcpPlugins.js 里找不到 handler：${name}`)
  const open = SRC.indexOf('{', from + head.length)
  assert.ok(open > from, `${name} 找不到函数体起始`)
  let depth = 0
  for (let i = open; i < SRC.length; i += 1) {
    if (SRC[i] === '{') depth += 1
    else if (SRC[i] === '}') {
      depth -= 1
      if (depth === 0) return SRC.slice(open, i + 1)
    }
  }
  throw new Error(`${name} 的函数体花括号不配平`)
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

// 这些 handler 都会让「外部工具集合」发生变化，因此必须重取工具清单。
// `startAddPlugin` 不在列：它只是打开空表单，不碰后端。
const MUST_REFRESH = [
  'mcpOp',              // 重连 / 断开 MCP server
  'toggleMcpEnabled',   // 启停 MCP server
  'pluginOp',           // 重连 / 断开插件
  'togglePluginEnabled',// 启停插件
  'savePlugin',         // 新增 / 编辑插件定义
  'deletePlugin',       // 删除插件定义
]

for (const name of MUST_REFRESH) {
  t(`${name} 结束时重取工具清单`, () => {
    const body = bodyOf(name)
    assert.ok(
      body.includes('refreshTools('),
      `${name} 里没有调用 refreshTools()。症状：设置页显示已连上，但模型下发的 tools 里没有它的工具。`,
    )
  })
}

t('每个 handler 都在 finally 里清空在途标记', () => {
  // 在途标记（mcpBusy / pluginBusy）控制「这一行正在操作」的按钮禁用。
  // 只在成功路径清空，会让失败过一次的行永久卡在「操作中」——用户只能刷新页面。
  for (const name of MUST_REFRESH) {
    assert.ok(
      /finally\s*\{\s*set(Mcp|Plugin)Busy\(''\)\s*\}/.test(bodyOf(name)),
      `${name} 的 finally 里没有清空在途标记（失败后该行会永久显示「操作中」）`,
    )
  }
})

t('hook 只经 onError 上报错误，不自己弹提示', () => {
  // 抽出来的 hook 不持有提示条状态（那是宿主的 `useNotice`）。
  // 若这里直接摸 setNotice / window.alert，就会出现两套错误出口、两处口径。
  assert.ok(!/setNotice|window\.alert/.test(SRC), 'hook 内不得直接写提示条（应经 onError 交给宿主）')
})

// ---------------- ② 清单读取失败不得被渲染成「未配置」 ----------------
//
// 2026-10-20 实测（dom-check 注入 `/api/mcp/servers` 失败）：MCP 分区写
// 「未配置 MCP server（%APPDATA%\coder\mcp.json）」、导航徽标变 `0`，
// 而同一时刻后端返回 **6** 个 server（对照组 6 张卡片、徽标 6）。
// 这是「读不到」被当成「没有」——一句**事实陈述**写在失败态上，且没有任何错误痕迹。
// 判据三条：清单用 null 哨兵（`[]` 只表示「读到了、确实为空」）、
// 失败必须留下错误文本、空态文案必须挂在「已知」上而不是挂在派生数组的长度上。

const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')

/// 取某段源码里最后一次出现 `needle` 之前 `back` 个字符（跨行）。
/// 空态文案与它的守卫条件在同一段 JSX 里，用固定窗口读比逐行匹配稳。
function around(needle, src = APP, back = 160) {
  const at = src.lastIndexOf(needle)
  assert.ok(at >= 0, `找不到：${needle}`)
  return src.slice(Math.max(0, at - back), at + needle.length)
}

t('两份清单用 null 哨兵：[] 只表示「读到了、确实为空」', () => {
  assert.match(SRC, /const \[mcpServers, setMcpServers\] = useState\(null\)/,
    'mcpServers 初值必须是 null（未知）——初值 [] 会把「还没读到」渲染成「一个都没配」')
  assert.match(SRC, /const \[pluginServers, setPluginServers\] = useState\(null\)/,
    'pluginServers 初值必须是 null')
  // 反向：任何 `useState([])` 都说明有一份清单又退回成「空数组即未知」
  assert.doesNotMatch(SRC, /Servers\] = useState\(\[\]\)/, '清单 state 不得初始化为 []')
})

t('刷新失败必须落 null + 错误文本，不得 `.catch(() => {})` 静默', () => {
  assert.doesNotMatch(SRC, /\.catch\(\(\) => \{\}\)/, '静默 catch 会让失败与「空清单」不可区分')
  assert.match(SRC, /setMcpErr\(errorMessage\(e\)\)/, 'refreshMcp 失败要留下原因文本（静态标签在 JSX，见下一条用例）')
  assert.match(SRC, /setPluginErr\(errorMessage\(e\)\)/, 'refreshPlugins 失败要留下原因文本')
  assert.match(SRC, /\.catch\(\(e\) => \{ setMcpServers\(null\)/, 'refreshMcp 失败要把清单置回 null（未知）')
  assert.match(SRC, /\.catch\(\(e\) => \{ setPluginServers\(null\)/, 'refreshPlugins 失败同理')
  // 成功路径要清掉上一轮的失败态，否则失败会粘住、再也不会自愈
  assert.match(SRC, /\.then\(\(r\) => \{ setMcpServers\(r\.servers \|\| \[\]\); setMcpErr\(''\) \}\)/,
    'refreshMcp 成功时要清空 mcpErr')
})

t('错误必须被渲染出来（读到错误却只显示空态 = 静默失败）', () => {
  assert.match(APP, /MCP 清单读取失败：\{mcpErr\}/, 'MCP 分区要显示「MCP 清单读取失败：<原因>」')
  assert.match(APP, /插件清单读取失败：\{pluginErr\}/, '插件分区要显示「插件清单读取失败：<原因>」')
})

t('「未配置」只在**已知为空**时说，未知时说读取失败', () => {
  const mcp = around('未配置 MCP server')
  assert.ok(/mcpServers && mcpServers\.length === 0/.test(mcp),
    '「未配置 MCP server」的判据必须含 mcpServers &&（未知时不得下这个结论）')
  assert.ok(/!mcpErr/.test(mcp), '「未配置」还要排除失败态（失败时说的应是读取失败）')
  const plug = around('未配置插件')
  assert.ok(/pluginServers && pluginServers\.length === 0/.test(plug),
    '「未配置插件」的判据必须含 pluginServers &&')
  assert.ok(/!pluginErr/.test(plug), '「未配置插件」还要排除失败态')
})

t('派生用法必须经 `|| []`：null 上进 .map 会白屏', () => {
  assert.match(APP, /\{\(mcpServers \|\| \[\]\)\.map\(/, 'MCP 卡片列表要写 (mcpServers || []).map')
  assert.match(APP, /\{\(pluginServers \|\| \[\]\)\.map\(/, '插件卡片列表要写 (pluginServers || []).map')
  // 裸 length 只允许出现在「已判过 null」的两处（徽标三元 + 空态 &&）
  const bare = [...APP.matchAll(/[^?&|]\s(mcpServers|pluginServers)\.length/g)].map((m) => m[0].trim())
  assert.deepEqual(bare, [], `这些位置的 .length 没有 null 守卫：${JSON.stringify(bare)}`)
})

t('导航徽标：清单未知给 —，不得给 0（0 = 「一个都没配」这个事实陈述）', () => {
  assert.equal(navBadgeCount('mcp', { mcpCount: null }), '—')
  assert.equal(navBadgeCount('plugin', { pluginCount: null }), '—')
  // 已知为空仍然是 0（这条不能被上一条顺手改掉）
  assert.equal(navBadgeCount('mcp', { mcpCount: 0 }), 0)
  // 调用方没传该键（不是「读不到」，是「不知道有这一项」）仍按 0
  assert.equal(navBadgeCount('mcp', {}), 0)
  assert.match(APP, /mcpCount: mcpServers \? mcpServers\.length : null/,
    'App 传徽标数时必须把「未知」传成 null')
  assert.match(APP, /pluginCount: pluginServers \? pluginServers\.length : null/)
})

t('失败后留重试入口：进入该分区即重取（原先只在 ensureBaseData 里拉一次）', () => {
  const at = APP.indexOf("settingsTab === 'catalog'")
  assert.ok(at > 0, '找不到设置分区取数的 effect')
  const effect = APP.slice(at, at + 900)
  assert.match(effect, /settingsTab === 'mcp'\) refreshMcp\(\)/,
    '进入 MCP 分区要重取一次（否则失败后只能靠 F5）')
  assert.match(effect, /settingsTab === 'plugin'\) refreshPlugins\(\)/, '进入插件分区同理')
})

await runCases(cases)
