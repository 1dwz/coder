/** 会话模型选择：chip 触发器 + 下拉弹层 + 悬停详情卡（从 Composer 切出）。
 *
 * 为什么是 hook 而不是组件：chip 在 `.composer__row` 内，而弹层与详情卡是 `.composer` 的
 * 直接子节点（`position: absolute` 相对 `.composer` 定位）。若把它们包进同一个组件，
 * 弹层随之落进 `.composer__box`，`.composer__box:focus-within` 就会被弹层按钮点亮
 * （焦点进弹层时整个输入框边框变 accent），Tab 顺序与两个 `.composer__menu` 的层叠顺序
 * 也会跟着变。所以本模块只产出一对 JSX 片段，由 Composer 各自摆回原位。
 *
 * 设计对齐参考图（2026-12-27）：
 * - 弹层：分段标签「默认 / 自定义」→ 紧凑单行模型列表（当前项高亮）→ 底部「⚙ 模型管理」；
 * - 悬停/聚焦某行弹出左侧详情卡：名称、提供商、思考强度圆点滑轨（最小 ↔ 最大）；
 * - chip：`⚡ 模型名 思考强度 ▾`，位于输入区右侧（发送按钮旁）。
 *
 * 标签映射依据 `ModelCfg.source`：`local_gateway`（自动同步）→ 默认；其余（手工添加）→ 自定义。
 * 思考强度写**会话级覆盖**（`POST /api/sessions/:id/thinking`，只作用当前会话）；未覆盖时
 * 依次取模型自己的 `thinking_level` / 全局默认（与后端 `thinking_plan_for` 同一条链）。
 * 参考图顶部的「错峰折扣倒计时」条后端没有对应数据，不做假，故未实现。
 */
