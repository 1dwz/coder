import { useState } from 'react'

import type { Settings } from '@/api/types'
import { useSessionActions, useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { themeBadgeLabel, useThemeControl } from '@/app/themeControl'
import { UI_SCALES, type ToolDensity } from '@/app/theme'
import { CUE, playCue, readSoundEnabled, unlockAudio, writeSoundEnabled } from '@/app/sound'
import { Button, Field, Row } from '@/ui'
import { Grid, KV, LoadError, Loading, NumField, RANGES, Section, SelectField, Toggle, errText } from '@/features/settings/ui'
import { loginUrl, pickQrUrl } from '@/state/lanLink'
import { isImeComposing } from '@/text/keyboard'
import { copyText } from '@/text/clipboard'
import { useSaveWithNotice } from '@/features/settings/saveNotice'
import { GOAL_TURNS_CHOICES, settingsTabInfo } from '@/features/settings/settingsModel'
import { QrCode } from '@/features/settings/QrCode'

/**
 * 「通用」分区：提问超时、技能目录、局域网访问、外观与提醒。
 *
 * 为什么这几项归一处：它们都是「一次设置、全局生效」的行为参数，
 * 而模型/扩展/集成三个分区都是**按条目**配置的东西（某个模型、某个类型、某个 server）。
 * 混在一起时用户会分不清「这个开关对谁生效」。
 *
 * 落盘时机（每一项都注明了，因为它决定「关掉弹窗会不会丢」）：
 * - 数字：失焦 / Enter 落盘（每敲一位都 PUT 会造出一串无意义写入）；
 * - 开关 / 下拉：操作即落盘（不能等失焦——那种用户以为已生效的中间态最危险）；
 * - 技能目录：输入框失焦落盘。
 */
export function GeneralSection({
  settings,
  isLoading,
  error,
  refetch,
}: {
  settings: Settings | undefined
  isLoading: boolean
  error: unknown
  refetch: () => void
}) {
  if (isLoading) return <Loading what="设置" />
  if (error || !settings) {
    return <LoadError what="设置" error={errText(error)} onRetry={refetch} />
  }
  return (
    <>
      <AppearanceSection />
      <SoundSection />
      <AskSection settings={settings} />
      <GoalSection settings={settings} />
      <SkillsDirSection settings={settings} />
      <LanSection settings={settings} />
    </>
  )
}


/**
 * 「外观」分区：主题、界面缩放与字号——**这几项在界面上唯一的修改入口**。
 *
 * # 为什么只能有一处
 *
 * 2026-11 之前顶栏另有一个 `<select aria-label="主题">` 作「快捷切换」。两个入口看似方便，
 * 实际是两个受控组件读同一份 `localStorage`：一旦值不同源，用户会看到「顶栏深色、
 * 设置页浅色」而无法判断哪个是真的。操作者遂要求把主题收进设置页——顶栏那个已删除，
 * 新增主题入口前先读 `App.tsx` 顶栏那段注释（那里记着当时的宽度实测）。
 *
 * 这几个读数都是**跨会话的本地偏好**（住 `localStorage` + `<html data-theme>` /
 * `--font-scale` / `documentElement.style.zoom`），而不是服务端设置——所以它们**不走**
 * `PUT /api/settings`，也与 `SettingsPatch` 契约无关（`gates/settingsContract.test.mjs`
 * 比对的是可写字段集，本组不参与）。**别顺手把 `coder.uiScale` 加进 `SettingsPatch`**：
 * 后端 `deny_unknown_fields`，多一个键就是 422，而这条偏好本来就只属于这台机器的这块屏。
 *
 * # 字号这条曾经是死链路（2026-11）
 *
 * `theme.ts` 里 `readFontScale` / `writeFontScale` / `applyFontScale` 三个函数、
 * `main.tsx` 的启动应用、`index.html` 的防闪内联脚本、以及那条真浏览器验收用例
 * **全部早就存在**，唯独**没有任何 UI 能改它**（`writeFontScale` 全仓调用点为 0）。
 * 于是那条验收一直找不到 `#set-font`——功能在需求上存在、在代码里齐备、在界面上不存在。
 *
 * 现在滑块就在这里，`id="set-font"` 是自动化定位用的稳定锚点（改 id 要同步改引用它的用例）。
 * `#set-theme` 同理：它是主题在自动化里的唯一稳定定位（用例 `Settings.test.tsx`
 * 与 `App.test.tsx` 的反向断言都靠它区分「设置页里的那个」与「曾经在顶栏的那个」）。
 *
 * # 界面缩放（`#set-zoom`，2026-12）
 *
 * 操作者报「1920 屏上原始字号完全看不清」。字号令牌已整条上调一档，但那只是**基准**：
 * 每个人的屏距与视力不同，所以再给一档 100/110/125/150% 的整体缩放（缺省 110%）。
 * 它乘的是 `documentElement.style.zoom`，与「正文字号」是两件事，理由写在
 * `theme.ts::UI_SCALES` 的注释里（一句话：`--font-scale` 只动继承链上的文字，
 * 动不了写了 `var(--fs-*)` 的界面部件）。
 */
function AppearanceSection() {
  const { theme, setTheme, resolved, fontScale, setFontScale, density, setToolDensity, uiScale, setUiScale } = useThemeControl()
  /*
   * 下拉选项从 `UI_SCALES` 生成（单一来源），**并在当前值不在档位里时把它补上去**：
   * 存储里可能是 devtools 写进去的 1.15，四档下拉遇到它会把选中项显示成空白——
   * 界面于是「看起来没设置缩放」，而实际已经缩了。补一条真实档位比静默回退诚实。
   */
  const zoomOptions = UI_SCALES.map((s) => ({ value: String(s), label: `${Math.round(s * 100)}%` }))
  if (!zoomOptions.some((o) => o.value === String(uiScale))) {
    zoomOptions.push({ value: String(uiScale), label: `${Math.round(uiScale * 100)}%` })
    zoomOptions.sort((a, b) => Number(a.value) - Number(b.value))
  }
  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="外观"
      desc="主题、界面缩放与字号。这几项都只存在本机浏览器（localStorage），不写服务端设置。"
    >
      <SelectField
        id="set-theme"
        label="主题"
        value={theme}
        options={[
          { value: 'system', label: '跟随系统' },
          { value: 'dark', label: '深色' },
          { value: 'light', label: '浅色' },
          { value: 'paper', label: '护眼' },
        ]}
        onChange={(v) => setTheme(v)}
        hint={
          theme === 'system'
            ? `跟随系统：当前实际是${themeBadgeLabel(resolved)}。`
            : `固定为${themeBadgeLabel(resolved)}，不随系统变化。`
        }
      />
      {/*
        界面缩放：**整块界面**等比放大（缩放 `documentElement` 的 zoom），与下面的
        「正文字号」不是一件事——后者只乘 `--font-scale`，只有继承链上的文字跟着变。
        档位离散（100/110/125/150%）：zoom 会把可用逻辑宽度按倍数缩小，任意值会让
        窄窗口直接挤出一栏，离散档位才能保证「每一档在 1440 / 1920 上都不溢出」。
      */}
      <SelectField
        id="set-zoom"
        label="界面缩放"
        value={String(uiScale)}
        options={zoomOptions}
        onChange={(v) => setUiScale(Number(v))}
        hint={
          '整块界面等比放大（字号、内边距、按钮、弹窗一起）。缺省 110%——100% 在 1440/1920 上偏小。' +
          '想让正文再大一点用它下面的「正文字号」，那档只放大文字不动布局。'
        }
      />
      {/*
        字号用原生 `range`：0.9–1.3 是一条连续档，用数字框反而要用户猜步长。
        `step=0.05` 与 `applyFontScale` 的两位小数精度对齐；读数写在右侧
        （原生 `range` 不显示当前值，否则用户只能靠看正文猜）。
      */}
      <Field
        label="正文字号"
        id="set-font"
        hint="只放大正文字号（含聊天气泡与工具行）；界面其余部分走固定字号令牌，不跟着变——要整体放大请用上面的「界面缩放」。"
        aside={<span className="f-set__dim">{Math.round(fontScale * 100)}%</span>}
        control={
          <input
            className="u-input f-set__range"
            type="range"
            id="set-font"
            min={0.9}
            max={1.3}
            step={0.05}
            value={fontScale}
            onChange={(e) => setFontScale(Number(e.target.value))}
          />
        }
      />
      {/*
        工具行密度：`--tool-density` 一变，`styles/feature/thread.css` 里 `[data-tool-density]`
        那三档就生效。只改行距与字号、**不改列宽**——列宽一旦随密度变，
        不同档的读数起点会落在不同位置（与主题无关，是另一回事）。
      */}
      <SelectField
        id="set-density"
        label="工具行密度"
        value={density}
        options={[
          { value: 'comfortable', label: '舒适（默认）' },
          { value: 'compact', label: '紧凑（一屏看更多）' },
          { value: 'loose', label: '宽松（行更好读）' },
        ]}
        onChange={(v) => setToolDensity(v as ToolDensity)}
        hint="只影响对话流里工具行的行距与字号，不改列宽（列宽钉死才能让读数上下对齐）。"
      />
    </Section>
  )
}

