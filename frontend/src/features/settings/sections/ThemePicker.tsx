/** 设置 → 通用 → 主题：带实时色板预览的选择器。
 *
 * 每个选项直接渲染该主题自己的令牌（`data-theme` 作用域内的 CSS 变量），
 * 色板 = 页底 / 侧栏 / 卡片 / 强调 / 正文 / 代码底——选之前就能看见这套主题长什么样，
 * 而不是切过去才发现「差点意思」（2026-12-28 操作者反馈：新主题没有截图预览就加进去了）。
 * 色板颜色全部来自 tokens.css 的变量，这里没有任何字面量。
 */

export const THEME_OPTIONS = [
  { value: 'dark', label: '深色' },
  { value: 'light', label: '浅色' },
  { value: 'night', label: '夜间' },
  { value: 'vscode-dark', label: 'VS Code 深' },
  { value: 'vscode-light', label: 'VS Code 浅' },
  { value: 'darcula', label: 'Darcula' },
  { value: 'solarized-light', label: 'Solarized 浅' },
] as const

export function ThemePicker({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  return (
    <div className="themepick" role="group" aria-label="主题">
      {THEME_OPTIONS.map((o) => (
        <button
          key={o.value}
          type="button"
          data-theme={o.value}
          className={`themepick__opt${o.value === value ? ' themepick__opt--on' : ''}`}
          aria-pressed={o.value === value}
          onClick={() => onChange(o.value)}
        >
          <span className="themepick__swatch" aria-hidden="true">
            <i className="themepick__bg" />
            <i className="themepick__rail" />
            <i className="themepick__surface" />
            <i className="themepick__accent" />
            <i className="themepick__text" />
            <i className="themepick__code" />
          </span>
          <span className="themepick__label">{o.label}</span>
        </button>
      ))}
    </div>
  )
}