import { useEffect, useState } from 'react'

/**
 * 订阅一条 CSS 媒体查询，返回它当前是否命中。
 *
 * 为什么不能用「读一次 `window.innerWidth`」：窗口尺寸会变（分屏、旋转、拖窗），
 * 而读一次的版本只会在重渲染时碰巧更新——窄屏下打开的抽屉在拉宽窗口后不会自己收回去。
 * `matchMedia` 的 `change` 事件是这条判据的唯一权威来源（与 CSS 断点同一份值）。
 *
 * 初值同步读取（不用 `useEffect` 里补）：异步补会先渲染一帧「按桌面形态排」的
 * 布局再跳成窄屏形态——那正是「首屏闪一下」的成因。
 */
export function useMediaQuery(query: string): boolean {
  const [hit, setHit] = useState(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return false
    return window.matchMedia(query).matches
  })

  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return undefined
    const mq = window.matchMedia(query)
    const onChange = (e: MediaQueryListEvent) => setHit(e.matches)
    // 订阅后**再对齐一次**：`useState` 的初值与订阅之间可能隔着一次窗口变化
    // （首帧渲染很慢时真会发生），不补这一次就会长期停在过期值上。
    setHit(mq.matches)
    mq.addEventListener('change', onChange)
    return () => mq.removeEventListener('change', onChange)
  }, [query])

  return hit
}
