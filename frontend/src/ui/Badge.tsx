import type { ReactNode } from 'react'

/** 状态徽标：`✓ 通过` / `✗ 失败` / `已截断` 这类一眼可辨的小块。 */
export function Badge({
  children,
  tone = 'dim',
  title,
  className,
}: {
  children: ReactNode
  tone?: 'dim' | 'ok' | 'warn' | 'err'
  title?: string
  className?: string
}) {
  return (
    <span className={['u-badge', `u-badge--${tone}`, className].filter(Boolean).join(' ')} title={title}>
      {children}
    </span>
  )
}
