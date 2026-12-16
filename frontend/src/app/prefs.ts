/** 显示偏好的 localStorage 键与读取（隐私模式下读不到时用默认值）。 */
export const PREF = { theme: 'coder.theme', density: 'coder.density', font: 'coder.fontScale' }

export function readPref(key: string, fallback: string): string {
  try {
    return localStorage.getItem(key) ?? fallback
  } catch {
    return fallback
  }
}
