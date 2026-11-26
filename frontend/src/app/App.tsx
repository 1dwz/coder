import { Suspense, lazy, useEffect, useMemo, useRef, useState } from 'react'

import type { SessionRow } from '@/api/types'
import { useAutoReload } from '@/app/autoReload'
import { titleWithBadge } from '@/app/notify'
import { navigate, parseRoute, subscribeRoute, type Route } from '@/app/routes'
import { useAudioUnlock } from '@/app/useAudioUnlock'
import { useMediaQuery } from '@/app/useMediaQuery'
import { Composer } from '@/features/composer/Composer'
import { GoalBar } from '@/features/goal/GoalBar'
import { TeamBar } from '@/features/team/TeamBar'
import { NoticeHost } from '@/features/panels/NoticeHost'
import { Panels } from '@/features/panels/Panels'
import { TokenGate } from '@/features/panels/TokenGate'
import { SessionTitle } from '@/features/sidebar/SessionTitleEditor'
// 设置弹窗按路由懒加载（ADR-14）：它带六个分区与两张子弹窗，进首屏只会拖慢冷启动。
const Settings = lazy(() => import('@/features/settings/Settings').then((m) => ({ default: m.Settings })))
import { Sidebar } from '@/features/sidebar/Sidebar'
import { NewSessionDialog } from '@/features/sidebar/NewSessionDialog'
import { Thread } from '@/features/thread/Thread'
import { useLiveStream } from '@/features/thread/hooks'
import { useRunEndWatch } from '@/live/runWatch'
import { useAuthGate } from '@/state/auth'
import { useConnectionBridge, useConnectionStore } from '@/state/connection'
import { useForegroundResync } from '@/state/resync'
import { useSessionTokens, useSessions } from '@/state/query'
import { useUi } from '@/state/ui'
import { useUnseen } from '@/state/unseen'
import { isForeground, watchActivation } from '@/state/visibility'
import { fmtContextPercent, fmtContextUsage, fmtPermille, fmtToken } from '@/text/format'
import { isImeComposing } from '@/text/keyboard'
import { Badge, Bar, Button, Row } from '@/ui'

// `__BUILD__` 由构建期注入；dev 下是 'dev'（不参与版本比对）。

/**
 * 应用外壳：三栏（侧栏 / 主区 / 右栏）+ 顶栏 + 状态栏。
 *
 * 状态的三个来源必须分清（ARCHITECTURE §3）：
 * - **URL** = 当前视图（唯一真相，刷新/前进后退都靠它）；
 * - **Query** = 服务端事实（会话、消息、设置…）；
 * - **Zustand** = 纯 UI（草稿、面板开合、连接态）。
 * 任何一处复制另一处的数据都会立刻漂移，所以这里不存任何"影子副本"。
 */
