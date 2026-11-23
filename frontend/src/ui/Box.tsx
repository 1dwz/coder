import type { CSSProperties, ReactNode } from 'react'

import './ui.css'

/**
 * Box：带边框的分组容器（设置页表单分组、面板标题区）。
 *
 * 为什么不用 `<fieldset>`：终端风格的「框」需要控制 title 的对齐与内边距，
 * fieldset 的 legend 会被浏览器强制排版（不同引擎不一样）。无障碍交给
 * `role="group"` + `aria-label`，语义等价而样式可控。
 *
 * 布局约束（PLAN §5.1）：**禁止**用 box-drawing 字符（├ ─ │）画框——
 * 它们是 ambiguous width，CJK 字体会把 `─` 渲染成两格，对不齐。边框一律 CSS。
 */
export function Box({
  title,
  children,
  tone = 'plain',
  className,
  style,
  id,
}: {
  title?: ReactNode
  children: ReactNode
  /** plain=普通框；flat=无底色；band=淡绿底（工具输出/结论卡） */
  tone?: 'plain' | 'flat' | 'band'
  className?: string
  style?: CSSProperties
  /**
   * 稳定 DOM id。给需要一个「可以滚过去」的锛点用（上下文检查点卡：
   * 它落在对话流最上面，用户盯着底部，提示条上的「定位」靠这个 id）。
   */
  id?: string
}) {
  return (
    <section
      id={id}
      className={['u-box', `u-box--${tone}`, className].filter(Boolean).join(' ')}
      style={style}
      {...(title ? { 'aria-label': typeof title === 'string' ? title : undefined } : {})}
      role={title ? 'group' : undefined}
    >
      {title ? <header className="u-box__title">{title}</header> : null}
      <div className="u-box__body">{children}</div>
    </section>
  )
}
