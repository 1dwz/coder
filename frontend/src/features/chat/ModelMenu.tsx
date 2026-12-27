/** 会话模型选择：chip 触发器 + 下拉弹窗（从 Composer 切出）。
 *
 * 为什么是 hook 而不是组件：chip 与菜单在 **DOM 里不在一处**——chip 在 `.composer__row`
 * 内，而菜单是 `.composer` 的直接子节点、在 `.composer__box` 之后（`position: absolute`
 * 相对 `.composer` 定位）。若把两者包进同一个组件，菜单随之落进 `.composer__box`，
 * `.composer__box:focus-within` 就会被菜单按钮点亮（焦点进菜单时整个输入框边框变 accent），
 * Tab 顺序与两个 `.composer__menu` 的层叠顺序也会跟着变。
 *
 * 所以本模块只产出一对 JSX 片段，由 Composer 各自摆回原位。
 *
 * 弹窗内容：头部（标题 + 提示 + 关闭）→ 搜索框（模型多时按名称/上游 id 过滤）→
 * 思考强度滑轨（圆点选等级，写会话级覆盖；「跟随默认」清除）→ 可滚列表（「跟随默认」+
 * 每个模型：名称、上游 id · 窗口、默认/视觉/思考等级/思考降级徽标、当前打勾）→ 底栏
 * 当前会话模型。Esc 或点外部关闭；打开时焦点落在搜索框。
 *
 * chip 显示：`⚡ 模型名 · 思考强度 ▾`（思考强度 = 会话覆盖 → 模型级 → 全局默认）。
 */
