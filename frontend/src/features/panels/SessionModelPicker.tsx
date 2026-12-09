import { useMemo } from 'react'

import type { SessionRow } from '@/api/types'
import { modelOptionLabel } from '@/features/settings/settingsModel'
import { describeError } from '@/live/finalize'
import { useSessionActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useSettings } from '@/state/query'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 输入区工具栏的**会话模型切换**（`POST /api/sessions/:id/model`）。
 *
 * # 为什么需要它
 *
 * 会话级模型指定（`session_models`）在后端早就存在，`POST /api/sessions/:id/model`
 * 也一直可用、`SessionRow.model` 也在下发——但前端最初没有任何入口：想给一个会话换模型，
 * 只能去设置页改 `llm_active`（那是**全局**默认，改一个影响所有会话），
 * 或者直接打 HTTP。这个按钮补的就是那一格。
 *
 * # 三个选择（值域与后端解析链逐条对齐，别再自己发明第四种）
 *
 * | 界面选项 | 提交的值 | 后端效果 |
 * | --- | --- | --- |
 * | 每个已配置的模型 | 模型名 | `session_models[id] = 名`，只影响这一个会话 |
 * | 跟随默认 | `''`（空串） | 清除本会话条目，回退到 `llm_active`（`settings::resolve_model` 的默认层） |
 *
 * `跟随默认` 必须显示**默认值是哪个模型**：只写「跟随默认」时用户无法判断
 * 「现在到底在用什么」——而设置页改 `llm_active` 会让所有「跟随默认」的会话一起变，
 * 这正是最需要提前看见的一层。菜单里那条选项带 `hint`，触发按钮旁也有一行 `.app__model-hint`。
 *
 * # 为什么失效 `sessions` 而不是本地改一份
 *
 * 会话列表是**服务端事实**（`useSessions` 轮询）：本地乐观改一份就会与服务端漂移，
 * 而 `model` 的权威值还受 `resolve_model` 的「失效跳过」影响（指定的模型被删/停用后
 * 实际生效的是下一层）。失效重拉让界面显示的永远是后端解析后的同一份事实。
 *
 * 这里**不显示**「实际生效值」：那需要后端按会话解析 `model_purposes`，而
 * `GET /api/settings` 没有 per-session 版本。硬猜一个「实际在用 X」比不显示更糟
 * ——它会在指定的模型被停用时说错话。
 *
 * # 控件骨架住在 `ui/ListPicker`
 *
 * 键盘可达 / 点外部关闭 / 读屏语义 / 向上展开 / 24px 可点尺寸都在那一份实现里
 * 这里只负责**选项从哪来、选完往哪写**。
 */
