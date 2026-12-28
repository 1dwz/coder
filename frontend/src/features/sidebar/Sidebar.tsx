/** 左侧栏：顶栏工具、新的任务 / 自动化 / 搜索、按工作区分组的会话列表（悬停六点菜单：重命名 / 永久删除）。 */
import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from 'react'

import { api } from '../../api/client'
import { baseName } from '../../text/fmt'
import { describeError } from '../../state/hooks'
import { runIsActive } from '../../api/sse'
import type { SessionRow } from '../../api/types'
import type { WorkspaceName } from '../../api/types.extra'
import { WorkspacePicker, normCwd } from './WorkspacePicker'
import {
  ArrowLeftIcon,
  ArrowRightIcon,
  CalendarClockIcon,
  DotsIcon,
  EditIcon,
  FolderIcon,
  GearIcon,
  GripIcon,
  MenuIcon,
  PanelLeftIcon,
  PlusIcon,
  SearchIcon,
  StarIcon,
  TrashIcon,
} from './icons'

type WsGroup = { cwd: string; list: SessionRow[] }

const ROW_MENU_W = 196
const ROW_MENU_H = 112
/** 工作区「⋯」菜单：三条条目 + 一条分隔线（尺寸用于算上/下翻面，不负责样式）。 */
const WS_MENU_W = 196
const WS_MENU_H = 150