/**
 * 提示音：本机偏好（localStorage），不写服务端设置。
 *
 * 与桌面通知是**独立开关**（后者默认关、要授权、只在前台之外发）；这里默认开、
 * 无需授权、任何终态都响。默认关等于没做——「跑完能听见」正是它存在的理由。
 */
function SoundSection() {
  const [on, setOn] = useState(readSoundEnabled)
  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="提示音"
      desc="任务结束与模型提问时发出提示音。只存在本机浏览器（localStorage），不写服务端设置。"
    >
      <Toggle
        id="set-sound"
        label="任务完成与需要作答时发出提示音"
        hint="默认开启，不需要浏览器授权。若从未在本页点击或按键，浏览器会拦截声音；首次交互后即可听到。"
        checked={on}
        onChange={(v) => {
          setOn(v)
          writeSoundEnabled(v)
        }}
      />
      {/*
        试听与「发送测试通知」同理：收尾音要等任务结束才响，用户无法当场确认音量/静音键。
        点击本身是用户手势，顺带把两个 cue 都解锁（按元素解锁，见 `sound.ts::unlockAudio`）。
        开关关闭时不显示——此时按钮点了也只会被 `playCue` 拒绝，摆出来是误导。
      */}
      {on ? (
        <Row>
          <Button
            size="sm"
            tone="ghost"
            id="set-sound-test"
            onClick={() => {
              unlockAudio()
              playCue(CUE.DONE, { enabled: true })
            }}
          >
            试听
          </Button>
          <span className="f-set__hint">
            点一下即可确认音量与音频解锁；首次点击会同时给提问音解锁。
          </span>
        </Row>
      ) : null}
    </Section>
  )
}

