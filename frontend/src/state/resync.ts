import { useEffect, useRef } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { useConnectionStore } from '@/state/connection'
import { queryKeys } from '@/state/query'
import { watchActivation, watchVisibility } from '@/state/visibility'

/**
 * 回到前台时把「可能已过期」的读数对齐一次。
 *
 * ## 为什么必须有（实测缺陷，2026-10-28）
 *
 * 操作者报「切换会话前端更新不及时，要手动刷新」。两条独立成因：
 * 1. `useMessages` 的 `staleTime: Infinity` 让**切回旧会话永不重拉**
 *    （已用 `refetchOnMount: 'always'` 修掉，见 `state/query.ts`）；
 * 2. **页面被切到后台时浏览器把定时器压到约 1 次/分钟、并掐断 SSE**。
 *    本端无法从事件流察觉「界面已过期」，只能靠重新可见/激活时主动问一次。
 *
 * 新树此前完全没有第 2 条（全仓搜不到 `visibilitychange`），旧树有且已验证过。
 *
 * ## 三条互补路径（都要，缺一不可）
 *
 * - `watchVisibility`：hidden → visible（切标签页 / 最小化恢复）——这条只有本路径能覆盖；
 * - `watchActivation`：未激活 → 激活（同屏切到别的应用再切回来）——
 *   这一档**可见性始终 visible**，`visibilitychange` 根本不触发；
 * - **offline → online 跳变**（2026-10-29 优化服务器终止重连场景）：`build.ps1` 重启替换时
 *   用户正盯着页面等结果，可见性/激活都不变，前两条都不触发；而 `messages` 的
 *   staleTime 是 Infinity，服务回来也不会自己重拉——必须在这里补一次。
 *
 * ## 只对齐「读数」，不重放事件
 *
 * 这里只 `invalidateQueries`，不做「重建事件流 / 重放日志」那套 ——
 * 新树的实时渲染由 `live` 状态机 + SSE 负责，重放整段日志会与它打架。
 * 会话列表、当前会话消息、当前会话 token 都只是**读数**，失效后
 * 由 React Query 自己重取，用户看到的是最新事实。
 *
 * ## 为什么在后台时也要知道（不做动作）
 *
 * 不做动作就是正确的：浏览器自己会节流。本 hook 只在「回来」那一刻补一次。
 */
export function useForegroundResync(sessionId: string | null) {
  const qc = useQueryClient()
  const connection = useConnectionStore((s) => s.connection)
  const prevConn = useRef(connection)

  useEffect(() => {
    const resync = () => {
      // 会话列表：标题、运行态、排队数都在里面（后台期间可能全变了）
      void qc.invalidateQueries({ queryKey: queryKeys.sessions })
      // 健康读数：连接状态机据此显示「正常/降级」
      void qc.invalidateQueries({ queryKey: queryKeys.health })
      if (!sessionId) return
      // 当前会话的消息是最容易「看起来没更新」的那一块（长任务在后台跑完了）
      void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
      void qc.invalidateQueries({ queryKey: queryKeys.sessionTokens(sessionId) })
      void qc.invalidateQueries({ queryKey: queryKeys.queue(sessionId) })
    }

    const offVisibility = watchVisibility(resync)
    const offActivation = watchActivation(resync)
    return () => {
      offVisibility()
      offActivation()
    }
  }, [qc, sessionId])

  // offline → 非 offline：服务从失联中回来（重启替换 / 网络恢复）。判据是跳变而非常态：
  // 一直在线时不得空跑（否则每次挂载都白拉一轮消息）。
  useEffect(() => {
    const prev = prevConn.current
    prevConn.current = connection
    if (prev !== 'offline' || connection === 'offline') return
    void qc.invalidateQueries({ queryKey: queryKeys.sessions })
    void qc.invalidateQueries({ queryKey: queryKeys.health })
    if (!sessionId) return
    void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.sessionTokens(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.queue(sessionId) })
  }, [connection, qc, sessionId])
}
