/**
 * 贴底跟随的**判定**（纯函数，唯一实现）。
 *
 * # 为什么必须抽出来
 *
 * 这条判据此前写成 `Thread.tsx` 的 `onScroll` 里一行：
 *
 * ```ts
 * setPinned(atBottom || el.scrollHeight <= el.clientHeight + 1)
 * ```
 *
 * 有两个实测失效方向（真机读数见 `useStickToBottom.ts` 文件头）：
 *
 * 1. **无容差**。`scrollTop` 是亚像素取整值，`scrollHeight - scrollTop - clientHeight`
 *    常年在 0.5～2px 抖动，与 0 比会把「明明在底部」判成没贴底。
 * 2. **无条件覆盖**。程序性贴底会触发**异步** scroll 事件；派发时若内容又长高了
 *    （流式吐字、图片加载），量出的距离 > 容差 → 明明在底部却被判成「用户翻上去了」
 *    → 从此不再跟随，症状是「在底部却不再自动滚动，只能按 F5」。
 *
 * # 判据
 *
 * **只有用户真的往回翻，才有权把「贴底」改判为「脱底」**：程序性贴底只会让
 * `scrollTop` **变大**（滚到新的 `scrollHeight`），只有用户往上翻才会让它**变小**。
 * 因此「不在底部」本身不足以判定脱底，必须同时看到 `scrollTop` 变小。
 */

/** 判定「贴底」的容差（px）。亚像素抖动 0.5～2px，取一个明显大于噪声、又小于一行文字的值。 */
export const AT_BOTTOM_TOLERANCE_PX = 80

type StickGeometry = {
  /** 本次滚动位置 */
  scrollTop: number
  /** 上一次观察到的滚动位置（初始时与 `scrollTop` 相同） */
  prevTop: number
  /** 内容总高 */
  scrollHeight: number
  /** 视口高 */
  clientHeight: number
}

/**
 * 「此刻离底不到一行文字」——几何上的贴底判据（**唯一实现**）。
 *
 * 与 `nextPinned` 分工不同：这里只回答**现在在哪**，不看历史、不改判。
 * 需要它的地方是「视口没动过、但内容长出来之后还算不算贴底」（就地展开，见
 * `useStickToBottom.ts` 的文件头），那里没有用户滚动可参考，只能看几何。
 */
export function isNearBottom(g: {
  scrollTop: number
  scrollHeight: number
  clientHeight: number
}): boolean {
  // 内容不足一屏：没有可滚动的余地，「脱底」不成立（也就不该出现跳转胶囊）
  if (g.scrollHeight <= g.clientHeight + 1) return true
  return g.scrollHeight - g.scrollTop - g.clientHeight < AT_BOTTOM_TOLERANCE_PX
}

/**
 * 「正好在底部」（严格，2px）—— 用户手动展开一张卡之后的判定。
 *
 * 为何要两档而不是复用一个：宽容差（80px）是给**滚动事件**用的，那里必须容忍
 * 亚像素抖动与滚轮惯性；但展开后的重算如果也按 80px 算，展开一张短卡后离底
 * 只剩 30px 时仍算「贴底」，下一发流式增长立刻把卡头推上去，等于没修。
 *
 * 但也不能要求 0：`scrollTop` 是亚像素取整值，钳制后可能差 1～2px，
 * 那点差改成「脱底」会凭空闪出一个「↓ 跳到最新」。
 */
const AT_BOTTOM_STRICT_PX = 2

export function isAtBottom(g: {
  scrollTop: number
  scrollHeight: number
  clientHeight: number
}): boolean {
  if (g.scrollHeight <= g.clientHeight + 1) return true
  return g.scrollHeight - g.scrollTop - g.clientHeight <= AT_BOTTOM_STRICT_PX
}

/**
 * 根据一次滚动/尺寸变化，算出新的「是否贴底」。
 *
 * @returns `true` 贴底；`false` 用户翻上去了；`null` **不改判**（保持现值）
 */
export function nextPinned(g: StickGeometry): boolean | null {
  if (isNearBottom(g)) return true
  // 不在底部。只有 `scrollTop` **真的变小**才说明是用户翻上去的；
  // 否则这一跳来自程序性贴底之后内容又长高了（或流式增长），不改判。
  if (g.scrollTop < g.prevTop - 1) return false
  return null
}

/**
 * 视口应当移动到的位置（贴底跟随用）。
 *
 * 抽成函数只为让「跟随 = 贴到最底」这件事有一个可断言的地方；实现上就是
 * `scrollHeight`（赋给 `scrollTop` 后浏览器会自动钳制到 `scrollHeight - clientHeight`）。
 */
export function followTarget(g: { scrollHeight: number }): number {
  return g.scrollHeight
}
