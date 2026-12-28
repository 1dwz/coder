/**
 * 数据 hooks：会话列表 / 消息 / 运行流 / 轮询读数。
 *
 * 为什么是 hooks 而不是一个全局 query 库：这个应用只有四个数据源，全部由**当前视图**
 * 决定生命周期（切会话即换源）。手写的 `usePoll` 只有 20 行，行为可读；引 query 库要
 * 额外解释一层缓存键与失效规则，而本应用没有「同一份数据两处消费」的场景。
 */
import { useCallback, useEffect, useRef, useState } from 'react'

import { ApiError, api } from '../api/client'
import { emptyLive, liveForRun, openRun, runIsActive, withStreamError, type LiveState } from '../api/sse'
import type { GoalView, Msg, QueueItem, RunBrief, SessionRow, Tokens } from '../api/types'
import type { RunStatusView } from '../api/types.extra'
import { freshData, freshError, pollKey } from './poll-key'

export type Conn = 'online' | 'offline' | 'degraded'

export function describeError(e: unknown): string {
  if (e instanceof ApiError) return e.message
  if (e instanceof Error) return e.message
  return String(e)
}

/**
 * 轮询。`fn` 每次渲染都可能是新函数，所以放在 ref 里，只有 deps 变化才重排定时器
 * （否则每次 setState 都会重启定时器，永远轮不到执行）。
 */
export function usePoll<T>(
  fn: () => Promise<T>,
  deps: unknown[],
  intervalMs: number,
  enabled = true,
): { data: T | undefined; error: string | null; reload: () => void } {
  // deps 变化立即换 key：旧 data/error 在本次 render 就作废（不等 effect 跑完）。
  const key = pollKey(enabled, deps)
  const [entry, setEntry] = useState<{ key: string; data: T } | null>(null)
  const [errEntry, setErrEntry] = useState<{ key: string; error: string } | null>(null)
  const fnRef = useRef(fn)
  fnRef.current = fn
  const [tick, setTick] = useState(0)
  const reload = useCallback(() => setTick((t) => t + 1), [])

  useEffect(() => {
    if (!enabled) return undefined
    let alive = true
    let timer = 0
    const run = async () => {
      try {
        const v = await fnRef.current()
        if (!alive) return
        setEntry({ key, data: v })
        setErrEntry(null)
      } catch (e) {
        if (alive) setErrEntry({ key, error: describeError(e) })
      }
      if (alive && intervalMs > 0) timer = window.setTimeout(run, intervalMs)
    }
    void run()
    return () => {
      alive = false
      window.clearTimeout(timer)
    }
    // deps 的内容由 key 捕获（数组本身每次 render 都是新引用，不能直接进依赖表）。
  }, [key, intervalMs, enabled, tick])

  return {
    data: freshData(entry, key),
    error: freshError(errEntry, key),
    reload,
  }
}

/** 会话列表（3s 轮询：任务状态、排队数、未读都靠它对齐）。`limit` 撑大窗口时传入。 */
export function useSessions(limit?: number): {
  sessions: SessionRow[]
  error: string | null
  conn: Conn
  reload: () => void
} {
  const { data, error, reload } = usePoll(() => api.sessions(limit), [limit], 3000)
  const conn: Conn = error ? (data ? 'degraded' : 'offline') : 'online'
  return { sessions: data ?? [], error, conn, reload }
}

/** 一条会话的可见历史（压缩点之后；含已提交但尚未落成消息的待生效补入输入）。 */
export function useMessages(sid: string | null): {
  messages: Msg[]
  pendingInputs: Msg[]
  error: string | null
  reload: () => void
} {
  const { data, error, reload } = usePoll(
    async () =>
      sid ? await api.messages(sid, false) : { messages: [], pending_inputs: [] },
    [sid],
    0,
    Boolean(sid),
  )
  return {
    messages: data?.messages ?? [],
    pendingInputs: data?.pending_inputs ?? [],
    error,
    reload,
  }
}

/**
 * 含被压缩取代行的全量历史（`include_superseded=true`）。
 *
 * 只在用户点「加载更早的消息」后挂载（`enabled`），避免进会话就读上千行旧历史。
 */
export function useMessagesFull(
  sid: string | null,
  enabled: boolean,
): { messages: Msg[]; loaded: boolean; error: string | null; reload: () => void } {
  const { data, error, reload } = usePoll(
    async () =>
      sid ? await api.messages(sid, true) : { messages: [], pending_inputs: [] },
    [sid],
    0,
    Boolean(sid) && enabled,
  )
  return {
    messages: data?.messages ?? [],
    loaded: data !== undefined,
    error: enabled ? error : null,
    reload,
  }
}

/**
 * 订阅活跃 run 的事件流，并把它归约成 live 状态。
 *
 * **只在 runId 变化时重订阅**：`onPersist` 等回调走 ref，避免父组件每次渲染都重开
 * EventSource（每次重开都会 `since=0` 全量重放，长会话下是几 MB 流量）。
 */
/** runStatus 的终态读数 → 前端 live 终态（不建流；历史正文改从 `/messages` 加载）。 */
export function terminalLive(runId: string, st: RunStatusView): LiveState {
  const status: LiveState['status'] =
    st.status === 'done' ? 'done' : st.status === 'cancelled' ? 'cancelled' : 'error'
  return {
    ...emptyLive(runId),
    status,
    streamError: status === 'error' ? (st.error ?? '执行失败') : null,
  }
}

