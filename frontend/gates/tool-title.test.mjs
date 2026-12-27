/**
 * 门禁：工具卡折叠行标题取哪段文字。
 *
 * Node 26 直接能 import `.ts`（类型剥离），所以跑的是**真实实现**
 * （`src/features/chat/tool-title.ts`），不是复制粘贴的判据。
 *
 * 守的是一次真实缺陷：`run_command` / `run_background` 的参数里有模型写的「命令简介」
 * （`description`，`docs/CONFIGURATION.md` 对两个工具的说明就是「显示在命令卡折叠态替代命令原文」），
 * 而前端曾经只看 `command` —— 折叠态永远铺一长串命令行，简介写了也看不见。
 */
import assert from 'node:assert/strict'

import { toolTitle } from '../src/features/chat/tool-title.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const LONG = 'Get-ChildItem -Recurse . -File | Where-Object { $_.Length -gt 0 } | Select-Object Name, Length'

t('run_command 有简介就显示简介（不铺命令行）', () => {
  const title = toolTitle({
    tool: 'run_command',
    args: { command: LONG, description: '列出工作区文件' },
  })
  assert.equal(title, '列出工作区文件')
  assert.ok(!title.includes('Select-Object'), '折叠态不该出现命令行片段')
})

t('run_background 同样是简介优先', () => {
  const title = toolTitle({
    tool: 'run_background',
    view: 'run_background',
    args: { command: LONG, description: '后台起 dev server' },
  })
  assert.equal(title, '后台起 dev server')
})

t('没写简介回落到命令原文（简介是可选的）', () => {
  const title = toolTitle({ tool: 'run_command', args: { command: LONG } })
  assert.equal(title, LONG)
})

t('简介是空白串当作没写', () => {
  const title = toolTitle({ tool: 'run_command', args: { command: 'ls', description: '   ' } })
  assert.equal(title, 'ls')
})

t('非命令工具不受 description 影响（仍按目标字段取）', () => {
  const title = toolTitle({
    tool: 'search_code',
    args: { pattern: 'msg__tools', description: '不该出现在这里' },
  })
  assert.equal(title, 'msg__tools')
  // 字段优先级不因本次改动而变：`path` 在 `pattern` 之前（原实现同序）。
  const withPath = toolTitle({ tool: 'search_code', args: { path: 'frontend', pattern: 'msg__tools' } })
  assert.equal(withPath, 'frontend')
})

t('参数是 JSON 字符串时也认简介', () => {
  const title = toolTitle({
    tool: 'run_command',
    args: JSON.stringify({ command: LONG, description: '看提交历史' }),
  })
  assert.equal(title, '看提交历史')
})

t('取不到任何字段：原始参数截断，不出 undefined', () => {
  assert.equal(toolTitle({ tool: 'run_command', args: 'plain-text-args' }), 'plain-text-args')
  assert.equal(toolTitle({ tool: 'run_command', args: {} }), '')
  assert.equal(toolTitle({ tool: 'run_command', args: null }), '')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`tool-title: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`tool-title: 全部 ${cases.length} 个用例通过`)