import { useEffect, useRef, useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { SessionRow, Settings } from '../../api/types'
import { Badge, Button } from '../../components/kit'
import { fmtTokens } from '../../text/fmt'

const LEVEL_LABELS: Record<string, string> = {
  off: '关闭',
  minimal: '最小',
  low: '低',
  medium: '中',
  high: '高',
  xhigh: '超高',
  max: '最大',
}

function levelLabel(level: string): string {
  return LEVEL_LABELS[level] ?? level
}

export function useModelMenu(session: SessionRow, onSessions: () => void) {
  const [settings, setSettings] = useState<Settings | null>(null)
  const [loadErr, setLoadErr] = useState<string | null>(null)
  const [actErr, setActErr] = useState<string | null>(null)
  const [retryTick, setRetryTick] = useState(0)
  const [modelMenu, setModelMenu] = useState(false)
  const [q, setQ] = useState('')
  const searchRef = useRef<HTMLInputElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const chipRef = useRef<HTMLButtonElement>(null)

  // 挂载时先拉一次（chip 上要显示思考强度），每次打开再拉一次（设置页可能刚改过列表）。
  useEffect(() => {
    let alive = true
    setLoadErr(null)
    void api
      .settings()
      .then((s) => {
        if (alive) setSettings(s)
      })
      .catch((e) => {
        if (alive && modelMenu) setLoadErr(describeError(e))
      })
    return () => {
      alive = false
    }
  }, [modelMenu, retryTick])

  useEffect(() => {
    if (!modelMenu) return
    const t = window.setTimeout(() => searchRef.current?.focus(), 0)
    return () => window.clearTimeout(t)
  }, [modelMenu])

  // 模型多（本机 53 条）时当前选中项可能在列表深处：打开时把它滚进视口。
  useEffect(() => {
    if (!modelMenu || !settings) return
    const t = window.setTimeout(() => {
      const cur = menuRef.current?.querySelector('.modelmenu__row--cur')
      if (cur instanceof HTMLElement) cur.scrollIntoView({ block: 'nearest' })
    }, 0)
    return () => window.clearTimeout(t)
  }, [modelMenu, settings])

  useEffect(() => {
    if (!modelMenu) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) setModelMenu(false)
    }
    const onDown = (e: MouseEvent) => {
      const t = e.target instanceof Node ? e.target : null
      if (!t) return
      if (menuRef.current?.contains(t) || chipRef.current?.contains(t)) return
      setModelMenu(false)
    }
    document.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [modelMenu])

  const pick = async (name: string) => {
    setActErr(null)
    try {
      await api.setSessionModel(session.id, name)
      setModelMenu(false)
      onSessions()
    } catch (e) {
      setActErr(describeError(e))
    }
  }

  const pickThinking = async (level: string) => {
    setActErr(null)
    try {
      await api.setSessionThinking(session.id, level)
      onSessions()
    } catch (e) {
      setActErr(describeError(e))
    }
  }

  const all = settings?.llm_models ?? []
  const active = settings?.llm_active ?? ''
  const degraded = settings?.thinking?.degraded ?? []
  const levels = settings?.thinking?.levels ?? []
  const curModelName = session.model ?? active
  const curModel = all.find((m) => m.name === curModelName)
  // 生效等级：会话覆盖 → 模型级 → 全局默认（与后端 `thinking_plan_for` 同一条链）。
  const effectiveLevel =
    (session.thinking_level ?? '') || curModel?.thinking_level || settings?.thinking_level || ''
  const needle = q.trim().toLowerCase()
  const shown = needle
    ? all.filter((m) =>
        [m.name, m.model, m.base_url].some((x) => (x ?? '').toLowerCase().includes(needle)),
      )
    : all

  const chip = (
    <button
      ref={chipRef}
      type="button"
      className={`composer__chip composer__chip--model${
        modelMenu ? ' composer__chip--open' : ''
      }${session.model ? ' composer__chip--override' : ''}`}
      title="会话模型与思考强度：只作用当前会话"
      aria-haspopup="dialog"
      aria-expanded={modelMenu}
      onClick={() => {
        setActErr(null)
        setQ('')
        setModelMenu((v) => !v)
      }}
    >
      <span className="composer__chipbolt" aria-hidden>
        ⚡
      </span>
      <span className="composer__chiptext">{session.model ?? '跟随默认'}</span>
      {effectiveLevel ? (
        <span className="composer__chiplvl">{levelLabel(effectiveLevel)}</span>
      ) : null}
      <span className="composer__caret" aria-hidden>
        ▾
      </span>
    </button>
  )

  const menu = modelMenu ? (
    <div
      ref={menuRef}
      className="composer__menu modelmenu"
      role="dialog"
      aria-label="切换会话模型"
    >
      <header className="modelmenu__head">
        <div className="modelmenu__titles">
          <b className="modelmenu__title">切换会话模型</b>
          <span className="modelmenu__hint">只作用当前会话 · 全局默认在「设置 → 模型」</span>
        </div>
        <button
          type="button"
          className="iconbtn modelmenu__close"
          title="关闭"
          aria-label="关闭模型菜单"
          onClick={() => setModelMenu(false)}
        >
          ✕
        </button>
      </header>

      <div className="modelmenu__searchwrap">
        <input
          ref={searchRef}
          type="text"
          className="modelmenu__search"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="搜索名称 / 上游 id"
          aria-label="搜索模型"
          spellCheck={false}
        />
        {settings ? (
          <span className="modelmenu__count">
            {shown.length}/{all.length}
          </span>
        ) : null}
      </div>

      {levels.length > 0 ? (
        <div className="modelmenu__think">
          <div className="modelmenu__thinkhead">
            <span className="modelmenu__thinklabel">思考强度</span>
            <span className="modelmenu__thinkcur">
              {effectiveLevel ? levelLabel(effectiveLevel) : '未指定'}
            </span>
            <span className="modelmenu__grow" />
            {session.thinking_level ? (
              <button
                type="button"
                className="modelmenu__reset"
                title="清除本会话的覆盖，回退模型级 / 全局默认"
                onClick={() => void pickThinking('')}
              >
                跟随默认
              </button>
            ) : null}
          </div>
          <div className="modelmenu__track" role="group" aria-label="思考强度">
            {levels.map((l) => {
              const on = effectiveLevel === l
              return (
                <button
                  key={l}
                  type="button"
                  className={`modelmenu__dot${on ? ' modelmenu__dot--on' : ''}`}
                  title={levelLabel(l)}
                  aria-label={`思考强度 ${levelLabel(l)}`}
                  aria-pressed={on}
                  onClick={() => void pickThinking(l)}
                />
              )
            })}
          </div>
          <div className="modelmenu__thinkends" aria-hidden>
            <span>最小</span>
            <span>最大</span>
          </div>
        </div>
      ) : null}

      <div className="modelmenu__list" role="listbox" aria-label="会话模型">
        <button
          type="button"
          role="option"
          aria-selected={!session.model}
          className={`modelmenu__row${!session.model ? ' modelmenu__row--cur' : ''}`}
          onClick={() => void pick('')}
        >
          <span className="modelmenu__main">
            <span className="modelmenu__name">跟随默认</span>
            <span className="modelmenu__sub">
              {active ? `全局默认：${active}` : '尚未设置全局默认模型'}
            </span>
          </span>
          {!session.model ? (
            <span className="modelmenu__check" aria-hidden>
              ✓
            </span>
          ) : null}
        </button>

        {shown.map((m) => {
          const cur = session.model === m.name
          return (
            <button
              key={`${m.name}::${m.model}`}
              type="button"
              role="option"
              aria-selected={cur}
              className={`modelmenu__row${cur ? ' modelmenu__row--cur' : ''}`}
              onClick={() => void pick(m.name)}
            >
              <span className="modelmenu__main">
                <span className="modelmenu__name">{m.name}</span>
                <span className="modelmenu__sub mono">
                  {m.model || '（无上游 id）'}
                  {m.context_window > 0 ? ` · ${fmtTokens(m.context_window)}` : ''}
                </span>
              </span>
              <span className="modelmenu__tags">
                {active === m.name ? <Badge tone="accent">默认</Badge> : null}
                {m.vision ? <Badge>视觉</Badge> : null}
                {m.thinking_level ? <Badge>思考 {levelLabel(m.thinking_level)}</Badge> : null}
                {degraded.includes(m.model) || degraded.includes(m.name) ? (
                  <Badge tone="warn">思考降级</Badge>
                ) : null}
              </span>
              {cur ? (
                <span className="modelmenu__check" aria-hidden>
                  ✓
                </span>
              ) : null}
            </button>
          )
        })}

        {!settings && !loadErr ? <div className="modelmenu__msg">读取模型中…</div> : null}
        {settings && all.length === 0 ? (
          <div className="modelmenu__msg">还没有配置模型。到「设置 → 模型」添加。</div>
        ) : null}
        {settings && all.length > 0 && shown.length === 0 ? (
          <div className="modelmenu__msg">没有匹配「{q.trim()}」的模型</div>
        ) : null}
        {loadErr ? (
          <div className="modelmenu__msg modelmenu__msg--err">
            <span>读取模型列表失败：{loadErr}</span>
            <Button size="sm" tone="ghost" onClick={() => setRetryTick((t) => t + 1)}>
              重试
            </Button>
          </div>
        ) : null}
        {actErr ? (
          <div className="modelmenu__msg modelmenu__msg--err">操作失败：{actErr}</div>
        ) : null}
      </div>

      <footer className="modelmenu__foot">
        {session.model ? (
          <span>
            当前会话：<b>{session.model}</b>
          </span>
        ) : (
          <span>当前会话跟随全局默认</span>
        )}
      </footer>
    </div>
  ) : null

  return { chip, menu }
}
