import { useState } from 'react'

import { useGoalActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useGoal } from '@/state/query'
import { Button } from '@/ui'

import {
  canPause,
  canResume,
  goalElapsedText,
  goalObjectiveShort,
  goalStatusLabel,
  goalTone,
  goalTurnsExhausted,
  goalUsageText,
} from './goalModel'

/**
 * 目标条（`/goal`）：会话当前目标的状态、正文、用量与三个动作。
 *
 * 放在输入区上方、与输入区同列同宽（与提示条同一位置约束），因为目标回答的是
 * 「我接下来还会自动干活吗」——它必须贴着「我要不要再说一句」的地方。
 *
 * 没有目标时**什么都不渲染**（不占高度）：目标是一个可选的会话模式，不是常驻读数。
 */
export function GoalBar({ sessionId }: { sessionId: string }) {
  const { data } = useGoal(sessionId)
  const actions = useGoalActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [busy, setBusy] = useState(false)
  const goal = data?.goal
  if (!goal) return null

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true)
    try {
      await fn()
    } catch (e) {
      // 目标动作是「改状态」，静默失败会让用户以为按钮没反应。
      // 走全局提示条（与设置页同一通道）：错误常驻到人点 ✕，`aborted` 自动静默。
      notifyError(e, '目标操作失败')
    } finally {
      setBusy(false)
    }
  }

  const tone = goalTone(goal.status)
  return (
    <div className={`f-goal f-goal--${tone}`} data-testid="goal-bar">
      <span
        className="f-goal__badge"
        title="状态 · 已走过时长（已结算累计 + 本段，都由服务端给；active 时随 5s 轮询刷新）"
      >
        目标 · {goalStatusLabel(goal.status)} · {goalElapsedText(goal)}
      </span>
      <span className="f-goal__objective" title={goal.objective}>
        {goalObjectiveShort(goal)}
      </span>
      <span
        className="f-goal__usage"
        title={
          goalTurnsExhausted(goal)
            ? '轮次已用满：目标会在本轮收尾时自动暂停，只剩用户可以 /goal resume 续轮（Qoder safety_limit）'
            : '已用轮次（每次 Stop 判定拒绝收尾记一轮）、真实 token 消耗与占用时长'
        }
      >
        {goalUsageText(goal)}
      </span>
      <span className="f-goal__actions">
        {canPause(goal) ? (
          <Button
            size="sm"
            disabled={busy}
            onClick={() => void run(() => actions.command(sessionId, '/goal pause'))}
          >
            暂停
          </Button>
        ) : null}
        {canResume(goal) ? (
          <Button
            size="sm"
            tone="primary"
            disabled={busy}
            onClick={() => void run(() => actions.command(sessionId, '/goal resume'))}
          >
            恢复
          </Button>
        ) : null}
        <Button
          size="sm"
          tone="ghost"
          disabled={busy}
          onClick={() => void run(() => actions.clear(sessionId))}
        >
          清除
        </Button>
      </span>
    </div>
  )
}
