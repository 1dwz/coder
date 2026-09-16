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
 * @param {Array} messages
 * @param {number} index 目标下标（-1 表示不写入内容，仅清标记）
 * @param {string} finalContent
 */
export function applyFinalize(messages, index, finalContent) {
  if (!Array.isArray(messages)) return messages
  return messages.map((m, i) => {
    if (!m) return m
    const cleared = {
      ...m,
      streaming: false,
      running: m.role === 'tool' ? false : m.running,
      mid_turn: false,
    }
    if (i === index && typeof finalContent === 'string' && finalContent.length > 0) {
      return { ...cleared, content: finalContent }
    }
    return cleared
  })
}
