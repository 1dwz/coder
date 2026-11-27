import { describeError } from '@/live/finalize'
import { useSessionAgents } from '@/state/query'

/**
 * Orchestrator 会话顶部的**成员名册条**。
 *
 * 选了编排执行之后，用户只对 Orchestrator 说话，Worker / Task-Acceptance 在各自的
 * 子会话里干活——界面上看不到它们就会以为「派了任务没反应」。这条回答「谁在忙、谁空闲」。
 *
 * 数据来源 `GET /api/sessions/:id/agents`（3s 轮询）。非编排会话返回 `team: null`，
 * 本条**不占高度**。状态字面量由后端给，本组件只做展示映射。
 */
export function TeamBar({ sessionId }: { sessionId: string }) {
  const { data, error } = useSessionAgents(sessionId)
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
            协作名册「{data.missing}」已不存在
          </span>
        </div>
      )
    }
    return null
  }
  const team = data.team
  const byMember = new Map(data.members.map((m) => [m.id, m]))
  const running = data.tasks.filter((t) => t.status === 'running').length
  const queued = data.tasks.filter((t) => t.status === 'queued').length
  return (
    <div className="f-team" data-testid="team-bar">
      <span className="f-team__badge">编排</span>
      <span className="f-team__objective" title={team.description || team.id}>
        {team.id}
        {running + queued > 0 ? (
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
          return (
            <span
              key={m.id}
              className={`f-team__member ${cls}`}
              title={`${m.effective_role}${m.is_lead ? '（编排者）' : ''} · ${
                st === 'running' ? '执行中' : st === 'queued' ? '排队中' : '空闲'
              }${m.agent_exists ? '' : ' · 角色不存在'}`}
            >
              {m.is_lead ? '♛ ' : ''}
              {m.id}
            </span>
          )
        })}
      </span>
    </div>
  )
}
