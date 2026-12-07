import { useEffect, useRef, useState } from 'react'

import type { Row } from '@/features/thread/cut'
import { insertedIds, newlyLanded } from '@/features/thread/insertedLanding'

/**
 * 「运行中插入」消息落地后的处置计划（成因见 `insertedLanding.ts`）。
 *
 * # 目标（操作者原话）
 *
 * `提示条出现 → 提示条消失 → 消息记录里出现插入消息`
 *
 * 前两步本来就有（输入区的「✓ 已插入 N 条」）；第三步此前**永远不发生**——
 * 消息按轮边界落位在视口上方几十条，而界面只在 `pending` 归零时沉默。
 *
 * # 为什么必须与「贴底跟随」在结构上分开
 *
 * 上一版把 `scrollIntoView` 直接写在检测 effect 里，结果**完全无效**：
 * `Thread` 的贴底 effect（`el.scrollTop = el.scrollHeight`）在 `rows.length` 变化时
 * 也会触发，它在本 effect 之后执行、把刚滚上去的位置立刻拽回底部。
 * 所以这里**不碰 DOM**，只产出计划（`focus` = 「请滚到这条」），
 * 由宿主在**贴底 effect 之后**消费——顺序对了，位置才留得住。
 *
 * 三条分支：
 * - 首屏 / 切会话：现有插入是**历史**，不提示也不滚（否则一进会话就「已插入 3 条」）；
 * - 用户贴底：产出 `focus`（滚过去看那条，这正是「消息出现」）；
 * - 用户脱底在读历史：产出 `prompt`，**不抢滚动位置**——「刚翻上去就被踹回底部」
 *   比看不到新消息更烦，改用提示条 + 定位按钮。
 *
 * # `ready` 不可省（2026-10-31 实测缺陷）
 *
 * 首屏的 `rows` **先是空数组**（React Query 还在飞），基线于是被记成空集合；
 * 数据到达后，历史里**全部**插入消息都被判成「刚落地」——13 条一起算「新的」，
 * `focus` 指向最早那条，F5 后直接跳到历史深处，**抢掉了「打开会话落在底部」**。
 * 所以只有「查询已成功返回过」才允许确立基线；之前一律不动。
 *
 * @param rows      当前渲染行（重拉后是新数组）
 * @param sessionId 会话标识（切换时必须重置已知集合）
 * @param pinned    用户是否贴在底部
 * @param ready     查询是否已成功返回（首帧 `rows` 为空不代表「没有插入」）
 */
export function useInsertedLanding(
  rows: readonly Row[],
  sessionId: string,
  pinned: boolean,
  ready: boolean,
  /**
   * 加载更早的历史时带进来的行 id（**一律视为历史**）。
   *
   * 不做这件事的后果：压缩点之前的原文里若含 `kind='input'` 的插入消息，
   * 点一次「加载更早」就会弹「已插入 N 条消息，在上方」——那批是几个月前的事，
   * 提示条会把人拽到一段早已读过的历史上。
   */
  history?: ReadonlySet<number>,
): {
  /** 脱底时待给用户看的提示（id 列表，保序）。 */
  prompt: number[]
  /** 「请把这条滚进视野」——由宿主在贴底 effect 之后消费。 */
  focus: number | null
  /** 消费掉 focus（宿主滚完后调用，避免重复滚）。 */
  consumeFocus: () => void
  /** 用户点「定位」：改为 focus，并收起提示。 */
  reveal: (messageId: number) => void
  /** 收起提示。 */
  dismiss: () => void
} {
  /** 已处置过的插入消息 id，避免每次重拉都重来一遍。 */
  const known = useRef<Set<number> | null>(null)
  const lastSession = useRef<string | null>(null)
  const [prompt, setPrompt] = useState<number[]>([])
  const [focus, setFocus] = useState<number | null>(null)

  useEffect(() => {
    // 数据还没回来：此刻的空 `rows` 是「不知道」，不是「没有插入」。
    // 在这里确立基线会把整段历史误判成新落地（见文件头 `ready` 一节）。
    if (!ready) return
    const ids = insertedIds(rows)
    // 首屏 / 切会话：现有批次全部视为**历史**。
    if (known.current === null || lastSession.current !== sessionId) {
      known.current = new Set(ids)
      lastSession.current = sessionId
      setPrompt([])
      setFocus(null)
      return
    }
    // 加载更早的原文带进来的行同样是历史（不是「刚刚落地」）。
    if (history) for (const id of history) known.current.add(id)
    const fresh = newlyLanded(known.current, rows)
    if (fresh.length === 0) return
    for (const id of fresh) known.current.add(id)
    if (pinned) {
      // 贴底跟随中：直接给人看那条（这就是「消息记录出现插入消息」）
      setFocus(fresh[fresh.length - 1]!)
      setPrompt([])
    } else {
      setPrompt(fresh)
    }
  }, [rows, pinned, sessionId, ready, history])

  const reveal = (messageId: number) => {
    setFocus(messageId)
    setPrompt([])
  }

  return {
    prompt,
    focus,
    consumeFocus: () => setFocus(null),
    reveal,
    dismiss: () => setPrompt([]),
  }
}
