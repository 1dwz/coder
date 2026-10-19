// 回合视图态（turn view）：**一份**带归属的「当前回合长什么样」。
//
// 为什么要有这个模块（2026-10-19，用户报「重试显示跨会话了」）：
// 这些读数原本是 `App.jsx` 里三个互不相干的 state / ref（`busy` / `runPhase` /
// `runRetry` + `retryUntilRef`），归属靠四套判据分别维持——`sessionEpochRef` 代际、
// `turnNoRef` 代际、`turnSessionIdRef` 反查当前会话、以及「`busy` 变 false 时顺手清」
// 这条**副作用**。任一处漏写就会把上一个会话的读数画到当前会话上（撤销条 / 只读标记 /
// 待执行队列 / 工作区级展示状态都各自漏过一次，每次都是补一道判据了事）。
//
// 现在只有两条规则，且都写在这一处：
//   ① **写**必须带 `sessionId`；与当前 view 的归属不符的写入直接**丢弃**；
//   ② **读**一律经 `viewFor(view, currentId)`；不归属当前会话就是空视图。
// 于是「跨会话显示」在结构上不可能发生，而不是靠每个功能再补一道判据。
//
// 判据唯一：归属判定的唯一实现在 `belongsToSession`（另两处只调用它）。

import { useCallback, useRef, useState } from 'react'

/// 空视图：没有归属、没在跑、没有阶段与重试读数。
/// 冻结（`Object.freeze`）而不是每次新建对象——两个作用：
/// ① `useState` 里同引用意味着 React 可以安全 bail out；
/// ② 任何**就地改写**它的代码会当场抛错，而不是静默污染所有渲染。
export const EMPTY_TURN_VIEW = Object.freeze({
  sessionId: null,   // 归属：这份读数属于哪个会话
  busy: false,       // 该会话是否有回合在跑
  phase: null,       // thinking / tool / subagent / retrying / null
  retry: null,       // 最后一条 `retry` 事件（替换语义：重试是状态，不是历史）
  plan: false,       // 本回合是否只读回退（`run.mode === 'plan'`，来自后端）
})

/// 归属判据的**唯一实现**：这份视图是否属于 `currentId`。
///
/// 为什么 `currentId` 为空一律 false：无会话时没有任何回合可显示。曾经用
/// 「`turnSessionIdRef.current === currentIdRef.current`」反查，两边都为 null
/// 时恒等成立——那是个只会被时序踩中的洞（这里显式堵掉）。
export function belongsToSession(view, currentId) {
  return !!currentId && !!view && view.sessionId === currentId
}

/// 渲染用的视图：不归属当前会话时返回空视图。
/// **不要**在渲染处直接读 `view.phase`——那样归属判据就又散出去了。
export function viewFor(view, currentId) {
  return belongsToSession(view, currentId) ? view : EMPTY_TURN_VIEW
}

/// `useTurnView` 的纯逻辑（单测直接测它，不依赖 React）。
///
/// actions：
/// - `{ type: 'begin', sessionId, phase?, busy? }` 开一个回合（归属随之切换）
/// - `{ type: 'patch', sessionId, patch }` 同会话内的增量更新（他会话 → 丢弃）
/// - `{ type: 'clear' }` 无条件清空（切会话 / 新建 / 删除 / 无会话）
/// - `{ type: 'clearIf', sessionId }` 只在归属相符时清空（回合收尾用）
export function reduceTurnView(view, action) {
  switch (action?.type) {
    case 'begin': {
      const { type, sessionId, ...init } = action
      if (!sessionId) return view
      // 一次写入归属 + 本次回合的全部读数（未给的走空视图默认值）：
      // 用**同一份**默认值起步，避免「上次回合的 plan 标记漏进新回合」这类残留。
      // `busy` 缺省为真：begin 的语义就是「开一个回合」，调用方不必重复声明。
      return { ...EMPTY_TURN_VIEW, busy: true, ...init, sessionId }
    }
    case 'patch': {
      // 归属不符 → 原对象（同引用 ⇒ React 不重渲染，也不会污染别的会话）
      if (!action.sessionId || action.sessionId !== view.sessionId) return view
      return { ...view, ...(action.patch || {}) }
    }
    case 'clear':
      return EMPTY_TURN_VIEW
    case 'clearIf':
      if (!action.sessionId || action.sessionId === view.sessionId) return EMPTY_TURN_VIEW
      return view
    default:
      return view
  }
}

/// 会话级回合读数的唯一宿主。
///
/// 返回值：
/// - `view`：当前状态（**渲染处不要直接读**，用 `viewFor(view, current?.id)`）；
/// - `ref`：最新值镜像（定时器 / SSE 回调里读它，避免闭包旧值）；
/// - `begin` / `patch` / `clear` / `clearIf`：所有写入通道。
///
/// **`ref` 是写入侧的真相，不在渲染期回写**（`ref.current = view` 那种写法在这里是有害的）：
/// `dispatch` 一旦乐观前移了 `ref`，中间任何一次「用旧 `view` 的重渲染」都会把它拖回去。
/// 而 SSE 回调恰恰要在 `begin` 之后、下一帧渲染之前读到新归属——拖回去就等于
/// 首个事件把阶段写进了上一个会话（正是本模块要根除的形态）。
export function useTurnView() {
  const [view, setView] = useState(EMPTY_TURN_VIEW)
  const ref = useRef(EMPTY_TURN_VIEW)

  const dispatch = useCallback((action) => {
    const next = reduceTurnView(ref.current, action)
    if (next === ref.current) return   // 无变化（归属不符 / 未知动作）：不触发渲染
    ref.current = next
    setView(next)
  }, [])
  const begin = useCallback((sessionId, init) => dispatch({ type: 'begin', sessionId, ...(init || {}) }), [dispatch])
  const patch = useCallback((sessionId, p) => dispatch({ type: 'patch', sessionId, patch: p }), [dispatch])
  const clear = useCallback(() => dispatch({ type: 'clear' }), [dispatch])
  const clearIf = useCallback((sessionId) => dispatch({ type: 'clearIf', sessionId }), [dispatch])

  return { view, ref, begin, patch, clear, clearIf }
}
