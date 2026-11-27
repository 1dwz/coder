import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 输入区的**角色切换器**（`GET/POST /api/agents`）。
 *
 * 角色决定「以什么身份答」：
 * - `worker`：通用执行者，新会话默认；
 * - `orchestrator`：先分析再计划，派 Worker 实现、Task-Acceptance 独立验收；
 * - `task-acceptance` 不出现在这里（`selectable: false`），只能由 Orchestrator 委派。
 *
 * 外部子代理由 `<数据目录>/Agents/*.md` 提供；`agent-option: false` 的同样只做子代理。
 *
 * # 角色是会话级的，而且一旦开始就不许换
 *
 * system 是请求的第一个 token，历史里那些轮次是在另一个身份下产生的。所以：
 * - 没有打开会话 = 改「新会话的默认值」；
 * - 打开了还没说话的会话 = 可切，且立刻落到这个会话；
 * - 已经开始 = 置灰。锁定判据由后端回答（`locked`），真正的拦截也在后端（409）。
 */
export function RoleSwitcher({
  sessionId,
  disabled,
}: {
  sessionId?: string | null
  disabled?: boolean
}) {
  const { data, error } = useAgents(sessionId)
  const agentActions = useAgentActions()
  const notifyError = useNotice((s) => s.notifyError)

  if (data === undefined) {
    if (error) {
      return (
        <span className="app__model app__model--empty" title={describeError(error)}>
          角色读取失败
        </span>
      )
    }
    return null
  }

  // 形状防御：旧客户端缓存或代理篡改可能缺字段，不能因此抛掉整棵输入区。
  const agents = data.agents ?? []
  const selectable = agents.filter((a) => a.selectable)
  if (selectable.length === 0) return null

  // 本会话实际角色以 `session_selected` 为准：它在会话信封里**总在**（没有绑定时是 `null`，
  // 表示后端算不出本会话的角色），不能用 `?? data.selected` 回落全局默认——那样新建会话
  // 一旦钉住角色、全局默认之后又被改过，下拉就会显示全局值而实际跑的是绑定值。
  // 没有会话（`sessionId` 为空）时才展示全局默认。
  const current =
    sessionId && data.session_selected !== undefined
      ? (data.session_selected ?? 'worker')
      : (data.selected ?? 'worker')
  const locked = data.locked === true
  const blocked = Boolean(disabled) || locked
  const title = locked
    ? '本会话已开始，角色已锁定；换角色请新建会话'
    : '新会话的默认角色；已开始的会话不受影响'

  const active = agents.find((a) => a.id === current)
  const displayText = active?.name ?? current

  const options: PickerOption[] = selectable.map((a) => ({
    value: a.id,
    label: a.name,
    hint: a.when_use || a.description || undefined,
  }))

  async function commit(next: string) {
    try {
      await agentActions.select(next, sessionId)
    } catch (e) {
      notifyError(`切换角色失败：${describeError(e)}`)
    }
  }

  return (
    <ListPicker
      id="role"
      label="角色"
      value={current}
      options={options}
      displayText={displayText}
      title={title}
      disabled={blocked}
      onChange={(next) => void commit(next)}
    />
  )
}
