// 消息列表的**渲染装饰**：为渲染补充派生字段，不改后端数据、不增删条目。
//
// 为什么单独成模块（原来在 `App.jsx` 里）：这份逻辑是「`MessageView` 能用 `React.memo`」
// 的唯一前提，行为契约值得单测。放在 App.jsx 里没法被 `.mjs` 测试导入，于是
// `decorateMessages.test.mjs` 只能**抄一份实现**来测——抄的测试拦不住线上代码的回归，
// 是比没测试更糟的假绿灯。抽出来之后测试测的就是真正跑的那份。
//
// ⚠️ **必须保持与入参等长**：`App.jsx` 用 `decorated.slice(0, end)` 渲染，而 `end` 是
// 在**未装饰**的 `messages` 上按下标算出来的（窗口切分）。少一条就会整体错位。
// 因此「不渲染」一律用标记（`dup_text` / `conclusion_echo`）交给 `MessageView` 返回 null，
// 绝不从这里删元素。

import { parseJson } from './format.js'
import {
  isSuccessfulFinish, findCollapsibleLiveTextIndexes,
  isConclusionTool, conclusionBodyOf,
} from './finishCard.js'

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
 *  仅用于 `findVerbatimRepeats`（逐字复述折叠）；收尾轮的判据不按气泡形态分
 *  （「说了话又调工具」的行也算收尾轮的候选，见 `finishRounds`）。 */
const isTextBubble = (m) => !!m && m.role === 'assistant' && !m.tool_calls && trimOf(m) !== ''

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
 * 算出**一次成功收尾**要收敛掉的正文下标。两个方向都要扫，方向不同、判据不同：
 *
 * **① 向后（`j < i`，即「本轮正文」）—— 判据：`crossedTool` 边界**
 * 这是原有的 `process_text` 判据（实测 2026-10-08：本机 7 次结束任务里 6 次模型先在
 * 同一轮写 1200~2500 字正文、再把措辞不同的内容写进 `summary`，界面因此出现两份结论）。
 * | 遇到的行的形态 | 处置 |
 * |---|---|
 * | `tool` 结果行 | `crossedTool = true`，继续 |
 * | `assistant` 空正文（工具调用行） | 继续（`finish_task` 自己的调用行就长这样） |
 * | `assistant` 有正文，`crossedTool === false` | **收下**（属于同一收尾轮） |
 * | `assistant` 有正文，`crossedTool === true` | **停**（中间隔着别的工具调用轮） |
 * | 其它 role（user / summary） | 停（回合边界） |
 * `crossedTool` 这一条不能放宽成「上一条 user 为止」：会在一个真实会话里误标 38 行。
 *
 * **② 向前（`j > i`，即「落库回声」）—— 判据：仅空正文的 assistant 行**
 * `persist_finish_summary`（`crates/app/src/agent/mod.rs`）在「本轮正文与卡正文不同」
 * 时，把卡正文作为**一条新的 assistant 消息追加在 finish 之后**（`finish_task` 传
 * `summary`、`finish_goal` 传 `report`，见 1160-1182 行）。实测形状：
 * `assistant(正文) → assistant(空 tool_calls 行) → tool(finish) → assistant(summary 原文)`。
 * 这条回声与 summary **逐字相同**（实测 451 === 451、trim-equal、byte-equal），
 * 而结论卡已经承载了同一段内容 —— 用户看到的就是「卡片一遍、后面又渲染一遍」。
 *
 * 为什么向前只跨空正文的 assistant 行、**不**跨 tool 行：finish 之后紧跟的 tool 结果
 * 属于同一次调用的配对，跨过它就是下一轮任务了；而任一**有正文**的 assistant 行都是
 * 「模型又说话了」，不能因为内容碰巧等于 summary 就当作回声（那可能是它对新问题的回答——
 * 新问题必然先落一条 user 行，后者会直接中断扫描）。
 *
 * 判据刻意保守（两个方向都是）：`trim` 后**全等**才收敛，不做前缀/相似度判定——
 * 猜错就是把用户要读的内容藏起来。`summary` 取不到时（旧记录 / 被截断 / 空串）
 * `finishSummaryOf` 返回空串，而空串与任何**非空**正文都不全等（空正文在前面的
 * `text === ''` 分支就已跳过），因此「摘要缺失 ⇒ 一条都不藏」是这套判据的**结构性质**，
 * 不需要额外加一层 `if (!summary) return`：那层守卫实测不可观测（加不加输出完全相同，
 * 见交付说明的 CT4 反向对照），留着只会变成无人验证的死代码。
 *
 * @param {Array} msgs 已按表层顺序排列的消息
 * @param {number} i 成功 `finish_task` 所在的 tool 行下标
 * @returns {{hide: Set<number>, collapse: Set<number>}} 回声下标 / 过场叙述下标
 */
