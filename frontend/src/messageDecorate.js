// 消息列表的**渲染装饰**：为渲染补充派生字段，不改后端数据、不增删条目。
//
// 为什么单独成模块（原来在 `App.jsx` 里）：这份逻辑是「`MessageView` 能用 `React.memo`」
// 的唯一前提，行为契约值得单测。放在 App.jsx 里没法被 `.mjs` 测试导入，于是
// `decorateMessages.test.mjs` 只能**抄一份实现**来测——抄的测试拦不住线上代码的回归，
// 是比没测试更糟的假绿灯。抽出来之后测试测的就是真正跑的那份。
//
// ⚠️ **必须保持与入参等长**：`App.jsx` 用 `decorated.slice(0, end)` 渲染，而 `end` 是
// 在**未装饰**的 `messages` 上按下标算出来的（窗口切分）。少一条就会整体错位。
// 因此「不渲染」一律用标记（`dup_text`）交给 `MessageView` 返回 null，绝不从这里删元素。

import { parseJson } from './format.js'
import { isSuccessfulFinish } from './finishCard.js'

/**
 * 逐字复述的折叠判据（实测形状，见下）。
 *
 * 后端不变量：模型只输出正文、不调 `finish_task` 时会被追问一次（`FINISH_NUDGE_HINT`，
 * 那一轮**不落库**）。追问后模型常见两种走法，都会留下两行同内容正文：
 *   A. 再吐一遍同样正文 → 追问已用过 → 按完成结束（两行**相邻**）；
 *   B. 先调一个工具（`assistant(tool_calls)` + `tool` 两行，正文为空），再把同一段
 *      正文说一遍作为结论（实测 2026-09-25：追问后调 `list_dir`，然后复述原文）。
 * 因此「相邻」太严：**空正文的过程行不打断**，而任何**有正文的行**（用户输入、另一种
 * 说法、带正文的工具轮）都会打断——跨回合的同文本绝不折叠（新任务必然先落一条 user 行）。
 *
 * 保留**最后一条**、折叠较早的那些：最后一条才是与工具结果同序的结论，也是 run 的
 * 终态正文；反过来做会让结论显示在工具卡片之前。多条连续复述（追问又追问）按同一条规则
 * 收敛成只剩最后一条。
 *
 * 判据刻意保守：`trim` 后**全等**才折叠，不做前缀/相似度判定——猜错就是把正常内容删没。
 */
const trimOf = (m) => (typeof m?.content === 'string' ? m.content.trim() : '')

/** 该行是否是「纯正文气泡」：assistant、不带工具调用、有正文。
 *  仅用于 `findVerbatimRepeats`（逐字复述折叠）；过程叙述的判据不再按气泡形态分
 *  （「说了话又调工具」的行也算收尾轮的过场叙述，见 `findProcessTextIndexes`）。 */
const isTextBubble = (m) => !!m && m.role === 'assistant' && !m.tool_calls && trimOf(m) !== ''

/**
 * 找出「收尾轮的过场叙述」正文（返回下标数组，空数组 = 无）。
 *
 * 背景（实测 2026-10-08，本机 7 次结束任务中 6 次命中）：模型常在调用 `finish_task`
 * 的**同一轮**先写一段 1200~2500 字正文总结，再把措辞不同的同类内容写进 `summary`。
 * 于是界面上出现两份结论 —— 用户报的「有些重复」正是这个。
 *
 * 收敛策略：`summary` 是唯一结论（渲染成结论卡），同轮正文降级为可折叠的「过程叙述」。
 * 两条渲染路径（实时 blocks / 刷新后 DB 重建）都要过本函数，因此折叠对两者一致。
 *
 * **必须遍历每一次成功的 `finish_task`**：一个会话可以有多轮收尾（实测 1~3 次），
 * 只处理最后一次会让更早那几轮的长正文原样铺开，重复一点都没少。
 *
 * 每一轮的判据（从该次 finish 往回走，`crossedTool` = 途中是否已跨过一次工具调用轮）：
 *
 * | 遇到的行的形态 | 处置 |
 * |---|---|
 * | `tool` 结果行 | `crossedTool = true`，继续（那是工具产物，不打断单轮的连续性） |
 * | `assistant` 空正文（工具调用行） | 继续（`finish_task` 自己的调用行就长这样） |
 * | `assistant` 有正文，且 `crossedTool === false` | **收下**（它属于同一收尾轮） |
 * | `assistant` 有正文，但 `crossedTool === true` | **停**（它与 finish 之间隔着别的工具调用轮） |
 * | 其它 role（user / summary） | 停（回合边界） |
 *
 * 为什么必须有 `crossedTool` 这一条（三种真实形态实测，缺它就会漏收或误收）：
 * - 收尾正文 → 空 tool_calls 行 → finish（正文 143 隔着 144 空行）→ 要收；
 * - 过场自述 → 收尾正文 → finish（149 与 148 相邻，中间无工具轮）→ 两条都要收；
 * - 过程简报 → 工具轮 → 收尾正文 → finish（140/141/142 之后才是 143）→ 140 要停。
 *   放宽成「上一条 user 为止」会在一个真实会话里误标 38 行（正确值远小于此）。
 *
 * @param {Array} msgs 已按表层顺序排列的消息
 * @returns {number[]} 需要折叠的正文下标（升序、去重）
 */
