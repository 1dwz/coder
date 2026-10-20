// 回合内渲染的定位判据（纯函数，可单测）。
//
// 这段逻辑原先内联在 `threadPane.jsx` 的 JSX 里（一个 IIFE 内的 for 循环 + 几处 filter），
// 而它守着两条**已在线上复现过的渲染缺陷**。内联在 `.jsx` 里时只能靠静态扫描来守，
// 而「判据少写一个条件」「落位少考虑一个来源」这类错误静态扫描挡不住。
//
// ## 缺陷一：插入气泡整个消失
//
// 用户报（2026-10-18，附截图）：任务运行中插入的纠偏气泡，**F5 刷新 / 切换会话后不见**。
// 根因：`mid_turn` 只活在内存里（`insertStage.js` 在乐观插入时打上），DB 不存这个标记。
// 重载后历史由 DB 重建，那条 `kind='input'` 的行丢了 `mid_turn` → 被当成「本轮用户输入」
// → 历史切点前移到它之后 → **它之后的所有输出被 slice 掉**，气泡与后续正文一起消失。
//
// 修法：判据里 `kind === 'input'`（DB 给的权威标记）与 `mid_turn`（内存态）**同等对待**——
// 两个来源谁在场就认谁。只认其中一个，就会在「另一半缺席」的那条路径上丢掉这个身份。
//
// ## 缺陷二：修好之后位置又错了
//
// 气泡不再消失，但实测 5 条插入气泡**全挤在对话末尾**（最后 5 个节点）。气泡在，
// 位置是假的——用户读到的顺序不对。根因：`insertAnchor`（插入那一刻的 block 数）
// 与 `mid_turn` 一样只活在内存里，重载后一个都没有，于是全部落进兜底的 `midsTail`。
//
// 修法：按**工具调用序号**从 `messages` 映射到 `blocks`（见 [`inferAnchorFromTools`]）——
// 两条来源的 id 不能互查，但「这条插入行之前执行过几个工具」在两边含义相同。

import { INPUT_KIND } from './insertStage.js'
import { BACKGROUND_TASK_KIND } from './backgroundTaskText.js'

/**
 * 是否为「本轮中途插入」的消息（`ThreadPane` 不能把它当本轮用户输入）。
 *
 * 三个来源，**同等对待**：
 * - `mid_turn`：内存态（乐观插入、刚收到 `input_inserted`）；
 * - `kind='input'`：DB 态（F5 / 切会话后重建，`mid_turn` 不在场）；
 * - `kind='background_task'`：后台任务回注同样落在**轮边界**（`inject_pending_inputs` 与
 *   用户插入走同一条路径）。它不是本轮提问：若不跳过，F5 后历史切点会前移到它之后，
 *   而 blocks 负责编本轮**从头开始**的全部工具调用 → 切点到它之间的那批工具行被渲染两遍。
 *   跳过之后它由 `splitMidTurnMessages` + `inferAnchorFromTools` 按工具序号回到真实位置。
 *
 * `kind='goal_round'` **不得**算进来：目标轮的提示词就是本轮的 user 输入（它是切点本身）。
 *
 * @param {object} m 一条消息
 * @returns {boolean}
 */
export function isMidTurnMessage(m) {
  return !!m && (!!m.mid_turn || m.kind === INPUT_KIND || m.kind === BACKGROUND_TASK_KIND)
}

/**
 * 计算「历史只渲染到这里为止」的切点。
 *
 * `busy` 期间，`blocks`（本轮实时投影）接在历史之后，因此历史部分必须截止到**本轮用户输入**
 * （含它）。这条消息之后的内容由 blocks 负责，否则同一段输出会被渲染两遍。
 *
 * 跳过四类 user 行（它们都不是「本轮提问」）：
 * 1. 服务端注入的 `⟦ctx⟧` 上下文段（否则「最后一条 user」落在通知上，真正的提问被挤出视图）；
 * 2. 本轮中途插入（`mid_turn` / `kind='input'` / `kind='background_task'`）——它们属于本轮**之后**的上下文；
 * 3. 负 id 的待生效补入输入（`mergePendingInputs` 追加，同样属于本轮之后）；
 * 4. 空正文字符串（理论上不该有，但历史里存在空白 user 行时不能让它当锚点）。
 *
 * 找不到任何 user 行时返回 `messages.length`（全量渲染）：宁可多渲染历史，
 * 也不能因为一条通知消息把整个回合吞掉。
 *
 * @param {Array} messages 当前消息列表
 * @param {(m: object) => boolean} isContextNotice 判「服务端注入的上下文段」
 * @returns {number} 渲染切点（`decorated.slice(0, end)`）
 */