export function Sidebar({
  sessions,
  currentId,
  onPick,
  onNew,
  onSettings,
  onSchedules,
  onChanged,
  onClose,
  onCollapse,
  onBack,
  onForward,
  canBack,
  canForward,
  open,
  hasMore,
  onLoadMore,
}: {
  sessions: SessionRow[]
  currentId: string | null
  onPick: (id: string) => void
  onNew: (id: string) => void
  onSettings: () => void
  onSchedules: () => void
  onChanged: () => void
  onClose?: () => void
  /** 宽屏顶栏的侧栏开关：收起侧栏（抽屉形态改用 onClose）。 */
  onCollapse?: () => void
  onBack: () => void
  onForward: () => void
  canBack: boolean
  canForward: boolean
  /** 窄屏抽屉形态：同一个 aside 直接换成 fixed 浮层（不能再套一层 .rail，否则内层被 display:none 隐掉）。 */
  open?: boolean
  hasMore?: boolean
  onLoadMore?: () => void
}) {
  const [query, setQuery] = useState('')
  const [searchOpen, setSearchOpen] = useState(false)
  const [creating, setCreating] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<string | null>(null)
  const [pins, setPins] = useState<string[]>([])
  const [names, setNames] = useState<WorkspaceName[]>([])
  const [namesErr, setNamesErr] = useState<string | null>(null)
  const [renamingWs, setRenamingWs] = useState<string | null>(null)
  const [wsDraft, setWsDraft] = useState('')
  const wsSubmitting = useRef(false)
  const [picker, setPicker] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const [rowMenu, setRowMenu] = useState<{ id: string; x: number; y: number } | null>(null)
  // 工作区标题行的「⋯」菜单（重命名 / 置顶 / 在此新建会话）。
  // 三个图标并排在那里又小又难认（点击区 22px、只在悬停时冒出来）——收进一个菜单，
  // 选项写成文字。key 是 `normCwd(cwd)`，与分组键同源。
  const [wsMenu, setWsMenu] = useState<{ key: string; x: number; y: number } | null>(null)
  const searchRef = useRef<HTMLInputElement>(null)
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
    api.workspaceNames()
      .then((r) => {
        if (alive) setNames(r.names ?? [])
      })
      .catch((e: unknown) => {
        if (alive) setNamesErr(`工作区别名读取失败（标题暂时显示目录名）：${describeError(e)}`)
      })
    return () => {
      alive = false
    }
  }, [])

  const aliasOf = (cwd: string): string => {
    const key = normCwd(cwd)
    return names.find((n) => normCwd(n.cwd) === key)?.name ?? ''
  }

  const submitWsRename = async (cwd: string) => {
    if (wsSubmitting.current) return
    const current = aliasOf(cwd)
    const next = wsDraft.trim()
    if (next === current) {
      setRenamingWs(null)
      return
    }
    wsSubmitting.current = true
    setErr(null)
    try {
      const r = await api.renameWorkspace(cwd, next)
      setNames(r.names ?? [])
      setRenamingWs(null)
    } catch (e) {
      setErr(`重命名工作区失败：${describeError(e)}`)
    } finally {
      wsSubmitting.current = false
    }
  }

  useEffect(() => {
    if (searchOpen) searchRef.current?.focus()
  }, [searchOpen])

  useEffect(() => {
    if (!rowMenu && !menuOpen && !wsMenu) return undefined
    const onDown = (e: PointerEvent) => {
      const t = e.target
      if (t instanceof Element && t.closest('[data-rail-menu]')) return
      setRowMenu(null)
      setMenuOpen(false)
      setWsMenu(null)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setRowMenu(null)
        setMenuOpen(false)
        setWsMenu(null)
      }
    }
    window.addEventListener('pointerdown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [rowMenu, menuOpen, wsMenu])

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

  const toggleSearch = () => {
    if (searchOpen) setQuery('')
    setSearchOpen(!searchOpen)
  }

  const openRowMenu = (e: MouseEvent<HTMLButtonElement>, id: string) => {
    if (rowMenu?.id === id) {
      setRowMenu(null)
      return
    }
    const r = e.currentTarget.getBoundingClientRect()
    const x = Math.max(8, Math.min(r.right - ROW_MENU_W, window.innerWidth - ROW_MENU_W - 8))
    const y =
      r.bottom + 6 + ROW_MENU_H > window.innerHeight
        ? Math.max(8, r.top - ROW_MENU_H - 6)
        : r.bottom + 6
    setConfirm(null)
    setMenuOpen(false)
    setWsMenu(null)
    setRowMenu({ id, x, y })
  }

  /** 工作区标题行「⋯」：菜单位置跟按钮对齐（右边放不下往左挪、下面放不下翻到上面）。 */
  const openWsMenu = (e: MouseEvent<HTMLButtonElement>, key: string) => {
    if (wsMenu?.key === key) {
      setWsMenu(null)
      return
    }
    const r = e.currentTarget.getBoundingClientRect()
    const x = Math.max(8, Math.min(r.right - WS_MENU_W, window.innerWidth - WS_MENU_W - 8))
    const y =
      r.bottom + 6 + WS_MENU_H > window.innerHeight
        ? Math.max(8, r.top - WS_MENU_H - 6)
        : r.bottom + 6
    setRowMenu(null)
    setMenuOpen(false)
    setWsMenu({ key, x, y })
  }

  const rename = async (s: SessionRow) => {
    setRowMenu(null)
    const next = window.prompt('会话标题', s.title)
    if (next === null || !next.trim() || next === s.title) return
    setErr(null)
    try {
      await api.renameSession(s.id, next.trim())
      onChanged()
    } catch (e) {
      setErr(describeError(e))
    }
  }

  const remove = async (id: string) => {
    if (confirm !== id) {
      setConfirm(id)
      window.setTimeout(() => setConfirm((c) => (c === id ? null : c)), 3000)
      return
    }
    setConfirm(null)
    setRowMenu(null)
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
    const key = normCwd(cwd)
    const alias = aliasOf(cwd)
    const name = alias || baseName(cwd) || cwd
    return (
      <section className="rail__group" key={key}>
        <div className="rail__grouphead" title={alias ? `${alias}\n${cwd}` : cwd}>
          <span className="rail__folder">
            <FolderIcon />
          </span>
          {renamingWs === key ? (
            <input
              className="rail__rename"
              value={wsDraft}
              autoFocus
              aria-label={`重命名工作区 ${name}`}
              placeholder="留空 = 回落目录名"
              onFocus={(e) => e.currentTarget.select()}
              onChange={(e) => setWsDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return
                if (e.key === 'Escape') {
                  e.preventDefault()
                  setWsDraft(aliasOf(cwd))
                  setRenamingWs(null)
                  return
                }
                if (e.key === 'Enter') {
                  e.preventDefault()
                  void submitWsRename(cwd)
                }
              }}
              onBlur={() => void submitWsRename(cwd)}
            />
          ) : (
            <>
              <span className="rail__grouplabel">{name}</span>
              {pinned ? (
                <span className="rail__pinmark" role="img" aria-label="已置顶" title="已置顶">
                  <StarIcon filled />
                </span>
              ) : null}
              <button
                type="button"
                className={`rail__grouptool${wsMenu?.key === key ? ' rail__grouptool--open' : ''}`}
                title="工作区操作（重命名 / 置顶 / 在此新建会话）"
                aria-label={`工作区操作 ${name}`}
                aria-haspopup="menu"
                aria-expanded={wsMenu?.key === key}
                data-rail-menu
                onClick={(e) => openWsMenu(e, key)}
              >
                <DotsIcon />
              </button>
            </>
          )}
        </div>
        {list.length === 0 ? <p className="rail__grouphint">暂无会话</p> : null}
        {list.map((s) => {
          const ask = Boolean(s.active_run?.pending_ask)
          const run = runIsActive(s.active_run?.status)
          return (
            <div
              key={s.id}
              className={`rail__row${rowMenu?.id === s.id ? ' rail__row--menu' : ''}`}
            >
              <button
                type="button"
                className={`rail__item${s.id === currentId ? ' rail__item--on' : ''}`}
                onClick={() => {
                  onPick(s.id)
                  onClose?.()
                }}
                title={`${s.title}\n${s.cwd}`}
              >
                {ask || run ? (
                  <span className={`rail__dot${ask ? ' rail__dot--ask' : ' rail__dot--run'}`} />
                ) : null}
                <span className="rail__label">{s.title || '（未命名会话）'}</span>
                {s.queued > 0 ? <span className="rail__time">+{s.queued}</span> : null}
              </button>
              <button
                type="button"
                className={`rail__more${rowMenu?.id === s.id ? ' rail__more--open' : ''}`}
                aria-label={`会话操作 ${s.title}`}
                title="会话操作"
                data-rail-menu
                onClick={(e) => openRowMenu(e, s.id)}
              >
                <GripIcon />
              </button>
            </div>
          )
        })}
      </section>
    )
  }

  const menuSession = rowMenu ? sessions.find((s) => s.id === rowMenu.id) ?? null : null

  // 「⋯」菜单要操作的那个工作区：先从置顶分组找、再从普通分组找（分组对象才有真实 cwd）。
  const wsTarget = wsMenu
    ? (() => {
        const pin = pinnedGroups.find((g) => normCwd(g.cwd) === wsMenu.key)
        if (pin) return { cwd: pin.cwd, pinned: true }
        const rest = groups.find((g) => normCwd(g.cwd) === wsMenu.key)
        return rest ? { cwd: rest.cwd, pinned: false } : null
      })()
    : null

  return (
    <>
      <aside className={`rail${open ? ' rail--open' : ''}`} aria-label="会话">
        <div className="rail__top">
          <div className="rail__toolbar">
            <button
              type="button"
              className="rail__tool"
              title={open ? '关闭侧栏' : '收起侧栏'}
              aria-label={open ? '关闭侧栏' : '收起侧栏'}
              onClick={() => (open ? onClose?.() : onCollapse?.())}
            >
              <PanelLeftIcon />
            </button>
            <button
              type="button"
              className="rail__tool"
              title="后退"
              aria-label="后退"
              disabled={!canBack}
              onClick={onBack}
            >
              <ArrowLeftIcon />
            </button>
            <button
              type="button"
              className="rail__tool"
              title="前进"
              aria-label="前进"
              disabled={!canForward}
              onClick={onForward}
            >
              <ArrowRightIcon />
            </button>
            <button
              type="button"
              className="rail__tool"
              title="菜单"
              aria-label="菜单"
              aria-expanded={menuOpen}
              data-rail-menu
              onClick={() => setMenuOpen((v) => !v)}
            >
              <MenuIcon />
            </button>
            {menuOpen ? (
              <div className="rail__popmenu" role="menu" data-rail-menu>
                <button
                  type="button"
                  className="rail__menuitem"
                  role="menuitem"
                  onClick={() => {
                    setMenuOpen(false)
                    onSettings()
                  }}
                >
                  <GearIcon />
                  设置
                </button>
              </div>
            ) : null}
          </div>
        </div>

        <div className="rail__actions">
          <nav className="rail__nav" aria-label="侧栏导航">
            <button type="button" className="rail__navitem" onClick={() => setPicker(true)}>
              <PlusIcon />
              新的任务
            </button>
            <button type="button" className="rail__navitem" onClick={onSchedules}>
              <CalendarClockIcon />
              自动化
            </button>
            <button
              type="button"
              className={`rail__navitem${searchOpen ? ' rail__navitem--on' : ''}`}
              aria-expanded={searchOpen}
              onClick={toggleSearch}
            >
              <SearchIcon />
              搜索
            </button>
          </nav>
        </div>

        <div className="rail__search">
          {searchOpen ? (
            <>
              <input
                ref={searchRef}
                type="search"
                value={query}
                placeholder="搜索会话 / 工作区"
                aria-label="搜索会话"
                onChange={(e) => setQuery(e.target.value)}
              />
              {query ? (
                <button
                  type="button"
                  className="rail__clear"
                  aria-label="清除搜索"
                  onClick={() => setQuery('')}
                >
                  ✕
                </button>
              ) : null}
            </>
          ) : null}
        </div>

        <div
          className="rail__scroll"
          onScroll={() => {
            setRowMenu(null)
            setWsMenu(null)
          }}
        >
          {err ? <p className="notice notice--err">{err}</p> : null}
          {namesErr ? <p className="notice notice--warn">{namesErr}</p> : null}
          <p className="rail__section">工作区</p>
          {pinnedGroups.map((g) => renderGroup(g, true))}
          {groups.map((g) => renderGroup(g, false))}
          {pinnedGroups.length === 0 && groups.length === 0 ? (
            <p className="rail__grouphint">还没有会话</p>
          ) : null}
          {hasMore && onLoadMore ? (
            <button type="button" className="rail__loadmore" onClick={onLoadMore}>
              显示更早的会话
            </button>
          ) : null}
        </div>

        <div className="rail__foot">
          <span>{sessions.filter((s) => !s.parent_session_id).length} 个会话</span>
          <span className="app__grow" />
          <button type="button" className="rail__tool" title="设置" aria-label="设置" onClick={onSettings}>
            <GearIcon size={16} />
          </button>
        </div>
      </aside>

      {wsMenu && wsTarget ? (
        <div
          className="rail__rowmenu"
          role="menu"
          aria-label="工作区操作"
          data-rail-menu
          style={{ left: wsMenu.x, top: wsMenu.y }}
        >
          <button
            type="button"
            className="rail__menuitem"
            role="menuitem"
            onClick={() => {
              setWsMenu(null)
              setWsDraft(aliasOf(wsTarget.cwd))
              setRenamingWs(wsMenu.key)
            }}
          >
            <EditIcon />
            重命名工作区
          </button>
          <button
            type="button"
            className="rail__menuitem"
            role="menuitem"
            onClick={() => {
              setWsMenu(null)
              void togglePin(wsTarget.cwd)
            }}
          >
            <StarIcon filled={wsTarget.pinned} />
            {wsTarget.pinned ? '取消置顶' : '置顶工作区'}
          </button>
          <div className="rail__menusep" />
          <button
            type="button"
            className="rail__menuitem"
            role="menuitem"
            disabled={creating}
            onClick={() => {
              setWsMenu(null)
              void createAt(wsTarget.cwd)
            }}
          >
            <PlusIcon size={16} />
            在此新建会话
          </button>
        </div>
      ) : null}

      {rowMenu && menuSession ? (
        <div
          className="rail__rowmenu"
          role="menu"
          data-rail-menu
          style={{ left: rowMenu.x, top: rowMenu.y }}
        >
          <button
            type="button"
            className="rail__menuitem"
            role="menuitem"
            onClick={() => void rename(menuSession)}
          >
            <EditIcon />
            重命名
          </button>
          <div className="rail__menusep" />
          <button
            type="button"
            className="rail__menuitem rail__menuitem--danger"
            role="menuitem"
            onClick={() => void remove(menuSession.id)}
          >
            <TrashIcon />
            {confirm === menuSession.id ? '确认永久删除' : '永久删除'}
          </button>
        </div>
      ) : null}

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