function finishRoundAt(msgs, i) {
  const summary = finishSummaryOf(msgs[i])
  const hide = new Set()
  const collapse = new Set()
  // ① 本轮正文（向后）
  let crossedTool = false
  for (let j = i - 1; j >= 0; j--) {
    const p = msgs[j]
    if (p.role === 'tool') { crossedTool = true; continue }
    if (p.role !== 'assistant') break                          // user / summary：回合边界
    const text = trimOf(p)
    if (text === '') { if (crossedTool) break; continue }       // 空正文的工具调用行
    if (crossedTool) break                                      // 隔着工具调用轮 → 属于更早的过程
    if (text === summary) hide.add(j)
    else collapse.add(j)
  }
  // ② 落库回声（向前）
  for (let j = i + 1; j < msgs.length; j++) {
    const p = msgs[j]
    if (p.role === 'tool') continue                             // 同一次调用的配对结果
    if (p.role !== 'assistant') break                           // user / summary：下一回合
    const text = trimOf(p)
    if (text === '') continue                                   // 空正文的工具调用行
    if (text === summary) { hide.add(j); continue }
    break                                                       // 模型又说了别的话 → 停
  }
  return { hide, collapse }
}

/**
 * 汇总本次消息列表里**所有**成功收尾轮的收敛结果。
 *
 * **必须遍历每一次成功的结论卡调用**（`finish_task` / `finish_goal`）：一个会话可以有多轮收尾
 * （实测 1~3 次；目标会话里 6 次 `finish_task` + 2 次 `finish_goal`），
 * 只处理最后一次会让更早那几轮的长正文原样铺开，重复一点都没少。
 */
function finishRounds(msgs) {
  const rounds = []
  for (let i = 0; i < msgs.length; i++) {
    const m = msgs[i]
    if (!m || m.role !== 'tool' || !isConclusionTool(m.tool_name)) continue
    if (!isSuccessfulFinish(m.tool_result)) continue
    rounds.push(finishRoundAt(msgs, i))
  }
  return rounds
}

/** 全部收尾轮里「已由结论卡承载」的正文下标（结论回声），供实时路径的普通气泡使用。 */
export function findConclusionEchoIndexes(msgs) {
  const out = new Set()
  for (const r of finishRounds(msgs)) for (const i of r.hide) out.add(i)
  return out
}

/**
 * **实时路径**的结论回声判据：在 UI blocks 里找出「与某次成功 finish 的 summary 全等」的文本块。
 *
 * 为什么实时侧必须单独有一条（不能只靠 `decorateMessages`）：流式期渲染走 `blocks`
 * （`App.jsx` 在 `busy` 时切到 `BlockRenderer`），**不经过** `decorateMessages`。
 * 而终态收尾会把正在流式的气泡内容覆盖为 `Done.text`（= 后端 `run_exec` 的返回值
 * = `summary`），于是实时视图里立刻多出一条与结论卡完全相同的正文块 —— 这正是
 * 「卡片一遍、后面又一遍」的实时来源。不在此处按同一判据隐藏，折叠就成了「F5 之后才生效」，
 * 而「刷新才正常」是本仓最忌讳的缺陷。
 *
 * 边界与 `finishRounds` 逐条对齐（从 finish 块往回走、途中标记 `crossedTool`），
 * 差别只在载体（blocks 而非 messages）——载体不同而判据必须同源，否则两条路径会分叉。
 * 兜底同样保住：`summary` 为空、或结果解析不出 `summary` 时一律返回空集合（不藏）。
 *
 * @param {Array} blocks 本轮全量 UI blocks
 * @returns {Set<number>} 需要隐藏的文本块下标集合（空集合 = 无）
 */
