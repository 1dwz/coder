import { useEffect, useMemo, useState } from 'react'

import { navigate, type SettingsTab } from '@/app/routes'
import { useSettings } from '@/state/query'
import { useUi } from '@/state/ui'
import { Button, ErrorBoundary, Modal } from '@/ui'
import {
  filterSettingsTabs,
  settingsTabInfo,
} from '@/features/settings/settingsModel'
import { SettingsHead, SettingsNav } from '@/features/settings/ui'
import { NoticeHost } from '@/features/panels/NoticeHost'
import { GeneralSection } from '@/features/settings/sections/General'
import { ModelsSection } from '@/features/settings/sections/Models'
import { ExtensionsSection } from '@/features/settings/sections/Extensions'
import { IntegrationsSection } from '@/features/settings/sections/Integrations'
import { RuntimeSection } from '@/features/settings/sections/Runtime'
import { SchedulesSection } from '@/features/settings/sections/Schedules'
import { PreviewSection } from '@/features/settings/sections/Preview'
import { RoleSection } from '@/features/settings/sections/Role'

/**
 * 「已自动保存」回执的可见时长。
 *
 * 2.5 秒：够看见、不够碍事。太长会把底栏那条说明挤成两行（它在窄屏要换行），
 * 太短则用户在输入框里刚敲完、视线还没移到底栏它就没了。
 */
const SAVED_FLASH_MS = 2500

/**
 * 会写回服务端的分区。
 *
 * 只有它们面前那句「改动即时生效，无需保存」是**真的**；运行与预览全是只读读数
 * （唯一能按的是重试 / 刷新），在那里说「改动即时生效」是一句空话，
 * 也会让「这里是不是有个隐藏的保存步骤」重新变成疑问。
 * 「定时」不在这张表里：它有显式保存按钮（见 `footNote`）。
 */
const WRITE_TABS: readonly SettingsTab[] = ['general', 'role', 'models']

/**
 * **只有按钮、没有输入框**的分区：按下即生效（重连 / 断开 / 启用 / 禁用）。
 *
 * 与 `WRITE_TABS` 分开是因为文案不同：说「改动即时生效，无需保存」在这种页面上是
 * 一句空话（根本没有可保存的东西），而说「只读」更是错的。
 */
const ACTION_TABS: readonly SettingsTab[] = ['integrations']

/**
 * 当前分区底栏那句说明（**四种口径**，不能只有两种）。
 *
 * 「改了就落盘」「按一下就生效」「读完就没别的事」是三回事，而「定时」三者都不是：
 * 它的读数是服务端的，但新建/修改有**显式保存按钮**（一条定时任务有五个字段，
 * 边打边存会把半截配置写成真的排期）。所以它必须有自己的说法——
 * 说「改动即时生效」会让人打完标题就走，说「只读」会让人以为没法新增。
 *
 * **「集成」得分到「操作即时生效」那一档**：它没有输入框，但有重连 / 断开 /
 * 启用 / 禁用四个真动作（`sections/Integrations.tsx`）。把它归成「只读分区」等于
 * 告诉用户这些按钮不该有作用（2026-12 审查 P3）。
 *
 * 导出给用例：这句文案是「用户能不能改」的唯一说明，不能只靠人眼盯。
 */
export function footNote(tab: SettingsTab): string {
  if (WRITE_TABS.includes(tab)) return '改动即时生效，无需保存。'
  if (ACTION_TABS.includes(tab)) return '操作即时生效；这里没有需要保存的表单。'
  if (tab === 'schedules') return '服务端读数；新建与修改需点保存。'
  return '只读分区：读数来自服务端。'
}