import { useEffect, useRef, useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { ModelCfg, SessionRow, Settings } from '../../api/types'
import { Button } from '../../components/kit'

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

function providerOf(baseUrl: string): string {
  const u = baseUrl.trim()
  if (!u) return '未填 Base URL'
  try {
    return `OpenAI Compatible · ${new URL(u).host}`
  } catch {
    return `OpenAI Compatible · ${u}`
  }
}

type TabKey = 'default' | 'custom'
const isAuto = (m: ModelCfg) => m.source === 'local_gateway'

export function useModelMenu(session: SessionRow, onSessions: () => void) {
  const [settings, setSettings] = useState<Settings | null>(null)
  const [loadErr, setLoadErr] = useState<string | null>(null)
  const [actErr, setActErr] = useState<string | null>(null)
  const [retryTick, setRetryTick] = useState(0)
  const [modelMenu, setModelMenu] = useState(false)
  const [tab, setTab] = useState<TabKey>('default')
  const [hover, setHover] = useState<ModelCfg | null>(null)
  const [cardPos, setCardPos] = useState<{ top: number; right: number } | null>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const chipRef = useRef<HTMLButtonElement>(null)
  const cardRef = useRef<HTMLDivElement>(null)
  const hideTimer = useRef<number | null>(null)
  const tabTouched = useRef(false)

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

  // 打开时：焦点落在弹层上、按当前模型来源选初始标签、清掉上次的悬停卡。
  useEffect(() => {
    if (!modelMenu) return
    tabTouched.current = false
    setHover(null)
    const t = window.setTimeout(() => menuRef.current?.focus(), 0)
    return () => window.clearTimeout(t)
  }, [modelMenu])

  useEffect(() => {
    if (!modelMenu || !settings || tabTouched.current) return
    const cur = (settings.llm_models ?? []).find(
      (m) => m.name === (session.model ?? settings.llm_active),
    )
    setTab(cur && cur.source && !isAuto(cur) ? 'custom' : 'default')
  }, [modelMenu, settings, session.model])

  // 模型多（本机 53 条）时当前选中项可能在列表深处：切标签/打开时把它滚进视口。
  useEffect(() => {
    if (!modelMenu || !settings) return
    const t = window.setTimeout(() => {
      const cur = menuRef.current?.querySelector('.modelmenu__row--cur')
      if (cur instanceof HTMLElement) cur.scrollIntoView({ block: 'nearest' })
    }, 0)
    return () => window.clearTimeout(t)
  }, [modelMenu, settings, tab])

  useEffect(() => {
    if (!modelMenu) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) setModelMenu(false)
    }
    const onDown = (e: MouseEvent) => {
      const t = e.target instanceof Node ? e.target : null
      if (!t) return
      if (
        menuRef.current?.contains(t) ||
        chipRef.current?.contains(t) ||
        cardRef.current?.contains(t)
      ) {
        return
      }
      setModelMenu(false)
    }
    document.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [modelMenu])

  useEffect(
    () => () => {
      if (hideTimer.current) window.clearTimeout(hideTimer.current)
    },
    [],
  )

  const hideCardSoon = () => {
    if (hideTimer.current) window.clearTimeout(hideTimer.current)
    hideTimer.current = window.setTimeout(() => {
      const overMenu = menuRef.current?.matches(':hover') ?? false
      const overCard = cardRef.current?.matches(':hover') ?? false
      if (!overMenu && !overCard) setHover(null)
    }, 220)
  }

  const cancelHide = () => {
    if (hideTimer.current) {
      window.clearTimeout(hideTimer.current)
      hideTimer.current = null
    }
  }

  const showCard = (m: ModelCfg, row: HTMLElement) => {
    cancelHide()
    setHover(m)
    const menu = menuRef.current
    const composer = menu?.parentElement
    if (menu && composer) {
      const cr = composer.getBoundingClientRect()
      const mr = menu.getBoundingClientRect()
      const rr = row.getBoundingClientRect()
      // 卡片在 `.composer` 坐标系里可以是负的 top（浮在输入区上方）；按**视口**夹住不越界。
      const h = cardRef.current?.offsetHeight ?? 168
      const absTop = Math.max(8, Math.min(rr.top - 6, window.innerHeight - h - 8))
      setCardPos({ top: absTop - cr.top, right: cr.right - mr.left + 14 })
    }
  }

  const pick = async (name: string) => {
    setActErr(null)
    try {
      await api.setSessionModel(session.id, name)
      setModelMenu(false)
      setHover(null)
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

  const openSettings = () => {
    setModelMenu(false)
    window.dispatchEvent(new CustomEvent('coder:open-settings', { detail: { tab: 'models' } }))
  }

  const all = settings?.llm_models ?? []
  const active = settings?.llm_active ?? ''
  const levels = settings?.thinking?.levels ?? []
  const curModelName = session.model ?? active
  const curModel = all.find((m) => m.name === curModelName)
  // 生效等级：会话覆盖 → 模型级 → 全局默认（与后端 `thinking_plan_for` 同一条链）。
  const effectiveLevel =
    (session.thinking_level ?? '') || curModel?.thinking_level || settings?.thinking_level || ''
  const hoverLevel = hover
    ? (session.thinking_level ?? '') || hover.thinking_level || settings?.thinking_level || ''
    : ''
  const tabModels = all.filter((m) => (tab === 'default' ? isAuto(m) : !isAuto(m)))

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
      tabIndex={-1}
    >
      <div className="modelmenu__tabs" role="tablist" aria-label="模型来源">
        {(['default', 'custom'] as TabKey[]).map((k) => (
          <button
            key={k}
            type="button"
            role="tab"
            aria-selected={tab === k}
            className={`modelmenu__tab${tab === k ? ' modelmenu__tab--on' : ''}`}
            onClick={() => {
              tabTouched.current = true
              setTab(k)
              setHover(null)
            }}
          >
            {k === 'default' ? '默认' : '自定义'}
          </button>
        ))}
      </div>

      <div
        className="modelmenu__list"
        role="listbox"
        aria-label="会话模型"
        onMouseLeave={hideCardSoon}
      >
        {tab === 'default' ? (
          <button
            type="button"
            role="option"
            aria-selected={!session.model}
            className={`modelmenu__row${!session.model ? ' modelmenu__row--cur' : ''}`}
            onClick={() => void pick('')}
          >
            <span className="modelmenu__bolt" aria-hidden>
              ⌂
            </span>
            <span className="modelmenu__name">跟随默认</span>
            <span className="modelmenu__tail">{active || '未设置'}</span>
          </button>
        ) : null}

        {tabModels.map((m) => {
          const cur = session.model === m.name
          return (
            <button
              key={`${m.name}::${m.model}`}
              type="button"
              role="option"
              aria-selected={cur}
              className={`modelmenu__row${cur ? ' modelmenu__row--cur' : ''}`}
              onMouseEnter={(e) => showCard(m, e.currentTarget)}
              onFocus={(e) => showCard(m, e.currentTarget)}
              onMouseLeave={hideCardSoon}
              onBlur={hideCardSoon}
              onClick={() => void pick(m.name)}
            >
              <span className="modelmenu__bolt" aria-hidden>
                ⚡
              </span>
              <span className="modelmenu__name">{m.name}</span>
              <span className="modelmenu__tail">
                {active === m.name ? '默认' : cur ? '✓' : ''}
              </span>
            </button>
          )
        })}

        {!settings && !loadErr ? <div className="modelmenu__msg">读取模型中…</div> : null}
        {settings && all.length === 0 ? (
          <div className="modelmenu__msg">还没有配置模型。到「模型管理」添加。</div>
        ) : null}
        {settings && all.length > 0 && tabModels.length === 0 ? (
          <div className="modelmenu__msg">
            {tab === 'default' ? '没有自动同步的模型' : '还没有自定义模型 · 在「模型管理」添加'}
          </div>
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
        <button type="button" className="modelmenu__manage" onClick={openSettings}>
          <span aria-hidden>⚙</span>
          <span>模型管理</span>
        </button>
      </footer>
    </div>
  ) : null

  const card =
    modelMenu && hover && cardPos && levels.length > 0 ? (
      <div
        ref={cardRef}
        className="modelcard"
        role="tooltip"
        style={{ top: cardPos.top, right: cardPos.right }}
        onMouseEnter={cancelHide}
        onMouseLeave={hideCardSoon}
      >
        <div className="modelcard__name">{hover.name}</div>
        <div className="modelcard__provider">{providerOf(hover.base_url)}</div>
        <div className="modelcard__sep" />
        <div className="modelcard__label">
          <span>思考强度</span>
          <i
            className="modelcard__info"
            title="只作用当前会话；未覆盖时依次取模型自己的等级、全局默认"
          >
            i
          </i>
        </div>
        <div className="modelcard__ends" aria-hidden>
          <span>最小</span>
          <span>最大</span>
        </div>
        <div className="modelcard__track" role="group" aria-label="思考强度">
          {levels.map((l) => {
            const on = hoverLevel === l
            return (
              <button
                key={l}
                type="button"
                className={`modelcard__dot${on ? ' modelcard__dot--on' : ''}`}
                title={levelLabel(l)}
                aria-label={`思考强度 ${levelLabel(l)}`}
                aria-pressed={on}
                onClick={() => void pickThinking(l)}
              />
            )
          })}
        </div>
        <div className="modelcard__foot">
          <span className="modelcard__level">
            {hoverLevel ? levelLabel(hoverLevel) : '未指定'}
          </span>
          {session.thinking_level ? (
            <button
              type="button"
              className="modelcard__reset"
              title="清除本会话的覆盖，回退模型级 / 全局默认"
              onClick={() => void pickThinking('')}
            >
              跟随默认
            </button>
          ) : null}
        </div>
      </div>
    ) : null

  return { chip, menu, card }
}