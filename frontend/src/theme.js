// 主题偏好纯逻辑：偏好三态（system / dark / light）→ 实际主题（dark / light）。
//
// 为什么偏好与实际主题分开存：「跟随系统」是一等选项（白天亮、晚上暗，且跟随操作系统
// 自动切换），它必须能被明确选中并持久化，而不是拿某个具体主题冒充——系统主题变化时
// 冒充值不会跟着变。
//
// 落盘在 localStorage（与草稿、侧栏折叠等同存储）；首屏防闪烁由 index.html 的内联
// 引导脚本在 React 挂载前完成，两份逻辑必须保持同一默认值（system）与同一 key。

export const THEME_KEY = 'coder:theme'
export const THEMES = ['system', 'dark', 'light']
export const THEME_LABEL = { system: '跟随系统', dark: '暗色', light: '亮色' }

/** 规范化一个任意值为合法偏好；未知值（含旧版本脏数据）回落 'system'。 */
export function normalizeThemePref(v) {
  return THEMES.includes(v) ? v : 'system'
}

/** 读持久化偏好；读不到（首次访问 / 隐私模式）时按 'system'。 */
export function readThemePref(storage = typeof localStorage !== 'undefined' ? localStorage : null) {
  try {
    return normalizeThemePref(storage?.getItem(THEME_KEY))
  } catch {
    return 'system'
  }
}

/** 写持久化偏好；存储不可用时静默失败（主题仍能在本次会话内切换）。 */
export function writeThemePref(v, storage = typeof localStorage !== 'undefined' ? localStorage : null) {
  try {
    storage?.setItem(THEME_KEY, normalizeThemePref(v))
  } catch { /* 隐私模式 / 配额满：偏好不持久化，不阻断切换 */ }
}

/**
 * 偏好 → 实际生效主题。
 * @param {string} pref 'system' | 'dark' | 'light'
 * @param {boolean} systemLight 调用方测得的「系统是否为亮色」
 */
export function resolveTheme(pref, systemLight) {
  if (pref === 'dark' || pref === 'light') return pref
  return systemLight ? 'light' : 'dark'
}

/**
 * 侧栏快捷按钮的下一步偏好：在暗 / 亮之间直接跳（不经过 system）。
 * 从 system 出发时按「当前实际主题」切到相反的一侧，并固化成显式偏好；
 * 想要「跟随系统」的用户去设置页选——快捷按钮只承担一键反转。
 */
export function nextQuickPref(resolved) {
  return resolved === 'light' ? 'dark' : 'light'
}
