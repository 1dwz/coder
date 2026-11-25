import { useEffect, useState } from 'react'

import type { NotifyHealth, Settings } from '@/api/types'
import { describeError } from '@/live/finalize'
import { useNotifyActions, useSessionActions, useSettingsActions, useShellFocus } from '@/state/actions'
import { NOTICE_KIND } from '@/state/notice'
import { useNotice } from '@/state/notify'
import { themeBadgeLabel, useThemeControl } from '@/app/themeControl'
import type { ToolDensity } from '@/app/theme'
import { sendTestNotification, shellFocusMessage } from '@/app/notify'
import { CUE, playCue, readSoundEnabled, unlockAudio, writeSoundEnabled } from '@/app/sound'
import { Button, Field, Row } from '@/ui'
import { Grid, KV, LoadError, Loading, NumField, RANGES, Section, SelectField, Toggle, errText } from '@/features/settings/ui'
import { loginUrl, pickQrUrl } from '@/state/lanLink'
import { isImeComposing } from '@/text/keyboard'
import { useSaveWithNotice } from '@/features/settings/saveNotice'
import { GOAL_TURNS_CHOICES } from '@/features/settings/settingsModel'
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
      <NotifySection />
      <ShellPathSection settings={settings} />
      <AskSection settings={settings} />
      <GoalSection settings={settings} />
      <SkillsDirSection settings={settings} />
      <LanSection settings={settings} />
    </>
  )
}


/**
 * 「外观」分区：主题与字号——**这两项在界面上唯一的修改入口**。
 *
 * # 为什么只能有一处
 *
 * 2026-11 之前顶栏另有一个 `<select aria-label="主题">` 作「快捷切换」。两个入口看似方便，
 * 实际是两个受控组件读同一份 `localStorage`：一旦值不同源，用户会看到「顶栏深色、
 * 设置页浅色」而无法判断哪个是真的。操作者遂要求把主题收进设置页——顶栏那个已删除，
 * 新增主题入口前先读 `App.tsx` 顶栏那段注释（那里记着当时的宽度实测）。
 *
 * 这两个读数都是**跨会话的本地偏好**（住 `localStorage` + `<html data-theme>` /
 * `--font-scale`），而不是服务端设置——所以它们**不走** `PUT /api/settings`，也与
 * `SettingsPatch` 契约无关（`gates/settingsContract.test.mjs` 比对的是可写字段集，本组不参与）。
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
 */
