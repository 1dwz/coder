/** 目标条（`/goal`）：按 GoalSnapshotV2 展示状态 / 正文 / 用量 + 暂停 / 恢复 / 清除 + 可折叠历史卡。 */
import { useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { GoalCard, GoalRecord, GoalSnapshotV2, GoalView } from '../../api/types'
import { Button } from '../../components/kit'

const KIND_LABEL: Record<string, string> = {
  set: '已设定',
  achieved: '已达成',
  cleared: '已清除',
  failed: '未能达成',
  aborted: '已中止',
  paused: '已暂停',
  checking: '检查中',
}

/** 状态标签：active 再按 activity 区分「运行中 / 检查中」。 */
function statusLabel(goal: GoalRecord, activity: GoalSnapshotV2['activity']): string {
  switch (goal.status) {
    case 'active':
      if (activity === 'verifying') return '检查中'
      if (activity === 'running') return '运行中'
      return '进行中'
    case 'paused':
      return '已暂停'
    case 'blocked':
      return '已阻塞'
    case 'usage_limited':
      return '额度用尽'
    case 'complete':
      return '已完成'
    default:
      return String(goal.status)
  }
}

/** 状态 → 徽章色调：活动=主题色；暂停/额度用尽=警告；阻塞=错误；完成=成功（与 `base.css` 的 `badge--*` 同一套令牌）。 */
function badgeClass(status: string): string {
  switch (status) {
    case 'paused':
    case 'usage_limited':
      return 'badge--warn'
    case 'blocked':
      return 'badge--err'
    case 'complete':
      return 'badge--ok'
    default:
      return 'badge--accent'
  }
}

function canResume(status: string): boolean {
  // usage_limited（预算花光）也允许恢复：`/goal resume` 是用户授权又一个预算窗口
  // （reducer 的 re-arm 分支）；reason 文案本身就叫用户 resume。
  return status === 'paused' || status === 'blocked' || status === 'usage_limited'
}

/** 紧凑 token 读数（`1.2k` / `30.0m`，与 GoalPill 同口径）。 */
function compactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0'
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}b`
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}m`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(Math.round(n))
}

/** 活跃时长（`12m 3s` / `30m` / `1h 5m`）。 */
function fmtActive(ms: number): string {
  const total = Number.isFinite(ms) && ms > 0 ? Math.floor(ms / 1000) : 0
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  if (h > 0) return m > 0 ? `${h}h ${m}m` : `${h}h`
  if (m > 0) return s > 0 ? `${m}m ${s}s` : `${m}m`
  return `${s}s`
}

export function GoalBar({
  sessionId,
  view,
  onGoal,
  onSessions,
}: {
  sessionId: string
  view: GoalView
  onGoal: () => void
  onSessions: () => void
}) {
  const [busy, setBusy] = useState<string | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [confirmClear, setConfirmClear] = useState(false)

  const snapshot = view.snapshot
  const goal = snapshot.goal
  // 没有目标就没有目标条（清除后隐藏，不是故障）。
  if (!goal) return null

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

  const activity = snapshot.activity
  const status = goal.status
  const turns = Number(goal.turnCount ?? 0)
  const turnText = goal.turnBudget != null ? `${turns}/${goal.turnBudget} 轮` : `${turns} 轮`
  const used = Number(goal.tokensUsed ?? 0)
  const tokenText =
    used > 0
      ? goal.tokenBudget != null
        ? `${compactTokens(used)}/${compactTokens(goal.tokenBudget)}`
        : compactTokens(used)
      : ''
  const activeMs = Number(goal.activeTimeMs ?? 0)
  const activeText =
    goal.activeTimeBudgetMs != null
      ? `${fmtActive(activeMs)}/${fmtActive(goal.activeTimeBudgetMs)}`
      : activeMs > 0
        ? fmtActive(activeMs)
        : ''
  const usage = [turnText, tokenText, activeText].filter(Boolean).join(' · ')
  const reason = status !== 'active' || activity === 'verifying' ? (goal.lastReason ?? '').trim() : ''
  const objective = goal.objective ?? ''
  const cards: GoalCard[] = view.cards ?? []

  return (
    <div className="goalbar-wrap">
      <div className="goalbar" data-status={status} data-activity={activity}>
        <span className={`badge ${badgeClass(status)}`}>目标 · {statusLabel(goal, activity)}</span>
        <span className="goalbar__objective" title={objective}>
          {objective}
        </span>
        {usage ? <span className="goalbar__usage">{usage}</span> : null}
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
        {reason ? (
          <span className="goalbar__reason" title={reason}>
            {reason}
          </span>
        ) : null}
      </div>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {cards.length > 0 ? (
        <details className="goalbar__cards">
          <summary>目标历史（{cards.length}）</summary>
          <ul className="goalbar__cards-list">
            {cards.map((c, i) => (
              <li className="goalbar__card" key={`${c.kind}-${i}`}>
                <span className="goalbar__cardkind">{KIND_LABEL[c.kind] ?? c.kind}</span>
                <span className="goalbar__cardcondition">{c.condition || '（无正文）'}</span>
                {c.lastReason ? <span className="goalbar__cardreason">{c.lastReason}</span> : null}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  )
}
