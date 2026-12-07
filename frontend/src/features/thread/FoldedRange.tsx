import { useMemo, useState } from 'react'
import type { ReactNode } from 'react'

import { cut, type Row } from '@/features/thread/cut'
import { describeError } from '@/live/finalize'
import { useMessagesFull } from '@/state/query'
import { Bar, Button } from '@/ui'

/**
 * 「查看被折叠的原文」：把某一条检查点折叠掉的那批消息**按原样**再渲染一遍。
 *
 * # 它要解决的问题（2026-12 操作者原话：「这个压缩后消息完全看不到了啊」）
 *
 * 压缩是**替换**语义：被摘要过的行标上 `superseded_by = 摘要行 id`，`load_history`
 * 只返回 `superseded_by IS NULL` 的行。后端因此是对的——上下文里只剩
 * [摘要 + 保留尾部]，不会双重膨胀。
 *
 * 但界面上此前**没有任何入口**能看到那批行：对话流默认只拉可见集
 * （`api.messages` 显式传 `include_superseded=false`，见 `api/client.ts` 的说明），
 * 而检查点卡的文案写着「原文仍在库中，可恢复」。于是用户拿到的完整信息是
 * 「199 条早期对话被折叠 · 原文仍在库中 · 但没有路能走过去」——那句「可恢复」
 * 是一个**空承诺**，比不写更糟。
 *
 * # 为什么是全量拉取 + 前端过滤，而不是新开一个「取某个检查点折叠了哪些行」的端点
 *
 * `GET /api/sessions/:id/messages?include_superseded=true` 早就存在（审计用途），
 * 返回全量并带每一行的 `superseded_by`；`superseded_by === 本检查点 id` 就是
 * 「被这一次压缩折叠掉的行」——判据在服务端写库时确定，前端只做等值筛选，
 * 不在前端另算一套（「谁被折掉了」只有一个作者）。
 *
 * 拉取是**按需**的：`useMessagesFull` 只在展开时挂载（见 `CheckpointSection`）。
 * 一个会话的全量历史可能上千行，进会话就拉会让每次打开都慢一拍，而绝大多数人
 * 从不展开它。
 *
 * # 分页
 *
 * 首屏只渲染最近 {@link FOLDED_PAGE} 条（越靠近压缩点越可能被查找），
 * 「再显示更早的 N 条」按批往前推。**不做虚拟滚动**：这里是用户主动点开的
 * 一段历史，条数有界（一次压缩折叠的区间），而虚拟滚动会把「找一句话」
 * 变成「滚一段、等一帧」。
 */

/** 展开后首屏渲染多少条（再往前的按批加载）。 */
export const FOLDED_PAGE = 60

export function FoldedRange({
  sessionId,
  summaryId,
  dropped,
  renderRow,
}: {
  sessionId: string
  summaryId: number
  /** 后端信封声明的被折叠条数（`0` = 后端没给，用实际拿到的条数说话） */
  dropped: number
  /**
   * 渲染一行的实现。**由调用方传入而不是 import `RowView`**：
   * `RowView` 又要渲染检查点卡、检查点卡又要能展开折叠区，直接互相 import
   * 会成模块环（`archAcyclic` 是红线）。传回调把依赖方向拉直。
   */
  renderRow: (row: Row) => ReactNode
}) {
  const { data, isLoading, error } = useMessagesFull(sessionId)
  /**
   * 属于**本条检查点**的被折叠行。
   *
   * 用 `===` 等值而不是「id 小于摘要行」这类范围推断：多次压缩会让区间互相嵌套，
   * 范围推断会把上一次压缩折叠的行也算进来（它们由更早的检查点代表）。
   */
  const folded = useMemo(
    () => (data?.messages ?? []).filter((m) => m.superseded_by === summaryId),
    [data?.messages, summaryId],
  )
  /** 与对话流同一个 `cut()`：工具调用与结果配对、行类型判定都只有那一份实现。 */
  const rows = useMemo(() => cut(folded), [folded])
  const [shown, setShown] = useState(FOLDED_PAGE)

  const total = rows.length
  const visible = total > shown ? rows.slice(total - shown) : rows
  const hidden = total - visible.length

  return (
    <section className="f-folded" aria-label="被折叠的原文">
      <p className="f-folded__note">
        以下是这次压缩之前的原文，按原样列出（模型上下文里已由上面的摘要取代，这些行不再发给模型）。
        {total > 0 ? `共 ${total} 条。` : null}
      </p>

      {isLoading ? (
        <p className="f-folded__state">正在读取被折叠的消息…</p>
      ) : error ? (
        <Bar tone="err">{`读取被折叠的消息失败：${describeError(error)}`}</Bar>
      ) : total === 0 ? (
        // 查不到就是查不到，不装作「没有消息」：两种可能都要说清
        // （被回退删掉了 / 后端没把 superseded_by 写进这一批）。
        <p className="f-folded__state">
          {dropped > 0
            ? `库里查不到被这条检查点折叠的消息（信封记着 ${dropped} 条）。可能已在「从这里重发」时被截断删除。`
            : '库里查不到被这条检查点折叠的消息。'}
        </p>
      ) : (
        <>
          {hidden > 0 ? (
            <div className="f-folded__more">
              <Button
                size="sm"
                tone="ghost"
                onClick={() => setShown((n) => n + FOLDED_PAGE)}
              >
                再显示更早的 {Math.min(FOLDED_PAGE, hidden)} 条（还有 {hidden} 条未显示）
              </Button>
            </div>
          ) : null}
          {visible.map((r) => (
            <div className="f-folded__row" key={r.key}>
              {renderRow(r)}
            </div>
          ))}
        </>
      )}
    </section>
  )
}
