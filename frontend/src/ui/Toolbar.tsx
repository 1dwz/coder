import type { ReactNode } from 'react'

/** 工具栏：一组按钮/控件，自动换行（窄屏不该把按钮挤出屏幕）。 */
export function Toolbar({ children }: { children: ReactNode }) {
  return (
    <div className="u-toolbar" role="toolbar">
      {children}
    </div>
  )
}
