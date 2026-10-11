// 主题 hook：持有偏好（system/dark/light），把实际主题写到 <html data-theme>，
// 并在「跟随系统」下响应操作系统的明暗切换。
//
// 首屏（React 挂载前）由 index.html 内联脚本先设一次 data-theme，避免亮暗闪烁；
// 这里负责挂载后的一切变化。纯判定在 theme.js（有单测），本文件只做 DOM 绑定。

import { useCallback, useEffect, useState } from 'react'
import { readThemePref, writeThemePref, resolveTheme, normalizeThemePref } from './theme.js'

const mqLight = () => (typeof window !== 'undefined' && window.matchMedia
  ? window.matchMedia('(prefers-color-scheme: light)')
  : null)

function syncDom(theme) {
  const root = document.documentElement
  root.dataset.theme = theme
  // 地址栏 / 移动端状态栏配色随主题走（index.html 的引导脚本也写了一次，保持同口径）。
  const meta = document.querySelector('meta[name="theme-color"]')
  if (meta) meta.setAttribute('content', theme === 'light' ? '#f6f7f9' : '#14151a')
}

export function useTheme() {
  const [pref, setPref] = useState(readThemePref)
  const [systemLight, setSystemLight] = useState(() => !!mqLight()?.matches)

  // 偏好或系统主题变化 → 解析并落到 DOM。
  useEffect(() => {
    syncDom(resolveTheme(pref, systemLight))
  }, [pref, systemLight])

  // 系统明暗切换：只有「跟随系统」时才改变外观（effect 依赖决定具体落点）。
  useEffect(() => {
    const mq = mqLight()
    if (!mq) return
    const onChange = (e) => setSystemLight(e.matches)
    mq.addEventListener('change', onChange)
    return () => mq.removeEventListener('change', onChange)
  }, [])

  const changeTheme = useCallback((v) => {
    const next = normalizeThemePref(v)
    writeThemePref(next)
    setPref(next)
  }, [])

  return { pref, resolved: resolveTheme(pref, systemLight), changeTheme }
}