export function App() {
  const [route, setRoute] = useState<Route>(() => parseRoute(window.location.pathname))
  // 首次用户手势解锁音频（浏览器自动播放策略）：任务常在很久没交互之后才结束，
  // 不提前解锁的话那一刻的提示音会被静默丢弃。
  useAudioUnlock()
  const sidebarOpen = useUi((s) => s.sidebarOpen)
  const setSidebarOpen = useUi((s) => s.setSidebarOpen)
  useConnectionBridge()
  /**
   * 局域网口令门（覆盖在一切之上）。
   *
   * 两个来源：任一 API 401（`AUTH_REQUIRED_EVENT`）与扫码口令失效。
   * 扫码在途时不弹门（否则「先要求输口令、一秒后自己进去」）。
   */
  const gate = useAuthGate()
  const { data: sessions } = useSessions()
  const { connection, staleBuild, buildTarget, reasons } = useConnectionStore()
  /** 排上了自动刷新（只用来改顶部那句文案，判据在 `autoReload.ts`）。 */
  const autoReloading = useAutoReload(staleBuild, buildTarget)
  /**
   * 上一次的会话 id（仅用于「设置弹窗开着时背后仍渲染会话」）。
   *
   * 为什么用 ref：它不参与渲染形状（渲染用 `sessionId`），只需跨路由保持；
   * 放 state 会多一轮重渲染且容易与 URL 抢「当前在哪」的职权。
   */
  const lastSessionIdRef = useRef<string | null>(null)

  useEffect(() => subscribeRoute(setRoute), [])

  /**
   * 当前会话 id：**设置弹窗开着时也要保留**。
   *
   * 为什么不能在 `route.view === 'settings'` 时把它置 null：设置是**覆盖在会话之上**的
   * 弹窗，背后应当一直渲染着那个会话（关掉就能立即验证改动）。
   * 置 null 会同时造成三个可观测的错误（本轮真实浏览器实测过）：
   * ① 弹窗背后变成空状态页（`composerBehind:false`）；
   * ② 关掉设置后回的不是会话而是首页（`navigate({view:'thread', sessionId:null})`）；
   * ③ `useLiveStream(null)` 把正在跑的会话的 SSE 退订，于是「改完设置回来看结果」
   *    需要 F5 才能补上那几条消息。
   *
   * 兜底：没有会话 id 时（直接从无会话的空状态打开设置）仍然为 null。
   */
  const sessionId = route.view === 'thread' ? route.sessionId : lastSessionIdRef.current
  // 记住「上一次的会话 id」，供设置弹窗场景使用。写进 ref 而不是 state：
  // 它不影响渲染形状（渲染用的仍是 `sessionId` 本身），只用于跨路由保持。
  if (route.view === 'thread' && route.sessionId) {
    lastSessionIdRef.current = route.sessionId
  }
  const session = useMemo(() => sessions?.find((s) => s.id === sessionId), [sessions, sessionId])
  /**
   * 窄屏（<900px）判定：与 CSS 断点 `(max-width: 900px)` **同值**。
   *
   * 这一档的侧栏不是「收窄」而是**整列隐藏**（`.f-sidebar { display: none }`），
   * 所以 ☰ 必须换成另一种形态才有意义：它要打开一个覆盖在正文之上的抽屉，
   * 否则窄屏用户**完全没有会话入口**（点 ☰ 只是让 `Sidebar` 不渲染，
   * 而 CSS 本来就把它藏了 —— 按钮看起来「没反应」）。
   */
  const narrow = useMediaQuery('(max-width: 900px)')
  /**
   * 窄屏抽屉的开合。
   *
   * 与 `sidebarOpen` 分开：后者是「桌面上要不要留一列」的偏好，跨刷新有意义；
   * 抽屉是一次性的覆盖层，**每次打开都该是关的**（刷新后自动弹出一个抽屉更糟），
   * 且点会话行之后必须自己收起（否则要再点两次才能看到正文）。
   */
  const [drawer, setDrawer] = useState(false)
  /**
   * 「新建会话」弹窗的开关。
   *
   * 它从 `EmptyState` 提到这里，因为手机端顶栏多了一个 **＋** 按钮
   * （<640px，见 `.app__head-new`）：抽屉关闭时它是唯一的新建入口，
   * 而抽屉里的入口要先点 ☰。两个入口必须共用一个开关——两处各持一份 state
   * 就会出现「弹窗开着但按 ＋ 没反应」。
   */
  const [newOpen, setNewOpen] = useState(false)
  // 从窄屏切回宽屏时把抽屉状态清掉：留着它会让下一次变窄时凭空弹出一个抽屉。
  useEffect(() => {
    if (!narrow&& drawer) setDrawer(false)
  }, [narrow, drawer])
  /**
   * 点☰ 的行为按视口分档：宽屏收放左列（原行为），窄屏开合抽屉。
   *
   * 抽屉打开时按 Esc 关掉、点遮罩也关——覆盖层必须有两个以上的退出方式，
   * 否则键盘用户会被困在里面（本仓已有同型规矩：`ui/Modal.tsx` 的 Esc 与焦点还原）。
   */
  const toggleSidebar = () => {
    if (narrow) setDrawer((v) => !v)
    else setSidebarOpen(!sidebarOpen)
  }
  useEffect(() => {
    if (!drawer) return undefined
    const onKey = (e: KeyboardEvent) => {
      // 输入法组字期间不接管：抽屉里的侧栏有搜索框与会话改名框，两条都会用到中文输入法，
      // 而 Esc 在组字态下的本意是「取消这次候选」——不拦就会连抽屉一起关掉。
      if (isImeComposing(e)) return
      if (e.key === 'Escape') setDrawer(false)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [drawer])
  useLiveStream(sessionId)
  // 回到前台 / 重新激活时把读数对齐一次：后台期间浏览器会节流定时器并掐断 SSE，
  // 本端无法从事件流察觉「界面已过期」（实测过：切回后消息区仍是旧内容，需 F5）。
  useForegroundResync(sessionId)
  // 不在当前会话里跑的任务也要提醒：live 只订阅当前会话，列表轮询补上其余会话的收尾。
  useRunEndWatch(sessions, sessionId)
  /**
   * 标题：`(n) 当前会话标题`（无会话时 `coder`）。
   *
   * 基值取**会话标题**而不是写死的 `coder`：多标签/多窗口时用户要能从任务栏认出
   * 哪一个是哪条会话。未读计数只由收尾链（`live/runEnd.ts`）增加，这里只负责拼接；
   * 不读 `document.title` 做基值，避免把上一次的 `(n)` 叠进来。
   */
  const unseen = useUnseen((s) => s.count)
  const baseDocTitle = session?.title?.trim() || 'coder'
  useEffect(() => {
    document.title = titleWithBadge(baseDocTitle, unseen)
  }, [baseDocTitle, unseen])
  // 手里这条会话的圆点随「打开」清掉：切到哪条就清哪条，别的会话的圆点留着指路。
  const sessionIdRef = useRef<string | null>(null)
  useEffect(() => {
    sessionIdRef.current = sessionId
    if (sessionId) useUnseen.getState().clearSession(sessionId)
  }, [sessionId])
  // 回到前台就清零：徽标是「你不在时发生了什么」，人回来了它就没有意义。
  //
  // 三个来源都要听，且**不能只靠 `watchActivation`**：它内部的状态机只在
  // focus/visibilitychange 上更新 `wasActive`，而「同屏切到别的应用」只有 blur、
  // 没有 visibilitychange——状态停在「一直激活」，回来时的 focus 就不会被当成跳变
  // （旧树实测过这个盲区）。直接听 focus 并在回调里用 `isForeground()` 现判，
  // 每次重新聚焦都能清零；`watchActivation` 仍保留，覆盖 bfcache/可见性跳变。
  useEffect(() => {
    const clearIfForeground = () => {
      if (!isForeground()) return
      // 标题计数清零；侧栏圆点保留（除当前这条——人已经看着它了）
      useUnseen.getState().clear()
      const sid = sessionIdRef.current
      if (sid) useUnseen.getState().clearSession(sid)
    }
    const stop = watchActivation(clearIfForeground)
    document.addEventListener('visibilitychange', clearIfForeground)
    window.addEventListener('focus', clearIfForeground)
    return () => {
      document.removeEventListener('visibilitychange', clearIfForeground)
      window.removeEventListener('focus', clearIfForeground)
      stop()
    }
  }, [])

  return (
    <div className="app">
      <a className="skip-link" href="#main">
        跳到主内容
      </a>

      {/* 顶栏与横幅包成一组：`.app` 的栅格固定「auto / 1fr / auto」三行。
          早先模板写成 `auto auto 1fr auto`（按"总能出现一条横幅"假设），
          没有横幅时 1fr 落到 footer 上 —— 正文被压成顶部一条，下面整片空白。
          2026-10-27 操作者截图实测（2560×1395 空会话）。 */}
      <div className="app__top">
      <header className="app__head">
        <Button
          size="sm"
          tone="ghost"
          aria-label={narrow ? (drawer ? '关闭会话列表' : '打开会话列表') : sidebarOpen ? '收起侧栏' : '展开侧栏'}
          aria-expanded={narrow ? drawer : sidebarOpen}
          title={narrow ? (drawer ? '关闭会话列表' : '打开会话列表') : sidebarOpen ? '收起侧栏' : '展开侧栏'}
          onClick={toggleSidebar}
        >
          ☰
        </Button>
        <span className="app__brand">coder</span>
        {/*
          标题 + 铅笔：两处都能改名（侧栏行 + 这里）。
          为何顶栏也要有：侧栏可折叠、窄屏还会整列隐藏——「现在在哪条任务上」
          不该只在侧栏说得出，改名也不该只在侧栏做得到。
          两处共用 `state/rename` 的同一份编辑态（否则两个 autoFocus 抢焦点）。
        */}
        {session ? <SessionTitle session={session} /> : null}
        {session && !session.cwd_exists ? <Badge tone="err">工作区已删除</Badge> : null}
        <span className="app__spacer" />
        {connection === 'reconnecting' ? <Badge tone="warn">重连中</Badge> : null}
        {staleBuild ? (
          /*
            新版本自动装载（ADR-19 运行时那条）。按钮**不是唯一出路**：条件满足时
            `useAutoReload` 已经排上了刷新，这里只是在还没刷的那一小段（或已自动刷过一次、
            怀疑浏览器缓存住旧文件）里给人一个可点的口子。
            文案分两档而不是删掉按钮：自动刷新被草稿/可见性拦下时，用户需要知道
            「有新版本、为什么没自己刷、点它就能刷」。
          */
          <Button
            size="sm"
            tone="primary"
            onClick={() => window.location.reload()}
            title={
              autoReloading
                ? '正在自动装载新版本（几秒内刷新页面）'
                : '立即装载新版本（有未发送草稿时不会自动刷新，发送或清空后会自动进行）'
            }
          >
            {autoReloading ? '新版本已部署 · 正在刷新…' : '新版本已部署 · 刷新'}
          </Button>
        ) : null}
        {/*
          顶栏**不放主题切换**（2026-11 操作者要求）：主题的唯一入口是
          设置 →「通用 → 外观」（`features/settings/sections/General.tsx::AppearanceSection`，
          那里同时管正文字号）。

          为什么不是「两处都留」：同一偏好在两处各有一个 `<select>`，值一旦不同源就是
          「顶栏显示深色、设置页显示浅色」，而这个控件只占顶栏宽度、并不提供设置页没有的能力。
        */}
        {/*
          会话模型切换已移到输入区上方的工具栏（`Composer.tsx`），顶栏不再放它。
          设置页的「模型」分区管的是**全局**用途（主对话 `llm_active`），
          而工具栏里的 `SessionModelPicker` 管的是**当前会话**的覆盖。
        */}
        <span className="app__build" title="构建标识（与 /api/health.frontend_build 比对）">
          {__BUILD__}
        </span>
        {/*
          手机端（<640px）的两个常用入口：设置与新建。

          为何必须有：抽屉关闭时，这两个动作只存在于 ☰ 里（先点左上角、再点抽屉里那一项），
          而 390px 屏上拇指到左上角的距离是全场最远的。CSS 只在窄屏显示它们
          （`.app__head-set` / `.app__head-new`），宽屏不重复入口。

          `aria-label` 与可见字符分开写：屏幕上是 ⚙ / ＋ 两个符号，
          读屏和 e2e 拿到的必须是「设置」/「新建会话」。
        */}
        <Button
          size="sm"
          tone="ghost"
          className="app__head-set"
          aria-label="设置"
          title="设置"
          onClick={() => navigate({ view: 'settings', tab: 'general' })}
        >
          <span aria-hidden="true">⚙</span>
        </Button>
        <Button
          size="sm"
          tone="ghost"
          className="app__head-new"
          aria-label="新建会话"
          title="新建会话"
          onClick={() => setNewOpen(true)}
        >
          <span aria-hidden="true">＋</span>
        </Button>
      </header>

      {connection === 'offline' ? (
        <Bar tone="err" role="alert">
          后端失联：界面保留最后一次读数，恢复后会自动重连（不需要刷新）
        </Bar>
      ) : null}
      {connection === 'degraded' ? (
        <Bar tone="warn">{`后端降级：${reasons.join(' / ') || '原因未知'}`}</Bar>
      ) : null}
      </div>

      <div className={`app__body${sidebarOpen || narrow ? '' : ' app__body--narrow'}`}>
        {/*
          宽屏：侧栏是**栅格的一列**（可收放，收放影响正文宽度）。
          窄屏：它变成**覆盖抽屉**（CSS `@media (max-width: 900px)` 把 `.f-sidebar`
          整列隐藏，这里再按 `drawer` 挂一个 `.app__drawer` 容器把它显示出来）。
          两种形态共用同一个组件实例的语义：抽屉关闭时不渲染，于是它的查询也不跑。
        */}
        {narrow ? (
          drawer ? (
            <>
              {/* 遮罩：点它关闭。`aria-hidden` 因为它是纯装饰，键盘走 Esc。 */}
              <div className="app__scrim" onClick={() => setDrawer(false)} aria-hidden="true" />
              <div className="app__drawer" role="dialog" aria-modal="true" aria-label="会话列表">
                <Sidebar currentId={sessionId} onNavigate={() => setDrawer(false)} />
              </div>
            </>
          ) : null
        ) : sidebarOpen ? (
          <Sidebar currentId={sessionId} />
        ) : null}

        <main id="main" className="app__main">
          {sessionId ? (
            /*
             * 会话面板：**一个**带 key 的容器装下所有「随会话整体重建」的东西。
             *
             * 为什么必须是容器，而不是给每个子组件各写一个 `key={sessionId}`：
             * 那会让同一父级下出现**多个相同的 key**（`Thread` 与 `Composer` 曾是这种
             * 形态）。React 要求兄弟之间的 key 唯一，重复 key 下它做 DOM 协调时会错乱——
             * 实测（2026-11-13，React 19.3.1）每次切会话都留下上一个会话的整份
             * `.f-thread` DOM 不被删除，界面把两个会话的内容叠在一起，刷新才恢复。
             * 症状具有误导性（看起来像数据串会话），根因却在 key 的唯一性。
             *
             * 现在 key 只出现在这一个容器上：换会话 = 整个面板卸载重建，
             * 内部的兄弟节点（Thread / Composer）不需要也不该再有 key。
             * 由 `src/app/switchRemount.test.tsx` 把守：容器必须带 key，内部子节点不许再带。
             */
            <SessionPane key={sessionId} sessionId={sessionId} session={session} route={route} />
          ) : (
            <>
              <EmptyState />
              {/* 无会话的空状态页也要有提示条：启动时失联、口令过期都发生在这里。 */}
              <NoticeHost />
            </>
          )}
        </main>

        {/* 右栏三块读数（待办 / Git / 运行）。`sessionId` 是必需的：
            前两块都是「这个会话的工作面」，没有会话时它们各自说「没有打开的会话」
            而不是留一片空白。 */}
        <Panels sessionId={sessionId} />
      </div>

      {/* 新建会话弹窗：顶栏 **＋** 与空状态页共用这个（只有一份，见 `newOpen` 的说明）。 */}
      <NewSessionDialog open={newOpen} onClose={() => setNewOpen(false)} />

      <footer className="app__foot">
        <Row>
          <span className="app__mono">{session?.cwd ?? '（未打开会话）'}</span>
          <span className="app__spacer" />
          {sessionId ? <TokenStats sessionId={sessionId} /> : null}
          <span className="app__mono" aria-live="polite">
            {connection}
          </span>
        </Row>
      </footer>

      {/*
        设置是**弹窗**，不是视图：它覆在会话之上（会话仍在背后）。
        三条后果必须如此（2026-10-29 重做）：
        ① 改完关掉就能立刻验证（不必先回会话）；
        ② 弹窗自己负责 Esc / 焦点陷阱 / 焦点还原（`ui/Modal.tsx`）；
        ③ 关闭 = 回 URL 的会话路径，而不是切到另一个视图。
      */}
      {route.view === 'settings' ? (
        <Suspense fallback={null}>
          <Settings
            tab={route.tab}
            cwd={session?.cwd ?? null}
            sessionId={sessionId}
            onClose={() => navigate({ view: 'thread', sessionId })}
          />
        </Suspense>
      ) : null}

      {/*
        局域网口令门：**最后渲染**，覆盖在设置弹窗与抽屉之上。

        只在真的需要时出现（任一 API 401 / 扫码口令失效），不预先拦一道——
        回环来源永不需要口令，预先弹门会让本机用户莫名其妙。

        扫码在途时不弹（`scanPending`）：那一刻首屏请求已经 401 过，
        弹出来会变成「先要求输口令、一秒后自己进去」。
      */}
      {gate.needsToken && !gate.scanPending ? (
        <TokenGate initialError={gate.scanError} submit={gate.submit} onPass={() => window.location.reload()} />
      ) : null}
    </div>
  )
}

/**
 * 底栏 token 统计（输入 / 输出 / 缓存命中率）。
 *
 * 三条口径（写错任何一条都会让读数变成谎话）：
 *
 * 1. **顶层 `prompt_tokens` / `completion_tokens` 就是本会话的合计**，直接用它们；
 *    不要再与 `main` 相加——那是同一组数的副本，加了会显示成两倍。
 * 2. `cache_hit_permille` 是**千分比整数**（875 = 87.5%），必须经 `fmtPermille`
 *    换算，否则显示 `875%`。
 * 3. 读不到数据时**什么都不显示**，不显示 `0` / `0k`。`0` 会被读成
 *    「这个会话没花过 token」，而事实是「还没读到」——7x24 标准里
 *    「读不到 ≠ 0」的同一条道理。
 */
function TokenStats({ sessionId }: { sessionId: string }) {
  const { data } = useSessionTokens(sessionId)
  if (!data) return null
  // 上下文占用：窗口未知（0）时整段不渲染（只显示 `100/` 会让人去猜分母）
  const ctxUsage = fmtContextUsage(data.current_prompt_tokens, data.context_window)
  const ctxPct = fmtContextPercent(data.current_prompt_tokens, data.context_window)
  return (
    <span
      className="app__mono app__tokens"
      title={
        `输入 ${data.prompt_tokens} / 输出 ${data.completion_tokens}\n` +
        `缓存命中率 ${fmtPermille(data.cache_hit_permille)}（命中 ${data.cache_read_tokens}，` +
        `实收 ${data.prompt_tokens_billed}，新写 ${data.cache_write_tokens}）\n` +
        (ctxUsage
          ? `上下文占用 ${data.current_prompt_tokens} / ${data.context_window}（${ctxPct}）`
          : '上下文占用：当前模型未配置窗口大小')
      }
    >
      ↑{fmtToken(data.prompt_tokens)} ↓{fmtToken(data.completion_tokens)}
      {/* 上下文占用：`100/200k` + 百分比。两项都来自同一个窗口（按会话解析的
          当前生效模型），所以分母与百分比必然自洽。 */}
      {ctxUsage ? ` · 上下文 ${ctxUsage} (${ctxPct})` : ''}
      {data.cache_hit_permille > 0 ? ` · 缓存 ${fmtPermille(data.cache_hit_permille)}` : ''}
    </span>
  )
}

/**
 * 一条会话的全部面板：正文 + 提示条 + 输入区。
 *
 * **它是一个独立组件而不是内联 Fragment**，唯一理由是 key 的归属：
 * 换会话时这几样东西必须**一起**卸载重建（否则上一个会话的折叠态、滚动位置、
 * 补全弹层偏移、错误横幅都会残留）。而「一起重建」只能由一个 key 表达——
 * 若给每个子节点各写 `key={sessionId}`，同一父级下就出现多个相同 key，
 * React 的 DOM 协调会错乱（实测每次切换留下整份旧 `.f-thread`，界面叠两个会话）。
 *
 * 所以：**key 只允许出现在这个容器上**，内部子节点一个 key 都不带。
 * `src/app/switchRemount.test.tsx` 把守这条规则。
 */
function SessionPane({
  sessionId,
  session,
  route,
}: {
  sessionId: string
  session: SessionRow | undefined
  route: Route
}) {
  return (
    <>
      <Thread sessionId={sessionId} />
      {/*
        提示/错误条的**位置**：输入区正上方、与输入区同列同宽。
        旧实现写 `position:absolute; bottom:0; left:0; right:0` 铺底，
        会盖住输入区，长错误文案吃掉半个屏幕。

        **设置弹窗打开时不渲染这一份**：弹窗自己内部有一个 `inline` 副本
        （`Settings.tsx`），两者读同一份 store。同时渲染会让同一条错误
        出现两次——一次在用户看不见的弹窗背后、一次在眼前。实测
        （`elementsFromPoint`）：背后那一条的中心命中的是
        `p.f-set__sec-desc`，即它被弹窗盖着，纯粹的白渲染。
      */}
      {route.view === 'settings' ? null : <NoticeHost />}
      {/* 目标条紧贴输入区上方：它回答「我接下来还会自动干活吗」。无目标时不占高度。 */}
      {route.view === 'settings' ? null : <GoalBar sessionId={sessionId} />}
      {/* 团队名册条：同样紧贴输入区上方，回答「谁在忙、谁空闲」。非团队会话不占高度。 */}
      {route.view === 'settings' ? null : <TeamBar sessionId={sessionId} />}
      {session ? <Composer sessionId={sessionId} cwd={session.cwd} /> : null}
    </>
  )
}

function EmptyState() {
  const [newOpen, setNewOpen] = useState(false)
  return (
    <div className="app__empty">
      <h1>coder</h1>
      <p>还没有打开会话。新建一个会话，或者从左侧选一个历史会话。</p>
      <Row>
        <Button tone="primary" onClick={() => setNewOpen(true)}>
          ＋ 新建会话
        </Button>
        <Button onClick={() => navigate({ view: 'settings', tab: 'general' })}>设置</Button>

      </Row>
      <NewSessionDialog open={newOpen} onClose={() => setNewOpen(false)} />
    </div>
  )
}
