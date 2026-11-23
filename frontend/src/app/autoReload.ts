import { useEffect, useRef, useState } from 'react'

import { useUi } from '@/state/ui'

/**
 * 自动装载新版本（ADR-19 的运行时那一条）。
 *
 * ## 为什么改成自动
 *
 * 旧行为：顶部出现 `新版本已部署 · 刷新` 按钮，等人点。ADR-19 当初**明确否决**了自动
 * reload（理由是「会打断流式」）。那条理由站不住，实测与代码都能反驳：
 * 任务在**服务端**执行，页面只是订阅者；刷新后 `messages` 从 DB 重建、事件流按
 * `since` 重放（ADR-20），丢的只是「这几秒的动画」，不是任务也不是内容。
 * 而等人点的那一版有真实代价：看门狗重启后界面上一直是旧代码，用户按旧行为操作
 * （本仓反复出现的「部署了但看不出」）。操作者直接要求：**自动执行，不用点**。
 *
 * ## 自动刷新前必须守住的四件事（每一条都对应一个会丢东西的入口）
 *
 * 1. **有未发送草稿就不刷**：草稿与待发图片只活在内存（`state/ui.ts` 的 zustand store），
 *    刷新即丢，且后端没有它们的副本——这是唯一真正会被刷新毁掉的东西。
 * 2. **页面不可见时不刷**：人不在看，刷了也白刷，而且会在回来的一瞬间重排整页。
 *    等 `visibilitychange` 回到前台再刷（判据每帧重算，不需要额外状态机）。
 * 3. **同一个后端构建只自动刷一次**：万一浏览器把旧 bundle 缓存住了，`frontend_build`
 *    会恒不等——不加这条就是**无限自我刷新**（页面根本用不了）。已刷过一次就退回
 *    手动按钮，并把「可能是缓存」写进 title。
 * 4. **`dev` / 空串**不参与：判据在 `state/connection.ts::sameBuild` 里，`staleBuild`
 *    为 false 时这里什么都不做。
 *
 * 计数按**目标构建 id** 存（`coder:autoReload:<build>`），因此下一次真的新部署会被
 * 当成新目标重新允许一次自动刷新，不需要任何「何时清零」的时序判断。
 */

/** 从「发现不一致」到真正刷新之间的等待：让「正在刷新…」这句话先被人看见。 */
export const AUTO_RELOAD_DELAY_MS = 1200

/** 同一个目标构建，本浏览器最多自动刷新几次（见上面第 3 条）。 */
export const MAX_AUTO_RELOADS = 1

/** sessionStorage 键前缀（按目标构建分桶）。 */
const AUTO_RELOAD_KEY_PREFIX = 'coder:autoReload:'

type AutoReloadInput = {
  /** `health.frontend_build` 与本页 bundle 的 `__BUILD__` 是否不一致（`state/connection.ts`） */
  staleBuild: boolean
  /** 页面当前是否可见 */
  visible: boolean
  /** **任何**会话里是否有未发送的草稿（正文或待发图片） */
  hasDraft: boolean
  /** 本浏览器已经为该目标构建自动刷新过的次数 */
  already: number
}

/**
 * 是否该自动刷新。纯函数：四条守卫逐条短路，顺序即优先级。
 *
 * 判据只在这里（`autoReload.test.ts` 逐条钉住）：放到组件里内联就再也证不出
 * 「某一档失效时是什么症状」——而这里每一条失效都是**丢数据**或**无限刷新**。
 */
export function shouldAutoReload(i: AutoReloadInput): boolean {
  if (!i.staleBuild) return false
  if (!i.visible) return false
  if (i.hasDraft) return false
  return i.already < MAX_AUTO_RELOADS
}

/** 读该目标构建已经自动刷新过的次数。存储不可用（隐私模式）时按 0 —— 那就刷一次，不刷才不对。 */
export function readAutoReloadCount(target: string): number {
  if (!target) return 0
  try {
    const raw = sessionStorage.getItem(AUTO_RELOAD_KEY_PREFIX + target)
    const n = Number(raw)
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0
  } catch {
    return 0
  }
}

/** 记一次自动刷新（失败静默：写不进去只是下一次还会刷，不影响本次正确性）。 */
export function bumpAutoReloadCount(target: string): void {
  if (!target) return
  try {
    sessionStorage.setItem(AUTO_RELOAD_KEY_PREFIX + target, String(readAutoReloadCount(target) + 1))
  } catch {
    /* 存储不可用：放弃计数，接受「可能多刷一次」 */
  }
}

/** 默认刷新：整页重新取 `index.html` 与带 hash 的资源（`rust-embed` 每次下发的是新的那份）。 */
function defaultReload(): void {
  window.location.reload()
}

/** 页面可见性（`document.visibilityState` 的响应式读数）。 */
function usePageVisible(): boolean {
  const read = () => (typeof document === 'undefined' ? true : document.visibilityState !== 'hidden')
  const [visible, setVisible] = useState(read)
  useEffect(() => {
    const onChange = () => setVisible(read())
    document.addEventListener('visibilitychange', onChange)
    return () => document.removeEventListener('visibilitychange', onChange)
  }, [])
  return visible
}

/** 「任何会话里有未发送草稿」——**看全部会话**，不只是当前那条（切走的草稿同样是人的东西）。 */
function selectHasDraft(s: {
  drafts: Record<string, string>
  draftsImages: Record<string, { data: string }[] | undefined>
}): boolean {
  for (const t of Object.values(s.drafts)) if (t.trim()) return true
  for (const v of Object.values(s.draftsImages)) if ((v?.length ?? 0) > 0) return true
  return false
}

/**
 * 挂一次（App 顶层）：条件满足时**自动**装载新版本，返回「是否已排上刷新」。
 *
 * 返回值只用于改顶部那句话（`正在刷新…` vs `刷新`），不参与任何判据——
 * 判据在 [`shouldAutoReload`]。
 */
export function useAutoReload(staleBuild: boolean, targetBuild: string, reload: () => void = defaultReload): boolean {
  const hasDraft = useUi(selectHasDraft)
  const visible = usePageVisible()
  const [armed, setArmed] = useState(false)
  // `reload` 不进依赖数组：默认值是模块级函数（稳定），但调用方传内联箭头时
  // 每次渲染都是新函数 → effect 每帧重跑 → 计时器被无限重置，**永远刷不了**。
  const reloadRef = useRef(reload)
  reloadRef.current = reload

  useEffect(() => {
    const ok = shouldAutoReload({
      staleBuild,
      visible,
      hasDraft,
      already: readAutoReloadCount(targetBuild),
    })
    setArmed(ok)
    if (!ok) return
    const t = setTimeout(() => {
      bumpAutoReloadCount(targetBuild)
      reloadRef.current()
    }, AUTO_RELOAD_DELAY_MS)
    return () => clearTimeout(t)
  }, [staleBuild, visible, hasDraft, targetBuild])

  return armed
}