const ASK_TIMEOUT_OPTIONS = RANGES.askTimeout
const GOAL_BUDGET_OPTIONS = RANGES.goalBudget
/** 来自 `settingsModel.ts::GOAL_TURNS_CHOICES`（与后端 `goal::MAX_TURNS_CHOICES` 同表）。 */
const GOAL_TURNS_OPTIONS = GOAL_TURNS_CHOICES.map((n) => ({
  value: String(n),
  label: n === -1 ? '不限' : n === 20 ? '20 轮（默认）' : `${n} 轮`,
}))

function AskSection({ settings }: { settings: Settings }) {
  const save = useSaveWithNotice()
  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="提问"
      desc="ask_user_question 的等待上限。"
    >
      {/* 单字段**不套 2 列栅格**：只有一个子项时它只占半宽（实测 565/1146），
          与同一页里整宽的「程序路径」并排看就是「这一行怎么短了一截」。
          真机探针 `ui-polish-check` 的「同一行两个字段 y 相同、x 不同」就是
          被这一处触发的——它找的是**有内容的**双列行，而这里只有一列。 */}
      <Grid cols={1}>
        <NumField
          id="set-ask-timeout"
          label="普通对话：提问超时"
          suffix="秒"
          range={ASK_TIMEOUT_OPTIONS}
          value={settings.ask_timeout_secs}
          hint={`无人作答的提问最多等多久（范围 ${ASK_TIMEOUT_OPTIONS.min}–${ASK_TIMEOUT_OPTIONS.max}）。超时即作废本次提问，由模型按自己的判断继续。`}
          onCommit={(v) => save({ ask_timeout_secs: v }, '普通提问超时')}
        />
      </Grid>
    </Section>
  )
}

