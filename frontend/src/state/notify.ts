import { create } from 'zustand'

import { isAborted } from '@/api/client'
import { describeError } from '@/live/finalize'
import { NOTICE_KIND, makeNotice, nextNotice, type Notice, type NoticeKind } from '@/state/notice'

/**
 * 全局提示/错误条：**唯一**的提示写入通道。
 *
 * 为什么放进 Zustand 而不是每个组件一个 `useState`：
 * 设置的六个分区、聊天区、目标条、队列条都要报错，而**展示位置只有一处**
 * （`ui/NoticeHost`，挂在输入区正上方）。每个组件各持一份 error 会让同一时刻的
 * 两条错误互相顶掉，也无法保证「错误常驻到人点 ✕」。
 *
 * 三条硬约束（越界即回归）：
 * 1. **写入口只此一个**：组件里不得 `useNotice.setState` 直写（那会绕过 `nextNotice`，
 *    同时破坏「同句不续期」与「info 不顶掉常驻 error」），也不得再起第二处渲染——
 *    `notice` 字段只在 `features/panels/NoticeHost.tsx` 读。两条都由
 *    `gates/noticeUsage.test.mjs` 静态把守。
 *    （**组件内就地可见的 `setError` 不在此列**：输入区、新建会话弹窗把失败文案渲染在
 *    控件旁边，那是与全局条互补的一条路，不是绕过。）
 * 2. **`aborted` 不弹**：切会话会 abort 上一批请求，那不是失败。写进提示条会让用户
 *    以为操作出错了，而它只是他自己刚做的动作。
 * 3. **同一句重复写入不重置计时**（`nextNotice` 保留原对象）：否则失联期间轮询会
 *    把 info 提示无限续期。
 */
type NoticeState = {
  notice: Notice | null
  /** 写一条提示。`kind` 缺省 `error` —— 把错误误标成提示只是不够醒目，反过代价更大。 */
  notify: (text: unknown, kind?: NoticeKind) => void
  /** 写一条错误提示（`ApiError` 经 `describeError` 变成人话；用户取消则静默）。 */
  notifyError: (e: unknown, prefix?: string) => void
  /** 写一条提示级消息（5s 后自动消失）。 */
  notifyInfo: (text: unknown) => void
  clear: () => void
}

export const useNotice = create<NoticeState>((set) => ({
  notice: null,
  notify: (text, kind = NOTICE_KIND.ERROR) =>
    set((s) => {
      const next = nextNotice(s.notice, text, kind, Date.now())
      // 引用相同 = 同一句重复写入，**不触发重渲染**（避免长错误文案抖动）
      return next === s.notice ? s : { notice: next }
    }),
  notifyError: (e, prefix) => {
    if (isAborted(e)) return
    const msg = describeError(e)
    set((s) => {
      const next = makeNotice(prefix ? `${prefix}：${msg}` : msg, NOTICE_KIND.ERROR, Date.now())
      return next === s.notice ? s : { notice: next }
    })
  },
  notifyInfo: (text) =>
    set((s) => {
      const next = nextNotice(s.notice, text, NOTICE_KIND.INFO, Date.now())
      return next === s.notice ? s : { notice: next }
    }),
  clear: () => set({ notice: null }),
}))
