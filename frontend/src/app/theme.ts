/**
 * 主题：三态（system / dark / light）+ 一个护眼 palette（paper）。
 *
 * 归属（ARCHITECTURE §3）：主题是**跨会话的本地偏好**，住 localStorage + `<html data-*>`，
 * 不进 Query、不进 Zustand——它是「用户环境」而不是「服务端事实」。
 *
 * 为什么解析与应用分成两个函数：`resolve` 是纯函数（可单测，不碰 DOM），`apply` 才写 DOM。
 * 混在一起的后果是单测必须造一个 document，而「system 在浅色系统下应解析成 light」
 * 这类判据本来不该依赖 DOM。
 */

export type Theme = 'system' | 'dark' | 'light' | 'paper'
/** 实际渲染用的具体主题（system 已被解析掉）。 */
export type ResolvedTheme = 'dark' | 'light' | 'paper'

/**
 * 工具行的密度档（紧凑 / 舒适 / 宽松）。
 *
 * 为什么它归「外观」而不是服务端设置：它只影响本机屏幕上的排版，与后端、与
 * 会话、与跨设备一致性都无关——与主题/字号同类。
 * 应用方式是一个 HTML 属性 + CSS 变量（`styles/feature/thread.css` 里 `[data-tool-density]`），
 * 所以即使浏览器不认识这个值，页面也只是回到默认档，不会白屏。
 */
export type ToolDensity = 'comfortable' | 'compact' | 'loose'

/** 密度档位。顺序即设置页 `<select>` 的选项顺序（`#set-density`，唯一入口）。 */
const TOOL_DENSITIES: ToolDensity[] = ['comfortable', 'compact', 'loose']

/** 主题的四个档位。顺序即设置页 `<select>` 的选项顺序（`#set-theme`，唯一入口）。 */
export const THEMES: Theme[] = ['system', 'dark', 'light', 'paper']

const THEME_KEY = 'coder.theme'
const FONT_KEY = 'coder.fontSize'
const DENSITY_KEY = 'coder.toolDensity'

/** localStorage 可能在隐私模式/配额满时抛错——读偏好绝不能把页面弄白。 */
function safeGet(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

function safeSet(key: string, value: string): void {
  try {
    localStorage.setItem(key, value)
  } catch {
    /* 存不下就只在本次会话生效：丢偏好比抛异常好 */
  }
}

/** 读取持久化的主题；非法值回落到 system（不信任外部存储的内容）。 */
export function readTheme(): Theme {
  const v = safeGet(THEME_KEY)
  return THEMES.includes(v as Theme) ? (v as Theme) : 'system'
}

/** 读取字号缩放（0.9–1.3），无值返回 1。 */
export function readFontScale(): number {
  const v = Number(safeGet(FONT_KEY))
  return Number.isFinite(v) && v >= 0.9 && v <= 1.3 ? v : 1
}

export function writeTheme(theme: Theme): void {
  safeSet(THEME_KEY, theme)
}

export function writeFontScale(scale: number): void {
  const clamped = Math.min(1.3, Math.max(0.9, Math.round(scale * 100) / 100))
  safeSet(FONT_KEY, String(clamped))
}

/** 读取工具行密度；非法值回落到 `comfortable`（不信任外部存储的内容）。 */
export function readToolDensity(): ToolDensity {
  const v = safeGet(DENSITY_KEY)
  return TOOL_DENSITIES.includes(v as ToolDensity) ? (v as ToolDensity) : 'comfortable'
}

export function writeToolDensity(d: ToolDensity): void {
  safeSet(DENSITY_KEY, d)
}

/** 应用工具行密度：只改一个 attribute，样式在 `styles/feature/thread.css` 里按它分支。 */
export function applyToolDensity(d: ToolDensity, root: HTMLElement = document.documentElement): void {
  root.dataset.toolDensity = d
}

/**
 * system → 跟随系统深浅。**paper 不参与解析**：用户显式选了护眼底就应该一直是护眼底，
 * 否则「跟随系统」会在天黑时把暖底换成近黑底，观感突兀。
 */
export function resolveTheme(theme: Theme, prefersLight: boolean): ResolvedTheme {
  if (theme === 'system') return prefersLight ? 'light' : 'dark'
  return theme
}

/** 把主题写到 `<html data-theme>`（CSS 令牌按这个属性切档）。 */
export function applyTheme(
  resolved: ResolvedTheme,
  root: HTMLElement = document.documentElement,
): void {
  root.dataset.theme = resolved
}

/** 应用字号缩放：只改一个 CSS 变量，避免每个组件各自乘一遍。 */
export function applyFontScale(
  scale: number,
  root: HTMLElement = document.documentElement,
): void {
  root.style.setProperty('--font-scale', String(scale))
}

/**
 * 订阅系统深浅变化。返回取消函数。
 *
 * 只在 `theme === 'system'` 时需要，但订阅本身不做判断——调用方决定要不要用回调结果，
 * 这样切换主题时不用反复解绑/重绑。
 */
export function watchSystemTheme(onChange: (prefersLight: boolean) => void): () => void {
  if (typeof window === 'undefined' || !window.matchMedia) return () => {}
  const mq = window.matchMedia('(prefers-color-scheme: light)')
  const handler = (e: MediaQueryListEvent) => onChange(e.matches)
  mq.addEventListener('change', handler)
  return () => mq.removeEventListener('change', handler)
}

/** 当前系统是否为浅色（SSR/单测下按深色处理）。 */
export function prefersLightNow(): boolean {
  if (typeof window === 'undefined' || !window.matchMedia) return false
  return window.matchMedia('(prefers-color-scheme: light)').matches
}

/** 主题切换的完整动作：解析 → 写 DOM → 持久化。UI 只调它。 */
export function setTheme(theme: Theme): ResolvedTheme {
  writeTheme(theme)
  const resolved = resolveTheme(theme, prefersLightNow())
  applyTheme(resolved)
  return resolved
}
