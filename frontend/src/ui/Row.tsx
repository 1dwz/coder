import type { ReactNode } from 'react'

/**
 * Row：水平布局原子件。
 *
 * 为什么单独抽：终端界面里几乎每一行都是「左标签 + 右值」「一组按钮」这种形状，
 * 各自写 flex 会让 gap/对齐在几十处漂移（旧 `App.jsx` 就是 217KB 这么长出来的）。
 * 它只负责**布局**，不带任何颜色/边框——那是 Box / Bar / Badge 的事。
 */
export function Row({
  children,
  between,
  top,
  wrap,
  grow,
  className,
}: {
  children: ReactNode
  /** 两端对齐（左标签 + 右值） */
  between?: boolean
  /** 顶部对齐（多行文本旁挂操作按钮） */
  top?: boolean
  wrap?: boolean
  /** 占满剩余宽度（放进 Toolbar 时用） */
  grow?: boolean
  className?: string
}) {
  return (
    <div
      className={[
        'u-row',
        between ? 'u-row--between' : '',
        top ? 'u-row--top' : '',
        wrap ? 'u-row--wrap' : '',
        grow ? 'u-row--grow' : '',
        className,
      ]
        .filter(Boolean)
        .join(' ')}
    >
      {children}
    </div>
  )
}
