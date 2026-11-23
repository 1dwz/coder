import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react'

/**
 * 组字判据复用 `text/keyboard.ts` 的**唯一实现**——它比本组件更早存在，且已经被
 * 「输入框 Enter / Esc / 标题编辑」四处依赖。这里不放本地副本（本仓纪律：同一判据
 * 只许一处实现）。
 *
 * 注：`ui/**` 的分层禁令是「不得 import state / api / features / app / live」，
 * `text/**` 是纯函数层，不在禁令内（见 `gates/archBoundary.test.mjs` ①）。
 */
import { isImeComposing } from '@/text/keyboard'

/**
 * 工具栏里的**向上展开选择控件**（会话模型 / 角色预设共用这一份骨架）。
 *
 * # 为什么不是原生 `<select>`
 *
 * 输入区贴着屏幕底部，原生 `<select>` 的弹出方向由浏览器/OS 决定、CSS 管不到，
 * 向下弹会被视口裁掉。所以菜单必须自己画：`bottom: 100%` 锚在触发按钮上方。
 *
 * # 为什么抽成一份而不是两个组件各写一遍
 *
 * 两个选择器（「谁来答」的模型、「以什么身份答」的角色）行为要求完全相同，
 * 逐条抄一份就会各自漂移：一边补了「换会话收起」，另一边忘了，症状是
 * 「A 会话开着的菜单挂在 B 会话上」——不报错、不影响任何功能用例，只有人眼能发现。
 * 本仓的纪律是**同一判据只许一处实现**（见 `.coder/rules/长期维护规程.md`）。
 *
 * # 三条纪律（原生 select 白送、自己画就得自己接）
 *
 * 1. **键盘可达**：触发按钮 ↑/↓/Enter/Space 打开；菜单里 ↑/↓ 在**可用项**间循环、
 *    Enter/Space 选中、Esc 关闭并把焦点还给按钮、Tab 直接关闭。
 * 2. **点外部关闭**：`pointerdown` 挂在 document，且只在菜单打开时挂——常驻监听会让
 *    每个会话页都多一个全局事件。
 * 3. **读屏可懂**：按钮 `aria-haspopup="listbox"` + `aria-expanded` + `aria-controls`；
 *    菜单 `role="listbox"`、每项 `role="option"` + `aria-selected`。可访问名固定挂在
 *    **触发按钮**上（读屏先报「会话模型」这一格是什么），当前值另走 `aria-describedby`。
 *
 * # 高度由 `.u-btn--sm` 接管
 *
 * 触发按钮必须带 `u-btn u-btn--sm`：那条规则的 `min-height: 24px` 是可点尺寸下限
 * （WCAG 2.5.8）。历史缺陷：角色切换器曾是原生 `<select>`，实测只有 **19px** 高，
 * 而它是任务运行中唯一会**置灰仍可聚焦**的控件——点下去没反应只会被当成坏了。
 */

export type PickerOption = {
  /** 提交给调用方的值；同一菜单内必须唯一。 */
  value: string
  /** 主文案。 */
  label: string
  /** 不可选（失效项 / 缺 Base URL 的模型）：仍然渲染，让用户看见真相。 */
  disabled?: boolean
  /** 右侧补充说明（`角色带来 3 个技能` / `默认：glm-5.3`）。 */
  hint?: string
}

/** 菜单底部那行**不可选**摘要（如「角色带来 3 个技能 · 项目 5 个」）。 */
type PickerSummary = { text: string; title?: string }