export function findConclusionEchoBlockIndexes(blocks) {
  const out = new Set()
  if (!Array.isArray(blocks)) return out
  for (let i = 0; i < blocks.length; i++) {
    const b = blocks[i]
    if (b?.type !== 'tool' || !isConclusionTool(b.data?.tool)) continue
    if (!isSuccessfulFinish(b.data?.result)) continue
    // 结果可能是字符串（`persist_tool_results` 已序列化）或对象（子代理进度块）——两种都吃。
    // 正文取哪个字段由工具决定（`summary` / `report`），与 `finishSummaryOf` 同一处取值。
    const summary = conclusionBodyOf(b.data?.tool, b.data?.result)
    if (!summary) continue
    let crossedTool = false
    for (let j = i - 1; j >= 0; j--) {
      const p = blocks[j]
      if (p?.type === 'tool' || p?.type === 'subagent') { crossedTool = true; continue }
      if (p?.type !== 'text') break                             // 其它形态：回合边界
      const text = (p.data?.content || '').trim()
      if (text === '') { if (crossedTool) break; continue }
      if (crossedTool) break
      if (text === summary) out.add(j)
    }
  }
  return out
}

/**
 * 实时侧「一个文本块该怎么渲染」的**唯一判据**（纯函数，供 `messages.jsx::BlockRenderer` 调用）。
 *
 * 为什么把这段判定抽成纯函数：它原先内联在 `BlockRenderer` 里，而 `BlockRenderer` 住在
 * `messages.jsx`（JSX 组件，`.mjs` 单测导入不了）。于是实时路径**一行测试都没有**——
 * 实测把「回声隐藏」那一行删掉，整个前端测试套件照样全绿（79 passed / 0 failed），
 * 也就是说「实时与刷新两条路径判据同源」这条不变量**没有被任何门禁守住**。
 * 抽出来之后，测试直接测真正跑的那一份，而不是抄一份实现（抄的测试拦不住回归）。
 *
 * 三条判据的优先级与刷新侧（`messageDecorate.js`）一致：
 *   ① 与某次成功 finish 的 summary 全等 → `'echo'`（结论卡已承载，整块不渲染）
 *   ② 收尾轮的过场正文                 → `'process'`（折成一行「过程叙述」）
 *   ③ 其余                             → `'body'`（正常渲染）
 * 空正文一律 `'none'`（调用方直接 return null，空块没有渲染价值）。
 *
 * `echo` **必须**先于 `process` 判定：两者是同一轮里的两种形态，若顺序颠倒，回声会先被折成
 * 「过程叙述」那一行——用户会看到结论卡下面多一条「本轮过程叙述」折叠条，重复并没消掉。
 * 这条顺序由测试直接钉住（反向对照：把两个 if 对调即红）。
 *
 * @param {Array} blocks 本轮全量 UI blocks
 * @param {number} index 当前文本块下标
 * @returns {'none'|'echo'|'process'|'body'}
 */
export function classifyLiveTextBlock(blocks, index) {
  const b = Array.isArray(blocks) ? blocks[index] : null
  const content = b?.data?.content || ''
  if (!content.trim()) return 'none'
  if (findConclusionEchoBlockIndexes(blocks).has(index)) return 'echo'
  if (findCollapsibleLiveTextIndexes(blocks).has(index)) return 'process'
  return 'body'
}

/**
 * 从一次结论卡调用（`finish_task` / `finish_goal`）的 tool 结果里取卡正文的**判等形态**
 * （空串 = 无结论，不隐藏）。
 *
 * 与渲染侧同口径：先按工具取字段（`summary` / `report`，见 `finishCard.js::CONCLUSION_TOOLS`），
 * 再 `unwrapCodeFence`（结论卡正文就是剥壳后的那一段），最后 trim。不做这层剥壳会让
 * 「模型把结论包进 ```html 围栏」的常见形态判等失败、回声漏藏。
 *
 * 取字段这一步必须经 `conclusionBodyOf`：`finish_task` 的正文在 `summary`、`finish_goal`
 * 的在 `report`——写死 `summary` 时目标报告的回声判等恒失败，用户看到「卡片一遍、气泡又一遍」。
 */