export function historyEndIndex(messages, isContextNotice) {
  const list = Array.isArray(messages) ? messages : []
  const isCtx = typeof isContextNotice === 'function' ? isContextNotice : () => false
  let lastUser = -1
  for (let i = list.length - 1; i >= 0; i--) {
    const m = list[i]
    if (!m || m.role !== 'user') continue
    if (isCtx(m)) continue
    if (isMidTurnMessage(m)) continue
    // 负 id = 尚未落成消息的待生效输入（见 blocks.js::mergePendingInputs）
    if (typeof m.id === 'number' && m.id < 0) continue
    lastUser = i
    break
  }
  let end = lastUser >= 0 ? lastUser + 1 : list.length
  // 顺带带上紧随本轮提问之后、首条 assistant/tool 之前注入的上下文段（保持卡片可见）
  while (end < list.length) {
    const m = list[end]
    if (m && m.role === 'user' && isCtx(m)) { end++; continue }
    break
  }
  return end
}

/**
 * 拆分「本轮中途插入」的消息：哪些交给历史切片、哪些需要在实时 blocks 里定位。
 *
 * - 落在历史区间内（`idx < end`）的插入行，`decorated.slice(0, end)` 已经会渲染它，
 *   位置就是 DB 里的真实时间线——**不要挪**（挪了会重复渲染或位置错乱）。
 * - 落在区间外的（本轮实时视图）才需要 block 锚点。
 *
 * @param {Array} messages 消息列表
 * @param {number} end 历史切点（见 [`historyEndIndex`]）
 * @returns {{inHistory: Array, live: Array}} 历史区间内的、需在实时视图里定位的
 */
export function splitMidTurnMessages(messages, end) {
  const list = Array.isArray(messages) ? messages : []
  const cut = Number.isFinite(end) ? end : list.length
  const inHistory = []
  const live = []
  list.forEach((m, i) => {
    if (!isMidTurnMessage(m)) return
    if (i < cut) inHistory.push(m)
    else live.push(m)
  })
  return { inHistory, live }
}

/**
 * 给「没有 `insertAnchor`」的中途插入消息推断一个 block 落位下标。
 *
 * ## 为什么按「工具调用序号」映射
 *
 * `messages` 与 `blocks` 是两个不同来源，id 不能互查（前者是 DB 自增整数，后者是
 * `run:<runId>:tool:<callId>` 这类字符串）。但两者都按**真实时间线**排列，且有一个
 * 共同的锚点：**工具调用**。DB 里每条 `role='tool'` 行对应 blocks 里一个 `type='tool'`
 * 块，一一对应且顺序一致。于是「这条插入行之前执行过几个工具」在两边含义相同——
 * 把它钉在「第 N 个工具块之后」，就恢复出它真实的时间线位置。
 *
 * ## `turnStart` 不是可选的（2026-10-20 修，勿回退）
 *
 * 两侧的**统计范围必须对齐**：`blocks` 只含**本轮**的块，因此「之前执行过几个工具」
 * 也只能数**本轮**的工具行。旧实现从 `messages[0]` 数起，于是前几轮的工具行被算进来，
 * N 远大于本轮的工具块数 → 落到下面的「工具块比 DB 少」兜底 → **一律返回末尾**。
 * 用户报的症状就是「任务执行中插入 / 后台任务结束卡片固定在会话底部」。
 * 实测（会话 3eb4…，运行中 F5）：插入行之前全表 336 个工具行、本轮只有 6 个；
 * 旧口径推出 336 > 本轮 32 个工具块 → 钉在末尾（DOM 位置 553/556），新口径 6 → 正确落位。
 *
 * @param {Array} messages 完整消息列表
 * @param {object} msg 要定位的那条插入消息
 * @param {Array} blocks 本轮实时 block 投影（只含本轮）
 * @param {number} [turnStart] 本轮起点（`historyEndIndex` 的返回值）：只统计它之后的工具行。
 *   缺省 0 = 「整份列表就是一轮」（单测与「只有一轮」的调用场景）。
 * @returns {number|null} 「插在第 idx 个 block 之后」的下标；无法推断时 `null`（调用方退末尾）
 */
export function inferAnchorFromTools(messages, msg, blocks, turnStart = 0) {
  const list = Array.isArray(messages) ? messages : []
  const blks = Array.isArray(blocks) ? blocks : []
  if (!blks.length || !msg) return null
  const at = list.indexOf(msg)
  if (at < 0) return null
  const from = Number.isFinite(turnStart) && turnStart > 0 ? Math.floor(turnStart) : 0
  // 这条插入行之前、**本轮之内**已经落库的工具结果条数（与 blocks 同一范围）
  let toolsBefore = 0
  for (let i = from; i < at; i++) {
    if (list[i] && list[i].role === 'tool') toolsBefore++
  }
  if (toolsBefore === 0) return null
  // 在 blocks 里找第 toolsBefore 个工具块，插在它之后
  let seen = 0
  for (let i = 0; i < blks.length; i++) {
    if (blks[i] && blks[i].type === 'tool') {
      seen++
      if (seen === toolsBefore) return i + 1
    }
  }
  // 工具块比 DB 少（block 裁窗等）：放末尾，至少不丢
  return blks.length
}
