import { useEffect, useMemo, useRef } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { useLive } from '@/state/live'
import { useNotice } from '@/state/notify'
import { useGoalActions, useRunActions } from '@/state/actions'
import { queryKeys, useSessions } from '@/state/query'
import { useFinalize, useSend, answerLanded } from '@/live/finalize'
import { isGoalCommand } from '@/features/goal/goalModel'

/**
 * 会话 → 事件流的接线（hooks 层）。
 *
 * 为什么单独成文件：`Thread` 只该关心渲染；「什么时候订阅、什么时候退订、
 * 什么时候把结论落库」是生命周期逻辑，混进组件会让两条时序纠缠（旧 `App.jsx`
 * 里 `useEffect` 之间的隐式依赖就是这么长出来的）。
 */

/** 订阅当前会话的活跃 run；终态时落库并清 live。 */
export function useLiveStream(sessionId: string | null) {
  const end = useLive((s) => s.end)
  const subscribe = useLive((s) => s.subscribe)
  const runId = useLive((s) => s.live?.runId ?? null)
  const qc = useQueryClient()
  const runActions = useRunActions()
  // 判据唯一实现在 `useActiveRunId`（与 `useComposerActions` 共用一份）
  const { activeRunId } = useActiveRunId(sessionId)

  useFinalize(sessionId, activeRunId)

  // run 换手（A 结束/取消 → B 被队列接手，或 A → 无 run）时主动拉一次权威消息。
  // 队列里的短任务可能在两次 sessions 轮询之间就跑完，前端根本没订阅到它的终态；
  // 只靠 live 会表现为「排队消息有、回复没有」（2026-10-27 真机实测）。
  //
  // 判据是 `prev.run !== activeRunId`，**含「变成 null」**：run 结束后这段在实时视图里
  // 还靠 live 撑着，主动拉一次能让权威消息尽早补齐（`useFinalize` 也会拉，两次结果一致、
  // react-query 会合并，代价可忽略）。
  // 实测过「加 `&& activeRunId` 只挡 A→null→A 抖动」这条更严的写法，**读数没有差别**
  // （2 次 vs 2 次），因此不引入这个未证实的条件——本仓不为想象中的问题加分支。
  const prevRun = useRef<{ sid: string | null; run: string | null }>({ sid: null, run: null })
  useEffect(() => {
    const prev = prevRun.current
    prevRun.current = { sid: sessionId, run: activeRunId }
    if (!sessionId || prev.sid !== sessionId) return
    if (prev.run && prev.run !== activeRunId) {
      void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    }
  }, [sessionId, activeRunId, qc])

  useEffect(() => {
    if (!sessionId || !activeRunId) return
    // 归属必须用 getState() 现读，**不能进依赖数组**：subscribe() 会同步写 owner，
    // 若 owner 是依赖，effect 会因它变化而重跑 → 清理里 end() 又清空 owner → 再次订阅，
    // 无限重订阅直接触发 React 错误 185（Maximum update depth exceeded），正在跑的会话整页白屏。
    //
    // **但也不能直接 return 就完事**（2026-10-29 实测缺陷）：
    // `owner === key` 只说明「状态容器是这个 run」，**不说明事件流还活着**。
    // 连接可能已断（`onEnd` 的退避重连仍在跑，或已掉进慢速自愈），也可能
    // 上一次 `dispose` 已把流关了而 owner 因某种原因还留着。
    // 旧实现在此无条件 `return`，于是这个 run 再也不会重新订阅——症状是
    // 「运行中插入的消息、后续轮次的正文都不再进入实时视图，必须 F5」。
    //
    // **新判据（2026-12 审查 P3）：订阅只有 `App.tsx` 一处**。`Thread` 以前也调本 hook，
    // 于是同一个活跃 run 恒有两条 SSE 长连接与两次 `/status` 探针，而两份事件靠
    // `isStale` 丢弃——但 `onTerminal` / `onPersisted` 在**被丢弃的陈旧帧上照样触发**，
    // 于是每次落库多一轮 `/messages`、每次终态多一轮 `/sessions` 重拉。
    //
    // 旧注释说「subscribe 内部对同一个 runId 幂等（只建一次 AbortController 与事件源）」
    // ——那是**假事实**：`subscribe` 无条件 `new AbortController()` 再 `connect()`。
    // 真正幂等的只有 `begin`（状态容器归属），不包含事件流。
    const key = `${sessionId}:${activeRunId}`
    const st = useLive.getState()
    if (st.owner === key && st.live !== null && st.live.status === 'connecting') {
      // 刚 begin 过、尚未收到任何事件：交给已在跑的那次 subscribe
      return
    }
    const dispose = subscribe(sessionId, activeRunId, {
      onTerminal: () => {
        void qc.invalidateQueries({ queryKey: queryKeys.sessions })
      },
      /**
       * 落库类事件到达即重拉消息。
       *
       * 这是「运行中插入看不到」的真正修复点（2026-10-29 实测）：
       * 旧实现只在 `Thread` 里靠 `refreshTick > 0` 发现变化，而那条路径实测
       * 一次重拉都没发生（`/messages` 请求数恒为 1，页面 50 秒不出现）。
       * 放在这里：只要事件流活着就一定生效，与组件是否重挂、live 是否属于
       * 当前视图无关。
       */
      onPersisted: (type) => {
        void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
        // 目标事件不落消息，只改目标行：单独失效目标，不必等 5s 轮询。
        if (type === 'goal_updated') {
          void qc.invalidateQueries({ queryKey: queryKeys.goal(sessionId) })
        }
      },
    })
    return () => {
      dispose()
      const st = useLive.getState()
      // **这里不得无条件清 live**（2026-12 审查 P1）。
      //
      // 触发时机：服务端先发 `Done`、后写终态，而收尾时 `invalidateQueries(sessions)`
      // 几乎必然先于 `/messages` 重拉落地 —— `activeRunId` 变 null → 本 effect 重跑 →
      // cleanup 先把 live 清掉。而此刻最后一轮正文**只在 live 里**（对应的消息行还没到），
      // 于是屏幕上的最后一段凭空消失，直到那次重拉回来（长会话肉眼可见；重拉失败则一直空白）。
      //
      // 正确分工：**run 结束时一律交给 `live/finalize.ts` 的 landed 门槛**（权威数据到位
      // 才摘副本）；这里只管「切会话 / 卸载」—— 那种情况下 owner 已经不是本 key 了。
      if (st.owner !== key) return
      // 仍属于本 key：两种情形混在这一支里，**判据不能只看 status**。
      //
      // ① 已终态（`done` / `cancelled` / `error`）= 同会话内的 run 正常结束 → 留给 finalize。
      const status = st.live?.status
      if (status === 'done' || status === 'cancelled' || status === 'error') return
      //
      // ② 剩下的是「`activeRunId` 变 null 但终态事件还没到」——这是**正常次序**：
      // 服务端先发 `Done`、后写终态，而收尾时 `invalidateQueries(sessions)` 几乎必然
      // 先于 `/messages` 重拉落地（`agent/mod.rs` 的两行顺序）。
      //
      // 旧实现在这里无条件 `end()`，于「那一轮正文还没落库」时销毁的是**唯一副本**，
      // 而 `finalize` 的 landed 门槛根本没机会跑（`useFinalize` 在
      // `activeRunId === null` 时第一行就 return，2026-12 审查 P2）。
      //
      // 所以用**与 finalize 同源的那条判据**（`answerLanded`）：正文已经进了库才清
      // （那份正文由历史行承载，live 只多余）；没进库就留着。
      // 切会话走上面的 return；live 只有一份，不会堆积。
      if (st.live && answerLanded(st.live)) end()
    }
  }, [sessionId, activeRunId, subscribe, end, qc])

  return {
    activeRunId,
    retry: async () => {
      if (!runId) return
      await runActions.retry(runId)
    },
  }
}

