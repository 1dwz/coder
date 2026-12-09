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
const UI_SCALE_KEY = 'coder.uiScale'

/**
 * 界面缩放的四档（100 / 110 / 125 / 150%）。顺序即设置页下拉的选项顺序。
 *
 * # 它和「正文字号」是两件事
 *
 * `--font-scale`（0.9–1.3）只乘在 `body { font-size: calc(var(--fs-13) * --font-scale) }`
 * 这一条上，**只有继承链上的文字**跟着变（聊天气泡、工具行正文）。界面部件里凡是
 * 显式写了 `font-size: var(--fs-*)` 的（侧栏、设置页、按钮、标签）读的是令牌本身，
 * 一动不动——所以改「正文字号」修不了「整个界面太小」，这正是要新增本档的原因。
 *
 * 本档要放大的就是**整块界面**：字号、内边距、栅格、按钮、浮层。所以它乘在
 * `documentElement.style.zoom` 上。
 *
 * # 为什么是 zoom 而不是 `transform: scale()` / 改令牌
 *
 * - `transform: scale()` 是**绘制期**变换：不改变布局盒子尺寸，也不改变
 *   `position: fixed` 的参照与 `100vh`。放大到 150% 时元素会画到容器外、出现横向
 *   滚动、浮层溢出视口——「放大」变成了「裁切」。
 * - `zoom` 是**布局期**缩放：`vh` / `vw` / `%` / `calc()` / `position: fixed` 全部按
 *   缩放后的逻辑尺寸重新布局，滚动条与浮层跟着一起收。它还是浏览器原生的能力
 *   （Ctrl + 缩放走的就是它），用户对它的观感没有意外。
 * - 把 `--fs-*` 逐个乘一个系数做不到：那些令牌被上百处 `var()` 引用，乘进去只会
 *   放大文字而不放大内边距与控件，结果是「字大了但挤在一格里」——比现在更难读。
 *
 * 代价说清楚：`zoom` 会把**可用逻辑宽度**按倍数缩小（1440 窗口 150% ≈ 960 逻辑像素），
 * 而媒体查询仍按真实视口宽度匹配。所以档位是 100/110/125/150 四档的**离散**选择，
 * 不提供任意值，并由 `uiScale.test.tsx` 与真实浏览器实测把守「不许溢出」。
 */
export const UI_SCALES = [1, 1.1, 1.25, 1.5] as const

/**
 * 缺省 110%：100% 太小是操作者的原始诉求，而 150% 在 1440×900 上会把三栏挤成一栏，
 * 不适合当缺省。110% 在 1440 与 1920 上都不改变布局档位（见 `applyUiScale` 的注释）。
 */
const UI_SCALE_DEFAULT = 1.1
const UI_SCALE_MIN = 1
const UI_SCALE_MAX = 1.5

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
 * 读取界面缩放（100–150%）。无值 / 非法值回落到缺省 110%，越界钳到 1.0–1.5。
 *
 * 与 `readFontScale` 的差别只有「缺省值不是 1」：字号那档缺省 100% 才算「没改过」，
 * 而本档是操作者明确要求的放大，缺省就该是放大后的值。
 */
export function readUiScale(): number {
  const raw = safeGet(UI_SCALE_KEY)
  if (raw === null || raw.trim() === '') return UI_SCALE_DEFAULT
  const v = Number(raw)
  if (!Number.isFinite(v)) return UI_SCALE_DEFAULT
  return Math.min(UI_SCALE_MAX, Math.max(UI_SCALE_MIN, Math.round(v * 100) / 100))
}

/**
 * 持久化界面缩放。钳制与两位小数取整**只在这里**做（唯一实现），
 * 调用方写完必须回读再应用，否则界面会显示一个与存储不同的值。
 */
export function writeUiScale(scale: number): void {
  const clamped = Math.min(UI_SCALE_MAX, Math.max(UI_SCALE_MIN, Math.round(scale * 100) / 100))
  safeSet(UI_SCALE_KEY, String(clamped))
}

/**
 * 应用界面缩放：只写 `<html>` 的 `zoom`，全树按倍数重排（理由见 `UI_SCALES` 的注释）。
 *
 * 写在 `documentElement` 而不是 `#root`：根元素缩放才能让 `100vh` 与
 * `position: fixed`（设置弹窗、提示条、侧栏抽屉）跟着一起收——写在 `#root` 上时，
 * 固定定位元素仍按未缩放的视口定位，150% 下会有一半画出屏幕。
 *
 * `zoom: '1'` 与不设置视觉等同，所以 100% 档不需要「删属性」的特殊分支。
 */
export function applyUiScale(scale: number, root: HTMLElement = document.documentElement): void {
  root.style.zoom = String(scale)
  /*
   * 同时写 `--ui-scale`：`vh` / `vw` 这两个视口单位**不随 zoom 折算**，于是
   * 「86vh 高的弹窗」在 150% 档会画成 129% 视口高（实测 top=-130 bottom=1031 /
   * 视口 900）。凡是自身等于视口尺度的盒子都要除一次这个变量
   * （`ui.css` 里 `.u-modal` / `.u-modal--xl` 的高度）。
   *
   * 两个写入点必须成对：只写 zoom 不写变量 = 弹窗溢出；只写变量不写 zoom = 什么都不放大。
   */
  root.style.setProperty('--ui-scale', String(scale))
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
