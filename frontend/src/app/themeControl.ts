import { useSyncExternalStore } from 'react'

import {
  applyFontScale,
  applyTheme,
  applyToolDensity,
  applyUiScale,
  readFontScale,
  readTheme,
  readToolDensity,
  readUiScale,
  prefersLightNow,
  resolveTheme,
  watchSystemTheme,
  writeFontScale,
  writeTheme,
  writeToolDensity,
  writeUiScale,
  type ResolvedTheme,
  type Theme,
  type ToolDensity,
} from '@/app/theme'

/**
 * 主题与字号的 React 接线：把纯函数（`theme.ts`）包成共享状态的 hook。
 * 组件只关心「当前值」与「改它」，不关心 localStorage / 媒体查询的细节。
 *
 * # 为什么状态在**模块级**，而不是每个调用点各自 `useState`
 *
 * 顶栏（`App.tsx`）与设置页（`General.tsx`）会同时挂载两个调用点。各自
 * `useState(() => readTheme())` 时它们是两份互不相干的副本：在设置里改成「浅色」，
 * 顶栏的下拉框仍写着「跟随系统」、旁边与底栏的生效文案也仍是旧值——界面在描述一件
 * 与事实相反的事。更糟的是每个实例都会注册一份系统深浅监听，回调闭包里捕获的是
 * **挂载那一刻**的 theme：用户显式选了浅色后，系统下一次变色仍会命中那条陈旧的
 * `theme === 'system'` 判断，把 `<html data-theme>` 覆盖回系统色，直到刷新才恢复。
 *
 * 这里用模块级快照 + `useSyncExternalStore`：所有调用点读同一份值，写入只有一条路径，
 * DOM 也只在一处应用。不另起 Zustand slice 是因为 `theme.ts` 已定下「主题是本地偏好，
 * 不进 Zustand」——它该跟着 localStorage 走，模块快照只是它的内存副本。
 */

type ThemeSnapshot = {
  theme: Theme
  /** 已解析的生效主题（system 已被系统深浅解析掉）。 */
  resolved: ResolvedTheme
  fontScale: number
  /** 工具行密度档（`data-tool-density`）。 */
  density: ToolDensity
  /** 界面缩放倍数（`documentElement.style.zoom`，1.0–1.5）。 */
  uiScale: number
}

/**
 * 快照必须是**稳定引用**：`useSyncExternalStore` 每帧比较引用，每次返回新对象会无限
 * 重渲染。所以只有值真的变了才替换（唯一写入点是 `publish`）。
 */
let snapshot: ThemeSnapshot = readSnapshotFromStorage()

const listeners = new Set<() => void>()

/** 系统深浅的唯一监听；只在有订阅者时存在，避免组件卸载后还留着全局副作用。 */
let unwatchSystem: (() => void) | null = null

function readSnapshotFromStorage(): ThemeSnapshot {
  const theme = readTheme()
  return {
    theme,
    resolved: resolveTheme(theme, prefersLightNow()),
    fontScale: readFontScale(),
    density: readToolDensity(),
    uiScale: readUiScale(),
  }
}

function sameSnapshot(a: ThemeSnapshot, b: ThemeSnapshot): boolean {
  return (
    a.theme === b.theme &&
    a.resolved === b.resolved &&
    a.fontScale === b.fontScale &&
    a.density === b.density &&
    a.uiScale === b.uiScale
  )
}

/** 通知所有订阅者。只有快照真的变了才通知，否则 React 会多做一轮空渲染。 */
function publish(next: ThemeSnapshot): void {
  if (sameSnapshot(snapshot, next)) return
  snapshot = next
  for (const listener of listeners) listener()
}

/**
 * 解析并**应用**主题，再发布快照。
 *
 * DOM 写入只在这里发生：多实例同时挂载时不会各写一遍，也不会出现「一个实例写了、
 * 另一个实例的值没跟上」。`prefersLight` 由调用方给，是为了让系统变更事件直接使用
 * 事件里的新值，而不是再读一次媒体查询。
 */
function applyThemePreference(
  theme: Theme,
  prefersLight: boolean,
  base: Omit<ThemeSnapshot, 'theme' | 'resolved'>,
): void {
  const resolved = resolveTheme(theme, prefersLight)
  applyTheme(resolved)
  publish({ ...base, theme, resolved })
}

/**
 * 以 localStorage 为准重建快照并应用。
 *
 * 存储是跨实例、跨标签页的真相源，模块快照只是缓存：另一个标签页改过主题、或单测里
 * 直接改了存储，都不会经过下面的 `setTheme`。所以每次「从无订阅者变为有订阅者」时
 * 重新对齐一次，顺带把订阅前错过的系统变化补上。
 */
