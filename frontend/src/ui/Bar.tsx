import type { ReactNode } from 'react'

/**
 * Bar：单行色带（失联横幅、业务错误、状态提示、目标条）。
 *
 * `role` 由语义决定而不是调用方随手给：
 * - `alert`：需要立刻打断（失联、错误）——屏幕阅读器立即朗读；
 * - `status`：可稍后知道（重连计数、保存成功）——礼貌播报、不打断；
 * - `plain`：装饰性信息，不参与无障碍播报。
 *
 * 为什么给默认值：调用方十有八九不会写 role，而「错误却没人播报」是这类横幅
 * 最常见也最难察觉的缺陷（I10：流式区用 aria-live=polite 同一套道理）。
 */
export function Bar({
  children,
  tone = 'info',
  role = 'status',
  action,
}: {
  children: ReactNode
  tone?: 'info' | 'ok' | 'warn' | 'err'
  role?: 'alert' | 'status' | 'plain'
  /** 右侧操作区（如「重试」「关闭」） */
  action?: ReactNode
}) {
  return (
    <div
      className={`u-bar u-bar--${tone}`}
      role={role === 'plain' ? undefined : role}
    >
      <span className="u-bar__grow">{children}</span>
      {action}
    </div>
  )
}
