/** 一行消息的渲染：用户气泡 / 模型正文 + 思考 / 回注 / 检查点 / 工具组。 */
import { useMemo } from 'react'

import { fmtClock } from '../../text/fmt'
import { renderMarkdown } from '../../text/md'
import type { Msg } from '../../api/types'
import type { EarlierState } from './earlier'
import { ToolCard, type ToolData } from './ToolCard'
import { Button } from '../../components/kit'

export type EarlierProps = {
  total: number
  state: EarlierState
  error?: string
  onLoad: () => void
}

function imagesOf(m: Msg): string[] {
  if (!m.images) return []
  try {
    const v = JSON.parse(m.images) as { mime?: string; data?: string }[]
    if (!Array.isArray(v)) return []
    return v
      .filter((x) => typeof x?.data === 'string')
      .map((x) => `data:${x.mime || 'image/png'};base64,${x.data}`)
  } catch {
    return []
  }
}

export function UserMessage({
  m,
  inserted,
  pending,
  onEdit,
}: {
  m: Msg
  inserted?: boolean
  pending?: boolean
  onEdit?: (m: Msg) => void
}) {
  const imgs = imagesOf(m)
  return (
    <div className={`msg ${inserted ? 'msg--inserted' : 'msg--user'}${pending ? ' msg--pending' : ''}`}>
      {pending ? <span className="msg__tag">待生效</span> : inserted ? <span className="msg__tag">运行中插入</span> : null}
      {m.content ? <span>{m.content}</span> : null}
      {imgs.length > 0 ? (
        <div className="msg__images">
          {imgs.map((src, i) => (
            <img key={i} src={src} alt={`附图 ${i + 1}`} onClick={() => window.open(src, '_blank')} />
          ))}
        </div>
      ) : null}
      {onEdit ? (
        <div className="msg__tools">
          <Button size="sm" tone="ghost" onClick={() => onEdit(m)} title="改写这条消息并从这一点重新开始">
            编辑
          </Button>
        </div>
      ) : null}
    </div>
  )
}

export function AssistantMessage({ m, head }: { m: Msg; head: boolean }) {
  const html = useMemo(() => (m.content ? renderMarkdown(m.content) : ''), [m.content])
  const reasoning = m.reasoning?.trim() ?? ''
  return (
    <div className="msg msg--ai">
      {head ? (
        <div className="msg__head">
          <span className="avatar" aria-hidden="true">
            C
          </span>
          <span className="msg__name">coder</span>
          <span className="msg__time">{fmtClock(m.created_at)}</span>
        </div>
      ) : null}
      {reasoning ? (
        <details className="reason">
          <summary>思考过程</summary>
          <div className="reason__body">{reasoning}</div>
        </details>
      ) : null}
      {html ? <div className="md" dangerouslySetInnerHTML={{ __html: html }} /> : null}
    </div>
  )
}

export function NoticeRow({ m, label, pending }: { m: Msg; label: string; pending?: boolean }) {
  const text = (m.content ?? '').replace(/^⟦ctx⟧\s*/, '')
  const firstLine = text.split('\n').find((l) => l.trim()) ?? '（空）'
  return (
    <details className="notice">
      <summary style={{ cursor: 'pointer', listStyle: 'none' }}>
        <span className="badge">{label}</span> {pending ? <span className="msg__tag">待生效</span> : null}{' '}
        {firstLine.slice(0, 90)}
      </summary>
      <div style={{ marginTop: 10, whiteSpace: 'pre-wrap', fontSize: 'var(--fs-xs)', color: 'var(--text-faint)' }}>
        {text}
      </div>
    </details>
  )
}

export function CheckpointRow({ m, earlier }: { m: Msg; earlier?: EarlierProps }) {
  let dropped = 0
  let before = 0
  let after = 0
  let brief = m.content ?? ''
  try {
    const v = JSON.parse(brief) as Record<string, unknown>
    if (typeof v.summary === 'string') brief = v.summary
    if (typeof v.dropped_count === 'number') dropped = v.dropped_count
    if (typeof v.tokens_before === 'number') before = v.tokens_before
    if (typeof v.tokens_after === 'number') after = v.tokens_after
  } catch {
    /* 旧库纯文本：整份当正文 */
  }
  const count = earlier && earlier.total > 0 ? `${earlier.total} 条` : '更早的'
  return (
    <div className="ckpt" id={`ckpt-${m.id}`}>
      <div className="ckpt__head">
        <span className="badge badge--accent">上下文检查点</span>
        <span className="ckpt__meta">
          {dropped > 0 ? `折叠 ${dropped} 条 · ` : ''}
          {before > 0 || after > 0 ? `估算 ${before} → ${after} tokens` : ''}
        </span>
      </div>
      {earlier ? (
        <div className="ckpt__earlier">
          {earlier.state === 'idle' ? (
            <>
              <Button size="sm" tone="ghost" onClick={earlier.onLoad}>
                加载更早的 {count}消息
              </Button>
              <span className="set__rowhint">默认只读压缩点之后；更早的原文仍在库中，需要时再取</span>
            </>
          ) : earlier.state === 'loading' ? (
            <span className="set__rowhint">读取中…</span>
          ) : earlier.state === 'done' ? (
            <span className="set__rowhint">↑ 更早的 {count}原文已加载（在卡片上方）</span>
          ) : earlier.state === 'empty' ? (
            <span className="set__rowhint">
              库里查不到被这条检查点折叠的消息{earlier.total > 0 ? `（信封记着 ${earlier.total} 条）` : ''}
            </span>
          ) : (
            <>
              <span className="notice notice--err">读取更早的消息失败：{earlier.error ?? '未知错误'}</span>
              <Button size="sm" tone="ghost" onClick={earlier.onLoad}>
                重试
              </Button>
            </>
          )}
        </div>
      ) : null}
      <details>
        <summary style={{ cursor: 'pointer', fontSize: 'var(--fs-xs)', color: 'var(--text-faint)' }}>
          查看摘要
        </summary>
        <div className="ckpt__body">{brief}</div>
      </details>
    </div>
  )
}

/** 连续工具调用：一张卡片里一行一次调用。 */
export function ToolGroup({
  items,
  onPeek,
}: {
  items: Msg[]
  onPeek?: (path: string, line?: number) => void
}) {
  return (
    <div className="activity">
      {items.map((m) => {
        let args: unknown = m.tool_args ?? undefined
        if (typeof args === 'string') {
          try {
            args = JSON.parse(args)
          } catch {
            /* 参数不是合法 JSON（模型偶发）：原样当字符串显示 */
          }
        }
        const data: ToolData = {
          tool: m.tool_name ?? 'tool',
          view: m.render?.view ?? undefined,
          args,
          result: m.tool_result ?? undefined,
          // 历史行没有「运行中」这一档：没有结果行 = 当时被中断
          status: m.tool_result === null || m.tool_result === undefined ? 'error' : 'ok',
        }
        return <ToolCard key={m.id} data={data} onPeek={onPeek} />
      })}
    </div>
  )
}
