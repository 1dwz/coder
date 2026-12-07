import { useEffect, useRef, useState } from 'react'

import type { Row } from '@/features/thread/cut'
import { checkpointIds, collapsedCount, newlyCompacted } from '@/features/thread/insertedLanding'

/**
 * 上下文检查点落地后的处置计划（与 `useInsertedLanding` **同一形态**）。
 *
 * # 它要解决的问题（2026-10-31 实测，不是推测）
 *
 * 操作者原话：「运行了压缩上下文失败了？没有变化 没有反应」，
 * 紧接着「上下文 56.1k/800k (7%) 有变化了 … 问题是界面没有任何反馈啊」。
 *
 * 实测三层全部正常：
 * - 后端压缩**成功了**（220k → 56.1k，`role='summary'` 行落库）；
 * - `/messages` 也返回了它；
 * - `CheckpointCard` 也确实渲染了（CDP 探针在 `.f-thread__scroll` 里数出 3 张 `f-ckpt`）。
 *
 * 真实的断点是**位置**：检查点行落在被折叠区间的起点
 * （后端 `surface_seq = MIN(COALESCE(surface_seq,id)) - 0.5`），
 * 也就是它折的那段历史的**最上面**。于是它成了对话流的**第一行**，
 * 而用户在底部——中间隔着整个被折叠区间（实测 343 条）。
 * 卡片在屏外，界面于是「没有任何反馈」。
 *
 * 这与「运行中插入看不到」是**同一个形态**（那条落在视口上方几十条），
 * 所以解法也照抄它：不给卡片换位置（顺序是后端权威，改成落在尾部就是两条时间线），
 * 而是给一个**能点过去的去处**。
 *
 * # 但「贴底就直接滚过去」是错的（2026-11-01 操作者报，已改）
 *
 * 第一版照抄插入那边的三分布：贴底 → `focus`（直接把人滚到卡上）、
 * 脱底 → 只出提示条。操作者原话：
 *
 * > 手动点击压缩上下文 会聚焦跳转到 🗜 上下文检查点 · 折叠 258 条 · 估算 386k → 33.4k
 * > 预期应该继续保持在底部
 *
 * 这一跳**没有任何收益**，只有代价：压缩**不改对话流的尾部**——被折的是上方那段历史，
 * 用户此刻正在底部等着「压完之后接着说」。把人送到对话流第一行，等于把「压缩完继续用」
 * 的位置整个挪走，还得手动滚回来。这与插入那边**不同类**：插入的消息是模型要读的新内容，
 * 位置本就在轮边界（用户没有别的等价去处）；压缩只是「上方少了几百条」，
 * 那件事用一条提示条说得清。
 *
 * 所以本 hook 现在**只产出提示条，永不产出 `focus`**。
 * `focus` 仍然存在，但唯一来源是 `reveal`——即用户点提示条上的「查看检查点」，
 * 那是人的明确动作，不是被程序拽走。
 *
 * # 三条分支
 *
 * - 首屏 / 切会话：现有检查点是**历史**，不提示（否则一进会话就弹「刚压缩过」）；
 * - 新检查点落地（贴底与脱底**同一处置**）：只出提示条 + 「查看检查点」，不碰滚动位置；
 * - 用户点「查看检查点」：这时才 `focus`，宿主滚过去并同步 `markDetached()`。
 *
 * # `ready` 不可省
 *
 * 首屏 `rows` 先是空数组（React Query 还在飞），若此时确立基线，数据到达后
 * 历史里**每一个**检查点都会被判成「刚落地」——实测该会话有 3 个，
 * 首屏就会弹「已折叠 N 条」的假提示。与插入那边同一坑，同一判据。
 *
 * @param rows      当前渲染行（重拉后是新数组）
 * @param sessionId 会话标识（切换时必须重置已知集合）
 * @param ready     查询是否已成功返回（首帧 `rows` 为空不代表「没有检查点」）
 */
export function useCheckpointLanding(
  rows: readonly Row[],
  sessionId: string,
  ready: boolean,
  /**
   * 加载更早的历史时带进来的检查点 id（**一律视为历史**）。
   *
   * 为什么需要：多次压缩会让早先的检查点卡本身也被后一次压缩折叠掉；
   * 点「加载更早的原文」把它们带进流里时，若不做这一步，界面会弹
   * 「已折叠 N 条早期对话」——那是一件几个月前就发生过的事。
   */
  history?: ReadonlySet<number>,
): {
  /** 待给用户看的提示（id 列表，保序）。 */
  prompt: number[]
  /** 这些检查点折叠掉的早期消息条数之和（提示条用它说清「压掉了多少」）。 */
  dropped: number
  /** 「请把这张卡滚进视野」——**只由 `reveal` 产出**，由宿主在贴底 effect 之后消费。 */
  focus: number | null
  /** 消费掉 focus（宿主滚完后调用，避免重复滚）。 */
  consumeFocus: () => void
  /** 用户点「查看检查点」：改为 focus，并收起提示。 */
  reveal: (messageId: number) => void
  /** 收起提示。 */
  dismiss: () => void
} {
  /** 已处置过的检查点 id，避免每次重拉都重来一遍。 */
  const known = useRef<Set<number> | null>(null)
  const lastSession = useRef<string | null>(null)
  const [prompt, setPrompt] = useState<number[]>([])
  const [dropped, setDropped] = useState(0)
  const [focus, setFocus] = useState<number | null>(null)

  useEffect(() => {
    // 数据还没回来：此刻的空 `rows` 是「不知道」，不是「没有检查点」。
    if (!ready) return
    const ids = checkpointIds(rows)
    // 首屏 / 切会话：现有检查点全部视为**历史**。
    if (known.current === null || lastSession.current !== sessionId) {
      known.current = new Set(ids)
      lastSession.current = sessionId
      setPrompt([])
      setDropped(0)
      setFocus(null)
      return
    }
    // 加载更早的原文带进来的检查点卡同样是历史（不是「刚刚压缩完」）。
    if (history) for (const id of history) known.current.add(id)
    const fresh = newlyCompacted(known.current, rows)
    if (fresh.length === 0) return
    for (const id of fresh) known.current.add(id)
    // **只出提示条，绝不产出 `focus`**（见文件头「贴底就直接滚过去是错的」）。
    // 反向对照：这里加回 `setFocus(fresh[fresh.length - 1]!)` →
    // `Thread.checkpoint.test.tsx` 的「贴底也不滚走」用例立刻变红。
    setPrompt(fresh)
    setDropped(collapsedCount(rows, fresh))
  }, [rows, sessionId, ready, history])

  const reveal = (messageId: number) => {
    setFocus(messageId)
    setPrompt([])
    setDropped(0)
  }

  const dismiss = () => {
    setPrompt([])
    setDropped(0)
  }

  return {
    prompt,
    dropped,
    focus,
    consumeFocus: () => setFocus(null),
    reveal,
    dismiss,
  }
}
