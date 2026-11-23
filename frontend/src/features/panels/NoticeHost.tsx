import { useEffect } from 'react'

import { INFO_NOTICE_MS, noticeRole } from '@/state/notice'
import { useNotice } from '@/state/notify'
import { Button } from '@/ui'

/**
 * 提示/错误条：**唯一**的展示位置（贴在输入区正上方）。
 *
 * 四条布局与语义约束（都是实测换来的）：
 * 1. **两级不合并**：`info` 中性色 + 5s 自动消失；`error` 红色 + 常驻到人点 ✕ 或写入方自愈。
 *    合并会退化成「什么都是红的」。
 * 2. **只有 ✕ 能关**：整条可点关闭时，想选中复制错误文案会一按就把它关掉。
 *    正文带 `user-select: text`。
 * 3. **重复写入不重置计时**（在 `state/notice.ts::nextNotice`）：失联期间轮询会连着
 *    失败几十次，每次重置计时会让 info 提示永远等不到自动消失。
 * 4. **位置不能是 `position: absolute` 铺底**：旧实现那样写会盖住输入区，
 *    长错误文案吃掉半个屏幕。
 *
 * ## `inline`（弹窗内副本）
 *
 * 设置是**覆盖在会话之上的弹窗**（`z-index: 40`），而本组件的位置在弹窗背后那一层。
 * 于是「保存失败 / MCP 重连失败 / 终止后台任务失败」这些由弹窗**自己发起**的操作，
 * 失败提示会写在用户看不见的地方——弹窗里一个像素都不变，用户以为存上了。
 * （2026-11 `elementsFromPoint` 实测：`.f-notice` 根本不在渲染树里，因为主区被遮挡；
 * 真实的失败路径下弹窗内没有任何可见反馈。）
 *
 * `inline` 版把同一条提示渲染在弹窗**内部**（分区正文上方）。它与外面那个读的是
 * **同一份 store**（`state/notify`），所以不存在「两份真相」——只是同一句话在
 * 用户当前注视的那一层也说一遍。数据不分叉，位置分叉是对的。
 */
export function NoticeHost({ inline = false }: { inline?: boolean }) {
  const notice = useNotice((s) => s.notice)
  const clear = useNotice((s) => s.clear)

  // 只有 info 级挂定时器。按**剩余时长**排程（不是固定 5s），
  // 于是「同一条提示被重复写入」不会把它自己的时限往后推。
  useEffect(() => {
    if (!notice || notice.kind !== 'info') return undefined
    const left = Math.max(0, INFO_NOTICE_MS - (Date.now() - notice.at))
    const timer = setTimeout(() => {
      // 到期只清**自己这一条**：期间若有新提示写入，旧定时器必须放过它
      const cur = useNotice.getState().notice
      if (cur && cur.at === notice.at && cur.text === notice.text) clear()
    }, left)
    return () => clearTimeout(timer)
  }, [notice, clear])

  if (!notice) return null
  const isErr = notice.kind !== 'info'
  return (
    <div
      className={`f-notice f-notice--${isErr ? 'err' : 'info'}${inline ? ' f-notice--inline' : ''}`}
      role={noticeRole(notice.kind)}
      aria-live={isErr ? 'assertive' : 'polite'}
    >
      <span className="f-notice__ico" aria-hidden="true">
        {isErr ? '✗' : 'ℹ'}
      </span>
      <span className="f-notice__text">{notice.text}</span>
      <Button size="sm" tone="ghost" aria-label="关闭这条提示" title="关闭" onClick={clear}>
        ✕
      </Button>
    </div>
  )
}
