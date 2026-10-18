// 流式终态收尾：把「正在流式的 assistant 气泡」确定性收敛到权威全文。
//
// 为什么需要本模块（真实缺陷，已实测复现）：
// 流式期间正文走**打字机队列**（3 字符/16ms，见 App.jsx 的 enqueueText/typewriterTick），
// 生产者（SSE delta）远快于消费者。任务结束时必须把队列剩余文本一次提交，并把气泡
// 内容对齐到后端给出的**权威全文**（done 事件携带 `run_exec` 的返回值）。
//
// 旧实现把这三处（打字机 tick、flushTypewriter、done 分支）都建立在**可变指针**
// `turnRef.current.assistantId` 上：一旦该指针在终态时刻已不指向实时气泡，`findIndex`
// 返回 -1，写入被静默丢弃 —— 气泡永远停在最后一次成功 tick 的部分文本上，而队列剩余
// 文本与权威全文都没落地。表现就是「任务结束后输出展示不全，F5 刷新（从 DB 重建）才完整」。
//
// 实测证据（同一会话）：DB 3413 字符 / DOM 1629 字符；DB 4517 / DOM 2318；
// DB 2802 / DOM 2446 —— 全部 1911 条 delta 均已到达，done 事件也带着完整文本。
//
// 本模块把「定位目标气泡」与「合并文本」做成纯函数，使收尾不再依赖单一时序下的指针命中：
// 依次退化为「指针命中 → 兜底最近一条流式/末条 assistant 气泡」，并用权威全文覆盖，
// 保证结果只取决于后端事实，不取决于打字机跑到哪一帧。

import { BACKGROUND_TASK_KIND } from './backgroundTaskText.js'

/**
 * 找到终态收尾应写入的 assistant 气泡下标。
 *
 * 退化为两级，避免单点失败：
 * 1. `assistantId` 命中（正常路径：指针有效）。
 * 2. 兜底：**最后一条** `role === 'assistant'` 的气泡。收尾写入的永远是「本轮最后一条
 *    assistant 输出」，即使指针因任何原因失效，末条也是正确目标。
 *
 * @param {Array<{id?: any, role?: string}>} messages
 * @param {any} assistantId 当前回合的 assistant 气泡 id（可能已失效）
 * @returns {number} 下标；无任何 assistant 气泡时为 -1
 */
export function findAssistantTargetIndex(messages, assistantId) {
  if (!Array.isArray(messages) || messages.length === 0) return -1
  if (assistantId != null) {
    const hit = messages.findIndex((m) => m && m.id === assistantId)
    if (hit >= 0) return hit
  }
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i] && messages[i].role === 'assistant') return i
  }
  return -1
}

/**
 * 计算终态时该气泡的最终内容。
 *
 * `authoritativeText`（done 事件的 `text`，即后端 run 返回的完整正文）优先级最高：
 * 它不受打字机进度影响，是唯一权威值。仅当它缺失（null/undefined/空串）时才退回
 * 「已渲染内容 + 队列剩余文本」，保证不会因缺字段而丢字。
 *
 * 注意**不能用长度比较来「取较长者」**：同一轮可能有多个 assistant 气泡（工具调用会把
 * 气泡切开），权威全文只覆盖其中一段，按长度比较会把别的气泡内容错误拼进来。
 *
 * @param {string} rendered 气泡当前已渲染内容（打字机产物）
 * @param {string} queued 打字机队列剩余未渲染文本
 * @param {string|null|undefined} authoritativeText 后端权威全文（done.text）
 * @returns {string}
 */
export function finalizeAssistantContent(rendered, queued, authoritativeText) {
  const hasAuth = typeof authoritativeText === 'string' && authoritativeText.length > 0
  if (hasAuth) return authoritativeText
  return `${rendered || ''}${queued || ''}`
}