function findProcessTextIndexes(msgs) {
  const out = new Set()
  for (let i = msgs.length - 1; i >= 0; i--) {
    const m = msgs[i]
    if (!m || m.role !== 'tool' || m.tool_name !== 'finish_task') continue
    if (!isSuccessfulFinish(m.tool_result)) continue
    let crossedTool = false
    for (let j = i - 1; j >= 0; j--) {
      const p = msgs[j]
      if (p.role === 'tool') { crossedTool = true; continue }
      if (p.role !== 'assistant') break            // user / summary：回合边界
      if (crossedTool) break                       // 隔着工具调用轮 → 属于更早的过程
      const text = trimOf(p)
      if (text === '') continue                    // 空正文的工具调用行：继续往前
      out.add(j)
    }
  }
  return [...out].sort((a, b) => a - b)
}

/** 找出要折叠的下标（每链只留最后一条）。 */
function findVerbatimRepeats(msgs) {
  const hide = new Set()
  let lastIdx = -1
  let lastText = ''
  for (let i = 0; i < msgs.length; i++) {
    const m = msgs[i]
    const text = trimOf(m)
    if (isTextBubble(m)) {
      if (lastIdx >= 0 && text === lastText) hide.add(lastIdx)
      lastIdx = i
      lastText = text
      continue
    }
    // 有正文但不是可折叠的正文气泡（用户输入、摘要卡、带正文的工具轮）→ 断链。
    if (text !== '') { lastIdx = -1; lastText = '' }
    // 空正文的过程行（tool / assistant(tool_calls)）不打断：形状 B 靠这一条才折叠得动。
  }
  return hide
}

/**
 * 装饰消息列表（纯函数，返回**新数组**）。
 *
 * 1. 同轮并发的多个 tool 消息：首条标 `group_start` + `group_size`，渲染成分组头。
 * 2. `run_background` 与后续 `wait_task` / `get_task_output` / `kill_task`：按 task_id
 *    关联，把后台命令注入卡片（`bg_cmd`），摘要不再显示裸 task_id。
 * 3. finish_task 追问造成的**逐字复述**：除最后一条外都标 `dup_text`，由 `MessageView` 不渲染。
 * 4. **结尾那轮的过场正文**：标 `process_text`，由 `MessageView` 折叠成一行「过程叙述」。
 *
 * 纯性与引用保留：只给**确实要改的行**造新对象，其余原样返回原引用。就地变异会让
 * `React.memo` 漏更新（引用没变、内容变了）；全部新建则让 memo 永远失效。两头都要保住。
 */
export function decorateMessages(msgs) {
  if (!msgs || !msgs.length) return msgs || []
  // --- 并行分组：同一个 assistant tool_calls 轮连续排布的多个 tool 消息归为一组 ---
  // 后端按 calls 顺序落库：assistant(带 tool_calls) → tool × N（连续）→ 下一轮 assistant/文本。
  // 因此连续 tool 且前一个是 assistant(tool_calls) 的第一条，就是该组起点。
  const groups = new Map()   // index → group_size
  for (let i = 0; i < msgs.length; i++) {
    const m = msgs[i]
    if (m.role !== 'tool') continue
    const prev = msgs[i - 1]
    const isFirstAfterAssistant = prev && prev.role === 'assistant'
    const nxtTool = msgs[i + 1] && msgs[i + 1].role === 'tool'
    if (isFirstAfterAssistant && nxtTool) {
      let size = 1
      for (let j = i + 1; j < msgs.length && msgs[j].role === 'tool'; j++) size++
      groups.set(i, size)
    }
  }
  // --- 后台任务：run_background → task_id → 命令 映射（task_id 出自其 tool_result 的“任务 ID:”行）---
  const cmdByTask = {}
  for (const m of msgs) {
    if (m.role !== 'tool' || m.tool_name !== 'run_background') continue
    const res = parseJson(m.tool_result)
    const outText = typeof res?.output === 'string' ? res.output : ''
    const mm = /任务\s*ID[:：]\s*(\S+)/.exec(outText)
    if (!mm) continue
    const args = parseJson(m.tool_args) || {}
    if (typeof args.command === 'string' && args.command.trim()) {
      cmdByTask[mm[1]] = args.command.trim()
    }
  }
  const dup = findVerbatimRepeats(msgs)
  // 收尾那一轮的过场正文（结论已在结论卡里）：折叠成一行，让位给结论。
  // 与 `dup` 互斥处理：同一行若既是逐字复述又被判为过场正文，复述优先（`dup_text` 直接不渲染）。
  const processSet = new Set(findProcessTextIndexes(msgs))
  return msgs.map((m, i) => {
    const patch = {}
    const size = groups.get(i)
    if (size) { patch.group_start = true; patch.group_size = size }
    if (m.role === 'tool' && (m.tool_name === 'wait_task' || m.tool_name === 'get_task_output' || m.tool_name === 'kill_task')) {
      const args = parseJson(m.tool_args) || {}
      const id = String(args.task_id || '')
      if (cmdByTask[id]) patch.bg_cmd = cmdByTask[id]
    }
    if (dup.has(i)) patch.dup_text = true
    if (processSet.has(i) && !patch.dup_text) patch.process_text = true
    return Object.keys(patch).length ? { ...m, ...patch } : m
  })
}