/**
 * `/goal` 持久目标：总开关 + 默认轮次上限 + 单目标 token 预算上限。
 *
 * 总开关是本仓的宿主设置（Qoder 没有「关闭 Goal 系统」这一项）：缺省开启，没有目标时
 * 它不产生任何行为，只有用户显式 `/goal` 之后才会自动续跑。
 * 轮次上限对齐 Qoder `chatSession.goalMaxTurns`：新建目标 / `/goal` 未给 `--turns` 时用它；
 * 不会重算已有目标（已有目标靠 `/goal resume` 续轮）。
 * 预算上限是**工具新建目标时的默认预算**，也是模型自带预算的硬上限（后端 `goal::validate_budget`）。
 */
function GoalSection({ settings }: { settings: Settings }) {
  const save = useSaveWithNotice()
  const on = settings.goal_enabled !== false
  // Qoder `$fe` 的可选值；`-1` = 不限。
  const maxTurns = String(settings.goal_max_turns ?? 20)
  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="持久目标（/goal）"
      desc="给会话一个持久目标：每轮结束后若目标仍未完成，宿主自动开下一轮，直到完成、暂停、预算耗尽或出错。"
    >
      <Toggle
        id="set-goal-enabled"
        label="启用 /goal 持久目标"
        hint="开启后模型才会看到 get_goal / create_goal / update_goal 三个工具。默认开启；没有设过目标的会话完全不受影响。"
        checked={on}
        onChange={(v) => void save({ goal_enabled: v }, '持久目标')}
      />
      {/* 同上：单字段不占半宽 */}
      <Grid cols={1}>
        <SelectField
          id="set-goal-max-turns"
          label="默认轮次上限"
          value={maxTurns}
          options={GOAL_TURNS_OPTIONS}
          onChange={(v) => void save({ goal_max_turns: Number(v) }, '目标轮次上限')}
          hint="新建目标、或 /goal 未写 --turns 时使用。用满后目标自动暂停（Qoder safety_limit），只有 /goal resume 能续轮；已有目标不会被这条设置重算。"
        />
        <NumField
          id="set-goal-budget"
          label="单个目标的 token 预算上限"
          suffix="tokens"
          range={GOAL_BUDGET_OPTIONS}
          value={settings.goal_max_token_budget ?? 0}
          hint="0 = 不设上限。设置后：模型新建目标未显式给预算时默认用它；任何超过它的预算都会被拒绝。"
          onCommit={(v) => save({ goal_max_token_budget: v }, '目标预算上限')}
        />
      </Grid>
      <p className="f-set__hint">
        预算按「输入 - 缓存读 + 输出」计（缓存写仍计入）。耗尽后目标停在「预算用尽」，
        不会继续烧 token；在目标条上提高预算或清除目标即可。
      </p>
    </Section>
  )
}

