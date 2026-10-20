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

await runCases(cases)
