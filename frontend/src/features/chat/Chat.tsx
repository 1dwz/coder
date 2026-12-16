/** 对话区：历史行 + live 块 + 目标条 + 输入区。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { api } from '../../api/client'
import { fmtClock } from '../../text/fmt'
import { describeError } from '../../state/hooks'
import type { LiveState } from '../../api/sse'
import { buildRows, type Row } from './rows'
import type { Goal, Msg, QueueItem, SessionRow } from '../../api/types'
import { AssistantMessage, CheckpointRow, NoticeRow, ToolGroup, UserMessage } from './Message'
import { Composer } from './Composer'
import { Button, Spinner } from '../../components/kit'
import { ToolCard, type ToolData } from './ToolCard'

function AskCard({
  data,
  onSubmit,
}: {
  data: { callId: string; questions: AskQuestion[]; note?: string }
  onSubmit: (body: unknown) => void
}) {
  const [sel, setSel] = useState<Record<number, string[]>>({})
  const [custom, setCustom] = useState<Record<number, string>>({})
  const [note, setNote] = useState('')

  const toggle = (qi: number, label: string, multi: boolean) => {
    setSel((prev) => {
      const cur = prev[qi] ?? []
      const next = multi ? (cur.includes(label) ? cur.filter((l) => l !== label) : [...cur, label]) : [label]
      return { ...prev, [qi]: next }
    })
  }

  return (
    <div className="ask">
      {data.questions.map((q, qi) => (
        <div className="ask__q" key={qi}>
          <div className="ask__header">
            {q.header || `问题 ${qi + 1}`}
            {q.multiSelect ? ' · 可多选' : ''}
          </div>
          <div>{q.question}</div>
          <div className="ask__opts">
            {q.options.map((o) => (
              <button
                type="button"
                key={o.label}
                className={`ask__opt${(sel[qi] ?? []).includes(o.label) ? ' ask__opt--on' : ''}`}
                onClick={() => toggle(qi, o.label, Boolean(q.multiSelect))}
              >
                <b>{o.label}</b>
                {o.description ? <span>{o.description}</span> : null}
              </button>
            ))}
          </div>
          <input
            className="field__control"
            style={{ padding: '8px 12px', borderRadius: 10, border: '1px solid var(--line)', background: 'var(--bg)' }}
            placeholder="自行输入（可选）"
            value={custom[qi] ?? ''}
            onChange={(e) => setCustom((p) => ({ ...p, [qi]: e.target.value }))}
          />
        </div>
      ))}
      <input
        style={{ padding: '8px 12px', borderRadius: 10, border: '1px solid var(--line)', background: 'var(--bg)' }}
        placeholder="补充说明（可选）"
        value={note}
        onChange={(e) => setNote(e.target.value)}
      />
      <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
        <Button size="sm" tone="ghost" onClick={() => onSubmit({ call_id: data.callId, cancelled: true, note: '', answers: [] })}>
          跳过回答
        </Button>
        <Button
          size="sm"
          tone="primary"
          onClick={() =>
            onSubmit({
              call_id: data.callId,
              cancelled: false,
              note,
              answers: data.questions.map((_, qi) => ({
                question_index: qi,
                selected: sel[qi] ?? [],
                custom: custom[qi] ?? '',
              })),
            })
          }
        >
          提交回答
        </Button>
      </div>
    </div>
  )
}

type AskQuestion = {
  question: string
  header: string
  options: { label: string; description?: string }[]
  multiSelect?: boolean
  multi_select?: boolean
}

function askOf(block: { args?: unknown; callId?: string }): { callId: string; questions: AskQuestion[] } | null {
  const a = (block.args ?? {}) as Record<string, unknown>
  if (!Array.isArray(a.questions)) return null
  const questions: AskQuestion[] = []
  for (const raw of a.questions) {
    const q = (raw ?? {}) as Record<string, unknown>
    const opts = Array.isArray(q.options) ? q.options : []
    questions.push({
      question: String(q.question ?? ''),
      header: String(q.header ?? ''),
      multiSelect: Boolean(q.multiSelect ?? q.multi_select),
      options: opts.map((o) => {
        const r = (o ?? {}) as Record<string, unknown>
        return { label: String(r.label ?? ''), description: String(r.description ?? '') }
      }),
    })
  }
  return questions.length > 0 ? { callId: block.callId ?? '', questions } : null
}

export function Chat({
  session,
  messages,
  live,
  queue,
  goal,
  onRefetch,
  onSessions,
  onGoal,
}: {
  session: SessionRow
  messages: Msg[]
  live: LiveState | null
  queue: QueueItem[]
  goal: Goal | null
  onRefetch: () => void
  onSessions: () => void
  onGoal: () => void
}) {
  const scrollRef = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const [atBottom, setAtBottom] = useState(true)

  const { rows, calls } = useMemo(() => buildRows(messages), [messages])
  const persisted = live?.persisted
  const liveBlocks = useMemo(
    () => (live ? live.blocks.filter((b) => !persisted?.has(b.id)) : []),
    [live, persisted],
  )
  const running = live?.status === 'running'
  const askBlock = liveBlocks.find(
    (b) => b.kind === 'tool' && (b.view ?? b.tool) === 'ask_user_question' && b.status === 'running',
  )
  const ask = askBlock && askBlock.kind === 'tool' ? askOf(askBlock) : null

  // 内容增长时贴底跟随；用户往上滚就停（再点「回到最新」恢复）。
  const dep = `${rows.length}|${liveBlocks.length}|${liveBlocks.map((b) => ('text' in b ? b.text.length : 0)).join(',')}`
  useEffect(() => {
    const el = scrollRef.current
    if (!el || !pinned.current) return
    el.scrollTop = el.scrollHeight
  }, [dep])

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    const bottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48
    pinned.current = bottom
    setAtBottom((v) => (v === bottom ? v : bottom))
  }, [])

  const jump = () => {
    const el = scrollRef.current
    if (!el) return
    el.scrollTop = el.scrollHeight
    pinned.current = true
    setAtBottom(true)
  }

  const editMessage = async (m: Msg) => {
    const next = window.prompt('改写这条消息并从这一点重新开始（之后的历史会被删除）', m.content ?? '')
    if (next === null) return
    const text = next.trim()
    if (!text) return
    try {
      await api.rewind(session.id, m.id)
      await api.chat(session.id, text)
      onRefetch()
      onSessions()
    } catch (e) {
      window.alert(describeError(e))
    }
  }

  const goalDone = goal && ['done', 'blocked'].includes(String(goal.status ?? ''))

  return (
    <div className="chat">
      <div className="chat__viewport">
      <div className="chat__scroll" ref={scrollRef} onScroll={onScroll}>
        <div className="chat__column">
          {rows.length === 0 && liveBlocks.length === 0 ? (
            <div className="empty">
              <h3>开始对话</h3>
              <p>在下面输入你的第一条指令。可以 @ 引用文件、粘贴截图，或直接描述要改什么。</p>
            </div>
          ) : null}

          {rows.map((row) => {
            const callsInTurn = calls.get(row.key)?.calls ?? 0
            const turnStart =
              row.kind === 'user' || row.kind === 'inserted' || row.kind === 'notice' || row.kind === 'ckpt'
            return (
              <div key={row.key} style={{ display: 'contents' }}>
                {turnStart && callsInTurn > 0 ? (
                  <div className="turnbar">
                    <span className="turnbar__count">{callsInTurn} 次调用</span>
                  </div>
                ) : null}
                <RowView row={row} session={session} onEdit={editMessage} />
              </div>
            )
          })}

          {/* live：尚未落库的块 */}
          {liveBlocks.map((b) => {
            if (b.kind === 'text') {
              return (
                <div className="msg msg--ai" key={b.id}>
                  <div className="msg__head">
                    <span className="avatar" aria-hidden="true">
                      C
                    </span>
                    <span className="msg__name">coder</span>
                    <span className="msg__time">生成中</span>
                  </div>
                  <div className="md" style={{ whiteSpace: 'pre-wrap' }}>
                    {b.text}
                  </div>
                </div>
              )
            }
            if (b.kind === 'reasoning') {
              return (
                <div className="msg msg--ai" key={b.id}>
                  <details className="reason" open={!b.done}>
                    <summary>思考过程{b.elapsedMs ? ` · ${(b.elapsedMs / 1000).toFixed(1)}s` : ''}</summary>
                    <div className="reason__body">{b.text || '…'}</div>
                  </details>
                </div>
              )
            }
            if (b.kind === 'notice') {
              return (
                <p className="notice" key={b.id}>
                  {b.text}
                </p>
              )
            }
            const data: ToolData = {
              tool: b.tool,
              view: b.view,
              args: b.args,
              result: b.result,
              status: b.status,
              elapsedMs: b.elapsedMs,
              error: b.error,
            }
            return (
              <div className="activity" key={b.id}>
                <ToolCard data={data} />
              </div>
            )
          })}

          {ask ? (
            <AskCard
              data={ask}
              onSubmit={async (body) => {
                try {
                  if (!askBlock || askBlock.kind !== 'tool') return
                  const runId = askBlock.runId ?? live?.runId ?? ''
                  await api.answer(runId, body)
                } catch (e) {
                  window.alert(describeError(e))
                }
              }}
            />
          ) : null}

          {running ? (
            <div className="typing" aria-label="正在生成">
              <i />
              <i />
              <i />
            </div>
          ) : null}

          {live?.retry ? (
            <p className="notice notice--warn">
              上游 {live.retry.kind}，第 {live.retry.attempt}/{live.retry.maxAttempts} 次重试（
              {fmtClock(live.retry.nextAt)}）· {live.retry.message}
            </p>
          ) : null}

          {live?.streamError ? <p className="notice notice--warn">{live.streamError}</p> : null}
          {live?.status === 'error' ? (
            <p className="notice notice--err">
              执行失败：{live.streamError ?? '未知错误'}{' '}
              {live.runId ? (
                <Button
                  size="sm"
                  tone="ghost"
                  onClick={async () => {
                    await api.retryRun(live.runId)
                    onRefetch()
                  }}
                >
                  重试
                </Button>
              ) : null}
            </p>
          ) : null}
          {live?.status === 'cancelled' ? <p className="notice">任务已停止</p> : null}
        </div>
      </div>

      {!atBottom ? (
        <button type="button" className="jump" onClick={jump}>
          ↓ 回到最新
        </button>
      ) : null}
      </div>

      <div>
        {goal && !goalDone ? (
          <div className="goalbar">
            <span className="badge badge--accent">目标</span>
            <span className="goalbar__objective" title={String(goal.objective ?? '')}>
              {String(goal.objective ?? '')}
            </span>
            <span>
              {String(goal.status ?? '')} · 第 {Number(goal.turns ?? 0)}/{Number(goal.max_turns ?? 0)} 轮
            </span>
            <Button size="sm" tone="ghost" onClick={onGoal}>
              刷新
            </Button>
          </div>
        ) : null}

        {queue.length > 0 ? (
          <div className="queue">
            <div className="queue__row" style={{ color: 'var(--warn)' }}>
              排队 {queue.length} 条 · 当前任务结束后依次执行
            </div>
            {queue.map((q, i) => (
              <div className="queue__row" key={q.id}>
                <span>{i + 1}</span>
                <span className="queue__text" title={q.content}>
                  {q.content}
                </span>
                <button
                  type="button"
                  className="iconbtn"
                  title="撤销这条排队"
                  onClick={async () => {
                    await api.dequeue(session.id, q.id)
                    onSessions()
                  }}
                >
                  ✕
                </button>
              </div>
            ))}
          </div>
        ) : null}

        <Composer
          session={session}
          running={running}
          live={live}
          onSessions={onSessions}
          onRefetch={onRefetch}
          onGoal={onGoal}
        />
      </div>
    </div>
  )
}

function RowView({
  row,
  session,
  onEdit,
}: {
  row: Row
  session: SessionRow
  onEdit: (m: Msg) => void
}) {
  if (row.kind === 'user') return <UserMessage m={row.m} onEdit={onEdit} />
  if (row.kind === 'inserted') return <UserMessage m={row.m} inserted />
  if (row.kind === 'assistant') return <AssistantMessage m={row.m} head={row.head} />
  if (row.kind === 'notice') return <NoticeRow m={row.m} label={row.label} />
  if (row.kind === 'ckpt') return <CheckpointRow m={row.m} />
  void session
  return <ToolGroup items={row.items} />
}

export function ChatLoading() {
  return (
    <div className="empty">
      <Spinner label="读取会话" />
    </div>
  )
}
