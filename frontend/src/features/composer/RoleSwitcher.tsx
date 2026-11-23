import { describeError } from '@/live/finalize'
import { useModels, useSkills } from '@/state/query'
import { useRoleActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { ListPicker, type PickerOption } from '@/ui'

/**
 * 落盘默认预设的目录名（后端 `models::SEEDED_DEFAULT_ID`）。
 *
 * 为什么前端也要认识它：那个目录是启动时把**内置身份**复制出来的一份副本
 * （`models::seed_default`），与切换器里「默认」那条内置项内容一字不差、名字也一字不差。
 * 两者并排出现时，用户看到的就是两个「默认」——操作者截图里报的正是这个。
 * 后端不能改目录名：它是 `settings.model_preset` / `session_presets` 里的稳定键，
 * 改了等于让所有绑定它的会话失联——所以区分只能在这一层做。
 *
 * 两处必须同步：`crates/app/src/models.rs::SEEDED_DEFAULT_ID`。
 * 那边改了而这里不改，菜单会退化回两个「默认」，而这**不会**让任何测试变红。
 */
const SEEDED_DEFAULT_ID = '默认'

/**
 * 输入区的**角色切换器**（`GET/POST /api/models`）。
 *
 * # 为什么它在输入区而不是只在设置页
 *
 * 角色决定「这句话会得到什么样的回答」——同一个问题在默认执行型角色下会被当成待办，
 * 在轻量角色下才会被当成讨论。它是**每一轮都在起作用**的前置条件，藏进设置页意味着
 * 用户要为一个随时会变的选择开一次弹窗。设置页那份是**功能更全的解释**（正文、技能数），
 * 这里是**随手可切**，两者读同一个接口，不各自维护一份。
 *
 * # 角色是会话级的，而且**一旦开始就不许换**
 *
 * 一个会话从头到尾只能是同一个角色：换角色要换会话。理由不是洁癖——system 是请求的第一个
 * token，而历史里那些轮次是在**另一个身份**下产生的。中途换掉，新角色会继承一段
 * 「不是我说的」对话，且没有任何东西告诉它这件事发生过。
 *
 * 所以：
 * - **没有打开会话**（`sessionId` 为空）= 在改「新会话的默认值」，随时可切；
 * - **打开了还没说话的会话** = 可切，且切换立刻落到这个会话上；
 * - **已经开始（有 user 消息）** = 置灰，`title` 说清「换个角色请新建会话」。
 *
 * 「锁没锁」**由后端回答**（`locked`，判据是库里的 user 消息），本组件不自己算：
 * 算出来的答案在 F5 之后会变，而那时用户已经不能改了。真正的拦截也在后端（409）——
 * 前端置灰只是体验，绕过它只需一次 curl。
 *
 * # 为什么 2026-11 从原生 `<select>` 换成 `ListPicker`
 *
 * 三条都是实测出来的，不是口味：
 *
 * 1. **它曾是整条工具栏里唯一的 19px 可点目标**（原生 select 的行高由 UA 定，
 *    `line-height: normal` + `1px 4px` padding）。而它会置灰——置灰后**第一次点击根本
 *    不生效**，用户只会觉得「点了没反应」。`ListPicker` 的触发按钮带 `u-btn--sm`，
 *    拿到 `min-height: 24px`（WCAG 2.5.8）。
 * 2. **「默认」在少数宽度会尾随换行**：原生 select 的行盒在多行布局 + 中文回退字体下
 *    会把末行基线抬高，屏幕上就是灰块里「默认」下面又单起一行。
 * 3. **设置页能给出的信息（技能数、说明）在输入区看不到**：技能是**叠加层**，
 *    用户不看就永远只能猜「这个角色带了什么」。菜单项末尾直接给技能数，
 *    底部给一行三层摘要——数据来自已有的 `useSkills`，不新增请求。
 *
 * 文案只说角色，**不写「模式」**：本仓 2026-11 做过一次「单系统改造」，
 * 删掉了旧的 mode 轴（残留 `mode` 字段会被 400 拒绝）。这里走的是 `models` 端点，
 * 与那套东西无关，措辞上也不要给它招魂。
 */
export function RoleSwitcher({
  sessionId,
  cwd,
  disabled,
}: {
  /** 当前打开的会话；不传 = 没有会话（改的是新会话的默认值）。 */
  sessionId?: string | null
  /** 工作区根：技能摘要要按它算（`.coder/skills` 那两层只由它决定）。 */
  cwd?: string | null
  disabled?: boolean
}) {
  const { data, error } = useModels(sessionId)
  const roleActions = useRoleActions()
  const notifyError = useNotice((s) => s.notifyError)
  // 技能摘要：**复用已有的查询**（`/` 补全也在读它），不新增端点、不新增往返。
  const { data: skillData } = useSkills(cwd ?? null)

  if (data === undefined) {
    if (error) {
      // 读失败要说出来：一个静默消失的控件会被当成「这功能没有」。
      return (
        <span className="app__model app__model--empty" title={describeError(error)}>
          角色读取失败
        </span>
      )
    }
    // 首帧未到：不占位断言任何事实。
    return null
  }

  // 形状防御：宿主接口版本、代理篡改、旧客户端缓存都可能给出没有 `presets`
  // 的响应。前端不能因为一个可选控件没拿到数组就把整棵输入区抛掉。
  const presets = data.presets ?? []
  if (presets.length === 0) return null

  const current = data.selected ?? ''
  // `locked` 缺失 = 没带 session_id（或后端读库失败）→ 当作未锁定，
  // 真正的拦截仍由后端 409 兜底。不编造成 `true`（那会把所有会话都锁死）。
  const locked = data.locked === true
  const blocked = Boolean(disabled) || locked

  const title = locked
    ? '本会话已开始，角色已锁定；换角色请新建会话'
    : '新会话的默认角色；已开始的会话不受影响（工作区若有 .coder/system.md 则它会盖过这里）'

  const activePreset = presets.find((p) => p.id === current)
  /** 展示名：落盘副本与内置默认同名，光看名字分不出谁是谁（见下面 `options` 的注释）。 */
  const displayText =
    activePreset === undefined
      ? '默认'
      : activePreset.id === SEEDED_DEFAULT_ID
        ? '默认（副本）'
        : activePreset.name

  /**
   * 选项：内置默认 + 每个预设。
   *
   * **`Models/默认/` 这一项要与内置默认区分开**：它是启动时落盘的一份副本
   * （`models::seed_default`），内容与内置常量一字不差，但它是可编辑的、也真的能选。
   * 两者并排出现时都叫「默认」——用户看到的就是两个一模一样的名字
   * （操作者截图里那次就是这么报的）。
   *
   * 后端**没有改掉目录名**（`SEEDED_DEFAULT_ID = "默认"` 是稳定键，改它等于让所有
   * 绑定了它的会话失联），所以区分只能在这一层做：**把「这是副本」说在名字上**。
   * 判据取「id === 落盘副本名」而不是「第一项」——目录顺序来自后端的字节序排序，
   * 不是我们的约定。
   */
  const options: PickerOption[] = [
    { value: '', label: '默认', hint: '内置身份' },
    ...presets.map((p) => ({
      value: p.id,
      label: p.id === SEEDED_DEFAULT_ID ? `${p.name}（可编辑副本）` : p.name,
      /*
        技能数住 `hint`：它是「选之前先知道会得到什么」的唯一线索。
        `skill_count === 0` 时退回 description（同样被 CSS 截到 24ch，全量在 title）。
        不写「0 个技能」——那会把菜单变成一排噪声。
      */
      hint: p.skill_count > 0 ? `${p.skill_count} 个技能` : p.description || undefined,
    })),
  ]

  /**
   * 底部摘要说的是**这个角色此刻真正带来的能力**，不是"这台机器上一共有几个技能"。
   *
   * 三个数各有出处，别混谈：
   * - `presetSkills`：当前选中预设自带的技能（后端 `/api/models` 的 `skill_count`，
   *   即 `Models/<id>/skills/` 下带 `SKILL.md` 的目录数）。选「默认」时为 0；
   * - `projectSkills`：工作区那两层（`.coder/skills` / `.pi/skills`），从**已加载**的
   *   `useSkills` 里按 `layer` 过滤——它已经带着 `cwd` 分桶，不新增请求；
   * - `globalSkills`：全局层，只有它也会被每个角色共用。
   *
   * 为什么不做「合计 N 个」：四层是**叠加 + 同名去重**的，把两个来源的数加起来会在
   * 同名技能上撒谎，而这一行唯一的作用就是让人相信「换个角色会多出什么」。
   */
  const presetSkills = activePreset?.skill_count ?? 0
  const allSkills = skillData?.skills ?? []
  const projectSkills = allSkills.filter(
    (s) => s.layer === 'workspace' || s.layer === 'pi',
  ).length
  const globalSkills = allSkills.filter((s) => s.layer === 'global').length
  const summary =
    skillData === undefined && presetSkills === 0
      ? undefined
      : {
          text: `角色带 ${presetSkills} 个 · 项目 ${projectSkills} 个 · 全局 ${globalSkills} 个`,
          title:
            `本会话可用技能：角色预设自带 ${presetSkills} 个，工作区 ${projectSkills} 个，` +
            `全局 ${globalSkills} 个。四层叠加、同名以角色预设为准；` +
            `输入 / 可调取全部清单，模型靠 use_skill 按需加载正文。`,
        }

  async function commit(next: string) {
    try {
      // 失效在 action 里做（`models` + `prompt` + `skills`）：目录被删时后端会把
      // selected 回落为 null，那件事本地算不出来（同 SessionModelPicker 的理由）。
      await roleActions.select(next, sessionId)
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
      summary={summary}
      displayText={displayText}
      /*
        锁定时**只置灰**并写明原因：三个字「已锁定」挂在紧凑的工具栏上会挤掉相邻元素
        （实测在 901px 处直接顶到换行）。视觉通道由 `--locked` 样式负责，
        说得清「为什么」靠悬停（`ListPicker` 把它挂在 wrapper 上，disabled 按钮的
        `title` 在部分浏览器不显示）。
      */
      title={title}
      disabled={blocked}
      onChange={(next) => void commit(next)}
    />
  )
}