function finishSummaryOf(msg) {
  return conclusionBodyOf(msg.tool_name, msg.tool_result)
}

/**
 * 装饰消息列表（纯函数，返回**新数组**）。
 *
 * 1. 同轮并发的多个 tool 消息：首条标 `group_start` + `group_size`，渲染成分组头。
 * 2. `run_background` 与后续 `wait_task` / `get_task_output` / `kill_task`：按 task_id
 *    关联，把后台命令注入卡片（`bg_cmd`），摘要不再显示裸 task_id。
 * 3. finish_task 追问造成的**逐字复述**：除最后一条外都标 `dup_text`，由 `MessageView` 不渲染。
 * 4. **结尾那轮的过场正文**：标 `process_text`，由 `MessageView` 折叠成一行「过程叙述」。
 * 5. **结论回声**（同轮正文与 finish 的 summary 全等，结论卡已是权威载体）：
 *    标 `conclusion_echo`，由 `MessageView` 不渲染（与 3 同为「不藏内容、只不渲染」）。
 *
 * 标记优先级（三者可能同时命中同一行，必须显式定序）：
 *   `conclusion_echo` > `dup_text` > `process_text`。
 * 三者都只是「不渲染 / 换一种渲染」，`conclusion_echo` 与 `dup_text` 的渲染结果完全相同
 * （都 return null），因此**定序不影响观感**；写下来是因为同一行同时被打上两个「不渲染」
 * 标记时，得说得清哪条在代码里生效，否则下一个人会以为另一条是死代码。
 *
 * 为什么按「具体优先」而不是让 `dup_text` 先标（实测踩到的坑）：本轮收尾的落库形状
 * `assistant(正文) → assistant(空 tool_calls 行) → tool(finish)` 里，正文与
 * `persist_finish_summary` 追加的回声**逐字相同**，于是 `findVerbatimRepeats` 会先把
 * 正文标成 `dup_text`。两条标记的渲染结果一样，但语义不同（「模型复述了两遍」vs
 * 「结论卡已承载」），而回归用例要断言的是后者——判据能具体就别用通用的。
 *
 * 4 与 5 由 `finishRounds` 一次算出，天然互斥。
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
  // 收尾轮的两种「让位给结论卡」形态，由同一次遍历算出（见 finishRounds）：
  //   echoSet    = 与 summary **全等** → `conclusion_echo`，整条不渲染（结论卡就在旁边，逐字重复）
  //   processSet = 措辞不同       → `process_text`，折成一行「过程叙述」（保留可展开的入口）
  // 优先级见函数文档：dup_text > conclusion_echo > process_text。
  const { echoSet, processSet } = finishRounds(msgs).reduce(
    (acc, r) => {
      for (const i of r.hide) acc.echoSet.add(i)
      for (const i of r.collapse) acc.processSet.add(i)
      return acc
    },
    { echoSet: new Set(), processSet: new Set() },
  )
  return msgs.map((m, i) => {
    const patch = {}
    const size = groups.get(i)
    if (size) { patch.group_start = true; patch.group_size = size }
    if (m.role === 'tool' && (m.tool_name === 'wait_task' || m.tool_name === 'get_task_output' || m.tool_name === 'kill_task')) {
      const args = parseJson(m.tool_args) || {}
      const id = String(args.task_id || '')
      if (cmdByTask[id]) patch.bg_cmd = cmdByTask[id]
    }
    // 优先级见函数文档：conclusion_echo > dup_text > process_text。
    // `conclusion_echo` 抢在 `dup_text` 之前是**判据具体优先**：能判定「这就是结论回声」时
    // 不用通用的复述标记（两者都是「不渲染」，观感相同，只差语义与可断言性）。
    if (echoSet.has(i)) {
      patch.conclusion_echo = true
    } else if (dup.has(i)) {
      patch.dup_text = true
    }
    if (processSet.has(i) && !patch.conclusion_echo && !patch.dup_text) patch.process_text = true
    return Object.keys(patch).length ? { ...m, ...patch } : m
  })
}
