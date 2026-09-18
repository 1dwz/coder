// 自动滚动的「贴底吸附」判定（纯逻辑，有单测）。
//
// 需求：**只有用户本来就在底部时**，新内容才自动滚下来；用户主动往上翻看历史时，
// 绝不能把他拽回底部。
//
// 为什么单独抽成模块：判定依赖「距离底部多少像素算贴底」这个阈值，
// 而阈值与滚动事件的处理（节流、程序性滚动 vs 用户滚动）都是容易写错的地方，
// 抽成纯函数后可以用单测固定住边界，不必靠反复手动滚页面试。

/// 判定「已贴底」的容差（像素）。
///
/// 不能取 0：浏览器的 `scrollTop` 是**亚像素取整**后的值，内容高度为小数时
/// `scrollHeight - scrollTop - clientHeight` 常年在 0.5～2 px 之间抖动；
/// 取 0 会导致「明明在最底部却判定为没贴底」→ 新内容不再自动滚动（坏掉主路径）。
/// 取 24 px 同时覆盖：① 亚像素误差；② 用户手指/滚轮滚一格但主观上仍觉得「在底部」。
/// 上限不宜更大——超过约一行文字的高度，用户已经明显在看上文了。
export const STICK_THRESHOLD_PX = 24

/// 距底部还有多少像素（`<= STICK_THRESHOLD_PX` 即视为贴底）。
/// 返回值可能为负（内容短于容器时浏览器给出 0，但某些缩放比例下会有负值），统一 clamp 到 >= 0。
export function distanceFromBottom({ scrollTop, scrollHeight, clientHeight }) {
  const d = scrollHeight - scrollTop - clientHeight
  return d > 0 ? d : 0
}

/// 是否贴底。入参为滚动容器的三个度量值。
export function isAtBottom(metrics, threshold = STICK_THRESHOLD_PX) {
  return distanceFromBottom(metrics) <= threshold
}

/// 内容高度**增长**后，判断这次增长是否应当把视口带到底部。
///
/// 关键：在内容增长**之前**就必须算出「当时是否贴底」并记录，
/// 因为内容一旦变高，`scrollHeight` 立刻变大，事后算出的距离会人为变大，
/// 于是「本来贴底、来了新内容」会被误判成「用户滚上去了」→ 不再跟随（坏掉主路径）。
/// 这个「先记录、后增长」的次序是本模块最重要的契约，
/// 调用侧必须在 `setMessages` 之前调用 `isAtBottom`，而不是在 effect 里补算。
///
/// `wasAtBottom` 为 false（用户在看历史）时**永不**返回 true：哪怕新内容把
/// 视口推到了「相对于新底部更远」的位置，也不能因此反过来触发一次贴底滚动
/// ——那正是用户抱怨的「往上看会被自动滚下来」。
export function shouldFollow(wasAtBottom) {
  return wasAtBottom === true
}

/// 切换会话 / 首屏恢复 / 压缩落地这类**整体替换**是否应当强制贴底。
///
/// 语义与 `shouldFollow` 不同：整体替换时列表内容被换掉，旧的滚动位置没有意义，
/// 无论用户此前在哪都应回到最新内容的底部（与主流 IM 一致）。
export function shouldJumpOnReplace() {
  return true
}
