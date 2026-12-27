/** 目标条（`/goal`）：状态 / 正文 / 用量 + 暂停 / 恢复 / 清除。 */
import { useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import { fmtTokens } from '../../text/fmt'
import type { Goal } from '../../api/types'
import { Button } from '../../components/kit'

const STATUS_LABEL: Record<string, string> = {
  active: '进行中',
  paused: '已暂停',
  blocked: '已阻塞',
  usage_limited: '额度用尽',
  budget_limited: '预算用尽',
  complete: '已完成',
}

function canResume(status: string): boolean {
  return status === 'paused' || status === 'blocked'
}

function goalTime(goal: Goal): string {
  const stored = Number(goal.time_used_seconds ?? 0)
  const live = Number(goal.run_seconds ?? 0)
  const total = (Number.isFinite(stored) ? Math.max(0, stored) : 0) + (Number.isFinite(live) ? Math.max(0, live) : 0)
  if (total <= 0) return ''
  const m = Math.floor(total / 60)
  return m > 0 ? `${m} 分钟` : `${total} 秒`
}

export function GoalBar({
  sessionId,
  goal,
  onGoal,
  onSessions,
}: {
  sessionId: string
  goal: Goal
  onGoal: () => void
  onSessions: () => void
}) {
  const [busy, setBusy] = useState<string | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [confirmClear, setConfirmClear] = useState(false)

  const run = async (label: string, fn: () => Promise<unknown>) => {
    setBusy(label)
    setErr(null)
    try {
      await fn()
      onGoal()
      onSessions()
    } catch (e) {
      setErr(`${label}失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const status = String(goal.status ?? '')
  const turns = Number(goal.turns_used ?? 0)
  const maxTurns = Number(goal.max_turns ?? 0)
  const used = Number(goal.tokens_used ?? 0)
  const budget = goal.token_budget == null ? null : Number(goal.token_budget)

  return (
    <div className="goalbar-wrap">
      <div className="goalbar">
        <span className="badge badge--accent">目标 · {STATUS_LABEL[status] ?? status}</span>
        <span className="goalbar__objective" title={String(goal.objective ?? '')}>
          {String(goal.objective ?? '')}
        </span>
        <span className="goalbar__usage">
          {maxTurns < 0 ? `${turns} 轮（不限）` : `${turns}/${maxTurns} 轮`} · {fmtTokens(used)}
          {budget != null && budget > 0 ? `/${fmtTokens(budget)}` : ''} tokens
          {goalTime(goal) ? ` · ${goalTime(goal)}` : ''}
        </span>
        <span className="app__grow" />
        {status === 'active' ? (
          <Button
            size="sm"
            tone="ghost"
            disabled={busy !== null}
            onClick={() => void run('暂停', () => api.goalCommand(sessionId, '/goal pause'))}
          >
            暂停
          </Button>
        ) : null}
        {canResume(status) ? (
          <Button
            size="sm"
            disabled={busy !== null}
            onClick={() => void run('恢复', () => api.goalCommand(sessionId, '/goal resume'))}
          >
            恢复
          </Button>
        ) : null}
        <Button
          size="sm"
          tone={confirmClear ? 'danger' : 'ghost'}
          disabled={busy !== null}
          onClick={() => {
            if (!confirmClear) {
              setConfirmClear(true)
              window.setTimeout(() => setConfirmClear(false), 3000)
              return
            }
            setConfirmClear(false)
            void run('清除目标', () => api.clearGoal(sessionId))
          }}
        >
          {confirmClear ? '确认清除' : '清除'}
        </Button>
      </div>
      {err ? <p className="notice notice--err">{err}</p> : null}
    </div>
  )
}
