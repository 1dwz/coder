/** 应用外壳：路由 / 主题 / 连接态 / 口令门 / 侧栏抽屉 / 设置弹窗。 */
import { useCallback, useEffect, useMemo, useState } from 'react'

import { AUTH_REQUIRED, api } from './lib/api'
import { fmtTokens } from './lib/fmt'
import { useGoal, useMessages, useQueue, useRun, useSessions, useTokens } from './lib/hooks'
import type { SessionRow } from './lib/types'
import { Aside } from './ui/Aside'
import { Chat } from './ui/Chat'
import { Settings, type SettingsTab } from './ui/Settings'
import { Sidebar } from './ui/Sidebar'
import { Badge, Button, IconButton, Modal } from './ui/kit'

/**
 * 路由。设置弹窗**带着当前会话**（`/settings?s=<id>`）：能力清单、角色选用、定时任务表单
 * 都按会话取工作区，丢掉它就会变成「同一个人在这个页面上看到两份不同的能力」。
 */
type Route = { view: 'chat'; id: string | null } | { view: 'settings'; id: string | null }

function parseRoute(): Route {
  const m = /^\/s\/([^/]+?)\/?$/.exec(window.location.pathname)
  if (m) return { view: 'chat', id: decodeURIComponent(m[1]!) }
  if (window.location.pathname.startsWith('/settings')) {
    const s = new URLSearchParams(window.location.search).get('s')
    return { view: 'settings', id: s || null }
  }
  return { view: 'chat', id: null }
}

const PREF = { theme: 'coder.theme', density: 'coder.density', font: 'coder.fontScale' }

function readPref(key: string, fallback: string): string {
  try {
    return localStorage.getItem(key) ?? fallback
  } catch {
    return fallback
  }
}

export function App() {
  const [route, setRoute] = useState<Route>(parseRoute)
  const [tab, setTab] = useState<SettingsTab>('general')
  const [drawer, setDrawer] = useState(false)
  const [gate, setGate] = useState(false)
  const [theme, setTheme] = useState(() => readPref(PREF.theme, 'dark'))
  const [density, setDensity] = useState(() => readPref(PREF.density, 'comfortable'))
  const [fontScale, setFontScale] = useState(() => Number(readPref(PREF.font, '1')) || 1)

  const { sessions, error: sessionsError, conn, reload: reloadSessions } = useSessions()
  const currentId = route.id
  const session = useMemo(
    () => sessions.find((s) => s.id === currentId) ?? null,
    [sessions, currentId],
  )

  const { messages, error: msgError, reload: reloadMessages } = useMessages(currentId)
  const { live, reloadToken } = useRun(session?.active_run?.id ?? null, (e) => {
    if (e === 'sessions') reloadSessions()
  })
  const { queue, reload: reloadQueue } = useQueue(currentId, Boolean(session?.active_run))
  const { goal, reload: reloadGoal } = useGoal(currentId)
  const tokens = useTokens(currentId)

  // 落库事件到达 → 重拉消息（live 层只声明「已成历史」，不自己拼历史）
  useEffect(() => {
    if (reloadToken > 0) reloadMessages()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reloadToken])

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
    const onPop = () => setRoute(parseRoute())
    window.addEventListener('popstate', onPop)
    return () => window.removeEventListener('popstate', onPop)
  }, [])

  const go = useCallback((next: Route) => {
    const url =
      next.view === 'settings'
        ? next.id
          ? `/settings?s=${encodeURIComponent(next.id)}`
          : '/settings'
        : next.id
          ? `/s/${encodeURIComponent(next.id)}`
          : '/'
    window.history.pushState({}, '', url)
    setRoute(next)
    setDrawer(false)
  }, [])

  const rename = async (s: SessionRow) => {
    const next = window.prompt('会话标题', s.title)
    if (next === null || !next.trim() || next === s.title) return
    await api.renameSession(s.id, next.trim())
    reloadSessions()
  }

  const sidebar = (
    <Sidebar
      sessions={sessions}
      currentId={currentId}
      onPick={(id) => go({ view: 'chat', id })}
      onNew={(id) => go({ view: 'chat', id })}
      onSettings={() => {
        setTab('general')
        go({ view: 'settings', id: currentId })
      }}
      onChanged={reloadSessions}
      onClose={() => setDrawer(false)}
    />
  )

  return (
    <>
      <div className={`app${currentId ? '' : ' app--noaside'}`}>
        {sidebar}

        <main className="app__main">
          <header className="app__header">
            <button
              type="button"
              className="iconbtn rail-toggle"
              aria-label="会话列表"
              onClick={() => setDrawer(true)}
            >
              ☰
            </button>
            <span className="app__brand">coder</span>
            {session ? (
              <button
                type="button"
                className="app__title"
                onClick={() => void rename(session)}
                title="点击重命名"
              >
                {session.title || '（未命名会话）'}
              </button>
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

          {session ? (
            <Chat
              key={session.id}
              session={session}
              messages={messages}
              live={live}
              queue={queue}
              goal={goal}
              onRefetch={reloadMessages}
              onSessions={reloadSessions}
              onGoal={reloadGoal}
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
            {tokens ? (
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
          <div className="rail rail--open">{sidebar}</div>
        </>
      ) : null}

      {route.view === 'settings' ? (
        <Modal
          wide
          title="设置"
          onClose={() => go({ view: 'chat', id: currentId })}
          footer={
            <Button tone="primary" onClick={() => go({ view: 'chat', id: currentId })}>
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
          />
        </Modal>
      ) : null}

      {gate ? <Gate onPass={() => setGate(false)} /> : null}
    </>
  )
}

/** 局域网口令门：覆盖在一切之上（此刻背后每一块都是 401）。 */
function Gate({ onPass }: { onPass: () => void }) {
  const [token, setToken] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  return (
    <div className="gate">
      <form
        className="gate__card"
        onSubmit={async (e) => {
          e.preventDefault()
          setBusy(true)
          setErr(null)
          try {
            await api.login(token.trim())
            onPass()
            window.location.reload()
          } catch (e2) {
            setErr(e2 instanceof Error ? e2.message : String(e2))
          } finally {
            setBusy(false)
          }
        }}
      >
        <h1>需要口令</h1>
        <p>这台设备通过局域网访问，请输入服务端「设置 → 通用」里显示的访问口令。</p>
        <input
          type="password"
          value={token}
          autoFocus
          placeholder="访问口令"
          onChange={(e) => setToken(e.target.value)}
          style={{
            padding: '10px 14px',
            borderRadius: 12,
            border: '1px solid var(--line)',
            background: 'var(--bg)',
            color: 'var(--text)',
          }}
        />
        {err ? <p className="gate__err">{err}</p> : null}
        <Button tone="primary" type="submit" disabled={busy || !token.trim()}>
          {busy ? '验证中…' : '进入'}
        </Button>
      </form>
    </div>
  )
}
