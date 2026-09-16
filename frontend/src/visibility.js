// 页面可见性 / 激活状态判定与「重新对齐」探测（纯函数 + 极薄的事件封装）。
//
// 为什么需要：浏览器对**隐藏**页面会节流（Chrome 的 intensive throttling 把定时器压到
// 约 1 次/分钟），并且会掐断/限制其 SSE 连接与自动重连。于是「切走再回来」时界面可能
// 停在旧状态，必须按 F5 才恢复。
//
// ⚠️ 两个判据必须分清（这是本模块最容易写错的地方）：
// - `isPageHidden`：是否**隐藏**。这是「要不要继续轮询」的判据——只有隐藏页才被节流，
//   可见但未聚焦的页面**不被节流**，停轮询会造成「明明看着却不同步」。
// - `isForeground`：是否**激活**（可见且有焦点）。用于「激活即对齐」的探测。
//
// 本模块只负责**探测**，不负责重建连接（那是 App 的职责）。三个 watcher 各自独立、正交：
// 1. `watchVisibility(cb)`：hidden → visible 触发（切标签页/最小化恢复）。
// 2. `watchActivation(cb)`：未激活 → 激活触发（含「可见但失焦 → 取得焦点」，即同屏切窗口回来）。
// 3. `watchForeground(cb)`：保留的旧语义（听 focus/blur），当前 App 未使用。
// 三者都会听 focus / visibilitychange / pageshow（来源会重复触发），所以**必须去重**——
// 每个 watcher 内部用状态机只在跳变时回调一次，否则每次切换会引发请求/重连风暴。
//
// 纯逻辑（`isPageHidden` / `isForeground` / `shouldTreatAsForegroundChange`）与副作用
// （事件绑定）刻意分开，便于单测（见同目录 visibility.test.mjs）。

/** 判定页面是否对用户**不可见**（被切到后台标签页 / 最小化 / 被完全遮挡）。
 *
 * 这是「丢弃节流」的唯一判据：只有 hidden 的页面才会被浏览器压到约 1 次/分钟并掐断
 * EventSource，因此也只有 hidden 时才应停掉轮询。
 *
 * ⚠️ 不要用 `document.hasFocus()` 取代它来做「是否继续同步」的判据——见 `isForeground`
 * 的注释：可见但未聚焦的窗口**不会**被浏览器节流，停轮询会造成界面「明明看着却不同步」。
 */
export function isPageHidden(doc = typeof document !== 'undefined' ? document : null) {
  if (!doc) return false
  return doc.hidden === true || doc.visibilityState === 'hidden'
}

/** 判定当前是否处于前台（可见且有焦点）。
 *
 * 该判定只用于**次要优化**（例如对话框/焦点相关的交互），**不得**作为「要不要继续
 * 轮询/同步」的判据——那个判据是 `isPageHidden`。原因：
 *
 * - 浏览器只对 **hidden** 页面做 intensive throttling（定时器压到约 1 次/分钟）并掐断
 *   EventSource；**可见但未聚焦**（同屏切到别的窗口）的页面不被节流。
 * - 旧实现把 hasFocus()===false 当作「后台」，于是用户在别的窗口操作时，本页所有轮询与
 *   心跳全部停摆：侧栏运行标记/会话列表不更新、任务跑完了界面仍显示「执行中」，必须点击
 *   窗口或 F5 才恢复——即用户报的「总是不同步」。这是**已实测复现**的缺陷，勿回退。
 *
 * 保留本函数是因为 `focus`/`blur` 仍是「用户切回来了」的有效信号，可用于触发一次廉价的对齐。
 * - 无 document（SSR / 单测环境）→ 视为前台，调用方不必到处判空。
 * - hasFocus 在部分环境下不可用或抛错，故做兜底为「有焦点」。
 */
export function isForeground(doc = typeof document !== 'undefined' ? document : null) {
  if (!doc) return true
  if (isPageHidden(doc)) return false
  if (typeof doc.hasFocus === 'function') {
    try {
      return doc.hasFocus() !== false
    } catch {
      return true
    }
  }
  return true
}

/** 与上一次状态比较，判断是否构成一次「进入前台」的跳变。
 *
 * 只在隐藏→可见（或失焦→有焦点）时算跳变，避免持续前台时的重复 focus 事件
 * 反复触发重连。返回本次是否进入前台。
 */
export function shouldTreatAsForegroundChange(prev, next) {
  return !prev && next
}

/**
 * 监听「页面重新可见」这一**同步**信号，回调至多每次跳变触发一次。
 *
 * 与 `watchForeground` 的关键区别：本函数只关心 hidden ↔ visible，**不关心焦点**。
 * 这正是「该不该立刻向后端对齐一次」的正确判据（见 `isPageHidden` 注释）：
 * 页面从隐藏变回可见时，SSE 很可能已被浏览器掐断、轮询也可能被压慢，必须立刻补一次；
 * 而「窗口失焦」根本不会中断同步，不需要也不应该触发额外请求。
 *
 * 三个来源都要听（与 watchForeground 同源，避免各写一遍导致漂移）：
 * `visibilitychange`（切标签页/最小化恢复）、`focus`（同屏切窗口回来）、
 * `pageshow`（bfcache 恢复，此时连接可能是冻结的旧状态）。
 *
 * @param {() => void} onVisible 页面重新可见时回调
 * @param {object} [opts] `doc` / `win` 可注入（单测用）
 * @returns {() => void} 取消监听
 */
