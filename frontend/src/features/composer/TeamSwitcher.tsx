import { describeError } from '@/live/finalize'
import { useTeams } from '@/state/query'
import { useTeamActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 输入区的**团队切换器**（`GET/POST /api/teams`）。
 *
 * # 与角色切换器的关系
 *
 * 角色决定「以什么身份答」；团队决定「谁来答」——选了团队，这个会话的答话人就是**队长**，
 * 它会把工作派给各专家成员。两者是不同类的前置条件，所以并排放在工具栏上段。
 *
 * # 团队是会话级的，而且**一旦开始就不许换**
 *
 * 与角色同一理由：system 是请求的第一个 token，而历史里那些轮次是在**另一个编排**下产生的。
 * 「锁没锁」由后端回答（`locked`，判据是库里的 user 消息）；前端置灰只是体验，拦截在后端 409。
 *
 * # 一个团队都没有时不渲染
 *
 * 空控件会让人以为「功能坏了」；内置团队由启动播种落盘，正常情况下至少有一支。
 */
export function TeamSwitcher({
  sessionId,
  disabled,
}: {
  sessionId?: string | null
  disabled?: boolean
}) {
  const { data, error } = useTeams(sessionId)
  const teamActions = useTeamActions()
  const notifyError = useNotice((s) => s.notifyError)

  if (data === undefined) {
    if (error) {
      return (
        <span className="app__model app__model--empty" title={describeError(error)}>
          团队读取失败
        </span>
      )
    }
    return null
  }
  const teams = data.teams ?? []
  if (teams.length === 0) return null

  const current = data.selected ?? ''
  const locked = data.locked === true
  const blocked = Boolean(disabled) || locked
  const title = locked
    ? '本会话已开始，团队已锁定；换团队请新建会话'
    : '选了团队，这个会话就由队长接管：它把工作派给各专家成员并验收。新会话的默认值；已开始的会话不受影响'

  const active = teams.find((t) => t.id === current)
  const displayText = active === undefined ? '单 agent' : active.id

  const options: PickerOption[] = [
    { value: '', label: '单 agent', hint: '不组队' },
    ...teams.map((t) => ({
      value: t.id,
      label: t.id,
      hint: `${t.members.length} 人 · 队长 ${t.lead}`,
    })),
  ]

  async function commit(next: string) {
    try {
      await teamActions.select(next, sessionId)
    } catch (e) {
      notifyError(`切换团队失败：${describeError(e)}`)
    }
  }

  return (
    <ListPicker
      id="team"
      label="团队"
      value={current}
      options={options}
      displayText={displayText}
      title={title}
      disabled={blocked}
      onChange={(next) => void commit(next)}
    />
  )
}
