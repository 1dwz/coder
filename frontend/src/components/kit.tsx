/** 基础控件：按钮、徽标、模态、字段、开关、分段选择。只受 props 驱动，不认识业务。 */
import { useEffect, useRef, type ReactNode } from 'react'



export function Button({
  children,
  onClick,
  tone = 'default',
  size = 'md',
  disabled,
  title,
  ariaLabel,
  className = '',
  type = 'button',
}: {
  children: ReactNode
  onClick?: () => void
  tone?: 'default' | 'primary' | 'ghost' | 'danger'
  size?: 'sm' | 'md' | 'lg'
  disabled?: boolean
  title?: string
  ariaLabel?: string
  className?: string
  type?: 'button' | 'submit'
}) {
  const cls = ['btn', `btn--${tone}`, `btn--${size}`, className].filter(Boolean).join(' ')
  return (
    <button type={type} className={cls} onClick={onClick} disabled={disabled} title={title} aria-label={ariaLabel}>
      {children}
    </button>
  )
}

export function IconButton({
  children,
  onClick,
  title,
  ariaLabel,
  active,
  danger,
}: {
  children: ReactNode
  onClick?: () => void
  title: string
  ariaLabel?: string
  active?: boolean
  danger?: boolean
}) {
  return (
    <button
      type="button"
      className={`iconbtn${active ? ' iconbtn--on' : ''}${danger ? ' iconbtn--danger' : ''}`}
      onClick={onClick}
      title={title}
      aria-label={ariaLabel ?? title}
    >
      {children}
    </button>
  )
}

export function Badge({ children, tone = 'dim' }: { children: ReactNode; tone?: 'dim' | 'ok' | 'warn' | 'err' | 'accent' }) {
  return <span className={`badge badge--${tone}`}>{children}</span>
}

export function Chip({ children, onClick, title }: { children: ReactNode; onClick?: () => void; title?: string }) {
  return (
    <button type="button" className="chip" onClick={onClick} title={title}>
      {children}
    </button>
  )
}

/** 模态：Esc 关闭 + 焦点还原 + 背景滚动锁（三条都是可访问性底线，不是装饰）。 */
export function Modal({
  title,
  onClose,
  children,
  footer,
  wide,
}: {
  title: string
  onClose: () => void
  children: ReactNode
  footer?: ReactNode
  wide?: boolean
}) {
  const boxRef = useRef<HTMLDivElement>(null)
  const lastFocus = useRef<Element | null>(null)
  // `onClose` 常是内联箭头函数（每次父组件渲染都是新引用）。把它放进依赖会让 effect 每次
  // 重渲染都重跑一遍：重新抢焦点到弹窗容器并把 `lastFocus` 改成当时的活动元素——设置页里
  // App 每 3 秒的会话轮询一来，正在编辑的输入框就失焦（2026-12-27 实测）。
  // 用 ref 取最新回调，effect 只在挂载 / 卸载时各跑一次。
  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useEffect(() => {
    lastFocus.current = document.activeElement
    const prev = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) onCloseRef.current()
    }
    window.addEventListener('keydown', onKey)
    boxRef.current?.focus()
    return () => {
      window.removeEventListener('keydown', onKey)
      document.body.style.overflow = prev
      if (lastFocus.current instanceof HTMLElement) lastFocus.current.focus()
    }
  }, [])

  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={`modal${wide ? ' modal--wide' : ''}`} role="dialog" aria-modal="true" aria-label={title} tabIndex={-1} ref={boxRef}>
        <header className="modal__head">
          <h2 className="modal__title">{title}</h2>
          <IconButton title="关闭" onClick={onClose}>
            ✕
          </IconButton>
        </header>
        <div className="modal__body">{children}</div>
        {footer ? <footer className="modal__foot">{footer}</footer> : null}
      </div>
    </div>
  )
}

export function Field({
  label,
  hint,
  children,
}: {
  label: string
  hint?: string
  children: ReactNode
}) {
  return (
    <label className="field">
      <span className="field__label">{label}</span>
      <span className="field__control">{children}</span>
      {hint ? <span className="field__hint">{hint}</span> : null}
    </label>
  )
}

export function Toggle({
  checked,
  onChange,
  label,
}: {
  checked: boolean
  onChange: (v: boolean) => void
  label: string
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={`toggle${checked ? ' toggle--on' : ''}`}
      onClick={() => onChange(!checked)}
    >
      <span className="toggle__knob" />
    </button>
  )
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  ariaLabel,
}: {
  value: T
  options: { value: T; label: string }[]
  onChange: (v: T) => void
  ariaLabel: string
}) {
  return (
    <div className="segmented" role="group" aria-label={ariaLabel}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          className={`segmented__item${o.value === value ? ' segmented__item--on' : ''}`}
          aria-pressed={o.value === value}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  )
}

export function Spinner({ label }: { label?: string }) {
  return (
    <span className="spinner" role="status" aria-label={label ?? '加载中'}>
      <i />
      <i />
      <i />
    </span>
  )
}

export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <h3>{title}</h3>
      {children ? <p>{children}</p> : null}
    </div>
  )
}
