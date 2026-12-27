/** 思考中卡片：流式期（live、尚未完成）的思考块渲染成一张最高 4 行、自动跟随最新内容的卡片。 */
import { useEffect, useRef } from 'react'
import { Elapsed } from './Elapsed'

export function ReasonCard({ text, startedAtMs }: { text: string; startedAtMs?: number }) {
  const bodyRef = useRef<HTMLDivElement>(null)
  // 用户手动往上翻时不抢滚动条：只有本来贴着底部才继续跟随（与对话区贴底同一判据）。
  const follow = useRef(true)

  useEffect(() => {
    const el = bodyRef.current
    if (!el || !follow.current) return
    el.scrollTop = el.scrollHeight
  }, [text])

  return (
    <section className="reason-card" aria-label="正在思考">
      <div className="reason-card__head">
        <span className="reason-card__dot" aria-hidden="true" />
        <span>思考中</span>
        {startedAtMs ? (
          <>
            <span aria-hidden="true">·</span>
            <Elapsed sinceMs={startedAtMs} />
          </>
        ) : null}
      </div>
      <div
        className="reason-card__body"
        ref={bodyRef}
        onScroll={() => {
          const el = bodyRef.current
          if (!el) return
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 16
        }}
      >
        {text || '…'}
      </div>
    </section>
  )
}