/**
 * 收尾后的消息列表：目标气泡内容收敛为 `finalContent` 并清除流式/运行标记。
 *
 * 纯函数，返回新数组（不修改入参），便于单测与 React 状态更新使用。
 *
 * `pending`（「已提交，等待生效」的补入输入）也一并清掉：终态事务
 * （`db::finish_run`）会把未注入的 `run_inputs` 补写成 `messages(kind=…)` 行再删副本，
 * 因此回合结束后库里它已经是**一条真实消息**。不清就会出现「实时视图说『等待生效』、
 * F5 后说『已插入』」的同一条消息两种说法。
 *
 * `inserted` 只给 `kind='input'`（用户插话）：后台任务回注（`kind='background_task'`）没有
 * 「已插入」这一档语义，给它打这个标记就是谎报「用户中途插了一句话」。
 * 它终态后仍是卡片（`MessageView` 按 kind 分流，不看 inserted）。
 *
 * @param {Array} messages
 * @param {number} index 目标下标（-1 表示不写入内容，仅清标记）
 * @param {string} finalContent
 */
export function applyFinalize(messages, index, finalContent) {
  if (!Array.isArray(messages)) return messages
  return messages.map((m, i) => {
    if (!m) return m
    // 后台任务回注没有「已插入」这一档语义（它不是用户插话），不得被归一到 inserted。
    const bgTask = m.kind === BACKGROUND_TASK_KIND
    const cleared = {
      ...m,
      streaming: false,
      running: m.role === 'tool' ? false : m.running,
      mid_turn: false,
      // 终态后它必定已是 DB 里的真实消息（见上文）；二档归一到「已插入」只适用于用户插话
      pending: false,
      inserted: bgTask ? m.inserted : (m.pending || m.kind === 'input' ? true : m.inserted),
    }
    if (i === index && typeof finalContent === 'string' && finalContent.length > 0) {
      return { ...cleared, content: finalContent }
    }
    return cleared
  })
}

/**
 * 把一条终态提示（错误 / 已取消）追加到目标 assistant 气泡。
 *
 * 为什么必须经 `findAssistantTargetIndex` 而不是裸 `findIndex(m => m.id === assistantId)`：
 * 这个 updater 的**执行时机与调用点不同帧**。终态事件与紧随其后的 `handleRunEnd` 在
 * 同一批 microtask 里入队，React 会在两者都入队之后才统一渲染；届时 `turnRef.current`
 * 已被 `handleRunEnd` 清成 `null`，updater 内读可变指针必然读到 null，`findIndex` 返回 -1，
 * 提示被静默丢弃。实测形态：模型名在上游不存在（400）时，界面只剩用户那一条消息，
 * 既不显示原因也不显示「失败」——用户看到的就是「发出去完全没有响应」。
 *
 * @param {Array} messages
 * @param {any} assistantId 本回合 assistant 气泡 id（可能已失效）
 * @param {string} notice 要追加的文本（方括号等展示形态由调用方决定）
 * @returns {Array} 新数组；当前列表里没有任何 assistant 气泡时原样返回
 */
export function appendAssistantNotice(messages, assistantId, notice) {
  if (!Array.isArray(messages) || !notice) return messages
  const idx = findAssistantTargetIndex(messages, assistantId)
  if (idx < 0) return messages
  // 幂等：同一条终态提示在事件流里不止一份（agent 发的中途提示 + run 终态摘要），
  // 而重订阅又固定从 `since=0` 重放整段日志。不去重就会把同一句话叠成一串
  // （实测上游 400 时界面显示两遍）。
  const rendered = messages[idx].content || ''
  if (rendered.endsWith(notice)) return messages
  const copy = [...messages]
  copy[idx] = { ...copy[idx], content: `${rendered}\n\n${notice}` }
  return copy
}