export function useRun(
  // 传整个 `active_run` 摘要（不是裸 id）：id 与 status 必须来自同一条服务端读数——
  // status 是「SSE 首帧未到时先按运行中占位」的唯一判据（见 `liveForRun`）。
  run: Pick<RunBrief, 'id' | 'status'> | null,
  onEffect: (e: 'refetch' | 'sessions' | 'goal' | 'title') => void,
  sessionId: string | null = null,
): {
  live: LiveState | null
  reloadToken: number
} {
  const runId = run?.id ?? null
  const runStatus = run?.status ?? null
  const [entry, setEntry] = useState<{ runId: string; live: LiveState } | null>(null)
  const [reloadToken, setReloadToken] = useState(0)
  const effectRef = useRef(onEffect)
  effectRef.current = onEffect
  const refetchTimer = useRef(0)

  useEffect(() => {
    if (!runId) return undefined
    let active = true
    let close: (() => void) | null = null
    let probed = false
    let terminalDone = false

    const bumpRefetch = () => {
      window.clearTimeout(refetchTimer.current)
      refetchTimer.current = window.setTimeout(() => setReloadToken((t) => t + 1), 120)
    }

    const finishTerminal = (st: RunStatusView) => {
      if (!active || terminalDone) return
      terminalDone = true
      setEntry({ runId, live: terminalLive(runId, st) })
      effectRef.current('sessions')
      bumpRefetch()
    }

    const connect = () => {
      if (!active || close) return
      close = openRun(
        runId,
        (step) => {
          if (!active) return
          setEntry({ runId, live: step.state })
          if (step.state.status !== 'running') {
            terminalDone = true
            if (close) {
              close()
              close = null
            }
          }
          let refetch = false
          for (const e of step.effects) {
            if (e === 'refetch') refetch = true
            else effectRef.current(e)
          }
          if (refetch) bumpRefetch()
        },
        (msg) => {
          if (!active) return
          setEntry((prev) => ({
            runId,
            live: withStreamError(prev && prev.runId === runId ? prev.live : null, runId, msg),
          }))
        },
      )
    }

    // 先问一次权威状态：已终态就不建流（终态 run 没有实时事件，历史正文由 /messages 加载）。
    void api.runStatus(runId)
      .then((st) => {
        if (!active) return
        probed = true
        if (st.terminal) finishTerminal(st)
        else connect()
      })
      .catch(() => {
        if (!active) return
        probed = true
        connect()
      })

    // 页面回到前台 / 恢复网络时重新校正一次：后台标签页的 SSE 可能被节流/掐断。
    const recheck = () => {
      if (!active || !probed || terminalDone) return
      if (typeof document !== 'undefined' && document.hidden) return
      void api.runStatus(runId)
        .then((st) => {
          if (!active) return
          if (st.terminal) {
            if (close) {
              close()
              close = null
            }
            finishTerminal(st)
          } else {
            effectRef.current('sessions')
          }
        })
        .catch(() => {
          /* 探测失败不改变已有流 */
        })
    }
    const onVisible = () => {
      if (typeof document === 'undefined' || !document.hidden) recheck()
    }
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('online', recheck)
    window.addEventListener('focus', recheck)

    return () => {
      active = false
      window.clearTimeout(refetchTimer.current)
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('online', recheck)
      window.removeEventListener('focus', recheck)
      if (close) close()
    }
  }, [runId])

  // 无已知 run 时探测最新 run：切会话/挂载/回前台若服务端已有活跃 run，重拉会话列表恢复订阅。
  useEffect(() => {
    if (!sessionId || runId) return undefined
    let alive = true
    const probe = () => {
      if (typeof document !== 'undefined' && document.hidden) return
      void api.activeRun(sessionId)
        .then((r) => {
          if (!alive || !r.run) return
          if (runIsActive(r.run.status)) {
            effectRef.current('sessions')
          }
        })
        .catch(() => {
          /* 探测失败不制造噪声：sessions 轮询仍会给出读数 */
        })
    }
    probe()
    const onVisible = () => {
      if (typeof document === 'undefined' || !document.hidden) probe()
    }
    window.addEventListener('online', probe)
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      alive = false
      window.removeEventListener('online', probe)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [sessionId, runId])

  // runId 变化后旧 live 立即作废（不等 effect 清空），避免切会话时把上一任务的块画在下一会话。
  const live = runId && entry && entry.runId === runId ? entry.live : null
  // 服务端说还在跑而 SSE 首帧未到 → 先给空的运行中状态占位（否则界面像没发出去）。
  return { live: liveForRun(live, runId, runStatus), reloadToken }
}

/** 待执行队列：只在有活跃 run 时轮询。 */
export function useQueue(
  sid: string | null,
  active: boolean,
): { queue: QueueItem[]; error: string | null; reload: () => void } {
  const { data, error, reload } = usePoll(
    async () => (sid ? (await api.queue(sid)).queue : []),
    [sid],
    active ? 2500 : 15000,
    Boolean(sid),
  )
  return { queue: data ?? [], error, reload }
}

/** 会话目标视图（快照 + 历史卡；`goal:null` 是事实不是故障）。 */
export function useGoal(
  sid: string | null,
): { goal: GoalView | null; error: string | null; reload: () => void } {
  const { data, error, reload } = usePoll(
    async () => (sid ? await api.goal(sid) : null),
    [sid],
    10000,
    Boolean(sid),
  )
  return { goal: data ?? null, error, reload }
}

export function useTokens(
  sid: string | null,
): { tokens: Tokens | null; error: string | null; reload: () => void } {
  const { data, error, reload } = usePoll(
    async () => (sid ? await api.tokens(sid) : null),
    [sid],
    12000,
    Boolean(sid),
  )
  return { tokens: data ?? null, error, reload }
}
