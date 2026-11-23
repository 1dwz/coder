import { useEffect, useRef } from 'react'

import type { SessionRow } from '@/api/types'
import { sendRunEndNotification } from '@/app/notify'
import { CUE, playCue, readSoundEnabled } from '@/app/sound'
import { signalRunAskNow, signalRunEnd } from '@/live/runEnd'
import { useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'

/**
 * 「别的会话在后台跑完了」的提醒。
 *
 * 收尾信号原先只在 `live/finalize.ts` 里发——那只覆盖**当前订阅的会话**。
 * 用户常见的用法是「在这条会话提交任务 → 切去另一条会话干活 → 离开」，
 * 第一条任务跑完时 live 早已退订，标题徽标与桌面通知都不会出现，设置里
 * 「任务在后台完成时发送桌面通知」只对一半场景成立。
 *
 * 会话列表本身每 3~15s 轮询 `active_run`（`useSessions`），这里只做**跳变检测**：
 * `running → 终态` 才提醒，首次拿到列表只记基线（否则一进应用就把历史完成项全弹一遍）。
 *
 * 与 `finalize` 同源：两处都走 `shouldSignalRunEnd` 与 `signalRunEnd`（按 run 去重）。
 * 谁先看见不影响结果，重复到达被去重挡掉。
 */

type RunSnapshot = { id: string; status: string }
type SessionSnapshot = {
  title: string
  active: RunSnapshot | null
  /** 上次轮询时这条 run 是否有挂起提问（false → true 才算新提问） */
  pendingAsk: boolean
}
type EndedRun = {
  sessionId: string
  runId: string
  /** 能确认就带真实终态；run 被换掉而没看到终态时用 `ended`（通知正文回落到「已结束」）。 */
  status: string
  title: string
}

/** 把会话列表压成「每个会话当前 active_run」的快照。 */
export function snapshotSessions(rows: SessionRow[]): Map<string, SessionSnapshot> {
  const m = new Map<string, SessionSnapshot>()
  for (const s of rows) {
    m.set(s.id, {
      title: s.title,
      active: s.active_run ? { id: s.active_run.id, status: s.active_run.status } : null,
      pendingAsk: s.active_run?.pending_ask === true,
    })
  }
  return m
}

type PendingAsk = {
  sessionId: string
  runId: string
  /** 会话标题（导航/正文兜底） */
  title: string
  /** 第一个问题正文（通知正文）；后端没给时回落会话标题 */
  detail: string | null
}

/**
 * 当前所有「挂着提问」的会话（含当前会话）。
 *
 * 用途是**人刚离开前台**那一刻补一次：提问可能早就在（甚至出现在当前会话），
 * 那时用户在界面前、`cueAsk` 的提醒被静默；等他切走，仍需一个「在等你」的信号。
 */
export function pendingAskTargets(rows: SessionRow[]): PendingAsk[] {
  const out: PendingAsk[] = []
  for (const row of rows) {
    const run = row.active_run
    if (run?.pending_ask === true) {
      out.push({
        sessionId: row.id,
        runId: run.id,
        title: row.title,
        detail: run.pending_ask_text ?? null,
      })
    }
  }
  return out
}

/**
 * 别的会话里**新出现**的挂起提问。
 *
 * 与「跑完」不同，陈旧不是问题：一条挂起的提问只要没人回答就一直在阻塞，所以首帧也报
 * （打开应用时别的会话正等人，仍需要提醒）。`false → true` 才算新出现；同一会话的多个
 * 提问在轮询里分辨不出 call_id，只按 run 的跳变报一次。
 *
 * **当前会话排除在外**：它的提问卡有 live 事件，由 `state/live.ts::cueAsk` 负责（带问题正文）。
 * 两处都发会让当前会话重复提醒。
 */
export function newPendingAsks(
  prev: Map<string, SessionSnapshot>,
  next: SessionRow[],
  currentSessionId: string | null,
): PendingAsk[] {
  const out: PendingAsk[] = []
  for (const row of next) {
    if (row.id === currentSessionId) continue
    const run = row.active_run
    if (!run || run.pending_ask !== true) continue
    if (prev.get(row.id)?.pendingAsk === true) continue
    out.push({
      sessionId: row.id,
      runId: run.id,
      title: row.title,
      detail: run.pending_ask_text ?? null,
    })
  }
  return out
}

/**
 * 两次轮询之间「跑完的」run。
 *
 * 只认 `prev.running`：基线里本来就是 done 的历史行、以及从未见过 running 的会话，
 * 一律不算（避免打开应用/刷新时把旧结果当成刚刚完成）。会话被删除时不提醒。
 */
export function endedRuns(
  prev: Map<string, SessionSnapshot>,
  next: SessionRow[],
): EndedRun[] {
  const out: EndedRun[] = []
  // 首帧只建基线：`prev` 为空时 `before` 全为 undefined，下面自然一条都不产出。
  for (const row of next) {
    const before = prev.get(row.id)
    if (!before?.active || before.active.status !== 'running') continue
    const after = row.active_run
    if (after && after.id === before.active.id) {
      if (after.status === 'running') continue
      out.push({ sessionId: row.id, runId: after.id, status: after.status, title: row.title })
    } else {
      // 运行中的那条被换掉或消失了：它是结束了，但具体终态没被这轮轮询看到。
      out.push({ sessionId: row.id, runId: before.active.id, status: 'ended', title: row.title })
    }
  }
  return out
}

/** 挂在应用外壳上：在会话列表每次刷新时找「刚跑完」的 run / 新挂起的提问并发信号。 */
export function useRunEndWatch(
  sessions: SessionRow[] | undefined,
  currentSessionId: string | null,
): void {
  const prev = useRef<Map<string, SessionSnapshot>>(new Map())
  // 离开前台那一刻要读**最新**会话列表；事件监听只挂一次，不能把 sessions 闭包进去
  const latest = useRef<SessionRow[] | undefined>(sessions)
  latest.current = sessions
  useEffect(() => {
    const onLeave = () => {
      // 先让 blur/visibilitychange 落定再判 hasFocus（回调瞬间它可能还没更新）
      window.setTimeout(() => {
        if (isForeground()) return
        const rows = latest.current
        if (!rows) return
        const pending = pendingAskTargets(rows)
        // 非当前会话的提问不会走 `cueAsk`；离开前台时补一次提问音（节流 250ms）。
        if (pending.length > 0) playCue(CUE.ASK, { enabled: readSoundEnabled() })
        for (const a of pending) {
          signalRunAskNow(
            a.sessionId,
            a.runId,
            `leave-${a.runId}-${Date.now()}`,
            a.detail ?? a.title,
          )
        }
      }, 0)
    }
    window.addEventListener('blur', onLeave)
    document.addEventListener('visibilitychange', onLeave)
    return () => {
      window.removeEventListener('blur', onLeave)
      document.removeEventListener('visibilitychange', onLeave)
    }
  }, [])
  useEffect(() => {
    if (!sessions) return
    const before = prev.current
    const ended = endedRuns(before, sessions)
    const asks = newPendingAsks(before, sessions, currentSessionId)
    prev.current = snapshotSessions(sessions)
    // 轮询发现的新提问（必然不是当前会话）不经过 `cueAsk`，这里补一次提问音。
    if (asks.length > 0) playCue(CUE.ASK, { enabled: readSoundEnabled() })
    for (const a of asks) {
      // 轮询看不到 call_id（只有 active_run），用每次跳变唯一的 key 交给提问信号：
      // false→true 本身已是一次性事件，不会再叠；正文优先问题、缺失回落会话标题。
      signalRunAskNow(
        a.sessionId,
        a.runId,
        `poll-${a.runId}-${Date.now()}`,
        a.detail ?? a.title,
      )
    }
    for (const e of ended) {
      signalRunEnd({
        sessionId: e.sessionId,
        runId: e.runId,
        status: e.status,
        title: e.title,
        foreground: isForeground(),
        notifyOn: true,
        bump: () => useUnseen.getState().bump(e.sessionId),
        send: sendRunEndNotification,
      })
    }
  }, [sessions, currentSessionId])
}
