// 跨端契约门禁：后端 text 块 BlockDone 的 payload 键名（`data.content`）。
//
// 为什么补这条：`App.jsx` / `messageDecorate.js` / `messages.jsx` / `finishCard.js`
// 共 6 处按 `data.content` 读正文气泡。本轮把后端两处 emit 合成一个宏后做反向对照，
// 发现把宏里的 `content` 键改成 `text` 时**全部 agent:: 用例照旧全绿**——此前没有任何守卫。
// 这正是本仓反复出过的形态（`.coder/memory/代码质量基线.md` 铁律 6）：
// 前端副本与后端字面量各写一份、靠注释维系。
//
// 判据取「宏内那一行 JSON 的键名」，而不是全文搜 `"content"`（后者在那个文件里有几十处）。
// 反向对照（已实测会红）：把宏里的 `"content"` 改成 `"text"` → 本文件失败。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const AGENT_RS = readFileSync(new URL('../../crates/app/src/agent/mod.rs', import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('text 块 BlockDone 的 payload 键名与前端读取口径一致', () => {
  const at = AGENT_RS.indexOf('macro_rules! emit_text_done')
  assert.ok(
    at > 0,
    '找不到 emit_text_done 宏——判据已和实现失联（宏被改名或挪走），请同步更新本用例',
  )
  const rest = AGENT_RS.slice(at)
  const end = rest.indexOf('\n        }\n')
  assert.ok(end > 0, '宏体边界解析失败（结构变了就要改本用例，不允许静默放过）')
  const macro = rest.slice(0, end)

  const m = macro.match(/BlockDone\s*\{([\s\S]*?)\}\s*\)/)
  assert.ok(m, '宏里必须有 BlockDone 事件（结构变了就要改本用例）')
  const payload = m[1]

  assert.match(
    payload,
    /"content":/,
    'text 块 BlockDone 的 payload 必须以 content 为键：前端 App.jsx / messageDecorate.js / messages.jsx / finishCard.js 共 6 处按它取正文',
  )
  // 且必须是**裸文本字段**，不能偷偷换成嵌套对象（前端直接当字符串用）
  assert.match(
    payload,
    /"content":\s*message\.content/,
    'content 必须直接来自 message.content（不是嵌套结构）',
  )
})

// 对照：同样口径必须覆盖 reasoning 块的 elapsed_ms（「思考中 Ns」按它显示）
t('reasoning 块 BlockDone 仍带 content 与 elapsed_ms', () => {
  const at = AGENT_RS.indexOf('macro_rules! close_reasoning')
  assert.ok(at > 0, '找不到 close_reasoning 宏')
  const rest = AGENT_RS.slice(at)
  const end = rest.indexOf('\n        }\n')
  const macro = rest.slice(0, end > 0 ? end : undefined)
  const m = macro.match(/BlockDone\s*\{([\s\S]*?)\}\s*\)/)
  assert.ok(m, 'close_reasoning 宏里必须有 BlockDone 事件')
  assert.match(m[1], /"content":/, 'reasoning 块必须有 content（前端读取侧累积显示）')
  assert.match(m[1], /"elapsed_ms":/, 'reasoning 块必须有 elapsed_ms（前端显示「思考中 Ns」）')
})

await runCases(cases)