/**
 * 终态时是否必须回 DB 重拉历史。
 *
 * 为什么需要（真实缺陷，已实测验证每一环）：
 *   `done` 事件才是最终正文的载体（后端 `run_exec` 的返回值，见 `ChatEvent::Done`）。
 *   但终态 run 的重型事件在 `finish_run` 里已被回收，只剩一条紧凑 `outcome` 摘要，
 *   因此**任何在 run 结束之后才接上的订阅者**只能拿到合成的那条终态帧
 *   （实测：`{"message":"","outcome":true,"status":"done","terminal":true,"type":"done"}`
 *   —— 根本没有 `text` 字段）。
 *
 *   于是“run 跑到一半 SSE 断了（看门狗重启进程、后台标签页被节流、网络抖动），
 *   EventSource 自动重连时 run 已终态”这条路径上：前端拿不到最终正文，
 *   `handleRunEnd` 又只把“已渲染 + 队列剩余”当全文，于是最终答复**根本不显示**，
 *   用户看到的就是“叙述停在一半、任务像没做完就结束了”，要手动 F5 才看得到答案。
 *   而不看 F5 就无法拿到结果，正是本仓最忌讳的“刷新就好”类缺陷。
 *
 * 判据取“status === 'done' 且没拿到权威正文”，或“本轮有过中途插入”：
 * - `done` 却无正文 ⇒ 结果必定在 DB（只是没经事件流送达），必须回拉；
 * - **本轮有过中途插入（`hasMidTurn`）⇒ 也必须回拉**（2026-10-15 加，用户报的真缺陷）：
 *   插入气泡在实时视图里靠 `insertAnchor`（那一刻的 block 数）钉位，而本地乐观气泡是
 *   **追加到 messages 末尾**的；一旦 `busy` 变 false（点停止/任务结束）渲染就退出 blocks
 *   分支、改按**数组顺序**渲染——它于是“全部跑到最后面”；若 anchor 为 0 则在 blocks 分支
 *   里落到最前。两种都表现为“点了停止按钮，插入气泡位置就变了”（用户原话：
 *   “多个要么移到最前面 要么全部移到最后面”）。
 *   修复不能只靠重算前端位置：**DB 才是权威基准**（插入行在库里落在「上一轮输出之后」），
 *   所以只要本轮插过东西，就回拉一次让顺序与 F5 后一致。代价可控：只在插入过的回合多一次请求。
 * - `error` / `interrupted` 且**没有**插入 ⇒ 没有“待显示的答案”可丢，各有自己的
 *   提示路径（错误提示 / 中断横幅），不重拉，避免每个失败任务都多一次请求。
 *
 * @param {string|null|undefined} terminalStatus 终态状态
 * @param {string|null|undefined} authoritativeText `done` 事件携带的权威全文（未收到则为空）
 * @param {boolean} [hasMidTurn] 本轮消息里是否出现过中途插入（`mid_turn`）
 * @returns {boolean}
 */
export function needsAuthoritativeReload(terminalStatus, authoritativeText, hasMidTurn = false) {
  if (hasMidTurn) return true
  if (terminalStatus !== 'done') return false
  return !(typeof authoritativeText === 'string' && authoritativeText.length > 0)
}

/**
 * 重新打开会话时，为**终态失败且没有任何输出**的 run 补一条可见的失败提示。
 *
 * 为什么必须在历史末尾补：run 以 error 结束时**不落库任何 assistant 行**，而
 * `openSession` 在 run 非 pending/running 时只显示 DB 历史、也不重放事件日志
 * （重放只发生在运行中的 run 上）。于是失败原因无处可寻：刷新或切回该会话后，
 * 界面看上去就是「只发了消息、模型没有响应」。
 *
 * 只处理 `error`：`interrupted` 另有带处置建议的顶部提示（「可直接重新发送该消息继续」），
 * `cancelled` 是用户主动停止，不必在历史里留一条噪声。
 *
 * @param {Array} messages 由 DB 重建的历史
 * @param {object} run 终态 run（需 `id` / `status`，失败原因在可选字段 `error`）
 * @returns {Array}
 */
export function withFailureNotice(messages, run) {
  if (!Array.isArray(messages) || run?.status !== 'error') return messages
  return [...messages, {
    id: `err-${run.id}`,
    role: 'assistant',
    content: `[错误：${run.error || '任务已失败'}]`,
  }]
}
