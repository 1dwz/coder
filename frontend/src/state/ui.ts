import { create } from 'zustand'

/**
 * 待发送的一张图：`data` 为 base64（不含 data URL 前缀，供后端发 `image_url`），
 * `url` 是完整 data URL（供 `<img>` 预览）。
 *
 * 类型住在 state 层而不是 `features/composer/images.ts`：它是「草稿的一部分」，
 * 与 `drafts` 同生命周期。依赖方向只允许 `features → state`（ADR-11），
 * 反过来会让状态层依赖组件层。
 */
export type PendingImage = { mime: string; data: string; url: string }

/**
 * 会话列表的首页条数与硬上限。
 *
 * 与服务端 `db::DEFAULT_SESSION_LIST_ROWS` / `db::MAX_SESSION_LIST_ROWS` **同口径**：
 * 服务端会把超界的 `limit` 夹回硬上限，所以两边漂移不会出错，只是「点了没加多少」。
 */
export const SESSION_LIST_PAGE_ROWS = 500
export const SESSION_LIST_MAX_ROWS = 5000

/**
 * 纯 UI 状态（ARCHITECTURE §3）：草稿、待发送图片、折叠集合、弹层。
 *
 * 为什么按 sessionId 分桶：切会话不能丢草稿（用户会切过去看一眼再切回来），
 * 也不能把 A 会话的草稿带进 B。用 `Record<sessionId, …>` 而不是一个全局字符串，
 * 是「切走再切回草稿还在」与「不串会话」这两条同时成立的最小实现。
 *
 * 待发送图片与草稿**同一个桶**：它们同属「这条未发送消息的内容」。分开存会出现
 * 「草稿还在但图丢了」或「图串到另一个会话」这类半对状态（旧实现用同一份
 * `draftsRef[sessionId] = { input, images, pastes }` 就是为了这个）。
 *
 * 这里**不放任何服务端数据**（如消息/会话列表）——那是 Query 的事，复制一份必然漂移。
 */
type UiState = {
  drafts: Record<string, string>
  setDraft: (sessionId: string, text: string) => void
  clearDraft: (sessionId: string) => void
  /**
   * 只清「仍是本次提交的那一份」的草稿。
   *
   * 提交是一次真实 HTTP 往返，而输入框在等待期间**没有 disabled**（只挂了 `aria-busy`）：
   * 用户会接着打字、再粘一张图。无条件清空会把那段新内容与刚粘的截图一起抹掉，而且
   * 没有任何提示（2026-12 审查 P1）。图片那一半尤其不可逆——剪贴板一旦换过就找不回来。
   *
   * 判据是「现值仍等于提交时的快照」：文字全等，图片比**条数**（每次粘贴都是新数组，
   * 比引用永远不等；而用户在这个窗口里粘图必然改变条数）。
   */
  clearDraftIfUnchanged: (sessionId: string, text: string, imageCount: number) => void

  /** 待发送图片（按会话分桶，与草稿同生命周期） */
  draftsImages: Record<string, PendingImage[]>
  setDraftImages: (sessionId: string, images: PendingImage[]) => void
  addDraftImages: (sessionId: string, images: PendingImage[]) => void
  removeDraftImage: (sessionId: string, index: number) => void

  /** 折叠的工具输出（key 含 sessionId+callId，I7：不跨会话/跨 run 保留） */
  collapsed: Record<string, boolean>
  toggleCollapsed: (key: string) => void

  /** 侧栏是否收起（窄屏） */
  sidebarOpen: boolean
  setSidebarOpen: (v: boolean) => void

  /**
   * 用户主动关掉了「文件清单拉取失败」的提示（按会话分桶）。
   *
   * 为什么要可关：会话 cwd 被删 / 接开的网络共享断开后，这条读取**每个会话实例都会重试一次**
   * （`staleTime` 15s），而用户可能刻意保留这个会话（里面有历史）。单靠「关不掉」的常驻错误条
   * 会让人以为必须处理它才能继续用。
   *
   * **仅住内存**：它只影响本机这一屏 UI，不是服务端事实（判据见 `.coder/rules/服务器权威.md`）；
   * 刷新后重新评估一次是合理的——那时目录可能已经回来了。
   */
  filesErrorDismissed: Record<string, boolean>
  dismissFilesError: (sessionId: string) => void

  /**
   * 会话列表本次要多少条（侧栏底部的「显示更早的会话」翻倍）。
   *
   * 为什么需要它：后端单次返回有硬上限（内存有界），而写死的上限会让第 501 条以后的
   * 会话在界面上**永久不可达**——侧栏看不到，也没有按 id 直达的读端点。这不是容量问题，
   * 是可访问性问题。
   */
  sessionLimit: number
  growSessionLimit: () => void

  /**
   * 最近一次「设置已自动保存」的时间戳（ms，0 = 从未保存过）。
   *
   * 为什么需要它：设置是**即时写回**的（没有「保存 / 放弃」这一步），而保存成功的
   * 回执此前只走全局提示条——那条提示渲染在输入区上方、**在弹窗背后**，用户正盯着的
   * 弹窗里一个像素的变化都没有。于是「我改的这一项到底落盘了吗」无法回答。
   * 现在由设置弹窗的底栏消费这个时间戳，显示 2.5 秒的 `✓ 已自动保存`。
   */
  settingsSavedAt: number
  markSettingsSaved: () => void
}

