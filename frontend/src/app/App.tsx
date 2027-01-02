/** 应用外壳：路由 / 主题 / 连接态 / 口令门 / 侧栏抽屉 / 设置弹窗。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { AUTH_REQUIRED, api } from '../api/client'
import { fmtTokens } from '../text/fmt'
import { describeError, useGoal, useMessages, useQueue, useRun, useSessions, useTokens } from '../state/hooks'
import type { SessionRow } from '../api/types'
import { Aside } from '../features/panels/Aside'
import { Chat } from '../features/chat/Chat'
import { Settings, type SettingsTab } from '../features/settings/Settings'
import { Sidebar } from '../features/sidebar/Sidebar'
import { Badge, Button, IconButton, Modal } from '../components/kit'
import { PanelLeftIcon } from '../features/sidebar/icons'
import { Gate } from './Gate'
import { PREF, readPref } from './prefs'
import { parseRoute, routeUrl, type Route } from './router'

export function App() {
  const [route, setRoute] = useState<Route>(parseRoute)
  const [tab, setTab] = useState<SettingsTab>('general')
  const [drawer, setDrawer] = useState(false)
  const [railHidden, setRailHidden] = useState(false)
  const [gate, setGate] = useState(false)
  const [theme, setTheme] = useState(() => readPref(PREF.theme, 'dark'))
  const [density, setDensity] = useState(() => readPref(PREF.density, 'comfortable'))
  const [fontScale, setFontScale] = useState(() => Number(readPref(PREF.font, '1')) || 1)
  const [renameErr, setRenameErr] = useState<string | null>(null)
  const [titleErr, setTitleErr] = useState<string | null>(null)
  const [sessionsLimit, setSessionsLimit] = useState<number | undefined>(undefined)
  // 顶栏 ← / →：沿浏览器历史前进后退。idx 记在 history.state 里，popstate 读回它判断两端。
  const navIdx = useRef(0)
  const navMax = useRef(0)
  const [canBack, setCanBack] = useState(false)
  const [canForward, setCanForward] = useState(false)

  const { sessions, error: sessionsError, conn, reload: reloadSessions } = useSessions(sessionsLimit)
  const currentId = route.id
  const session = useMemo(
    () => sessions.find((s) => s.id === currentId) ?? null,
    [sessions, currentId],
  )
  // 队友（子会话）的父会话 id：顶栏给「队友会话」徽标 + 一键回去。
  const parentId = session?.parent_session_id ?? ''

  const { messages, pendingInputs, error: msgError, reload: reloadMessages } = useMessages(currentId)
  const { goal, error: goalError, reload: reloadGoal } = useGoal(currentId)
  const { live, reloadToken } = useRun(
    session?.active_run ?? null,
    (e) => {
      if (e === 'sessions') reloadSessions()
      else if (e === 'goal') reloadGoal()
    },
    currentId,
  )
  const { queue, error: queueError, reload: reloadQueue } = useQueue(
    currentId,
    Boolean(session?.active_run),
  )
  const { tokens, error: tokensError } = useTokens(currentId)

  // 落库事件到达 → 重拉消息（live 层只声明「已成历史」，不自己拼历史）
  useEffect(() => {
    if (reloadToken > 0) reloadMessages()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reloadToken])

  // 回到前台 / 恢复网络时把可能被后台节流而过期的读数对齐一次。
  useEffect(() => {
    const resync = () => {
      if (typeof document !== 'undefined' && document.hidden) return
      reloadSessions()
      reloadMessages()
      reloadGoal()
      reloadQueue()
    }
    const onVisible = () => resync()
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('online', resync)
    window.addEventListener('focus', resync)
    return () => {
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('online', resync)
      window.removeEventListener('focus', resync)
    }
  }, [reloadSessions, reloadMessages, reloadGoal, reloadQueue])

  useEffect(() => {
    reloadQueue()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session?.active_run?.id])

  // 主题 / 密度 / 字号：写在 <html> 上，CSS 变量跟着走
  useEffect(() => {
    document.documentElement.dataset.theme = theme
    try {
      localStorage.setItem(PREF.theme, theme)
    } catch {
      /* 隐私模式下写不了，不影响渲染 */
    }
  }, [theme])

  useEffect(() => {
    document.documentElement.dataset.toolDensity = density
    try {
      localStorage.setItem(PREF.density, density)
    } catch {
      /* 同上 */
    }
  }, [density])

  useEffect(() => {
    document.documentElement.style.setProperty('--font-scale', String(fontScale))
    try {
      localStorage.setItem(PREF.font, String(fontScale))
    } catch {
      /* 同上 */
    }
  }, [fontScale])

  useEffect(() => {
    document.title = session?.title ? `${session.title} · coder` : 'coder'
  }, [session?.title])

  // 口令门：任一请求 401 就抬出来（服务端是唯一判据，前端不预先拦）
  useEffect(() => {
    const onAuth = () => setGate(true)
    window.addEventListener(AUTH_REQUIRED, onAuth)
    return () => window.removeEventListener(AUTH_REQUIRED, onAuth)
  }, [])

  useEffect(() => {
    const st = window.history.state as { __idx?: number; __max?: number } | null
    if (typeof st?.__idx === 'number') {
      navIdx.current = st.__idx
      navMax.current = Math.max(navMax.current, st.__idx)
      if (typeof st.__max === 'number') navMax.current = Math.max(navMax.current, st.__max)
    } else {
      window.history.replaceState({ __idx: 0, __max: 0 }, '', window.location.href)
    }
    setCanBack(navIdx.current > 0)
    setCanForward(navIdx.current < navMax.current)
  }, [])

  useEffect(() => {
    const onPop = () => {
      const st = window.history.state as { __idx?: number } | null
      if (typeof st?.__idx === 'number') navIdx.current = st.__idx
      setCanBack(navIdx.current > 0)
      setCanForward(navIdx.current < navMax.current)
      setRoute(parseRoute())
    }
    window.addEventListener('popstate', onPop)
    return () => window.removeEventListener('popstate', onPop)
  }, [])

  const go = useCallback((next: Route) => {
    const idx = navIdx.current + 1
    navIdx.current = idx
    navMax.current = idx
    window.history.pushState({ __idx: idx, __max: idx }, '', routeUrl(next))
    setRoute(next)
    setCanBack(idx > 0)
    setCanForward(false)
    setDrawer(false)
    setRenameErr(null)
  }, [])

  // 设置弹窗底部「完成」/ Esc / 点遮罩：先让当前分区把未保存的表单（定时编辑）提交完，
  // 保存失败时留在弹窗里露出错误，而不是直接关闭丢修改。
  const settingsCommitRef = useRef<(() => Promise<boolean>) | null>(null)
  const registerSettingsCommit = useCallback((fn: (() => Promise<boolean>) | null) => {
    settingsCommitRef.current = fn
  }, [])
  const finishSettings = async () => {
    const commit = settingsCommitRef.current
    if (commit) {
      const ok = await commit()
      if (!ok) return
    }
    settingsCommitRef.current = null
    go({ view: 'chat', id: currentId })
  }

  // 模型弹窗底部「模型管理」：直接打开设置并切到「模型」分区（不走 URL 参数）。
  useEffect(() => {
    const onOpenSettings = (e: Event) => {
      const detail = (e as CustomEvent<{ tab?: SettingsTab }>).detail
      setTab(detail?.tab ?? 'general')
      go({ view: 'settings', id: currentId })
    }
    window.addEventListener('coder:open-settings', onOpenSettings)
    return () => window.removeEventListener('coder:open-settings', onOpenSettings)
  }, [currentId, go])

  const rename = async (s: SessionRow) => {
    const next = window.prompt('会话标题', s.title)
    if (next === null || !next.trim() || next === s.title) return
    setRenameErr(null)
    try {
      await api.renameSession(s.id, next.trim())
      reloadSessions()
    } catch (e) {
      setRenameErr(describeError(e))
    }
  }

  const regenerateTitle = async (s: SessionRow) => {
    setTitleErr(null)
    try {
      await api.regenerateTitle(s.id)
      reloadSessions()
    } catch (e) {
      setTitleErr(describeError(e))
    }
  }

  const sidebarProps = {
    sessions,
    currentId,
    onPick: (id: string) => go({ view: 'chat', id }),
    onNew: (id: string) => go({ view: 'chat', id }),
    onSettings: () => {
      setTab('general')
      go({ view: 'settings', id: currentId })
    },
    onSchedules: () => {
      setTab('schedules')
      go({ view: 'settings', id: currentId })
    },
    onChanged: reloadSessions,
    onClose: () => setDrawer(false),
    onCollapse: () => setRailHidden(true),
    onBack: () => window.history.back(),
    onForward: () => window.history.forward(),
    canBack,
    canForward,
    hasMore: sessions.length >= (sessionsLimit ?? 500) && (sessionsLimit ?? 500) < 5000,
    onLoadMore: () => setSessionsLimit(Math.min(5000, (sessionsLimit ?? 500) + 500)),
  }
  const sidebar = <Sidebar {...sidebarProps} />

  return (
    <>
      <div
        className={`app${currentId ? '' : ' app--noaside'}${railHidden ? ' app--rail-off' : ''}`}
      >
        {railHidden ? null : sidebar}

        <main className="app__main">
          <header className="app__header">
            <button
              type="button"
              className="iconbtn rail-toggle"
              aria-label="展开侧栏"
              title="展开侧栏"
              onClick={() => {
                if (window.matchMedia('(max-width: 900px)').matches) setDrawer(true)
                else setRailHidden(false)
              }}
            >
              <PanelLeftIcon />
            </button>
            <span className="app__brand">coder</span>
            {session ? (
              <>
                <button
                  type="button"
                  className="app__title"
                  onClick={() => void rename(session)}
                  title="点击重命名"
                >
                  {session.title || '（未命名会话）'}
                </button>
                <IconButton
                  title="用模型重新生成会话标题（取本会话第一句话）"
                  onClick={() => void regenerateTitle(session)}
                >
                  ↻
                </IconButton>
                {parentId ? (
                  <>
                    <Badge tone="accent">队友会话</Badge>
                    <Button size="sm" tone="ghost" onClick={() => go({ view: 'chat', id: parentId })}>
                      返回父会话
                    </Button>
                  </>
                ) : null}
              </>
            ) : null}
            {session && !session.cwd_exists ? <Badge tone="err">工作区已删除</Badge> : null}
            <span className="app__grow" />
            {conn !== 'online' ? (
              <Badge tone={conn === 'offline' ? 'err' : 'warn'}>
                {conn === 'offline' ? '后端失联' : '读数过期'}
              </Badge>
            ) : null}
            <Badge>{__BUILD__}</Badge>
            <IconButton
              title="设置"
              onClick={() => {
                setTab('general')
                go({ view: 'settings', id: currentId })
              }}
            >
              ⚙
            </IconButton>
          </header>

          <div className="app__banner">
            {renameErr ? (
              <p className="notice notice--err" role="alert">
                重命名失败：{renameErr}
              </p>
            ) : null}
            {titleErr ? (
              <p className="notice notice--err" role="alert">
                重新生成标题失败：{titleErr}
              </p>
            ) : null}
          </div>

          {session ? (
            <Chat
              key={session.id}
              session={session}
              messages={messages}
              pendingInputs={pendingInputs}
              msgError={msgError}
              live={live}
              queue={queue}
              queueError={queueError}
              goal={goal}
              goalError={goalError}
              onRefetch={reloadMessages}
              onSessions={reloadSessions}
              onGoal={reloadGoal}
              onQueue={reloadQueue}
            />
          ) : (
            <div className="empty" style={{ alignSelf: 'center' }}>
              <h3>{sessionsError ? '读不到会话列表' : '还没有打开会话'}</h3>
              <p>{sessionsError ?? '从左侧选一条历史会话，或新建一条开始。'}</p>
              {msgError ? <p>{msgError}</p> : null}
            </div>
          )}

          <footer className="app__foot">
            <span className="app__path" title={session?.cwd ?? ''}>
              {session?.cwd ?? '（未打开会话）'}
            </span>
            <span className="app__grow" />
            {tokensError ? (
              <span className="app__usage" title={tokensError}>
                用量读取失败：{tokensError}
              </span>
            ) : tokens ? (
              <span className="app__usage" title="本会话累计用量">
                ↑{fmtTokens(tokens.prompt_tokens)} ↓{fmtTokens(tokens.completion_tokens)}
                {tokens.context_window > 0
                  ? ` · 上下文 ${fmtTokens(tokens.current_prompt_tokens)}/${fmtTokens(tokens.context_window)}`
                  : ''}
                {tokens.cache_hit_permille > 0
                  ? ` · 缓存 ${(tokens.cache_hit_permille / 10).toFixed(1)}%`
                  : ''}
              </span>
            ) : null}
            <span>{conn}</span>
          </footer>
        </main>

        {currentId ? (
          <Aside session={session} onPickSession={(id) => go({ view: 'chat', id })} />
        ) : null}
      </div>

      {drawer ? (
        <>
          <div className="rail__scrim" onClick={() => setDrawer(false)} />
          <Sidebar {...sidebarProps} open />
        </>
      ) : null}

      {route.view === 'settings' ? (
        <Modal
          wide
          title="设置"
          onClose={() => void finishSettings()}
          footer={
            <Button tone="primary" onClick={() => void finishSettings()}>
              完成
            </Button>
          }
        >
          <Settings
            tab={tab}
            onTab={setTab}
            sessionId={currentId}
            cwd={session?.cwd ?? null}
            theme={theme}
            onTheme={setTheme}
            density={density}
            onDensity={setDensity}
            fontScale={fontScale}
            onFontScale={setFontScale}
            onOpenSession={(id) => go({ view: 'chat', id })}
            registerCommit={registerSettingsCommit}
          />
        </Modal>
      ) : null}

      {gate ? <Gate onPass={() => setGate(false)} /> : null}
    </>
  )
}

