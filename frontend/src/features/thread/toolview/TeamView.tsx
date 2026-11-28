import { useState } from 'react'

import { toolTone } from '@/features/thread/toolview/toolTone'
import type { TeamAgent, TeamToolLine } from '@/features/thread/toolview/types'
import { useSessionAgents } from '@/state/query'

/**
 * `team_delegate_task` 的展开体：**三层**。
 *
 * | 层 | 看到什么 |
 * |---|---|
 * | 1 | 折叠行一行（`委派 2 个成员 · 1 完成 1 进行中`）——由 `ToolCard` 画，不由本组件负责 |
 * | 2 | 每位成员一条：成员、任务首行、状态、此刻在做什么（进度） |
 * | 3 | 每条成员再点开：**它调用过的工具**（工具名 + 路径/命令 + 成败）与发布的结论 |
 *
 * # 为什么第 3 层要读轮询
 *
 * 工具结果里的 `tools` 是**收尾快照**（成员跑完时落的那一份）。成员还在跑时那一份还不存在，
 * 而用户要看的是「此刻在做什么」。所以本组件在还有成员在跑时，用
 * `GET /api/sessions/:id/agents`（3s 轮询，服务端读时投影）把流水覆盖成更新的那一份。
 *
 * 两条来源是**同一个投影**的两个时刻（见后端 `Db::team_task_tools`），因此：
 * 实时看到的内容与刷新后重建的内容形状一致，只是「新鲜度」不同——不是两套渲染。
 *
 * 没有 `sessionId`（历史路径极端情形）时完全不轮询，只显示快照。
 */
export function TeamView({
  agents,
  elapsedSecs,
  timedOut,
  cancelled,
  pending,
  rejected = [],
  sessionId,
  running,
}: {
  agents: TeamAgent[]
  elapsedSecs?: number
  timedOut?: boolean
  cancelled?: boolean
  pending?: number
  rejected?: Array<{ member: string; error: string }>
  sessionId?: string
  running?: boolean
}) {
  const live = agents.some((a) => a.status === 'running' || a.status === 'queued')
  const enabled = Boolean(sessionId) && (Boolean(running) || live)
  const { data } = useSessionAgents(sessionId ?? null, enabled)
  const liveMembers = data?.members ?? []

  /**
   * 把轮询到的成员态并进结果里的那一份。
   *
   * 匹配顺序：先按 `task_id`（服务端给的真实 id），再按成员 id（工具结果还没到时的骨架
   * 只有成员名）。两者都匹配不上就保留快照——**不编造**一份没有服务端依据的读数。
   */
  const merged: Array<TeamAgent & { progress?: string | null }> = agents.map((a) => {
    const m =
      liveMembers.find((x) => x.task_id && x.task_id === a.id) ??
      liveMembers.find((x) => x.id === a.member)
    if (!m) return a
    const tools: TeamToolLine[] | undefined =
      m.tool_calls && m.tool_calls.length > 0
        ? m.tool_calls.map((c) => ({
            tool: c.tool,
            view: c.view,
            target: c.target,
            state: c.state,
            elapsed_ms: c.elapsed_ms ?? null,
          }))
        : undefined
    return {
      ...a,
      // 成员正在跑时，轮询比快照新：只用它覆盖「还在跑」的那条，
      // 已经拿到终态的任务以结果为准（那才是队长这一轮看到的结论）。
      status:
        a.status === 'running' || a.status === 'queued'
          ? (m.status === 'idle' ? a.status : m.status)
          : a.status,
      tools: tools ?? a.tools,
      progress: m.progress,
    }
  })

  const pendingCount = pending ?? merged.filter((a) => a.status === 'running' || a.status === 'queued').length

  return (
    <div className="f-teamv" data-testid="team-view">
      <div className="f-teamv__note">
        {cancelled
          ? '等待被停止：任务本身未受影响，成员会继续跑到结束。'
          : timedOut
            ? `没在时限内全部结束（已等 ${elapsedSecs ?? '?'}s，仍有 ${pendingCount} 项在跑）。这不是失败，也不会取消任何任务。`
            : `${merged.length} 个成员 · 耗时 ${elapsedSecs ?? '?'}s`}
      </div>
      {rejected.length > 0 ? (
        <div className="f-teamv__rejected">
          <div className="f-tv__label">没有被派出</div>
          {rejected.map((r, i) => (
            <div key={i} className="f-teamv__reject">
              <span className="f-teamv__member">{r.member || '?'}</span>
              <span className="f-tv__out f-tv__out--err">{r.error}</span>
            </div>
          ))}
        </div>
      ) : null}
      {merged.length === 0 ? <div className="f-tv__empty">（没有任务）</div> : null}
      {merged.map((a) => (
        <AgentRow key={a.id} agent={a} />
      ))}
    </div>
  )
}