/**
 * 侧栏收起偏好的持久化（本机 localStorage）。
 *
 * 为什么要落盘：侧栏是宽屏的常驻列，收起是「我要更大正文」的稳定偏好；刷新后自己弹回来
 * 等于每次都要再收一次。默认**展开**（与提示音同向：缺省 = 开），只有显式 `'0'` 才算收起。
 * 内存值优先：存储被禁时本次会话的收放仍立即生效。
 */
export const SIDEBAR_STORAGE_KEY = 'coder:sidebar'
let memorySidebarOpen: boolean | null = null

/** 原始存储值 → 是否展开（脏数据/缺省都算展开）。 */
export function sidebarOpenFrom(raw: unknown): boolean {
  return String(raw ?? '') !== '0'
}

export function readSidebarOpen(): boolean {
  if (memorySidebarOpen !== null) return memorySidebarOpen
  if (typeof localStorage === 'undefined') return true
  try {
    return sidebarOpenFrom(localStorage.getItem(SIDEBAR_STORAGE_KEY))
  } catch {
    return true
  }
}

/** 展开时移除键（缺省 = 展开），收起时写 `'0'`。 */
export function writeSidebarOpen(open: boolean): void {
  memorySidebarOpen = open
  if (typeof localStorage === 'undefined') return
  try {
    if (open) localStorage.removeItem(SIDEBAR_STORAGE_KEY)
    else localStorage.setItem(SIDEBAR_STORAGE_KEY, '0')
  } catch {
    // 存储不可用：内存值已生效
  }
}

export const useUi = create<UiState>((set) => ({
  drafts: {},
  filesErrorDismissed: {},
  dismissFilesError: (sessionId) =>
    set((s) => ({ filesErrorDismissed: { ...s.filesErrorDismissed, [sessionId]: true } })),
  setDraft: (sessionId, text) => set((s) => ({ drafts: { ...s.drafts, [sessionId]: text } })),
  clearDraft: (sessionId) =>
    set((s) => {
      const next = { ...s.drafts }
      delete next[sessionId]
      const imgs = { ...s.draftsImages }
      delete imgs[sessionId]
      return { drafts: next, draftsImages: imgs }
    }),

  clearDraftIfUnchanged: (sessionId, text, imageCount) =>
    set((s) => {
      const cur = s.drafts[sessionId] ?? ''
      const imgs = s.draftsImages[sessionId] ?? []
      // 不等就**什么都不动**：等待期间新写的字与刚粘的图必须留在输入框里。
      if (cur !== text || imgs.length !== imageCount) return s
      const next = { ...s.drafts }
      delete next[sessionId]
      const nextImgs = { ...s.draftsImages }
      delete nextImgs[sessionId]
      return { drafts: next, draftsImages: nextImgs }
    }),

  draftsImages: {},
  setDraftImages: (sessionId, images) =>
    set((s) => ({ draftsImages: { ...s.draftsImages, [sessionId]: images } })),
  addDraftImages: (sessionId, images) =>
    set((s) => ({
      draftsImages: {
        ...s.draftsImages,
        [sessionId]: [...(s.draftsImages[sessionId] ?? []), ...images],
      },
    })),
  removeDraftImage: (sessionId, index) =>
    set((s) => ({
      draftsImages: {
        ...s.draftsImages,
        [sessionId]: (s.draftsImages[sessionId] ?? []).filter((_, i) => i !== index),
      },
    })),

  collapsed: {},
  toggleCollapsed: (key) => set((s) => ({ collapsed: { ...s.collapsed, [key]: !s.collapsed[key] } })),

  sidebarOpen: readSidebarOpen(),
  setSidebarOpen: (v) => {
    writeSidebarOpen(v)
    set({ sidebarOpen: v })
  },

  sessionLimit: SESSION_LIST_PAGE_ROWS,
  growSessionLimit: () =>
    set((s) => ({ sessionLimit: Math.min(s.sessionLimit * 2, SESSION_LIST_MAX_ROWS) })),

  settingsSavedAt: 0,
  markSettingsSaved: () => set({ settingsSavedAt: Date.now() }),
}))