/**
 * 输入区的动作：发送 / 排队 / 停止 / 补入。
 *
 * 判据是「会话是否已有活跃 run」：有 → 排队或补入；没有 → 直接发。
 * 旧实现把三种行为塞进一个按钮，用户分不清「我这一下会发生什么」。
 *
 * 三条写入路径都接 `images`：后端 `/api/chat`、`/api/sessions/:id/queue`、
 * `/api/runs/:id/input` 三处共用同一套上限校验（`routes/chat.rs::validate_input`），
 * 前端漏传任何一处，那个入口就静默丢图。
 */
export function useComposerActions(sessionId: string | null) {
  const send = useSend(sessionId)
  const runActions = useRunActions()
  const goalActions = useGoalActions()
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const { activeRunId } = useActiveRunId(sessionId)
  const live = useLive((s) => s.live)
  const running = Boolean(activeRunId)

  /**
   * `/goal` 走目标端点，**不建普通消息**。
   *
   * 三条发送语义（发送/排队/补入）统一在入口拦截：目标命令在任何一条路径上被当作
   * 普通消息发出去，都会在模型上下文里变成一句用户提示、目标却根本没被设置——而界面
   * 看起来一切正常。后端 `/api/chat` 与队列端点各有一道兜底，但前端先分流才能让
   * **忙碌时**的 `/goal`（应改状态而不是排队）走对路。
   *
   * 带图片时明确报错而不是丢图：目标正文不能附带图片，静默丢掉是数据丢失。
   */
  const runGoal = async (text: string, images?: { mime: string; data: string }[]) => {
    if (!sessionId) throw new Error('没有打开的会话')
    if (images?.length) {
      throw new Error('目标命令不能附带图片：请先发送目标，再随普通消息发送图片')
    }
    const r = await goalActions.command(sessionId, text)
    // `/goal` / `/goal view` 在还没有目标时什么也不会变：给一句话，否则用户会以为
    // 命令没发出去（输入框清空了、界面没有任何反馈）。
    if (!r.goal && !r.run) notifyInfo('当前没有目标；用 /goal <目标正文> 设置一个')
    return r
  }

  return {
    running,
    activeRunId,
    send: async (text: string, images?: { mime: string; data: string }[]) => {
      if (isGoalCommand(text)) return runGoal(text, images)
      return send(text, images)
    },
    queue: async (text: string, images?: { mime: string; data: string }[]) => {
      if (!sessionId) return
      if (isGoalCommand(text)) return runGoal(text, images)
      await runActions.queue(sessionId, text, images)
    },
    input: async (text: string, images?: { mime: string; data: string }[]) => {
      if (!sessionId || !activeRunId) return
      if (isGoalCommand(text)) return runGoal(text, images)
      await runActions.input(sessionId, activeRunId, text, images)
    },
    stop: async () => {
      if (!activeRunId) return
      await runActions.cancel(activeRunId)
    },
    /** 已确认在跑（live 里状态仍是 running） */
    liveRunning: live?.status === 'running' || live?.status === 'connecting',
  }
}

/**
 * 「当前会话的活跃 run id」——**唯一判据**（导出供 `Thread` 的「这条无结果的工具调用
 * 是不是真的还在跑」使用；那边若另写一份 `sessions.find(...).active_run`，就是同一判据
 * 的第二份实现）。
 *
 * `useLiveStream`（决定订阅谁）与 `useComposerActions`（决定按钮语义）都必须用它。
 * 早先两处各写了一份一模一样的 `sessions.find(...).active_run` 推导，这是本仓
 * 反复踩过的形态：判据复制成两份，改一处漏一处，症状是「按钮说在跑、实际没订阅」
 * 或反过来（输入区显示「发送」但发了必 409）。
 *
 * `pending` 也算活跃：后端交接时先建 run（pending）再开跑，只认 `running`
 * 会让这段窗口里按钮短暂显示成「发送」。
 */
export function useActiveRunId(sessionId: string | null): { activeRunId: string | null } {
  const { data: sessions } = useSessions()
  const activeRunId = useMemo(() => {
    if (!sessionId || !sessions) return null
    const r = sessions.find((s) => s.id === sessionId)?.active_run
    return r && (r.status === 'running' || r.status === 'pending') ? r.id : null
  }, [sessions, sessionId])
  return { activeRunId }
}
