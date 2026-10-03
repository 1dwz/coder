// 待执行队列的**状态形状**与归属判据（纯函数，可单测）。
//
// 为什么单独成模块：队列是**会话级**的，而拉取是异步的。此前 `queue` 只是一个裸数组、
// `refreshQueue()` 不带目标会话，导致两类问题同源爆发：
//   1. 切会话 / 刷新（F5）后「待执行 N」提示条消失 —— F5 恢复会话时 `currentIdRef` 还是
//      `null`，`refreshQueue` 直接早退，队列从来没被拉过（队列其实还在服务端）；
//   2. 提示条跨会话显示 —— 切会话时 `setCurrent(s)` 要等一次渲染才更新 ref，紧接着读
//      `currentIdRef` 拿到的是**上一个**会话的 id，于是拉回旧会话的队列并渲染在新会话上。
//
// 修法与撤销条（`runChanges.isUndoForSession`）同一手法：给状态**带上归属**，由渲染处
// 自己验。只靠「每个切换路径都记得清空」是靠不住的约定——每多一条路径就会漏一次。

/** 无归属的空队列。切会话 / 新建会话 / 拉不到时都用它，避免到处写字面量。 */
export const EMPTY_QUEUE = Object.freeze({ sessionId: null, items: [] })

/** 构造某会话的队列状态。`items` 非数组时按空处理（后端字段缺失不应让界面崩）。 */
export function queueFor(sessionId, items) {
  return { sessionId: sessionId || null, items: Array.isArray(items) ? items : [] }
}

/**
 * 这条队列是否属于当前会话——渲染门禁。
 *
 * `queueState.sessionId` 缺失（未拉过 / 上一会话遗留）时返回 `false`：
 * 宁可不显示，也不把别的会话的待执行任务挂在当前会话上。
 *
 * @param {{sessionId?: string|null, items?: Array}|null|undefined} queueState
 * @param {string|null|undefined} sessionId 当前会话 id
 */
export function isQueueForSession(queueState, sessionId) {
  if (!queueState || !sessionId) return false
  return !!queueState.sessionId && queueState.sessionId === sessionId
}
