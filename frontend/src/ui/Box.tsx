import { useId, type CSSProperties, type ReactNode } from 'react'

import './ui.css'

/**
 * Box：带边框的分组容器（设置页表单分组、面板标题区）。
 *
 * 为什么不用 `<fieldset>`：终端风格的「框」需要控制 title 的对齐与内边距，
 * fieldset 的 legend 会被浏览器强制排版（不同引擎不一样）。无障碍交给
 * `role="group"` + `aria-labelledby`，语义等价而样式可控。
 *
 * **用 `aria-labelledby` 指向标题元素，不用 `aria-label`**：标题经常是 JSX
 * （右栏四块全是 `<span className=…>`，`GitBlock` 更是纯 `<span>`），而 `aria-label`
 * 只能收字符串——旧实现写的是 `typeof title === 'string' ? title : undefined`，
 * 于是那些块 `role="group"` 照加、名字却是**空的**（读屏只念「分组」），而注释还在声明
 * 「语义等价」（2026-12 审查 P3）。`aria-labelledby` 由读屏去读那个 header 的文本内容，
 * 字符串与 JSX 两种形态都对。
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
  // 标题元素的 id：`aria-labelledby` 要指向它。`useId` 在同一棵树上稳定且不重复。
  const headerId = useId()
  return (
    <section
      id={id}
      className={['u-box', `u-box--${tone}`, className].filter(Boolean).join(' ')}
      style={style}
      {...(title ? { 'aria-labelledby': headerId } : {})}
      role={title ? 'group' : undefined}
    >
      {title ? (
        <header className="u-box__title" id={headerId}>
          {title}
        </header>
      ) : null}
      <div className="u-box__body">{children}</div>
    </section>
  )
}
