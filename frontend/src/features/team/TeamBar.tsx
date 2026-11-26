import { describeError } from '@/live/finalize'
import { useSessionTeam } from '@/state/query'

/**
 * 会话顶部的**团队名册条**：当前会话绑定了团队时显示队长与各成员的忙碌状态。
 *
 * # 为什么需要它
 *
 * 选了团队之后用户只对队长说话，成员在各自的子会话里干活——界面上看不到它们就会以为
 * 「派了任务没反应」。这条回答「谁在忙、谁空闲」，是团队协作在界面上唯一常驻的可观测面。
 *
 * # 数据来源与边界
 *
 * `GET /api/sessions/:id/team`（3s 轮询）。非团队会话后端返回 `team: null`，本条**不占高度**
 * （与目标条同一取舍）。团队目录被删时如实显示「团队已不存在」而不是悄悄消失——
 * 悄悄消失会让人以为是渲染 bug。
 *
 * 状态字面量由后端给（`idle` / `queued` / `running`），本组件只做展示映射，不自己算。
 */
export function TeamBar({ sessionId }: { sessionId: string }) {
  const { data, error } = useSessionTeam(sessionId)
  if (error) {
    return (
      <div className="f-team f-team--broken" data-testid="team-bar">
        <span className="f-team__badge">团队</span>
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
          <span className="f-team__badge">团队</span>
          <span className="f-team__objective" title={data.error}>
            团队「{data.missing}」已不存在，本会话按单 agent 运行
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
      <span className="f-team__badge">团队</span>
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
              title={`${m.effective_role}${m.is_lead ? '（队长）' : ''} · ${
                st === 'running' ? '执行中' : st === 'queued' ? '排队中' : '空闲'
              }${m.agent_exists ? '' : ' · 角色目录不存在'}`}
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
