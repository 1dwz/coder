/**
 * 页面可见性 / 激活感知。
 *
 * ## 为什么必须有（2026-10-28，操作者报「切换会话前端更新不及时，要手动刷新」）
 *
 * 浏览器对**后台**页面有两条硬限制：
 * - 定时器节流：`setInterval`/`setTimeout` 被压到约 1 次/分钟；
 * - 连接节流：`EventSource` 被限制或断开，自动重连同样受节流约束。
 *
 * 结论：**「界面已过期」这件事前端无法从事件流里察觉**。唯一可靠的做法是显式判定
 * 页面是否**隐藏**，并在重新可见 / 重新激活时主动向后端问一次权威状态。
 *
 * 新树（`frontend/`）此前**完全没有**这一层（全仓搜不到 visibilitychange），
 * 而旧树有且已用真实浏览器验证过。这是重构遗留的缺口，不是新需求。
 *
 * ## 两个判据必须分清（旧树踩过的坑，别合并）
 *
 * | 判据 | 用途 | 依据 |
 * |---|---|---|
 * | `isPageHidden` | 决定**要不要轮询** | 只看 `document.hidden` / `visibilityState` |
 * | `isForeground` | 决定**何时补对齐** | 可见 **且** 有焦点 |
 *
 * **绝不能把焦点掺进轮询判据**：浏览器只对 hidden 页面做 intensive throttling，
 * 可见但未聚焦（同屏切到别的应用窗口）的页面**不被节流**。
 * 旧实现把 `hasFocus()===false` 也当后台，于是用户在别的窗口操作时本页所有轮询停摆，
 * 必须点一下窗口或 F5 才恢复 —— 那正是「总是不同步」的直接成因（已实测复现）。
 */

/** 「要不要继续轮询」的**唯一**判据：只看页面是否隐藏，不看焦点。 */
export function isPageHidden(): boolean {
  if (typeof document === 'undefined') return false
  // visibilityState 比 hidden 更细（'prerender' 等），但两者在本仓语义一致；
  // 优先用 hidden，缺失时回落到 visibilityState。
  if (typeof document.hidden === 'boolean') return document.hidden
  return document.visibilityState === 'hidden'
}

/** 「是否处于前台激活」：可见**且**有焦点。只用于补对齐探测，不做轮询判据。 */
export function isForeground(): boolean {
  if (isPageHidden()) return false
  if (typeof document === 'undefined') return false
  if (typeof document.hasFocus !== 'function') return true
  return document.hasFocus()
}

/**
 * 订阅 **hidden → visible** 跳变（切标签页 / 最小化恢复 / bfcache 恢复）。
 *
 * 只在跳变时回调一次；初始已可见**不**空触发（否则每次挂载都白跑一次对齐）。
 * 返回取消订阅函数。
 */
export function watchVisibility(cb: () => void): () => void {
  if (typeof document === 'undefined') return () => {}
  let wasHidden = isPageHidden()
  const handler = () => {
    const nowHidden = isPageHidden()
    // 只在「之前隐藏、现在可见」这一跳变时触发
    if (wasHidden && !nowHidden) cb()
    wasHidden = nowHidden
  }
  document.addEventListener('visibilitychange', handler)
  return () => document.removeEventListener('visibilitychange', handler)
}

/**
 * 订阅 **未激活 → 激活** 跳变（同屏切到别的应用再切回来）。
 *
 * 为什么必须与 `watchVisibility` 分开：同屏切窗口**不改变可见性**，
 * `visibilitychange` 不会触发；而把 focus 直接塞进 visibility 的监听里，
 * 会让它在持续可见时反复触发。
 */
export function watchActivation(cb: () => void): () => void {
  if (typeof window === 'undefined') return () => {}
  let wasActive = isForeground()
  const check = () => {
    const nowActive = isForeground()
    if (!wasActive && nowActive) cb()
    wasActive = nowActive
  }
  window.addEventListener('focus', check)
  document.addEventListener('visibilitychange', check)
  return () => {
    window.removeEventListener('focus', check)
    document.removeEventListener('visibilitychange', check)
  }
}


