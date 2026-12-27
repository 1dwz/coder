/**
 * 会话角色切换：输入区 chip 打开的弹层（与 `ModelMenu` 同一形态）。
 *
 * 为什么是 hook 而不是组件：`open()` 由工具栏上的「角色」chip 触发，而弹层必须是 `.composer`
 * 的直接子节点（`position: absolute` 相对它定位、从输入区**向上**展开）。包进同一个组件会让
 * 弹层落进 `.composer__box`，`:focus-within` 被弹层按钮点亮、Tab 顺序与浮层层叠也跟着变
 * （与 `ModelMenu` 同一条理由）。
 *
 * 事实全部来自服务端：清单 / 全局默认 / 会话绑定 / 锁定都读 `GET /api/agents?session_id=`，
 * 切换走 `POST /api/agents/select`（带 `session_id` = 只改这一条会话）。**前端不自己判锁**：
 * 后端回 409 时把那句话原样显示，并重拉一次让界面回到权威读数。
 *
 * 判据（能不能选 / 当前是谁 / 受限徽标）住 `role-menu.ts` 一份，设置页共用。
 */
import { useEffect, useRef, useState } from 'react'

import { api } from '../../api/client'
import { describeError, usePoll } from '../../state/hooks'
import type { SessionRow } from '../../api/types'
import { Button } from '../../components/kit'
import { capsLabel, effectiveId, pickBlockReason, roleHint, roleLabel, roleSummary, selectableRows } from './role-menu'

/** 首条 user 消息落库 → 角色锁定。这是 chip 上「已锁定」标记唯一需要被动刷新的时机。 */
const ROLE_LOCK_EVENT = 'coder:role-lock'

/** 消息重拉后通知角色读数复核一次（`Chat` 在 reloadToken 变化时派发）。 */
export function notifyRoleLock(): void {
  window.dispatchEvent(new CustomEvent(ROLE_LOCK_EVENT))
}

export function useRoleMenu(session: SessionRow) {
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState<string | null>(null)
  const [actErr, setActErr] = useState<string | null>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  // 常驻一次拉取（不轮询）：chip 关着时也要显示真实角色名。只在打开时拉会让关着的 chip
  // 永远写「读取中…」——入口没有读数，用户看不出当前身份（2026-12-28 实测截图）。
  const { data, error, reload } = usePoll(() => api.agents(session.id), [session.id], 0)
  // 锁定是服务端事实（库里有没有 user 消息）：首条消息落库后复核一次，不自己按历史行判。
  const lockedSeen = useRef(false)
  useEffect(() => {
    const onLock = () => {
      if (lockedSeen.current) return
      reload()
    }
    window.addEventListener(ROLE_LOCK_EVENT, onLock)
    return () => window.removeEventListener(ROLE_LOCK_EVENT, onLock)
  }, [reload])
  useEffect(() => {
    lockedSeen.current = data?.locked === true
  }, [data])

  useEffect(() => {
    if (!open) return undefined
    const t = window.setTimeout(() => menuRef.current?.focus(), 0)
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) setOpen(false)
    }
    const onDown = (e: MouseEvent) => {
      const t2 = e.target instanceof Node ? e.target : null
      if (t2 && menuRef.current?.contains(t2)) return
      // chip 自己也算「内部」：否则 mousedown 先关掉弹层，click 再把它打开（点一下等于没反应）。
      if (t2 instanceof Element && t2.closest('[data-rolemenu-trigger]')) return
      setOpen(false)
    }
    document.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.clearTimeout(t)
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  // 当前项可能在列表深处（本机 13 个角色）：打开时把它滚进视口。
  useEffect(() => {
    if (!open || !data) return undefined
    const t = window.setTimeout(() => {
      const cur = menuRef.current?.querySelector('.modelmenu__row--cur')
      if (cur instanceof HTMLElement) cur.scrollIntoView({ block: 'nearest' })
    }, 0)
    return () => window.clearTimeout(t)
  }, [open, data])

  const locked = data?.locked === true
  const current = effectiveId(data, session.id)

  const pick = async (id: string) => {
    setBusy(id)
    setActErr(null)
    try {
      await api.selectAgent(id, session.id)
      setOpen(false)
      reload()
    } catch (e) {
      setActErr(describeError(e))
      // 409（会话已开口）等权威判定：重拉一次，让锁定提示与当前角色回到服务端读数。
      reload()
    } finally {
      setBusy(null)
    }
  }

  const openSettings = () => {
    setOpen(false)
    window.dispatchEvent(new CustomEvent('coder:open-settings', { detail: { tab: 'agents' } }))
  }

  const rows = selectableRows(data)
  const menu = open ? (
    <div
      ref={menuRef}
      className="composer__menu modelmenu rolemenu"
      role="dialog"
      aria-label="切换会话角色"
      tabIndex={-1}
    >
      <header className="rolemenu__head">
        <span className="rolemenu__title">会话角色</span>
        <span className="rolemenu__sub">
          {locked ? '本会话已开始，角色已锁定' : '只作用当前会话；发出第一条消息后锁定'}
        </span>
      </header>

      <div className="modelmenu__list" role="listbox" aria-label="会话角色">
        {rows.map((a) => {
          const cur = a.id === current
          const blocked = pickBlockReason(a, { sessionId: session.id, locked, current })
          const cap = capsLabel(a)
          return (
            <button
              key={a.id}
              type="button"
              role="option"
              aria-selected={cur}
              className={`modelmenu__row rolemenu__row${cur ? ' modelmenu__row--cur' : ''}${cur ? ' rolemenu__row--cur' : ''}`}
              disabled={Boolean(blocked) || busy === a.id}
              title={blocked ?? roleHint(a)}
              onClick={() => void pick(a.id)}
            >
              <span className="modelmenu__bolt" aria-hidden>
                ◈
              </span>
              <span className="rolemenu__main">
                <span className="modelmenu__name">{roleLabel(a)}</span>
                <span className="rolemenu__hint">{roleHint(a)}</span>
              </span>
              <span className="modelmenu__tail">
                {busy === a.id ? '切换中…' : cur ? '当前' : cap ? cap : a.builtin ? '' : '外部'}
              </span>
            </button>
          )
        })}

        {!data && !error ? <div className="modelmenu__msg">读取角色中…</div> : null}
        {data && rows.length === 0 ? (
          <div className="modelmenu__msg">没有可选的入口角色（专业角色只能由派发指定）</div>
        ) : null}
        {error ? (
          <div className="modelmenu__msg modelmenu__msg--err">
            <span>读取角色失败：{error}</span>
            <Button size="sm" tone="ghost" onClick={reload}>
              重试
            </Button>
          </div>
        ) : null}
        {actErr ? <div className="modelmenu__msg modelmenu__msg--err">{actErr}</div> : null}
      </div>

      <footer className="modelmenu__foot">
        <button type="button" className="modelmenu__manage" onClick={openSettings}>
          <span aria-hidden>⚙</span>
          <span>角色管理（导入 / 导出 / 正文）</span>
        </button>
      </footer>
    </div>
  ) : null

  return { menu, open: () => setOpen(true), summary: roleSummary(data, session.id, error) }
}