function resyncFromStorage(): void {
  const theme = readTheme()
  const fontScale = readFontScale()
  const density = readToolDensity()
  const uiScale = readUiScale()
  const resolved = resolveTheme(theme, prefersLightNow())
  applyTheme(resolved)
  applyFontScale(fontScale)
  applyToolDensity(density)
  applyUiScale(uiScale)
  publish({ theme, resolved, fontScale, density, uiScale })
}

/**
 * 系统深浅变化：只有当前偏好仍是「跟随系统」才应用。
 *
 * 判断读的是**当前快照**而不是订阅时捕获的闭包值——这正是原实现最隐蔽的缺陷：
 * 用户显式选择之后，旧闭包里的 `theme === 'system'` 依然成立，系统变色会把用户的
 * 选择静默覆盖掉。监听全局只有一份，也就不存在「多个实例各按各的旧值覆盖」。
 */
function onSystemThemeChange(prefersLight: boolean): void {
  if (snapshot.theme !== 'system') return
  applyThemePreference('system', prefersLight, snapshot)
}

/** `useSyncExternalStore` 的订阅入口：模块级函数，引用稳定。 */
function subscribe(onStoreChange: () => void): () => void {
  listeners.add(onStoreChange)
  if (listeners.size === 1) {
    resyncFromStorage()
    unwatchSystem = watchSystemTheme(onSystemThemeChange)
  }
  return () => {
    listeners.delete(onStoreChange)
    // 最后一个订阅者离开就解绑：设置弹窗关掉且顶栏卸载后，不该再留全局监听。
    if (listeners.size === 0 && unwatchSystem) {
      unwatchSystem()
      unwatchSystem = null
    }
  }
}

function getSnapshot(): ThemeSnapshot {
  return snapshot
}

/** SSR 没有 localStorage / matchMedia：返回模块加载时算出的同一份快照即可。 */
function getServerSnapshot(): ThemeSnapshot {
  return snapshot
}

/**
 * 主题切换：写存储 → 解析 → 写 DOM → 通知所有调用点。
 *
 * 不再有「本地 state 先变、另一个实例不知道」的中间态：两个调用点订阅的是同一份快照。
 */
function setTheme(next: Theme): void {
  writeTheme(next)
  applyThemePreference(next, prefersLightNow(), snapshot)
}

/**
 * 字号缩放（0.9–1.3）。
 *
 * 写入必须**同时**做三件事，少一件就是缺陷：
 * ① `writeFontScale` 持久化（否则刷新就丢）；
 * ② `applyFontScale` 写 CSS 变量（否则要刷新才看得到）；
 * ③ 发布快照驱动所有受控滑块（否则 thumb 不跟着动，设置页与其它调用点还会各显示各的）。
 *
 * 钳制与两位小数取整都在 `writeFontScale` 内（唯一实现），所以这里**回读**落盘值
 * 再写 DOM 与快照——直接用 `next` 会让滑块显示一个与库里不同的数值。
 */
function setFontScale(next: number): void {
  writeFontScale(next)
  const stored = readFontScale()
  applyFontScale(stored)
  publish({ ...snapshot, fontScale: stored })
}

/**
 * 工具行密度（紧凑 / 舒适 / 宽松）。
 *
 * 与字号同理，写入必须**同时**做三件事：持久化、写 DOM 属性、发布快照
 * （否则设置页的下拉框与工具的排版会各说各话）。
 */
function setToolDensity(next: ToolDensity): void {
  writeToolDensity(next)
  const stored = readToolDensity()
  applyToolDensity(stored)
  publish({ ...snapshot, density: stored })
}

/**
 * 界面缩放（100/110/125/150%）。
 *
 * 与字号、密度同一套三件事：持久化 → 写 DOM → 发布快照。这里多一个约束：
 * 应用动作写的是 `documentElement.style.zoom`，**必须**在发布快照之前完成，
 * 否则会出现「下拉框已经显示 150%、界面还是 110%」的一帧。
 */
function setUiScale(next: number): void {
  writeUiScale(next)
  const stored = readUiScale()
  applyUiScale(stored)
  publish({ ...snapshot, uiScale: stored })
}

export function useThemeControl() {
  const state = useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot)
  return {
    theme: state.theme,
    resolved: state.resolved,
    setTheme,
    fontScale: state.fontScale,
    setFontScale,
    density: state.density,
    setToolDensity,
    uiScale: state.uiScale,
    setUiScale,
  }
}

/**
 * 主题的中文短标签（实际生效的深浅色）。
 *
 * 目前只被设置页的「外观」分区用（`#set-theme` 的 hint：「跟随系统：当前实际是浅色」）——
 * 顶栏那个主题控件已于 2026-11 删除，本函数不是「徽标专用」。
 */
export function themeBadgeLabel(resolved: ResolvedTheme): string {
  return resolved === 'dark' ? '深色' : resolved === 'light' ? '浅色' : '护眼'
}
