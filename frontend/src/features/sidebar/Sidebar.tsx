/** 左侧栏：新建会话（网页内工作区弹窗）、搜索、按工作区分组的会话列表、置顶工作区、设置入口。 */
import { useCallback, useEffect, useMemo, useState } from 'react'

import { api } from '../../api/client'
import { baseName, fmtWhen } from '../../text/fmt'
import { describeError } from '../../state/hooks'
import type { SessionRow } from '../../api/types'
import { Button, IconButton } from '../../components/kit'
import { WorkspacePicker, normCwd } from './WorkspacePicker'

type WsGroup = { cwd: string; list: SessionRow[] }

export function Sidebar({
  sessions,
  currentId,
  onPick,
  onNew,
  onSettings,
  onChanged,
  onClose,
  open,
}: {
  sessions: SessionRow[]
  currentId: string | null
  onPick: (id: string) => void
  onNew: (id: string) => void
  onSettings: () => void
  onChanged: () => void
  onClose?: () => void
  /** 窄屏抽屉形态：同一个 aside 直接换成 fixed 浮层（不能再套一层 .rail，否则内层被 display:none 隐掉）。 */
  open?: boolean
}) {
  const [query, setQuery] = useState('')
  const [creating, setCreating] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<string | null>(null)
  const [pins, setPins] = useState<string[]>([])
  const [picker, setPicker] = useState(false)
  // 稳定引用：Modal 的副作用依赖 onClose，内联箭头会让会话轮询每次都重跑焦点/滚动锁副作用。
  const closePicker = useCallback(() => setPicker(false), [])

  useEffect(() => {
    let alive = true
    api.pins()
      .then((r) => {
        if (alive) setPins(r.pins ?? [])
      })
      .catch((e: unknown) => {
        if (alive) setErr(describeError(e))
      })
    return () => {
      alive = false
    }
  }, [])

  const { pinnedGroups, groups } = useMemo(() => {
    const needle = query.trim().toLowerCase()
    const rows = sessions
      .filter((s) => !s.parent_session_id)
      .filter((s) =>
        needle ? `${s.title} ${s.cwd}`.toLowerCase().includes(needle) : true,
      )
    const map = new Map<string, WsGroup>()
    for (const s of rows) {
      const k = normCwd(s.cwd)
      const g = map.get(k) ?? { cwd: s.cwd, list: [] }
      g.list.push(s)
      map.set(k, g)
    }

    const pinnedKeys = new Set<string>()
    const pinned: WsGroup[] = []
    for (const p of pins) {
      const k = normCwd(p)
      if (!k || pinnedKeys.has(k)) continue
      pinnedKeys.add(k)
      const g = map.get(k)
      if (needle && !g && !p.toLowerCase().includes(needle)) continue
      pinned.push({ cwd: g?.cwd ?? p, list: g?.list ?? [] })
    }

    const rest = [...map.entries()]
      .filter(([k]) => !pinnedKeys.has(k))
      .map(([, g]) => g)
      .sort((a, b) =>
        (b.list[0]?.updated_at ?? '').localeCompare(a.list[0]?.updated_at ?? ''),
      )
    return { pinnedGroups: pinned, groups: rest }
  }, [sessions, pins, query])

  const togglePin = async (cwd: string) => {
    setErr(null)
    try {
      const r = await api.togglePin(cwd)
      setPins(r.pins ?? [])
    } catch (e) {
      setErr(describeError(e))
    }
  }

  const createAt = async (cwd: string) => {
    if (creating) return
    setCreating(true)
    setErr(null)
    try {
      const s = await api.createSession(cwd)
      onChanged()
      onNew(s.id)
      onClose?.()
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setCreating(false)
    }
  }

  const remove = async (id: string) => {
    if (confirm !== id) {
      setConfirm(id)
      window.setTimeout(() => setConfirm((c) => (c === id ? null : c)), 3000)
      return
    }
    setConfirm(null)
    setErr(null)
    try {
      await api.deleteSession(id)
      onChanged()
    } catch (e) {
      setErr(describeError(e))
    }
  }

  const renderGroup = (g: WsGroup, pinned: boolean) => {
    const cwd = g.cwd
    const list = g.list
    return (
      <section className="rail__group" key={normCwd(cwd)}>
        <div className="rail__grouphead" title={cwd}>
          <span className="rail__grouplabel">{baseName(cwd) || cwd}</span>
          <span className="rail__groupcount">{list.length}</span>
          <button
            type="button"
            className={`rail__grouptool${pinned ? ' rail__grouptool--on' : ''}`}
            title={pinned ? '取消置顶工作区' : '置顶工作区'}
            aria-label={pinned ? `取消置顶 ${cwd}` : `置顶 ${cwd}`}
            aria-pressed={pinned}
            onClick={() => void togglePin(cwd)}
          >
            {pinned ? '★' : '☆'}
          </button>
          <button
            type="button"
            className="rail__grouptool"
            title="在此工作区新建会话"
            aria-label={`在 ${baseName(cwd) || cwd} 新建会话`}
            onClick={() => void createAt(cwd)}
            disabled={creating}
          >
            ＋
          </button>
        </div>
        {list.length === 0 ? <p className="rail__grouphint">暂无会话</p> : null}
        {list.map((s) => {
          const ask = Boolean(s.active_run?.pending_ask)
          const run = s.active_run?.status === 'running' || s.active_run?.status === 'connecting'
          return (
            <div key={s.id} className="rail__row">
              <button
                type="button"
                className={`rail__item${s.id === currentId ? ' rail__item--on' : ''}`}
                onClick={() => {
                  onPick(s.id)
                  onClose?.()
                }}
                title={`${s.title}\n${s.cwd}`}
              >
                <span className={`rail__dot${ask ? ' rail__dot--ask' : run ? ' rail__dot--run' : ''}`} />
                <span className="rail__label">{s.title || '（未命名会话）'}</span>
                {s.queued > 0 ? <span className="rail__time">+{s.queued}</span> : null}
                <span className="rail__time">{fmtWhen(s.updated_at)}</span>
              </button>
              <button
                type="button"
                className="rail__del"
                aria-label={`删除会话 ${s.title}`}
                title={confirm === s.id ? '再点一次确认删除' : '删除会话'}
                onClick={() => void remove(s.id)}
                style={confirm === s.id ? { opacity: 1, color: 'var(--err)' } : undefined}
              >
                {confirm === s.id ? '确认' : '✕'}
              </button>
            </div>
          )
        })}
      </section>
    )
  }

  return (
    <>
      <aside className={`rail${open ? ' rail--open' : ''}`} aria-label="会话">
        <div className="rail__top">
          <span className="rail__logo" aria-hidden="true">
            C
          </span>
          <span className="rail__name">coder</span>
        </div>

        <div className="rail__actions">
          <Button tone="ghost" onClick={() => setPicker(true)}>
            ＋ 新建会话
          </Button>
        </div>

        <div className="rail__search">
          <input
            type="search"
            value={query}
            placeholder="搜索会话 / 工作区"
            aria-label="搜索会话"
            onChange={(e) => setQuery(e.target.value)}
          />
          {query ? (
            <button type="button" className="rail__clear" aria-label="清除搜索" onClick={() => setQuery('')}>
              ✕
            </button>
          ) : null}
        </div>

        <div className="rail__scroll">
          {err ? <p className="notice notice--err">{err}</p> : null}
          {pins.length > 0 && pinnedGroups.length > 0 ? (
            <p className="rail__section">置顶</p>
          ) : null}
          {pinnedGroups.map((g) => renderGroup(g, true))}
          {groups.length > 0 && pins.length > 0 && pinnedGroups.length > 0 ? (
            <p className="rail__section">工作区</p>
          ) : null}
          {groups.map((g) => renderGroup(g, false))}
          {pinnedGroups.length === 0 && groups.length === 0 ? (
            <p className="empty">还没有会话</p>
          ) : null}
        </div>

        <div className="rail__foot">
          <span>{sessions.filter((s) => !s.parent_session_id).length} 个会话</span>
          <span className="app__grow" />
          <IconButton title="设置" onClick={onSettings}>
            ⚙
          </IconButton>
        </div>
      </aside>

      {picker ? (
        <WorkspacePicker
          sessions={sessions}
          pins={pins}
          onClose={closePicker}
          onNew={(id) => {
            onChanged()
            onNew(id)
          }}
        />
      ) : null}
    </>
  )
}