export function SessionModelPicker({
  session,
  disabled,
}: {
  session: SessionRow
  /**
   * 只读期间禁用（工作区目录不存在时）。
   *
   * 为什么不禁：模型选择**不改工作区任何东西**，只写一条设置。工作区丢失时禁用它
   * 毫无收益，反而让用户无法把会话切到一个能工作的模型上。
   * 这个参数留给「会话已被删除」这类真正的不可操作态，目前不传。
   */
  disabled?: boolean
}) {
  const { data: settings, error } = useSettings()
  const actions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)

  const models = settings?.llm_models ?? []
  const active = settings?.llm_active ?? ''
  /**
   * 当前选中项。
   *
   * `session.model` 为 `null`/缺省 = **本会话没有显式指定** → `''`（跟随默认）。
   * 不要把它直接当作「没有值就显示第一个模型」：那会让「跟随默认」的会话看起来
   * 像被显式绑到了某个模型上，而改全局默认时它又静默跟着变。
   */
  const current = session.model ?? ''

  /**
   * 选项：跟随默认 + 每个已配置模型。
   *
   * **已失效的会话指定必须仍然可选/可见**：`session.model` 指向一个已被删除或改名的模型时，
   * 后端 `resolve_model` 会**跳过它**继续走默认层（会话仍能工作），但菜单若没有这一项，
   * 用户就不知道自己以为在用的模型其实早就不生效了。这里补一条 `aria-disabled` 的说明项
   * 把真相写出来。
   */
  const options = useMemo<PickerOption[]>(() => {
    // 可用性判据：**Base URL 非空**（后端 `ModelCfg::is_usable` 的唯一判据）。
    // 前端拿到的 `LlmModel` 没有 `is_usable` 字段，所以看 `base_url`——两处口径必须一致，
    // 否则会出现「界面允许选、后端解析时跳过它」。
    const usable = (baseUrl: string) => baseUrl.trim().length > 0
    // 菜单项一律带端点：显示名允许相近，不同端点上还可能存在同一个上游 id 的两条
    // 配置；只写名字时用户无法判断「这一项打的是哪个网关」（实测 3099 与 3002 两条
    // `deepseek-v4.1-flash`，菜单里看起来完全一样）。触发按钮与旁边那格仍只写名字：
    // 名字在保存时已保证唯一，且那两处空间只够一行，加端点反而会截断。
    const list: PickerOption[] = models.map((m) => ({
      value: m.name,
      label: usable(m.base_url) ? modelOptionLabel(m) : `${m.name}（Base URL 为空，不可用）`,
      disabled: !usable(m.base_url),
    }))
    if (current && !list.some((o) => o.value === current)) {
      list.unshift({
        value: current,
        label: `${current}（已失效，实际用默认）`,
        disabled: true,
      })
    }
    return [
      { value: '', label: '跟随默认', hint: active ? `默认：${active}` : undefined },
      ...list,
    ]
  }, [models, active, current])

  const stale = Boolean(current) && !models.some((m) => m.name === current)
  const displayText = current ? (stale ? `${current}（已失效）` : current) : '跟随默认'

  async function commit(next: string) {
    try {
      await actions.setModel(session.id, next)
    } catch (e) {
      // 失败必须可见：否则用户以为切了，下一轮请求仍在用旧模型。
      // 文案要求可执行：说清是哪个会话、哪一步失败。
      notifyError(`切换会话模型失败：${e instanceof Error ? e.message : String(e)}`)
    }
  }

  /**
   * 「读不到」必须与「一个都没配」分开说。
   *
   * `settings?.llm_models ?? []` 会把**还没读到 / 读取失败**折叠成空数组，于是冷启动
   * 头几帧（以及 `/api/settings` 整轮 retry 后失败时）工具栏会断言「未配置模型」——
   * 用户据此去设置页重配，而事实只是这次读数没到。本仓的纪律是「读不到 ≠ 0」：
   * 0 的含义是「确实没有」，与「不知道」正相反（同 Panels.tsx 的三条纪律）。
   *
   * 顺序有意为之：只有**确实拿到了 data** 时才可能说「未配置模型」。
   * `error && settings` 的情况（拿到过数据、后台重取失败）仍照常渲染选择器：
   * 那手上的是一份真读数，退回一句错误文案反而把可用控件拿走了。
   */
  if (settings === undefined) {
    if (error) {
      // 文案走 `describeError` 而非写死「后端不可达」：口令门 401 与真正连不上
      // 是两种故障，用户该做的事不同（与 Panels.tsx 同一处置）。
      return (
        <span className="app__model app__model--empty" title={describeError(error)}>
          模型读数读取失败
        </span>
      )
    }
    // 首帧读数未到：不占位说任何事实，只说「还在读」。
    return <span className="app__model app__model--empty">读取中…</span>
  }

  if (models.length === 0) {
    // 一个模型都没配：不给一个空菜单（点了没有任何选项 = 看起来像坏了）。
    // 给一句指路，并说明去哪儿配——与设置页「模型」分区的叫法一致。
    return (
      <span className="app__model app__model--empty" title="尚未配置任何模型">
        未配置模型
      </span>
    )
  }

  const title = stale
    ? `指定的模型 ${current} 已不在模型列表中，实际会回退到默认（${active || '未设置'}）`
    : current
      ? `本会话固定用 ${current}（只影响这个会话）`
      : `跟随默认模型${active ? `：${active}` : ''}`

  return (
    <ListPicker
      id="session-model"
      label="会话模型"
      value={current}
      options={options}
      displayText={displayText}
      triggerModifier={stale ? 'app__model-select--stale' : undefined}
      title={title}
      /*
        「跟随默认」时把实际生效的模型名显示在**旁边**（而不是塞进选项）：
        设置页改 `llm_active` 会让所有「跟随默认」的会话一起变，这一层必须提前看得见。
        固定用某个模型时不显示——那时按钮自己已经写着它是谁。

        这一格必须**完整可读**：它的全部价值是让人确认「现在到底在用什么」，
        实测 `16ch`（103px）装不下 `deepseek-v4.1-flash`（122.5px），
        等宽字体下省略号落点会把名字截成两个怪字符。
      */
      note={!current && active ? active : undefined}
      disabled={disabled}
      onChange={(next) => void commit(next)}
    />
  )
}