function SkillsDirSection({ settings }: { settings: Settings }) {
  const save = useSaveWithNotice()
  const sessions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [text, setText] = useState(settings.skills_dir)
  const current = settings.skills_dir
  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="全局技能目录"
      desc="这里设的是**全局**技能目录（SKILL.md）。各工作区自己的 .coder/skills 不受它影响，且优先于它。留空使用默认（数据目录下的 skills）。"
    >
      <Field
        label="目录"
        id="set-skills-dir"
        hint="改完立即生效：下一次会话的首轮上下文会按新目录列出技能清单。工作区内的技能优先于这里。"
        aside={
          /*
            浏览按钮：这个字段要的是**绝对路径**，而人几乎不会手打一个
            `C:\Users\…\AppData\Roaming\coder\skills`。后端已有 `/api/pick-workspace`
            （拉起原生文件夹对话框，取消时返回 null），直接复用它——
            不新增端点，也不在前端造一棵目录树（那要与权限、盘符、UNC 全部对齐）。
          */
          <Button
            size="sm"
            tone="ghost"
            title="打开系统文件夹选择框"
            onClick={async () => {
              try {
                const picked = await sessions.pickWorkspace()
                if (!picked) return // 取消不是错误
                setText(picked)
                await save({ skills_dir: picked.trim() }, '技能目录')
              } catch (e) {
                notifyError(e, '选择目录失败')
              }
            }}
          >
            浏览…
          </Button>
        }
        control={
          <input
            className="u-input"
            id="set-skills-dir"
            value={text}
            placeholder={current || '（使用默认目录）'}
            onChange={(e) => setText(e.target.value)}
            onBlur={() => {
              if (text === current) return
              void save({ skills_dir: text.trim() }, '技能目录')
            }}
            onKeyDown={(e) => {
              // 输入法组字期间不接管：路径里可能有中文目录名，Enter 是「上屏候选词」。
              // 不拦就会当场落盘一个半截路径（技能目录会直接去扫它）。
              if (isImeComposing(e)) return
              if (e.key === 'Enter') (e.target as HTMLInputElement).blur()
            }}
          />
        }
      />
       <Row>
        <Button size="sm" tone="ghost" onClick={() => setText(current)} disabled={text === current}>
          还原
        </Button>
        <span className="f-set__hint">实际生效：{current || '（默认目录）'}</span>
      </Row>   </Section>
  )
}

/**
 * 局域网访问：开关 + 地址 + 口令 + 轮换 + 扫码。
 *
 * 口令回显是**有意的**（后端注释里已说明：能读到这个响应说明已通过鉴权，
 * 而设置页需要把它显示出来才能复制给其它设备）。轮换会让其它设备下线——
 * 文案必须写清，否则用户换完口令会以为「怎么手机又打不开了」。
 *
 * 二维码在这里是**唯一的免手输入口**：口令是 32 位十六进制，在手机键盘上敲一遍
 * 几乎必错，而「复制到手机」在这个场景里没有通道（不是同一台设备）。
 */
