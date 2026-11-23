import type { ButtonHTMLAttributes, ReactNode } from 'react'

/**
 * Button：`ui/` 里唯一的按钮。
 *
 * 为什么不让调用方直接写 `<button>`：按钮的 focus 环、禁用态、danger 色是**无障碍**
 * 的一部分（对比度、可辨识的禁用态），散落写必然漏。终端风格里按钮很小，
 * `size="sm"` 用于工具行/徽标旁。
 *
 * 默认 `type="button"`：不写时 HTML 默认是 `submit`，放在任何 form 里都会意外提交
 * （本仓旧表单踩过这个坑）。
 *
 * ## `className` 必须**合并**而不是展开覆盖
 *
 * 旧写法是 `<button className={cls} {...rest}>`——`rest` 里带了 `className` 时会把它
 * **整个盖掉**，于是 `tone="primary"` 的实心底与 `size="sm"` 的小内边距一起消失，
 * 界面上只剩一个默认按钮，而**没有任何报错**（2026-11 改输入区时实测踩到：
 * 传 `className="f-composer__send"` 之后 `u-btn--primary` 不见了）。
 * 现在把 `className` 单独解出来拼进类列表，顺序固定为「基类 → tone → size → 调用方」。
 */
export function Button({
  children,
  tone = 'default',
  size = 'md',
  className,
  ...rest
}: {
  children: ReactNode
  tone?: 'default' | 'primary' | 'ghost' | 'danger'
  size?: 'md' | 'sm'
  /** 附加类（只追加，不替换——见文件头「className 必须合并」） */
  className?: string
} & ButtonHTMLAttributes<HTMLButtonElement>) {
  const cls = [
    'u-btn',
    tone !== 'default' ? `u-btn--${tone}` : '',
    size === 'sm' ? 'u-btn--sm' : '',
    className ?? '',
  ]
    .filter(Boolean)
    .join(' ')
  return (
    <button type="button" className={cls} {...rest}>
      {children}
    </button>
  )
}