/** 第 2 层（一次成员执行）+ 第 3 层（它调了什么、结论是什么）。 */
function AgentRow({ agent }: { agent: TeamAgent & { progress?: string | null } }) {
  const [open, setOpen] = useState(agent.status === 'running' || agent.status === 'queued')
  const first = firstLine(agent.task)
  const tone = stateTone(agent.status)
  const tools = agent.tools ?? []
  return (
    <div className="f-teamv__agent" data-open={open ? 'true' : 'false'} data-state={agent.status}>
      <button
        type="button"
        className="f-teamv__head"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={open ? '收起这位成员的执行详情' : '展开：它调用了哪些工具、结论是什么'}
      >
        <span className="f-tool__caret" aria-hidden="true" />
        <span className="f-teamv__member">{agent.member}</span>
        <span className={`f-teamv__state f-teamv__state--${tone}`}>{stateLabel(agent.status)}</span>
        <span className="f-teamv__task">
          {agent.progress && (agent.status === 'running' || agent.status === 'queued')
            ? agent.progress
            : first}
        </span>
        <span className="f-teamv__count">
          {tools.length > 0 ? `${tools.length} 次调用` : ''}
        </span>
      </button>
      {open ? (
        <div className="f-teamv__body">
          {tools.length > 0 ? (
            <ol className="f-teamv__tools" data-testid="team-tools">
              {tools.map((t, i) => (
                <li key={`${i}:${t.view}`} className={`f-teamv__tool is-${toolTone(t.state)}`}>
                  <span className="f-teamv__dot" aria-hidden="true" />
                  <code className="f-teamv__tool-name">{t.view || t.tool}</code>
                  {t.target ? (
                    <span className="f-teamv__tool-target" title={t.target}>
                      {t.target}
                    </span>
                  ) : null}
                  {t.elapsed_ms != null ? (
                    <span className="f-teamv__ms">{fmtMs(t.elapsed_ms)}</span>
                  ) : null}
                </li>
              ))}
            </ol>
          ) : (
            <div className="f-tv__empty">
              {agent.status === 'running' || agent.status === 'queued'
                ? '还没调用工具'
                : '这次执行没有留下工具调用记录'}
            </div>
          )}
          {agent.result?.trim() ? (
            <>
              <div className="f-tv__label">结论</div>
              <div className="f-tv__out f-teamv__result">{agent.result}</div>
            </>
          ) : null}
          {agent.error?.trim() ? (
            <>
              <div className="f-tv__label">失败原因</div>
              <div className="f-tv__out f-tv__out--err">{agent.error}</div>
            </>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/** 任务正文的第一行（任务书是多段 Markdown，车道里只放最前面那点信息）。 */
function firstLine(task: string): string {
  const line = task
    .split('\n')
    .map((s) => s.trim())
    .find((s) => s && !s.startsWith('#'))
  if (!line) return task.slice(0, 80)
  return line.length > 80 ? line.slice(0, 80) + '…' : line
}

function stateLabel(st: string): string {
  if (st === 'queued') return '排队'
  if (st === 'running') return '执行中'
  if (st === 'completed') return '完成'
  if (st === 'failed') return '失败'
  if (st === 'cancelled') return '已取消'
  return st || '?'
}

function stateTone(st: string): string {
  if (st === 'failed') return 'fail'
  if (st === 'running' || st === 'queued') return 'run'
  return 'ok'
}

function fmtMs(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`
  return `${(ms / 1000).toFixed(1)}s`
}
