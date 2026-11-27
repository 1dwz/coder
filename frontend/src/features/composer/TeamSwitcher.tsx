import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 输入区的**协作开关**。
 *
 * 「团队」已经并入角色：选中 `orchestrator` 时，这个会话就由编排者接管——
 * 它派 `worker` 实现、派 `task-acceptance` 独立验收。因此这里只剩一个二选一：
 * **直接执行**（Worker）或 **交给 Orchestrator**。不再有独立可编辑的团队目录。
 *
 * 选中 Orchestrator 与直接切角色走同一个端点（`/api/agents/select`），
 * 真正写入的是会话角色本身——协作标记由后端从角色派生。
 */
export function TeamSwitcher({
  sessionId,
  disabled,
}: {
  sessionId?: string | null
  disabled?: boolean
}) {
  const { data, error } = useAgents(sessionId)
  const actions = useAgentActions()
  const notifyError = useNotice((s) => s.notifyError)

  if (data === undefined) {
    if (error) {
      return (
        <span className="app__model app__model--empty" title={describeError(error)}>
          协作模式读取失败
        </span>
      )
    }
    return null
  }
  const agents = data.agents ?? []
  if (!agents.some((a) => a.id === 'orchestrator')) return null

  const locked = data.locked === true
  const blocked = Boolean(disabled) || locked
  const current = data.session_selected ?? data.selected ?? 'worker'
  const title = locked
    ? '本会话已开始，协作模式已锁定；更换请新建会话'
    : '「直接执行」由 Worker 完成；「编排执行」先分析再计划，Worker 实现、Task-Acceptance 独立验收'

  const options: PickerOption[] = [
    { value: 'worker', label: '直接执行', hint: 'Worker：直接完成并自测' },
    {
      value: 'orchestrator',
      label: '编排执行',
      hint: 'Orchestrator：分析 → 计划 → Worker → 验收',
    },
  ]
  // 当前是外部子代理时如实显示它，避免下拉把人显示成「直接执行」。
  if (!options.some((o) => o.value === current)) {
    const custom = agents.find((a) => a.id === current)
    if (custom) options.unshift({ value: custom.id, label: custom.name, hint: '当前角色' })
  }

  async function commit(next: string) {
    try {
      await actions.select(next, sessionId)
    } catch (e) {
      notifyError(`切换协作模式失败：${describeError(e)}`)
    }
  }

  return (
    <ListPicker
      id="team"
      label="协作"
      value={current}
      options={options}
      displayText={current === 'orchestrator' ? '编排执行' : '直接执行'}
      title={title}
      disabled={blocked}
      onChange={(next) => void commit(next)}
    />
  )
}
