import { describeError } from '@/live/finalize'
import { useTeamTaskTools } from '@/state/query'

/**
 * 委派卡片第 3 层里**单条工具调用的原文**：参数与结果。
 *
 * # 为什么要单独一个组件
 *
 * 它是唯一会发请求的那一层，而发请求必须**只在用户点开时**发生：整份卡片挂在
 * `useSessionAgents` 的 3 秒轮询上，若把原文一起塞进名册，一位成员 12 条调用就可能
 * 带出几十 KB，八位成员同时跑时轮询本身就成了负担。所以摘要住名册、原文住
 * `GET /api/sessions/:id/team-tasks/:taskId/tools`（后端 `team_task_tool_details`）。
 *
 * **`hook` 不能条件调用**，所以「点开」这件事只能表现成「挂载 / 卸载本组件」——
 * 由父组件 `ToolLine` 控制，本组件不自己判可见性。
 *
 * # 三态必须可区分（`null` / `''` / 非空）
 *
 * 后端给的是**原文**：`null` = 这条还没落库（还在跑，或终态把它收敛掉了），
 * `''` = 落了但内容为空（这次调用没有参数 / 工具没有输出），非空 = 原文。
 * 把三者压成同一个空白是「默认值冒充事实」，用户会以为「这次调用的参数是空的」。
 *
 * 不轮询：这是用户主动发起的一次读取（见 `useTeamTaskTools` 的注释），
 * 确实要新的时按「刷新」按钮。
 */
export function MemberToolDetail({
  sessionId,
  taskId,
  callId,
}: {
  sessionId: string
  taskId: string
  callId: string
}) {
  const { data, error, isFetching, refetch } = useTeamTaskTools(sessionId, taskId, true)

  if (error) {
    return (
      <div className="f-teamv__detail">
        <div className="f-tv__out f-tv__out--err">{describeError(error)}</div>
        <button type="button" className="f-teamv__detail-refresh" onClick={() => void refetch()}>
          重试
        </button>
      </div>
    )
  }
  if (data === undefined) {
    return <div className="f-teamv__detail f-teamv__detail--dim">读取中…</div>
  }

  const call = data.tools.find((t) => t.call_id === callId)
  if (!call) {
    // 服务端没有这一条：不编、也不说成「没有参数」。最可能是该任务的工具流水已被清理。
    return <div className="f-teamv__detail f-teamv__detail--dim">服务端已没有这条调用的记录</div>
  }

  return (
    <div className="f-teamv__detail">
      <div className="f-tv__label">
        参数
        <button
          type="button"
          className="f-teamv__detail-refresh"
          disabled={isFetching}
          onClick={() => void refetch()}
          title="重新取一次这条调用的原文"
        >
          {isFetching ? '刷新中…' : '刷新'}
        </button>
      </div>
      <Field value={call.args} empty="这次调用没有参数" />
      <div className="f-tv__label">结果</div>
      <Field value={call.result} empty="工具没有输出（空结果）" />
    </div>
  )
}

/**
 * 一段原文的三态渲染。
 *
 * `undefined` 与 `null` 同档：都是「服务端还没给出这条事实」。旧客户端缓存里可能缺字段，
 * 那种情况同样不该被当成「空内容」。
 */
function Field({ value, empty }: { value: string | null | undefined; empty: string }) {
  if (value === null || value === undefined) {
    return <div className="f-tv__out f-teamv__detail--dim">这次调用还没落库</div>
  }
  if (value === '') {
    return <div className="f-tv__out f-teamv__detail--dim">{empty}</div>
  }
  return <pre className="f-teamv__detail-raw">{value}</pre>
}
