import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 输入区的**角色切换器**：一角色一份 Markdown，整份替换 system 的 `role` 段。
 *
 * 它不决定执行模式、不创建协作成员——团队编排已删除。角色只回答「以什么身份答」：
 * 内置默认 `worker`，或 `<数据目录>/Agents/<id>.md` 里的任意一份。
 *
 * # 作用域
 *
 * - 没有打开会话 = 改「新会话的默认值」；
 * - 打开了还没说话的会话 = 可切，立刻落到这个会话；
 * - 已经开始 = 置灰。锁定判据由后端回答（`locked`），真正的拦截也在后端（409）。
 *
 * # 为什么不在前端过滤锁定
 *
 * 前端只展示、不判真假：库里有没有 user 消息只有服务端知道，猜错的两种方向都难看——
 * 把锁住的会话显示成可切，用户点了才吃到 409；把没锁的显示成锁住，用户莫名其妙换不了。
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

  const agents = data.agents ?? []
  const selectable = agents.filter((a) => a.selectable)
  if (selectable.length === 0) return null

  // 本会话以 `session_selected` 为准（后端总在带 session_id 时给）；没有会话时才看全局默认。
  const current =
    sessionId && data.session_selected !== undefined
      ? (data.session_selected ?? 'worker')
      : (data.selected ?? 'worker')
  const locked = data.locked === true
  const blocked = Boolean(disabled) || locked
  const title = locked
    ? '本会话已开始，角色已锁定；换角色请新建会话'
    : sessionId
      ? '本会话的角色；发出第一条消息后锁定'
      : '新会话的默认角色；已开始的会话不受影响'

  const active = agents.find((a) => a.id === current)
  const displayText = active?.name ?? current

  const options: PickerOption[] = selectable.map((a) => ({
    value: a.id,
    label: a.name,
    hint: a.description || undefined,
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
      note={active?.source ? '外部角色' : undefined}
      title={title}
      disabled={blocked}
      onChange={(next) => void commit(next)}
    />
  )
}
