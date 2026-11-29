import { create } from 'zustand'

/**
 * 这一条**已结束**的任务该不该计入「没被看到」。
 *
 * `ended` 恒为真由调用方保证；`foreground === true` 时不计数——人就盯着屏幕，
 * 再叠徽标是噪声。
 */
export function shouldCountUnseen({
  foreground,
  ended,
}: {
  foreground?: boolean
  ended?: boolean
}): boolean {
  if (!ended) return false
  return foreground !== true
}

/** 把未读计数写进标题。0 时**原样返回**基础标题（不留 `(0)` 这种残留）。 */
export function titleWithBadge(base: string, count: number): string {
  const n = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0
  return n > 0 ? `(${n}) ${base}` : base
}

/**
 * 「没被看到就结束了」的计数：标题徽标 + 侧栏每会话的小圆点。
 *
 * 两个读数**生命周期不同**，别合并：
 * - `count`：回到前台就清零（标题上的 `(n)` 表示「你不在时有多少条结束了」）。
 * - `bySession`：打开哪条会话才清哪一条（侧栏圆点回答「是哪几条结束了」）。
 *   回到前台时保留它——否则人一回来圆点全没，标题又只说总数，仍要挨个点。
 *
 * 计数只增在收尾/提问信号里（`live/runEnd.ts`），不表示任何服务端事实，所以进 Zustand
 * 而不是 Query。
 */
export const useUnseen = create<{
  count: number
  bySession: Record<string, number>
  bump: (sessionId: string) => void
  /** 回到前台：只清标题计数，保留侧栏圆点。 */
  clear: () => void
  /** 打开某条会话：清掉它的圆点，并从标题计数里减掉它贡献的部分。 */
  clearSession: (sessionId: string) => void
}>((set) => ({
  count: 0,
  bySession: {},

  bump: (sessionId) =>
    set((s) => ({
      count: s.count + 1,
      bySession: { ...s.bySession, [sessionId]: (s.bySession[sessionId] ?? 0) + 1 },
    })),

  clear: () => set({ count: 0 }),

  clearSession: (sessionId) =>
    set((s) => {
      const n = s.bySession[sessionId] ?? 0
      if (n === 0) return s
      const bySession = { ...s.bySession }
      delete bySession[sessionId]
      return { bySession, count: Math.max(0, s.count - n) }
    }),
}))
