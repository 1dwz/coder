/**
 * 数据 hooks：会话列表 / 消息 / 运行流 / 轮询读数。
 *
 * 为什么是 hooks 而不是一个全局 query 库：这个应用只有四个数据源，全部由**当前视图**
 * 决定生命周期（切会话即换源）。手写的 `usePoll` 只有 20 行，行为可读；引 query 库要
 * 额外解释一层缓存键与失效规则，而本应用没有「同一份数据两处消费」的场景。
 */
import { useCallback, useEffect, useRef, useState } from 'react'

import { ApiError, api } from '../api/client'
import { openRun, type LiveState } from '../api/sse'
import type { Goal, Msg, QueueItem, SessionRow, Tokens } from '../api/types'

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
  const [data, setData] = useState<T | undefined>(undefined)
  const [error, setError] = useState<string | null>(null)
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
        setData(v)
        setError(null)
      } catch (e) {
        if (alive) setError(describeError(e))
      }
      if (alive && intervalMs > 0) timer = window.setTimeout(run, intervalMs)
    }
    void run()
    return () => {
      alive = false
      window.clearTimeout(timer)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [intervalMs, enabled, tick, ...deps])

  return { data, error, reload }
}

/** 会话列表（3s 轮询：任务状态、排队数、未读都靠它对齐）。 */
export function useSessions(): {
  sessions: SessionRow[]
  error: string | null
  conn: Conn
  reload: () => void
} {
  const { data, error, reload } = usePoll(() => api.sessions(), [], 3000)
  const conn: Conn = error ? (data ? 'degraded' : 'offline') : 'online'
  return { sessions: data ?? [], error, conn, reload }
}

/** 一条会话的完整可见历史。 */
export function useMessages(sid: string | null): {
  messages: Msg[]
  error: string | null
  reload: () => void
} {
  const { data, error, reload } = usePoll(
    async () => (sid ? (await api.messages(sid)).messages : []),
    [sid],
    0,
    Boolean(sid),
  )
  return { messages: data ?? [], error, reload }
}

/**
 * 订阅活跃 run 的事件流，并把它归约成 live 状态。
 *
 * **只在 runId 变化时重订阅**：`onPersist` 等回调走 ref，避免父组件每次渲染都重开
 * EventSource（每次重开都会 `since=0` 全量重放，长会话下是几 MB 流量）。
 */
export function useRun(
  runId: string | null,
  onEffect: (e: 'refetch' | 'sessions' | 'goal' | 'title') => void,
): {
  live: LiveState | null
  reloadToken: number
} {
  const [live, setLive] = useState<LiveState | null>(null)
  const [reloadToken, setReloadToken] = useState(0)
  const effectRef = useRef(onEffect)
  effectRef.current = onEffect
  const refetchTimer = useRef(0)

  useEffect(() => {
    if (!runId) {
      setLive(null)
      return undefined
    }
    setLive(null)
    const close = openRun(
      runId,
      (step) => {
        setLive(step.state)
        let refetch = false
        for (const e of step.effects) {
          if (e === 'refetch') refetch = true
          else effectRef.current(e)
        }
        if (refetch) {
          // 落库事件常常连着来（一轮多个块）：合并成一次重拉。
          window.clearTimeout(refetchTimer.current)
          refetchTimer.current = window.setTimeout(() => setReloadToken((t) => t + 1), 120)
        }
      },
      (msg) => {
        setLive((s) => (s ? { ...s, streamError: msg } : s))
      },
    )
    return () => {
      window.clearTimeout(refetchTimer.current)
      close()
    }
  }, [runId])

  return { live, reloadToken }
}

/** 待执行队列：只在有活跃 run 时轮询。 */
export function useQueue(sid: string | null, active: boolean): {
  queue: QueueItem[]
  reload: () => void
} {
  const { data, reload } = usePoll(
    async () => (sid ? (await api.queue(sid)).queue : []),
    [sid],
    active ? 2500 : 15000,
    Boolean(sid),
  )
  return { queue: data ?? [], reload }
}

export function useGoal(sid: string | null): { goal: Goal | null; reload: () => void } {
  const { data, reload } = usePoll(
    async () => (sid ? (await api.goal(sid)).goal : null),
    [sid],
    10000,
    Boolean(sid),
  )
  return { goal: data ?? null, reload }
}

export function useTokens(sid: string | null): Tokens | null {
  const { data } = usePoll(
    async () => (sid ? await api.tokens(sid) : null),
    [sid],
    12000,
    Boolean(sid),
  )
  return data ?? null
}
