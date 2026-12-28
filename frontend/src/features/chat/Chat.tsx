/** 对话区：历史行 + live 块 + 目标条 + 输入区。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { api } from '../../api/client'
import { fmtClock } from '../../text/fmt'
import { describeError, useMessagesFull } from '../../state/hooks'
import { liveBlockVisible, runIsActive, type LiveState } from '../../api/sse'
import { buildRows, type Row } from './rows'
import type { GoalView, LiveBlock, Msg, QueueItem, SessionRow } from '../../api/types'
import {
  AssistantMessage,
  CheckpointRow,
  NoticeRow,
  ToolGroup,
  UserMessage,
  type EarlierProps,
} from './Message'
import { AskCard, askOf } from './AskCard'
import { ReasonCard } from './ReasonCard'
import { Composer } from './Composer'
import { notifyRoleLock } from './RoleMenu'
import { Button, Spinner } from '../../components/kit'
import { ToolCard, type ToolData } from './ToolCard'
import { FilePeek } from './FilePeek'
import { GoalBar } from './GoalBar'
import { QueueBar } from './QueueBar'
import {
  checkpointDropped,
  earlierBatch,
  mergeEarlier,
  type EarlierState,
} from './earlier'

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
  goal: GoalView | null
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
  const [peek, setPeek] = useState<{ path: string; line?: number } | null>(null)
  const [loadedIds, setLoadedIds] = useState<number[]>([])
  const pendingCenter = useRef<number | null>(null)
  const full = useMessagesFull(session.id, loadedIds.length > 0)
  // 历史重拉后让角色读数复核一次锁定状态（首条 user 消息落库即锁）。判据仍是服务端 `locked`，
  // 这里只是「什么时候该再问一次」的时机，不在前端按历史行自己判锁。
  useEffect(() => {
    notifyRoleLock()
  }, [messages])
  const batches = useMemo(() => {
    const map = new Map<number, Msg[]>()
    if (full.messages.length === 0 || loadedIds.length === 0) return map
    for (const id of loadedIds) map.set(id, earlierBatch(full.messages, id))
    return map
  }, [full.messages, loadedIds])
  const merged = useMemo(() => mergeEarlier(messages, batches), [messages, batches])
  const mergedIds = useMemo(() => new Set(merged.map((m) => m.id)), [merged])

  const { rows, calls } = useMemo(
    () => buildRows([...merged, ...pendingInputs]),
    [merged, pendingInputs],
  )
  const liveBlocks = useMemo(
    () => (live ? live.blocks.filter((b) => liveBlockVisible(live, b, messages)) : []),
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
  // 列尾状态行只说一句：当前这一步在干什么（与上方块自己的头行不重复）。
  const liveTail = liveBlocks[liveBlocks.length - 1]
  const liveLabel =
    liveTail?.kind === 'reasoning' && !liveTail.done
      ? '正在思考'
      : liveTail?.kind === 'tool' && liveTail.status === 'running'
        ? '正在执行工具'
        : '正在生成'
  const askBlock = liveBlocks.find(
    (b) =>
      b.kind === 'tool' &&
      b.status === 'running' &&
      ((b.view ?? b.tool) === 'ask_user_question' || b.tool === 'propose_goal'),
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

  const closePeek = useCallback(() => setPeek(null), [])

  const loadEarlier = (id: number) => {
    if (loadedIds.includes(id)) {
      if (full.error) full.reload()
      return
    }
    pendingCenter.current = id
    setLoadedIds((v) => [...v, id])
  }

  // 加载更早的批次到位后，把所属检查点卡滚到视口中央（时间线分界处）。
  useEffect(() => {
    const id = pendingCenter.current
    if (id === null) return
    const batch = batches.get(id)
    if (!batch || batch.length === 0) return
    pendingCenter.current = null
    pinned.current = false
    setAtBottom(false)
    const center = () => {
      const scroller = scrollRef.current
      const el = document.getElementById(`ckpt-${id}`)
      if (!scroller || !el) return
      const delta = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
      scroller.scrollTop = scroller.scrollTop + delta - (scroller.clientHeight - el.offsetHeight) / 2
    }
    center()
    requestAnimationFrame(center)
  }, [batches])

  const earlierFor = (m: Msg): EarlierProps => {
    const id = m.id
    const requested = loadedIds.includes(id)
    const state: EarlierState = !requested
      ? 'idle'
      : full.error
        ? 'error'
        : !full.loaded
          ? 'loading'
          : (batches.get(id)?.some((x) => mergedIds.has(x.id)) ?? false)
            ? 'done'
            : 'empty'
    return {
      total: checkpointDropped(m),
      state,
      error: full.error ?? undefined,
      onLoad: () => loadEarlier(id),
    }
  }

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

  return (
    <div className="chat">
      <div className="chat__viewport">
      <div className="chat__scroll" ref={scrollRef} onScroll={onScroll}>
        <div className="chat__column">
          {/* 空态只在「真的一条消息/块都没有、也没有活跃 run」时出现：占位 live（服务端
              active_run 仍在跑、SSE 首帧还没到）已经是「正在生成 + 停止」，再叠一句「开始对话」
              就是同一屏说两件相反的事。 */}
          {rows.length === 0 && liveBlocks.length === 0 && !msgError && !runIsActive(live?.status) ? (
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
                <RowView
                  row={row}
                  session={session}
                  onEdit={editMessage}
                  onPeek={(path, line) => setPeek({ path, line })}
                  checkpoint={row.kind === 'ckpt' ? earlierFor(row.m) : null}
                />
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
                    return (
                      <ToolCard
                        data={data}
                        key={b.id}
                        onPeek={(path, line) => setPeek({ path, line })}
                      />
                    )
                  })}
                </div>
              )
            }
            const b = it.block
            if (b.kind === 'text') {
              // 空文本块不渲染：`block_start` 会在首字到达前先发一条空 text，空 `.md` 落在
              // `.chat__column` 的 14px gap 里就是一段纯空白（操作者截图）；历史路径
              // `buildRows` 本来就跳过空 assistant，这里补齐 live 路径。
              if (!b.text.trim()) return null
              return (
                <div className="msg msg--ai" key={it.key}>
                  {/* 不画「头像 + coder」头行：流式期每个 live 文本块都画一遍，而历史行只在
                      每轮第一条 assistant 上画一次——头行会凭空出现/消失并在相邻块叠出两枚。
                      状态统一由列尾的 `.live-status` 说一次。 */}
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
                    <summary>
                      思考过程
                      {b.elapsedMs ? <span className="reason__dur">{(b.elapsedMs / 1000).toFixed(1)}s</span> : null}
                    </summary>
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
            <div className="live-status" role="status" aria-live="polite">
              <span className="live-status__dot" aria-hidden="true" />
              <span>{liveLabel}</span>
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
        {goal && goal.snapshot.goal && !goalError ? (
          <GoalBar
            sessionId={session.id}
            view={goal}
            onGoal={onGoal}
            onSessions={onSessions}
          />
        ) : null}

        <QueueBar
          sessionId={session.id}
          items={queue}
          error={queueError}
          activeRunId={live?.runId ?? session.active_run?.id ?? null}
          onSessions={onSessions}
          onQueue={onQueue}
        />

        <Composer
          session={session}
          running={running}
          live={live}
          onSessions={onSessions}
          onRefetch={onRefetch}
          onGoal={onGoal}
        />
      </div>

      {peek ? (
        <FilePeek sessionId={session.id} target={peek} onClose={closePeek} />
      ) : null}
    </div>
  )
}

function RowView({
  row,
  session,
  onEdit,
  onPeek,
  checkpoint,
}: {
  row: Row
  session: SessionRow
  onEdit: (m: Msg) => void
  onPeek: (path: string, line?: number) => void
  checkpoint: EarlierProps | null
}) {
  if (row.kind === 'user')
    return <UserMessage m={row.m} pending={row.pending} onEdit={row.pending ? undefined : onEdit} />
  if (row.kind === 'inserted') return <UserMessage m={row.m} inserted pending={row.pending} />
  if (row.kind === 'assistant') return <AssistantMessage m={row.m} />
  if (row.kind === 'notice') return <NoticeRow m={row.m} label={row.label} pending={row.pending} />
  if (row.kind === 'ckpt') return <CheckpointRow m={row.m} earlier={checkpoint ?? undefined} />
  void session
  return <ToolGroup items={row.items} onPeek={onPeek} />
}

export function ChatLoading() {
  return (
    <div className="empty">
      <Spinner label="读取会话" />
    </div>
  )
}