export function ListPicker({
  id,
  label,
  value,
  options,
  summary,
  displayText,
  title,
  /** 触发按钮旁的补充说明（如「跟随默认」时实际生效的模型名）。 */
  note,
  /** 触发按钮的状态修饰类（`app__model-select--stale` 这类告警色）。 */
  triggerModifier,
  /** 读屏会读到的当前值（默认取 `displayText`）。 */
  valueText,
  disabled,
  busy,
  onChange,
}: {
  /** 稳定的组件标识：用来生成 `data-picker`，门禁与测试按它定位（不靠文案）。 */
  id: string
  /** 可访问名（＝这一格是什么）。菜单的 `aria-label` 同值。 */
  label: string
  /** 当前选中值；`''` 表示「跟随默认」这一类显式空值。 */
  value: string
  options: PickerOption[]
  summary?: PickerSummary
  displayText: string
  title: string
  note?: string
  triggerModifier?: string
  valueText?: string
  disabled?: boolean
  /** 提交中：触发按钮置忙，菜单在提交前收起。 */
  busy?: boolean
  onChange: (next: string) => void
}) {
  const [open, setOpen] = useState(false)
  const rootRef = useRef<HTMLDivElement>(null)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const listRef = useRef<HTMLUListElement>(null)
  const listId = useId()
  const valueId = useId()

  /** 菜单里当前可用的项（失效项不参与键盘导航与选中）。 */
  function enabledEls(): HTMLElement[] {
    return Array.from(
      listRef.current?.querySelectorAll<HTMLElement>('[role="option"]:not([aria-disabled="true"])') ??
        [],
    )
  }

  // 点空白关闭：只在打开时挂监听，避免常驻 document 事件。
  useEffect(() => {
    if (!open) return
    const onDown = (e: PointerEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', onDown)
    return () => document.removeEventListener('pointerdown', onDown)
  }, [open])

  // 打开时把焦点放到当前选中项（没有则第一项）——读屏用户随后可直接 ↑/↓ 浏览。
  useEffect(() => {
    if (!open) return
    const els = enabledEls()
    const selected = els.find((el) => el.dataset.value === value)
    ;(selected ?? els[0])?.focus()
  }, [open, value])

  // 禁用态（任务在跑）从外面落下来时，开着的菜单必须收起：留着一个能点的浮层，
  // 而触发按钮已经灰了，是"看起来能改、改了不生效"的一种。
  useEffect(() => {
    if (disabled) setOpen(false)
  }, [disabled])

  function commit(next: string) {
    setOpen(false)
    triggerRef.current?.focus()
    if (next === value || busy || disabled) return
    onChange(next)
  }

  function onTriggerKeyDown(e: KeyboardEvent<HTMLButtonElement>) {
    if (isImeComposing(e)) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      if (!open) setOpen(true)
    }
  }

  function onListKeyDown(e: KeyboardEvent<HTMLUListElement>) {
    if (isImeComposing(e)) return
    if (e.key === 'Escape') {
      e.preventDefault()
      setOpen(false)
      triggerRef.current?.focus()
      return
    }
    if (e.key === 'Tab') {
      // 让 Tab 正常离开控件，但菜单要收起（不能留一个悬浮的孤立列表）。
      setOpen(false)
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    const els = enabledEls()
    if (els.length === 0) return
    const idx = els.indexOf(document.activeElement as HTMLElement)
    const next = e.key === 'ArrowDown' ? (idx + 1) % els.length : (idx - 1 + els.length) % els.length
    e.preventDefault()
    els[next]?.focus()
  }

  const shown = valueText ?? displayText

  /**
   * 禁用（锁定 / 任务运行中）时把原因挂到 wrapper 上：
   * 有些浏览器**不给 disabled 按钮显示 `title`**，那条悬停提示就永远读不到。
   * 同时补 `app__model--locked`：`disabled` 自带的灰在深色主题上几乎看不出来，
   * 用户会以为「可以点但没反应」（样式见 `app.css` 同名规则）。
   */
  const lockedCls = disabled ? ' app__model--locked' : ''

  return (
    <div
      className={`app__model${lockedCls}`}
      ref={rootRef}
      data-picker={id}
      title={disabled ? title : undefined}
    >
      <button
        ref={triggerRef}
        type="button"
        className={`u-btn u-btn--sm app__model-select app__model-trigger${
          triggerModifier ? ` ${triggerModifier}` : ''
        }`}
        disabled={disabled || busy}
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-describedby={valueId}
        title={title}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={onTriggerKeyDown}
      >
        <span className="app__model-trigger-label">{displayText}</span>
        <span className="app__model-caret" aria-hidden="true">
          ▾
        </span>
      </button>
      {/* 当前值走 aria-describedby：按钮的可访问名固定是「这一格是什么」，值单独报出来。 */}
      <span className="sr-only" id={valueId}>
        当前：{shown}
      </span>
      {/*
        补充说明紧跟触发按钮（如「跟随默认」时实际生效的模型名）。
        **必须完整可读**：它的全部价值就是让人确认「现在到底在用什么」，
        被省略号截成两个怪字符等于没写（等宽字体下 ellipsis 落点最难看）。
      */}
      {note ? (
        <span className="app__model-hint" title={note}>
          {note}
        </span>
      ) : null}
      {open ? (
        <ul
          ref={listRef}
          id={listId}
          className="app__model-menu"
          role="listbox"
          aria-label={label}
          onKeyDown={onListKeyDown}
        >
          {options.map((o) => (
            <li
              key={o.value}
              role="option"
              aria-selected={o.value === value}
              aria-disabled={o.disabled || undefined}
              data-value={o.value}
              tabIndex={-1}
              className={o.value === value ? 'app__model-menu-current' : undefined}
              title={o.disabled ? o.label : undefined}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                if (!o.disabled) commit(o.value)
              }}
              onKeyDown={(e) => {
                if (isImeComposing(e)) return
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault()
                  if (!o.disabled) commit(o.value)
                }
              }}
            >
              <span className="app__model-menu-label">{o.label}</span>
              {o.hint ? (
                // hint 会被 CSS 截到 24ch（预设的 description 可以是一整段话）：
                // 全量放 `title`，需要细节的人悬停即可，不让它把菜单撑出横向滚动。
                <span className="app__model-menu-hint" title={o.hint}>
                  {o.hint}
                </span>
              ) : null}
            </li>
          ))}
          {/*
            摘要行**不是 option**：它不可选、不进 ↑/↓ 的循环。
            写在这里是因为它是"选之前先知道会得到什么"的那一行（角色带几个技能）。
          */}
          {summary ? (
            <li className="app__model-menu-note" role="presentation" title={summary.title}>
              {summary.text}
            </li>
          ) : null}
        </ul>
      ) : null}
    </div>
  )
}
