/** 对话区：历史行 + live 块 + 目标条 + 输入区。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { api } from '../../api/client'
import { fmtClock } from '../../text/fmt'
import { describeError } from '../../state/hooks'
import { liveBlockLanded, type LiveState } from '../../api/sse'
import { buildRows, type Row } from './rows'
import type { Goal, LiveBlock, Msg, QueueItem, SessionRow } from '../../api/types'
import { AssistantMessage, CheckpointRow, NoticeRow, ToolGroup, UserMessage } from './Message'
import { AskCard, askOf } from './AskCard'
import { ReasonCard } from './ReasonCard'
import { Composer } from './Composer'
import { Button, Spinner } from '../../components/kit'
import { ToolCard, type ToolData } from './ToolCard'

export function Chat({
  session,
  messages,
  pendingInputs,
  msgError,
  live,
  queue,
  queueError,
  goal,
  goalError,
  onRefetch,
  onSessions,
  onGoal,
  onQueue,
}: {
  session: SessionRow
  messages: Msg[]
  pendingInputs: Msg[]
  msgError: string | null
  live: LiveState | null
  queue: QueueItem[]
  queueError: string | null
  goal: Goal | null
  goalError: string | null
  onRefetch: () => void
  onSessions: () => void
  onGoal: () => void
  onQueue: () => void
}) {
  const scrollRef = useRef<HTMLDivElement>(null)
  const pinned = useRef(true)
  const [atBottom, setAtBottom] = useState(true)
  const [retryErr, setRetryErr] = useState<string | null>(null)
  const [queueActErr, setQueueActErr] = useState<string | null>(null)

  const { rows, calls } = useMemo(() => buildRows([...messages, ...pendingInputs]), [messages, pendingInputs])
  const liveBlocks = useMemo(
    () => (live ? live.blocks.filter((b) => !liveBlockLanded(live, b.id, messages)) : []),
    [live, messages],
  )
  // 连续的工具块合并进同一个 .activity 容器（与历史 ToolGroup 同构：行间用 .tool + .tool 细线分隔）。
  const liveItems = useMemo(() => {
    type ToolBlock = Extract<LiveBlock, { kind: 'tool' }>
    type Item =
      | { kind: 'tools'; key: string; blocks: ToolBlock[] }
      | { kind: 'block'; key: string; block: Exclude<LiveBlock, { kind: 'tool' }> }
    const items: Item[] = []
    for (const b of liveBlocks) {
      if (b.kind === 'tool') {
        const last = items[items.length - 1]
        if (last && last.kind === 'tools') last.blocks.push(b)
        else items.push({ kind: 'tools', key: `tools:${b.id}`, blocks: [b] })
      } else {
        items.push({ kind: 'block', key: b.id, block: b })
      }
    }
    return items
  }, [liveBlocks])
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
    let rewound = false
    try {
      await api.rewind(session.id, m.id)
      rewound = true
      await api.chat(session.id, text)
    } catch (e) {
      window.alert(describeError(e))
    } finally {
      // rewind 成功后服务端已截断后续历史：无论新消息是否提交成功都要重拉，
      // 否则界面继续显示已被删掉的旧历史。
      if (rewound) {
        onRefetch()
        onSessions()
      }
    }
  }

  const goalDone = goal && ['complete', 'blocked'].includes(String(goal.status ?? ''))
  const goalTurns = Number(goal?.turns_used ?? 0)
  const goalMaxTurns = Number(goal?.max_turns ?? 0)

  return (
    <div className="chat">
      <div className="chat__viewport">
      <div className="chat__scroll" ref={scrollRef} onScroll={onScroll}>
        <div className="chat__column">
          {rows.length === 0 && liveBlocks.length === 0 && !msgError ? (
            <div className="empty">
              <h3>开始对话</h3>
              <p>在下面输入你的第一条指令。可以 @ 引用文件、粘贴截图，或直接描述要改什么。</p>
            </div>
          ) : null}

          {msgError ? (
            <p className="notice notice--err">
              读取消息失败：{msgError}{' '}
              <Button size="sm" tone="ghost" onClick={onRefetch}>
                重新读取
              </Button>
            </p>
          ) : null}


          {rows.map((row) => {
            const callsInTurn = calls.get(row.key)?.calls ?? 0
            const turnStart =
              row.kind === 'user' || row.kind === 'inserted' || row.kind === 'notice' || row.kind === 'ckpt'
            return (
              <div key={row.key} style={{ display: 'contents' }}>
                <RowView row={row} session={session} onEdit={editMessage} />
                {turnStart && callsInTurn > 0 ? (
                  <div className="turnbar">
                    <span className="turnbar__count">{callsInTurn} 次调用</span>
                  </div>
                ) : null}
              </div>
            )
          })}

          {/* live：尚未落库的块 */}
          {liveItems.map((it) => {
            if (it.kind === 'tools') {
              return (
                <div className="activity" key={it.key}>
                  {it.blocks.map((b) => {
                    const data: ToolData = {
                      tool: b.tool,
                      view: b.view,
                      args: b.args,
                      result: b.result,
                      status: b.status,
                      elapsedMs: b.elapsedMs,
                      startedAtMs: b.startedAtMs,
                      error: b.error,
                    }
                    return <ToolCard data={data} key={b.id} />
                  })}
                </div>
              )
            }
            const b = it.block
            if (b.kind === 'text') {
              return (
                <div className="msg msg--ai" key={it.key}>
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
              // 进行中的思考是「中间状态」：卡片限高 4 行、跟着最新内容滚；完成后再落回折叠胶囊。
              if (!b.done) return <ReasonCard key={it.key} text={b.text} startedAtMs={b.startedAtMs} />
              return (
                <div className="msg msg--ai" key={it.key}>
                  <details className="reason">
                    <summary>思考过程{b.elapsedMs ? ` · ${(b.elapsedMs / 1000).toFixed(1)}s` : ''}</summary>
                    <div className="reason__body">{b.text || '…'}</div>
                  </details>
                </div>
              )
            }
            return (
              <p className="notice" key={it.key}>
                {b.text}
              </p>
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

          {live?.streamError && live.status !== 'error' ? (
            <p className="notice notice--warn">{live.streamError}</p>
          ) : null}
          {live?.status === 'error' ? (
            <p className="notice notice--err">
              执行失败：{live.streamError ?? '未知错误'}{' '}
              {live.runId ? (
                <Button
                  size="sm"
                  tone="ghost"
                  onClick={async () => {
                    if (!live.runId) return
                    setRetryErr(null)
                    try {
                      await api.retryRun(live.runId)
                      onRefetch()
                      onSessions()
                    } catch (e) {
                      setRetryErr(describeError(e))
                    }
                  }}
                >
                  重试
                </Button>
              ) : null}
            </p>
          ) : null}
          {retryErr ? <p className="notice notice--err">重试失败：{retryErr}</p> : null}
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
        {goalError ? (
          <p className="notice notice--err">
            读取目标失败：{goalError}{' '}
            <Button size="sm" tone="ghost" onClick={onGoal}>
              重新读取
            </Button>
          </p>
        ) : null}
        {goal && !goalDone && !goalError ? (
          <div className="goalbar">
            <span className="badge badge--accent">目标</span>
            <span className="goalbar__objective" title={String(goal.objective ?? '')}>
              {String(goal.objective ?? '')}
            </span>
            <span>
              {String(goal.status ?? '')} ·{' '}
              {goalMaxTurns < 0 ? `第 ${goalTurns} 轮（不限）` : `第 ${goalTurns}/${goalMaxTurns} 轮`}
            </span>
            <Button size="sm" tone="ghost" onClick={onGoal}>
              刷新
            </Button>
          </div>
        ) : null}

        {queueError ? (
          <p className="notice notice--err">
            读取排队失败：{queueError}{' '}
            <Button size="sm" tone="ghost" onClick={onQueue}>
              重新读取
            </Button>
          </p>
        ) : null}
        {queueActErr ? <p className="notice notice--err">撤销排队失败：{queueActErr}</p> : null}

        {!queueError && queue.length > 0 ? (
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
                    setQueueActErr(null)
                    try {
                      await api.dequeue(session.id, q.id)
                      onSessions()
                      onQueue()
                    } catch (e) {
                      setQueueActErr(describeError(e))
                    }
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
  if (row.kind === 'user')
    return <UserMessage m={row.m} pending={row.pending} onEdit={row.pending ? undefined : onEdit} />
  if (row.kind === 'inserted') return <UserMessage m={row.m} inserted pending={row.pending} />
  if (row.kind === 'assistant') return <AssistantMessage m={row.m} head={row.head} />
  if (row.kind === 'notice') return <NoticeRow m={row.m} label={row.label} pending={row.pending} />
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
