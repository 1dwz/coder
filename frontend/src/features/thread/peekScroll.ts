/**
 * 预览窗口打开时该滚到哪一行（纯逻辑，无 DOM）。
 *
 * # 它修的是什么
 *
 * 后端只返回 `目标行 − 40 … + 120` 这一段窗口（`routes/files.rs::preview_window`）。
 * 于是目标行**永远在窗口第 41 行**——一个 60vh 的代码框一屏只放得下二十来行，
 * 点开 `path:line` 看到的是「这一行上面那 40 行」，要自己往下滚才找得到高亮行。
 * 交付卡片上那个「路径:行号」的全部意义就是直达那一行，所以打开就得把它摆到中间。
 *
 * # 为什么不用 `scrollIntoView`
 *
 * `scrollIntoView` 会**逐级滚动所有可滚动祖先**——包括弹窗背后那段长对话。关掉预览后
 * 用户会发现自己被抬到别处去了，而这件事没有报错、只有「莫名其妙」。所以这里只算容器
 * 自己的 `scrollTop`，由调用方写回去。
 *
 * # 为什么用 rect 而不是 `offsetTop`
 *
 * `offsetTop` 相对于最近的**定位**祖先，不一定是这个容器（`.f-peek__code` 没有
 * `position: relative`）。rect 是视口坐标，两者相减与滚动位置无关，只需把容器的
 * 当前 `scrollTop` 加回去换到内容坐标系。
 */

export type PeekScrollInput = {
  /** 容器（`.f-peek__code`）的 `getBoundingClientRect().top` */
  boxTop: number
  /** 容器的 `clientHeight` */
  boxClientHeight: number
  /** 容器的 `scrollHeight`（内容总高） */
  boxScrollHeight: number
  /** 容器当前的 `scrollTop` */
  scrollTop: number
  /** 目标行的 `getBoundingClientRect().top` */
  lineTop: number
  /** 目标行的高度 */
  lineHeight: number
}

/**
 * 让目标行**竖直居中**的 `scrollTop`，钳在 `[0, scrollHeight − clientHeight]`。
 *
 * - 目标行在窗口最上面时不返回负数（`scrollTop` 没有负值，浏览器会静默钳成 0，
 *   但测试里拿到负数就是判据写错了）；
 * - 目标行靠近文件末尾、居中会超出内容时钳到最大滚动位——否则「居中」会把末行
 *   顶到屏幕中间，下面露出一片空白；
 * - 内容比容器还矮（`scrollHeight ≤ clientHeight`）时恒为 0。
 */
export function centerScrollTop(o: PeekScrollInput): number {
  const lineOffsetInContent = o.lineTop - o.boxTop + o.scrollTop
  const centered = lineOffsetInContent - (o.boxClientHeight - o.lineHeight) / 2
  const max = Math.max(0, o.boxScrollHeight - o.boxClientHeight)
  return Math.min(Math.max(0, centered), max)
}