/**
 * 设置：**一个大弹窗**（覆盖在会话之上），不是全屏页面。
 *
 * ## 为什么从「全屏页面」改回「弹窗」（2026-10-29 操作者要求）
 *
 * 旧形态是全屏页：打开设置时整个聊天界面被替换。它的代价在「改一项就想看一眼效果」
 * 这条路径上——设置里改模型 / 改技能目录，都需要**回去**看会话，
 * 而回去 = 关闭设置（页面被替换，状态也不在原处）。做成弹窗后，会话仍在背后，
 * 关掉就能立刻验证。
 *
 * 历史教训（别再重演）：更早的弹窗版本写的是 `max-height: 86vh` 而没有 `height`，
 * 于是切分区时高度跟着内容跳（实测 1440×900 下两区从 814 掉到 514，**抖动 300px**）。
 * 现在靠**三段式 flex**（头 / 滚动的正文 / 常驻的底）解决：`height` 固定为 `min(86vh, …)`，
 * 正文是唯一滚动区，切分区高度恒定。**不要**改回「整块滚动」。
 *
 * ## 三条键盘 / 焦点要求（`gates/modalEsc.test.mjs` 把守前两条）
 *
 * 1. Esc 关闭（`ui/Modal.tsx` 的捕获阶段监听）；
 * 2. 焦点陷阱 + 关闭后还原到打开前的元素；
 * 3. **换分区不移动焦点**：导航栏点一下就换分区，若焦点被抢进正文，键盘用户
 *    每换一次都要重新 Tab 一遍（`SettingsNav` 里的按钮就是焦点落点，正文不给 `autoFocus`）。
 *
 * ## 每个分区各自包一层错误边界
 *
 * 一个分区的数据形状不对（后端换了字段名）不该带走整个弹窗——连「换个分区看看」
 * 这条自救路径都没有。`ErrorBoundary` 的 `resetKey` 是分区 key：换分区即复位。
 */