export function watchVisibility(onVisible, opts = {}) {
  const doc = opts.doc || (typeof document !== 'undefined' ? document : null)
  const win = opts.win || (typeof window !== 'undefined' ? window : null)
  if (!doc) return () => {}

  let wasHidden = isPageHidden(doc)
  const check = () => {
    const nowHidden = isPageHidden(doc)
    const becameVisible = wasHidden && !nowHidden
    wasHidden = nowHidden
    if (becameVisible) onVisible()
  }
  doc.addEventListener('visibilitychange', check)
  win?.addEventListener?.('focus', check)
  win?.addEventListener?.('pageshow', check)
  return () => {
    doc.removeEventListener('visibilitychange', check)
    win?.removeEventListener?.('focus', check)
    win?.removeEventListener?.('pageshow', check)
  }
}

/**
 * 监听「进入前台」，回调至多每次跳变触发一次。
 *
 * 注意：用于**交互层**的「用户切回来了」信号。若要驱动「向后端重新对齐」，优先用
 * `watchVisibility`——它不把「窗口失焦」误当成后台（那会造成可见却不同步）。
 * 本函数保留向后兼容，`focus`/`blur` 仍是用户切回来的有效信号。
 *
 * 三个来源都要听：
 * - `visibilitychange`：切标签页/最小化恢复（主路径）。
 * - `focus`：同屏窗口之间切换（可见性不变，只有焦点变化）。
 * - `pageshow`：从往返缓存（bfcache）恢复页面——此时 setTimeout/EventSource 都可能
 *   已被冻结，必须重新对齐后端状态。
 *
 * @param {() => void} onEnterForeground
 * @param {object} [opts] `doc` / `win` 可注入（单测用）
 * @returns {() => void} 取消监听
 */
export function watchForeground(onEnterForeground, opts = {}) {
  const doc = opts.doc || (typeof document !== 'undefined' ? document : null)
  const win = opts.win || (typeof window !== 'undefined' ? window : null)
  if (!doc) return () => {}

  let wasForeground = isForeground(doc)
  const check = () => {
    const now = isForeground(doc)
    const entered = shouldTreatAsForegroundChange(wasForeground, now)
    wasForeground = now
    if (entered) onEnterForeground()
  }
  doc.addEventListener('visibilitychange', check)
  win?.addEventListener?.('focus', check)
  win?.addEventListener?.('pageshow', check)
  return () => {
    doc.removeEventListener('visibilitychange', check)
    win?.removeEventListener?.('focus', check)
    win?.removeEventListener?.('pageshow', check)
  }
}

/**
 * 监听「窗口从未激活 → 重新激活」（口径 A），回调至多每次跳变触发一次。
 *
 * 为什么需要（与 `watchVisibility` 正交、缺一不可）：
 * - `watchVisibility` 只认 **hidden → visible**。它覆盖「切标签页/最小化后回来」，
 *   但同屏切到别的应用窗口再切回来时**可见性始终是 visible**，它不会触发——
 *   而这一档里界面同样可能已经落后（用户是「看着这个窗口」却发现它不刷新）。
 * - 本函数认 **isForeground 的 false → true**：把「可见但失去焦点」视为**未激活**，
 *   重新拿到焦点即算一次激活跳变。这正是用户要的「窗口未激活 → 前台激活就对齐」。
 *
 * 与 `watchForeground` 的区别：后者把 focus/blur 都计入前台判定，但**初始值语义不同**，
 * 且同样会因多次 focus 反复触发；本函数显式以 `isForeground` 为状态机、只在跳变时回调一次。
 *
 * **去重是必须的**：获得焦点常同时触发 `focus` 与 `visibilitychange`（切标签页回来时两者都来），
 * 状态机保证「false→true」只被消费一次，因此不会风暴。
 * **初始已激活不得空触发**：初值取当前 `isForeground`，避免页面加载时白打一轮请求。
 *
 * 三个来源都要听（与另两个 watcher 同源，避免各写一遍导致漂移）：
 * `focus`（同屏切窗口回来的主路径）、`visibilitychange`（切标签页回来）、
 * `pageshow`（bfcache 恢复，此时连接可能是冻结的旧状态）。
 *
 * @param {() => void} onActivate 从未激活变为激活时回调
 * @param {object} [opts] `doc` / `win` 可注入（单测用）
 * @returns {() => void} 取消监听
 */
export function watchActivation(onActivate, opts = {}) {
  const doc = opts.doc || (typeof document !== 'undefined' ? document : null)
  const win = opts.win || (typeof window !== 'undefined' ? window : null)
  if (!doc) return () => {}

  let wasActive = isForeground(doc)
  const check = () => {
    const nowActive = isForeground(doc)
    const activated = !wasActive && nowActive
    wasActive = nowActive
    if (activated) onActivate()
  }
  win?.addEventListener?.('focus', check)
  doc.addEventListener('visibilitychange', check)
  win?.addEventListener?.('pageshow', check)
  return () => {
    win?.removeEventListener?.('focus', check)
    doc.removeEventListener('visibilitychange', check)
    win?.removeEventListener?.('pageshow', check)
  }
}