function LanSection({ settings }: { settings: Settings }) {
  const actions = useSettingsActions()
  const save = useSaveWithNotice()
  const notify = useNotice((s) => s.notify)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const notifyError = useNotice((s) => s.notifyError)
  const [rotating, setRotating] = useState(false)
  const [copied, setCopied] = useState(false)
  /**
   * 二维码用哪个候选地址。
   *
   * 存的是**用户选过的那个字符串**而不是下标：候选来自后端每次枚举网卡（拔网线 /
   * 换 DHCP 地址都会变），下标会在候选顺序变化时静默指向另一个地址。`pickQrUrl`
   * 负责「选过的那个已经不在候选里 → 回落第一个」。
   */
  const [qrUrl, setQrUrl] = useState('')
  const urls = settings.lan_urls
  const target = pickQrUrl(urls, qrUrl)
  const qrText = loginUrl(target, settings.lan_token)

  const rotate = async () => {
    setRotating(true)
    try {
      const r = await actions.rotateLanToken()
      await save({}, '局域网口令')
      notifyInfo('口令已轮换：其它设备需用新口令重新登录')
      // 走 `copyText` 而不是裸 `navigator.clipboard`：局域网场景下用户往往正是用
      // `http://<ip>:端口` 访问——那是**非安全上下文**，`navigator.clipboard` 整个不存在，
      // 裸调用只会跳进 catch 并告诉用户「浏览器不允许自动复制」（而它明明可以）。
      if (await copyText(r.token)) {
        setCopied(true)
        setTimeout(() => setCopied(false), 2000)
      } else {
        // 两条路都失败（非安全上下文 + `execCommand` 被拒）不是错误：口令已显示在页面上
        notify('口令已轮换。浏览器不允许自动复制，请手动选中复制新口令。')
      }
    } catch (e) {
      notifyError(e, '口令轮换失败')
    } finally {
      setRotating(false)
    }
  }

  const copy = async () => {
    if (await copyText(settings.lan_token)) {
      setCopied(true)
      setTimeout(() => setCopied(false), 2000)
    } else {
      notify('浏览器不允许自动复制，请手动选中口令复制。')
    }
  }

  return (
    <Section
      ico={settingsTabInfo('general').ico}
      title="局域网访问"
      desc="开启后本服务监听 0.0.0.0，同网段的设备可用下面的地址访问。改动立即生效，无需重启。"
    >
      <Toggle
        id="set-lan"
        label="允许局域网访问"
        hint="关闭时只监听本机回环；开启会同步 Windows 防火墙入站规则。"
        checked={settings.lan_enabled}
        onChange={(v) => void save({ lan_enabled: v }, '局域网访问')}
      />
      {settings.lan_enabled ? (
        <KV
          rows={[
            {
              k: '访问地址',
              v:
                urls.length > 0 ? (
                  <span className="f-panels__mono">{urls.join('  ')}</span>
                ) : (
                  <span className="f-set__dim">没有探测到可用的局域网地址（网卡未连接或没有默认路由）</span>
                ),
            },
            {
              k: '访问口令',
              v: settings.lan_token ? (
                <Row wrap>
                  <code className="f-set__token">{settings.lan_token}</code>
                  <Button size="sm" tone="ghost" onClick={() => void copy()}>
                    {copied ? '已复制' : '复制'}
                  </Button>
                  <Button size="sm" tone="ghost" disabled={rotating} onClick={() => void rotate()}>
                    {rotating ? '轮换中…' : '重新生成'}
                  </Button>
                </Row>
              ) : (
                <span className="f-set__dim">读取不到口令（后端可能还没生成）</span>
              ),
            },
            {
              k: '注意',
              v: (
                <span className="f-set__dim">
                  重新生成口令会让<strong>其它已登录设备</strong>下线（它们的 Cookie 是旧值）；本机不受影响。
                </span>
              ),
            },
          ]}
        />
      ) : null}
      {/*
        扫码区只在「已开局域网 + 探到地址 + 口令就绪」三件事同时成立时出现：
        缺任何一件，二维码指向的地址要么连不上、要么注定登录失败——显示它只会制造
        一次失败尝试，而用户会去怀疑网络。
      */}
      {settings.lan_enabled && urls.length > 0 && settings.lan_token ? (
        <div className="f-set__qr-box">
          <QrCode text={qrText} />
          <div className="f-set__qr-side">
            <span className="f-set__qr-title">手机扫码直接进</span>
            <p className="f-set__hint">
              用手机相机扫这个码。链接里带着访问口令，打开即自动登录并重载页面——不用在手机上敲 32 位十六进制。
            </p>
            {urls.length > 1 ? (
              <div className="f-set__qr-pick">
                <span className="f-set__hint">本机有多个地址，选手机连得上的那个：</span>
                {urls.map((u) => (
                  <Button
                    key={u}
                    size="sm"
                    tone={u === target ? 'primary' : 'ghost'}
                    onClick={() => setQrUrl(u)}
                    aria-pressed={u === target}
                  >
                    {u}
                  </Button>
                ))}
              </div>
            ) : null}
            <p className="f-set__hint">
              二维码等同于口令：<strong>重新生成后旧码立即失效</strong>，之前截的图也一起作废。
              另外它只在下一次打开页面时生效——扫码登录的是新设备，本机这次会话不受影响。
            </p>
          </div>
        </div>
      ) : null}
    </Section>
  )
}