export function Settings({
  tab,
  cwd,
  sessionId,
  onClose,
}: {
  tab: SettingsTab
  cwd: string | null
  sessionId: string | null
  onClose: () => void
}) {
  const [query, setQuery] = useState('')
  const info = settingsTabInfo(tab)
  const savedAt = useUi((s) => s.settingsSavedAt)
  /**
   * 「已自动保存」的可见窗口。
   *
   * 判据取 `Date.now() - savedAt < SAVED_FLASH_MS`，由 `setTimeout` 触发重渲染到期。
   * 不用「saved 布尔 + 定时清掉」：那样两次保存之间只隔 1 秒时，第二次保存会被
   * 第一次的定时器提前清掉（用户看到的回执时长与操作次数成反比）。
   */
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!savedAt) return undefined
    setNow(Date.now())
    const t = setTimeout(() => setNow(Date.now()), SAVED_FLASH_MS)
    return () => clearTimeout(t)
  }, [savedAt])
  const justSaved = savedAt > 0 && now - savedAt < SAVED_FLASH_MS
  const groups = useMemo(
    () => filterSettingsTabs(query).map((t) => ({ key: t.key, ico: t.ico, label: t.label })),
    [query],
  )
  const { data: settings, isLoading, error, refetch } = useSettings()

  /**
   * 搜索把当前分区过滤掉了时**不换分区**（用户只是打错了一个字，
   * 自动跳到别处会让人找不到自己刚才那一屏）。只提示「没有匹配」。
   */

  // 分区切换后把焦点留在导航上（不主动 `focus()`：按钮点击本来就会聚焦它，
  // 这里只保证正文里没有 autoFocus 抢焦点）。
  useEffect(() => {
    // 有意留空：见上面的第 3 条。这个 effect 存在是为了让「正文不抢焦点」这件事
    // 有一个显式的落点，而不是靠没人写 autoFocus。
  }, [tab])

  return (
    <Modal
      open
      size="xl"
      className="f-set"
      // 弹窗自己的名字只说「设置」：分区名由正文的 h2 承担（它就在下方 30px 处，
      // 而且常驻不滚）。修前这里是「设置 · 通用」，与 h2「通用」四字连着重两遍。
      title="设置"
      labelledBy="settings-title"
      onClose={onClose}
      // 误点背景就关掉会丢掉正在填的表单（模型/插件那两个子表单尤其贵）
      dismissOnScrim={false}
      closeLabel="关闭设置"
      footer={
        <div className="f-set__foot">
          {/*
            保存回执：设置是即时写回的，而全局提示条渲染在**弹窗背后**，
            用户盯着弹窗时一个像素的变化都看不到。底栏这条窄回执是唯一能回答
            「我改的这一项落盘了吗」的东西（`aria-live=polite`：不打断输入）。
          */}
          <span className="f-set__saved" role="status" aria-live="polite">
            {justSaved ? '✓ 已自动保存' : ''}
          </span>
          {/*
            说明句只说**后果**，不说机制。
            修前是「改动即时生效并写回服务端；没有「保存 / 放弃改动」这一步。」——
            39 个字，在 1440px 下占 681px（超过底栏的一半），在窄屏要折成三行。
            而它要说的事只有一件：你不用找保存按钮。现在 8 个字说完。
            完整机制仍住在「通用」分区的说明与 docs 里；底栏不该是它的位置。

            只读分区（运行 / 预览）换一句：那里的东西没有一项会落盘，
            说「改动即时生效」既没对象，又会让人去找那个不存在的保存步骤。
          */}
          <span className="f-set__foot-note">
            {footNote(tab)}
          </span>
          <span className="f-set__spacer" />
          <span className="f-set__foot-hint">Esc 关闭</span>
          {/*
            显式出口。Esc 与头部 ✕ 都能关，但它们对「我要结束了」这件事不够显眼——
            底栏是用户读完最后一项后视线的落点，那里应当有一个能按的结尾。
            它**不承担保存职责**（保存是即时的），只是把「结束」这个动作说清楚。
          */}
          <Button tone="primary" onClick={onClose}>
            完成
          </Button>
        </div>
      }
    >
      <div className="f-set__layout">
        <SettingsNav
          active={tab}
          groups={groups}
          query={query}
          setQuery={setQuery}
          onPick={(k) => navigate({ view: 'settings', tab: k }, true)}
        />
        <div className="f-set__main">
          <SettingsHead
            label={info.label}
            desc={info.desc}
            actions={
              <span className="f-set__head-actions">
                {settings ? null : <span className="f-set__hint">设置读取中…</span>}
                <span className="f-set__head-hint" id="settings-title">
                  {info.label}
                </span>
              </span>
            }
          />
          <div className="f-set__body">
            {/*
              弹窗**内部**的提示条。

              为什么必须有这一份（2026-11 `elementsFromPoint` 实测）：设置是覆盖在会话
              之上的弹窗（`z-index: 40`），而全局那一条渲染在它背后那一层。于是本弹窗
              自己发起的操作（保存设置、重连 MCP、终止后台任务、删模型）失败时，
              提示写在用户看不见的地方 —— 弹窗里一个像素都不变，用户以为存上了。
              实测路径：弹窗打开时 `.f-notice` 元素**根本不在渲染树里**。

              它与外面那个读同一份 `state/notify`（没有第二份真相），
              只是同一句话在用户当前注视的那一层也说一遍。
            */}
            <NoticeHost inline />
            <ErrorBoundary key={tab} label={info.label}>
              {tab === 'general' ? (
                <GeneralSection settings={settings} isLoading={isLoading} error={error} refetch={() => void refetch()} />
              ) : null}
              {tab === 'role' ? <RoleSection /> : null}
              {tab === 'models' ? (
                <ModelsSection
                  settings={settings}
                  isLoading={isLoading}
                  error={error}
                  refetch={() => void refetch()}
                />
              ) : null}
              {tab === 'extensions' ? <ExtensionsSection cwd={cwd} /> : null}
              {tab === 'integrations' ? <IntegrationsSection cwd={cwd} /> : null}
              {tab === 'schedules' ? <SchedulesSection cwd={cwd} /> : null}
              {tab === 'runtime' ? <RuntimeSection sessionId={sessionId} /> : null}
              {tab === 'preview' ? (
                <PreviewSection cwd={cwd} sessionId={sessionId} settings={settings} />
              ) : null}
            </ErrorBoundary>
          </div>
        </div>
      </div>
    </Modal>
  )
}