function AppearanceSection() {
  const { theme, setTheme, resolved, fontScale, setFontScale, density, setToolDensity } = useThemeControl()
  return (
    <Section
      title="外观"
      desc="主题与正文字号。这两项只存在本机浏览器（localStorage），不写服务端设置。"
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
        字号用原生 `range`：0.9–1.3 是一条连续档，用数字框反而要用户猜步长。
        `step=0.05` 与 `applyFontScale` 的两位小数精度对齐；读数写在右侧
        （原生 `range` 不显示当前值，否则用户只能靠看正文猜）。
      */}
      <Field
        label="正文字号"
        id="set-font"
        hint="只放大正文字号（含聊天气泡与工具行）；界面其余部分走固定字号令牌，不跟着变。"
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
        工具行密度：`--tool-density` 一变，`features.css` 里 `[data-tool-density]`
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

/**
 * 桌面通知（**Windows 原生 Toast**）。
 *
 * 发通知的是**服务端**（`crates/app/src/toast.rs`），不是网页：网页的 `Notification` API
 * 在 WebView2（Pake 桌面壳）里不可靠，而且点击回调拉不起另一个应用的窗口；人切走时
 * 页面还可能被节流或挂起。所以开关也住在服务端（settings 表），这个分区只是它的界面。
 *
 * 与提示音**默认值相反**：这里默认关。发系统通知会打断人，不该在用户没同意时就开始弹。
 *
 * 只覆盖「人不在前台」的收尾：前台跑完不弹通知（`foreground` 随信号交给服务端）。
 */
function NotifySection() {
  // 开关的权威值在服务端：先读一次，写的时候以返回值覆盖本地（不乐观改）。
  const [state, setState] = useState<NotifyHealth | null>(null)
  const [test, setTest] = useState<'idle' | 'busy' | 'sent' | 'failed'>('idle')
  // 带回桌面端的按钮：结局是服务端的事实（focused / launched / missing …），
  // 本地只记「按钮是否在跑」，不自己编一个乐观成功。
  const [shellBusy, setShellBusy] = useState(false)
  const notify = useNotice((s) => s.notify)
  const notifyError = useNotice((s) => s.notifyError)
  const shell = useShellFocus()
  const actions = useNotifyActions()

  useEffect(() => {
    let alive = true
    // 包一层 `Promise.resolve()`：`load()` 的实现（及其替身）不保证总是返回 Promise，
    // 而这里必须同时容忍「真实 api」与「测试替身返回 undefined/同步值」两种情况。
    void Promise.resolve()
      .then(() => actions.load())
      .then((v) => {
        if (alive) setState(v ?? null)
      })
      .catch(() => {
        // 读不到就保持 null：界面显示「读取中/不可用」，绝不假装「已关闭」
      })
    return () => {
      alive = false
    }
  }, [actions])

  const on = state?.enabled === true
  const supported = state?.supported !== false
  return (
    <Section
      title="桌面通知"
      desc="你不在前台时，任务结束或模型提问会发一条 Windows 原生通知；点它会切到对应会话，
      并把桌面端窗口带回前台——没开就拉起它。开关存在服务端（发通知的是服务端）。"
    >
      <Toggle
        id="set-notify-desktop"
        label="任务在后台结束或需要作答时发送系统通知"
        hint={
          state === null
            ? '正在读取服务端设置…'
            : supported
              ? '默认关闭。发的是 Windows 原生通知（来源显示为 Windows PowerShell：本程序没有注册自己的通知身份）。'
              : '本平台不支持系统通知（仅 Windows）。'
        }
        checked={on}
        disabled={state === null || !supported}
        onChange={(v) => {
          // 写失败要如实回滚显示：乐观改会让用户以为开了，而服务端其实没开
          void actions
            .save(v)
            .then((next) => setState(next))
            .catch((e: unknown) => {
              notifyError(e, '保存通知开关失败')
              void actions.load().then(setState).catch(() => undefined)
            })
        }}
      />
      {/* 测试入口：不发就必然失败的状态下不摆出来（摆出来只会让用户以为坏了）。 */}
      {on && supported ? (
        <Row>
          <Button
            size="sm"
            tone="ghost"
            id="set-notify-test"
            disabled={test === 'busy'}
            onClick={() => {
              setTest('busy')
              void sendTestNotification()
                .then(() => {
                  setTest('sent')
                })
                .catch((e: unknown) => {
                  setTest('failed')
                  // 失败原因（专注模式不会报错；真报错是通知平台/权限层面的问题）
                  notify(`发送系统通知失败：${describeError(e)}`)
                })
                .finally(() => window.setTimeout(() => setTest('idle'), 2500))
            }}
          >
            {test === 'idle' ? '发送测试通知' : test === 'busy' ? '正在发送…' : test === 'sent' ? '已发送' : '发送失败'}
          </Button>
          <span className="f-set__hint">
            没弹出？检查系统通知中心、专注模式与「通知」总开关——这是唯一不等任务结束就能验证的入口。
          </span>
        </Row>
      ) : null}
      {state !== null && (state.sent_ok > 0 || state.sent_fail > 0) ? (
        <KV
          rows={[
            { k: '已发出', v: String(state.sent_ok) },
            { k: '发送失败', v: String(state.sent_fail) },
            { k: '最近失败原因', v: state.last_error ?? '—' },
          ]}
        />
      ) : null}
      {/*
        带回桌面端：与上面的开关**无关**（它不需要通知权限）。它的用途正是
        「网页里跑完任务、壳没开」——那时通知开关多半是关的（默认关）。
        结果一律按服务端回报的 outcome 说话，不在前端自己编。
      */}
      <Row>
        <Button
          size="sm"
          tone="ghost"
          id="set-shell-focus"
          disabled={shellBusy}
          onClick={() => {
            setShellBusy(true)
            void shell
              .focus()
              .then((r) => {
                const msg = shellFocusMessage(r)
                if (msg) notify(msg.text, msg.tone === 'ok' ? NOTICE_KIND.INFO : NOTICE_KIND.ERROR)
              })
              .catch((e: unknown) => {
                // 局域网打开时这里会得到 403：如实说清是来源限制，不归因到「没装壳」
                notify(`无法带回桌面端：${describeError(e)}`)
              })
              .finally(() => setShellBusy(false))
          }}
        >
          {shellBusy ? '正在带回…' : '带回桌面端窗口'}
        </Button>
        <span className="f-set__hint">
          桌面端没开时会拉起安装目录下的 pake-coder.exe；点桌面通知也会做同样的事（仅本机访问时生效）。
        </span>
      </Row>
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

/**
 * 桌面壳路径（`pake_path`）：点通知/按钮「带回桌面端」时去拉哪个 exe。
 *
 * 为什么做成可编辑字段而不是写死常量：`Coder.msi` 装到哪个目录是安装时的选择，
 * 写死一个默认路径就等于让用户改过安装位置后「点通知拉起壳」**静默失效**——
 * 而失败现场（通知闪一下就没了）在界面上看不出任何原因。
 *
 * 空值 = 用默认安装路径（不是「不启用」）；实际生效值在提示行里写清。
 */
function ShellPathSection({ settings }: { settings: Settings }) {
  const save = useSaveWithNotice()
  const current = settings.pake_path ?? ''
  const [text, setText] = useState(current)
  // `settings` 可能会在保存后重取（权威值回来），这里跟着刷新一次；
  // 不跟就会出现「保存成功但输入框还是旧值」——用户会以为没保存上。
  useEffect(() => setText(current), [current])
  return (
    <Section
      title="桌面端"
      desc="任务结束时点桌面通知会把 Coder 桌面端窗口带回前台；没开就拉起它。这里指定装在哪里的 pake-coder.exe。留空使用默认安装路径。"
    >
      <Field
        label="程序路径"
        id="set-pake-path"
        hint="填 exe 的绝对路径。改完下一次点通知即生效（不需要重启）：服务端每次现读这项配置。"
        control={
          <input
            className="u-input"
            id="set-pake-path"
            value={text}
            placeholder="（默认 C:\\Program Files\\Coder\\pake-coder.exe）"
            onChange={(e) => setText(e.target.value)}
            onBlur={() => {
              if (text.trim() === current.trim()) return
              void save({ pake_path: text.trim() }, '桌面端路径')
            }}
            onKeyDown={(e) => {
              // 与技能目录同一理由：路径里可能有中文目录名，组字期间的 Enter 是选词。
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
        <span className="f-set__hint">
          实际生效：{current.trim() ? current : '（默认安装路径）'}（可在「运行」分区的健康读数里看到解析结果）
        </span>
      </Row>
    </Section>
  )
}

function AskSection({ settings }: { settings: Settings }) {
  const save = useSaveWithNotice()
  return (
    <Section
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
          onCommit={(v) => void save({ ask_timeout_secs: v }, '普通提问超时')}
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
          onCommit={(v) => void save({ goal_max_token_budget: v }, '目标预算上限')}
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
      title="全局技能目录"
      desc="这里设的是**全局**技能目录（SKILL.md）。各工作区自己的 .coder/skills 与 .pi/skills 不受它影响，且优先于它。留空使用默认（数据目录下的 skills）。"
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
      try {
        await navigator.clipboard.writeText(r.token)
        setCopied(true)
        setTimeout(() => setCopied(false), 2000)
      } catch {
        // 剪贴板不可用（非安全上下文 / 用户拒绝）不是错误：口令已显示在页面上
        notify('口令已轮换。浏览器不允许自动复制，请手动选中复制新口令。')
      }
    } catch (e) {
      notifyError(e, '口令轮换失败')
    } finally {
      setRotating(false)
    }
  }

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(settings.lan_token)
      setCopied(true)
      setTimeout(() => setCopied(false), 2000)
    } catch {
      notify('浏览器不允许自动复制，请手动选中口令复制。')
    }
  }

  return (
    <Section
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
