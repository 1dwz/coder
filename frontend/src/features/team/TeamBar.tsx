import { useState } from 'react'

import { describeError } from '@/live/finalize'
import { useSessionAgents } from '@/state/query'

/**
 * Orchestrator 会话顶部的**成员名册条 + 车道面板**。
 *
 * 选了 Orchestrator 之后，用户只对编排者说话，Worker / Task-Acceptance 在各自的
 * 子会话里干活——界面上看不到它们就会以为「派了任务没反应」。这条回答两个问题：
 *
 * 1. **谁在忙、谁空闲**（折叠态，一行）；
 * 2. **忙的那个人在干什么、干了多久**（展开态，逐个成员一条车道）。
 *
 * # 为什么必须能展开
 *
 * 队长在 `team_wait_tasks` 里阻塞时（默认 120s、上限 600s）自身没有任何事件可发，
 * 而成员的过程全在**另一条会话**的 run 里——前端只订阅当前会话一条流
 * （`state/live.ts` 的 `owner` 模型按会话隔离），结构上看不到。旧版这条只有
 * `idle / queued / running` 三种字面量，于是用户面对的是「运行中」三个字加一片空白，
 * 分不清成员是在写代码、卡住了，还是早就做完了在等超时（2026-11-28 操作者报
 * 「结果都出来了还在等」）。
 *
 * 展开态把服务端已有的三样读数摆出来：**当前任务、最近一条进度、已经跑了多久**。
 * 三个都是服务端事实（`GET /api/sessions/:id/agents` 的 `progress` / `since`），
 * 前端只做展示映射与「多久没动静」的时间换算，不自己造进度。
 *
 * 数据来源 `GET /api/sessions/:id/agents`（3s 轮询）。非编排会话返回 `team: null`，
 * 本条**不占高度**。状态字面量由后端给，本组件只做展示映射。
 */
export function TeamBar({ sessionId }: { sessionId: string }) {
  const { data, error } = useSessionAgents(sessionId)
  const [open, setOpen] = useState(false)
  if (error) {
    return (
      <div className="f-team f-team--broken" data-testid="team-bar">
        <span className="f-team__badge">编排</span>
        <span className="f-team__objective" title={describeError(error)}>
          名册读取失败
        </span>
      </div>
    )
  }
  if (!data || !data.team) {
    if (data?.missing) {
      return (
        <div className="f-team f-team--broken" data-testid="team-bar">
          <span className="f-team__badge">编排</span>
          <span className="f-team__objective" title={data.error}>
            编排名册「{data.missing}」已不存在
          </span>
        </div>
      )
    }
    return null
  }
  const team = data.team
  const byMember = new Map(data.members.map((m) => [m.id, m]))
  const taskById = new Map(data.tasks.map((t) => [t.id, t]))
  // 计数优先用后端给的（它不必把任务正文搬给前端就能算）；旧后端没有这一格就自己数。
  const running = data.counts?.running ?? data.tasks.filter((t) => t.status === 'running').length
  const queued = data.counts?.queued ?? data.tasks.filter((t) => t.status === 'queued').length
  const busy = running + queued > 0
  return (
    <div className="f-team" data-testid="team-bar">
      <span className="f-team__badge">编排</span>
      <span className="f-team__objective" title={team.description || team.id}>
        {team.id}
        {busy ? (
          <span className="f-team__usage">
            {' '}
            · 进行中 {running} · 排队 {queued}
          </span>
        ) : null}
      </span>
      <span className="f-team__roster">
        {team.members.map((m) => {
          const st = byMember.get(m.id)?.status ?? 'idle'
          const cls =
            st === 'running' ? 'is-running' : st === 'queued' ? 'is-queued' : 'is-idle'
          const state = byMember.get(m.id)
          const detail = [
            m.effective_role + (m.is_lead ? '（编排者）' : ''),
            stateLabel(st),
            state?.progress ?? '',
            m.agent_exists ? '' : '角色不存在',
          ]
            .filter(Boolean)
            .join(' · ')
          return (
            <span key={m.id} className={`f-team__member ${cls}`} title={detail}>
              {m.is_lead ? '♛ ' : ''}
              {m.id}
            </span>
          )
        })}
      </span>
      <button
        type="button"
        className="f-team__toggle"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={open ? '收起成员车道' : '展开成员车道：谁在做什么、做了多久'}
      >
        {open ? '收起' : '车道'}
      </button>
      {open ? (
        <div className="f-team__lanes" data-testid="team-lanes">
          {data.members.length === 0 ? (
            <div className="f-team__lane f-team__lane--empty">还没有成员被执行过</div>
          ) : null}
          {data.members.map((m) => {
            const role = team.members.find((x) => x.id === m.id)?.effective_role ?? ''
            const t = m.task_id ? taskById.get(m.task_id) : undefined
            return (
              <div key={m.id} className="f-team__lane" data-lane={m.id}>
                <span className="f-team__lane-head">
                  <span className={`f-team__lane-dot ${laneTone(m.status)}`} aria-hidden="true" />
                  <span className="f-team__lane-member">{m.id}</span>
                  <span className="f-team__lane-role">{role}</span>
                </span>
                <span className="f-team__lane-body">
                  {/* 进度优先、其次是任务正文的第一行——「在做什么」比「派了什么」更即时 */}
                  {m.progress
                    ? m.progress
                    : t
                      ? firstLine(t.task)
                      : m.status === 'queued'
                        ? '排队中，等前一个任务结束'
                        : '空闲'}
                </span>
                <span className="f-team__lane-meta">
                  {m.status === 'running' ? '已跑 ' + since(m.since) : stateLabel(m.status)}
                  {m.progress_at ? ' · 上报 ' + since(m.progress_at) + '前' : ''}
                </span>
              </div>
            )
          })}
        </div>
      ) : null}
    </div>
  )
}

function stateLabel(st: string): string {
  if (st === 'running') return '执行中'
  if (st === 'queued') return '排队中'
  return '空闲'
}

/** 车道圆点的色调（与名册条同一套判据，见 `.f-team__member` 的 `is-*`）。 */
function laneTone(st: string): string {
  if (st === 'running') return 'is-running'
  if (st === 'queued') return 'is-queued'
  return 'is-idle'
}

/** 任务正文的第一行（任务书是多段 Markdown，车道里只放最前面那点信息）。 */
function firstLine(task: string): string {
  const line = task.split('\n').map((s) => s.trim()).find((s) => s && !s.startsWith('#'))
  if (!line) return task.slice(0, 60)
  return line.length > 60 ? line.slice(0, 60) + '…' : line
}

/**
 * 一个 RFC3339 时刻到现在的时长，粗粒度（`12s` / `3m` / `1h`）。
 *
 * 只在**渲染时**算一次，不挂计时器：3s 轮询本身就是节奏，再挂一个 setInterval 只会
 * 让这条在空闲会话上白跑（前端不应为「看起来在动」而制造事件）。
 */
function since(iso: string | null | undefined): string {
  if (!iso) return '?'
  const t = Date.parse(iso)
  if (!Number.isFinite(t)) return '?'
  const secs = Math.max(0, Math.round((Date.now() - t) / 1000))
  if (secs < 60) return `${secs}s`
  if (secs < 3600) return `${Math.floor(secs / 60)}m`
  return `${Math.floor(secs / 3600)}h`
}
