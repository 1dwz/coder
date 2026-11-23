import { create } from 'zustand'

import { close, open, setDraft, type RenameOrigin, type RenameState } from '@/state/renameModel'

/**
 * 会话标题编辑态的**唯一持有者**。
 *
 * 为什么它住 `state/` 而不是某一侧的组件里：顶栏与侧栏编辑的是**同一个字段**，
 * 各持一份 state 时两处都能进入编辑态，于是出现两个 `autoFocus` 的输入框抢焦点
 * （用户敲的字随机落到其中一个，另一个看起来「没反应」）。
 *
 * 为什么需要跨组件共享而不是提到 App 再传 props：顶栏与侧栏在
 * `.app__body` 的两侧，中间隔着一整棵对话树——把这份纯 UI 状态穿过它们
 * 会让每个中间组件都多两个不关心的 props（那也是旧 `App.jsx` 长到 217KB 的方式）。
 *
 * ⚠️ 依赖方向：`state/**` 只能 import `state/**` 与**纯逻辑模块**，
 * 不得 import `.tsx`（`gates/archBoundary.test.mjs` 把守）。
 * 判断与转移全部在 `state/renameModel.ts`（零 DOM 的纯函数模块，可单独单测）。
 */
type RenameStore = {
  state: RenameState
  /** 打开编辑（同一会话已编辑中则不重置草稿，见 `renameModel.open`） */
  begin: (sessionId: string, origin: RenameOrigin, current: string) => void
  /** 改草稿（归属不符原样返回） */
  change: (sessionId: string, draft: string) => void
  /** 关闭（提交成功 / Esc / 失焦放弃） */
  end: () => void
}

export const useRenameStore = create<RenameStore>((set) => ({
  state: null,
  begin: (sessionId, origin, current) =>
    set((s) => ({ state: open(s.state, sessionId, origin, current) })),
  change: (sessionId, draft) => set((s) => ({ state: setDraft(s.state, sessionId, draft) })),
  end: () => set({ state: close() }),
}))
