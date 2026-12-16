/**
 * 运行事件流（SSE）→ live 块。
 *
 * 契约在 `crates/app/src/contracts/event.rs`：每条帧是一个 JSON，`type` 是事件名，
 * `block_start/delta/done` 的 `data` 字段承载内容，`block_persisted`/`blocks_persisted`
 * 声明「这些块已经落成消息行」。
 *
 * 两个关键决策：
 * 1. **归约是纯函数**（`applyEvent`）：事件会**重放**（切会话 / F5 / 断线重连都是
 *    `since=0`），纯函数保证同一串事件在任何时刻归约出同一结果，也让它可以被单测。
 * 2. **持久化只信事件**：前端不比对正文去猜「这一块是不是已经进历史了」。猜错的症状
 *    是同一段内容出现两遍，而两遍都"看起来正常"。
 */
import type { LiveBlock } from './types'

export type RunStatus = 'running' | 'done' | 'error' | 'cancelled'

export type LiveState = {
  runId: string
  status: RunStatus
  blocks: LiveBlock[]
  /** 已落成消息行的块 id（这些块不再由 live 渲染）。 */
  persisted: Set<string>
  retry: { kind: string; attempt: number; maxAttempts: number; nextAt: string; message: string } | null
  streamError: string | null
  /** 本会话此刻是否在等用户作答（ask_user_question 阻塞）。 */
  pendingAsk: boolean
}

export type Effect = 'refetch' | 'sessions' | 'goal' | 'title'

export type Step = { state: LiveState; effects: Effect[] }

export function emptyLive(runId: string): LiveState {
  return {
    runId,
    status: 'running',
    blocks: [],
    persisted: new Set<string>(),
    retry: null,
    streamError: null,
    pendingAsk: false,
  }
}

function upsert(blocks: LiveBlock[], id: string, make: () => LiveBlock): LiveBlock[] {
  const i = blocks.findIndex((b) => b.id === id)
  if (i < 0) return [...blocks, make()]
  const next = blocks.slice()
  next[i] = make()
  return next
}

function textOf(d: Record<string, unknown>): string {
  const v = d.content ?? d.text ?? d.delta
  return typeof v === 'string' ? v : ''
}

/** 一次事件 → 新状态 + 需要触发的副作用。`ev` 是已解析的帧对象。 */
export function applyEvent(prev: LiveState, ev: Record<string, unknown>, blockType?: string): Step {
  const type = String(ev.type ?? '')
  const effects: Effect[] = []
  let state = prev
  const blocks = prev.blocks

  const startBlock = (): { id: string; data: Record<string, unknown>; btype: string } => ({
    id: String(ev.block_id ?? ''),
    data: (ev.data ?? {}) as Record<string, unknown>,
    btype: String(ev.block_type ?? ''),
  })

  switch (type) {
    case 'block_start': {
      const { id, data, btype } = startBlock()
      if (btype === 'text') {
        state = { ...state, blocks: upsert(blocks, id, () => ({ kind: 'text', id, text: textOf(data), done: false })) }
      } else if (btype === 'reasoning') {
        state = {
          ...state,
          blocks: upsert(blocks, id, () => ({ kind: 'reasoning', id, text: textOf(data), done: false })),
        }
      } else if (btype === 'tool') {
        const pres = (data.presentation ?? {}) as Record<string, unknown>
        state = {
          ...state,
          blocks: upsert(blocks, id, () => ({
            kind: 'tool',
            id,
            callId: typeof data.call_id === 'string' ? data.call_id : undefined,
            runId: typeof data.run_id === 'string' ? data.run_id : undefined,
            tool: String(data.tool ?? ''),
            view: typeof data.view === 'string' ? data.view : undefined,
            args: data.args,
            status: 'running',
            card: typeof pres.card === 'string' ? pres.card : undefined,
          })),
        }
      } else {
        state = {
          ...state,
          blocks: upsert(blocks, id, () => ({ kind: 'notice', id, text: textOf(data) || btype })),
        }
      }
      break
    }
    case 'block_delta': {
      const id = String(ev.block_id ?? '')
      const data = (ev.data ?? {}) as Record<string, unknown>
      const add = typeof data.text === 'string' ? data.text : ''
      state = {
        ...state,
        blocks: blocks.map((b) => {
          if (b.id !== id) return b
          if (b.kind === 'text') return { ...b, text: b.text + add }
          if (b.kind === 'reasoning') return { ...b, text: b.text + add }
          return b
        }),
      }
      break
    }
    case 'block_done': {
      const id = String(ev.block_id ?? '')
      const data = (ev.data ?? {}) as Record<string, unknown>
      const status = String(ev.status ?? 'done')
      const err = typeof ev.error === 'string' ? ev.error : undefined
      state = {
        ...state,
        blocks: blocks.map((b) => {
          if (b.id !== id) return b
          if (b.kind === 'text') return { ...b, text: textOf(data) || b.text, done: true }
          if (b.kind === 'reasoning') {
            const ms = typeof data.elapsed_ms === 'number' ? data.elapsed_ms : undefined
            return { ...b, text: textOf(data) || b.text, done: true, elapsedMs: ms }
          }
          if (b.kind === 'tool') {
            const res = data.result
            return {
              ...b,
              status: status === 'error' ? 'error' : 'ok',
              result: typeof res === 'string' ? res : res === undefined ? b.result : JSON.stringify(res),
              elapsedMs: typeof data.elapsed_ms === 'number' ? data.elapsed_ms : b.elapsedMs,
              error: err,
            }
          }
          return b
        }),
      }
      break
    }
    case 'block_persisted': {
      const ids = Array.isArray(ev.block_ids) ? (ev.block_ids as string[]) : []
      const persisted = new Set(prev.persisted)
      for (const id of ids) persisted.add(id)
      state = { ...state, persisted }
      effects.push('refetch', 'sessions')
      break
    }
    case 'blocks_persisted': {
      const map = (ev.blocks ?? {}) as Record<string, number>
      const persisted = new Set(prev.persisted)
      for (const id of Object.keys(map)) persisted.add(id)
      state = { ...state, persisted }
      break
    }
    case 'compacted':
    case 'context_injected':
    case 'input_inserted':
      effects.push('refetch', 'sessions')
      break
    case 'session_title':
      effects.push('sessions', 'title')
      break
    case 'goal_updated':
      effects.push('goal')
      break
    case 'retry':
      state = {
        ...state,
        retry: {
          kind: String(ev.kind ?? ''),
          attempt: Number(ev.attempt ?? 0),
          maxAttempts: Number(ev.max_attempts ?? 0),
          nextAt: String(ev.next_at ?? ''),
          message: String(ev.message ?? ''),
        },
      }
      break
    case 'notice': {
      const id = `notice-${blocks.length}-${String(ev.text ?? '').slice(0, 8)}`
      state = {
        ...state,
        blocks: [...blocks, { kind: 'notice', id, text: String(ev.text ?? '') }],
      }
      break
    }
    case 'done':
      state = { ...state, status: 'done', retry: null, pendingAsk: false }
      effects.push('refetch', 'sessions')
      break
    case 'cancelled':
      state = { ...state, status: 'cancelled', retry: null }
      effects.push('refetch', 'sessions')
      break
    case 'error':
      state = {
        ...state,
        status: ev.terminal === true ? 'error' : state.status,
        streamError: String(ev.message ?? '执行失败'),
      }
      if (ev.terminal === true) effects.push('refetch', 'sessions')
      break
    default:
      break
  }
  void blockType
  return { state, effects }
}

/**
 * 打开一条事件流。返回取消函数。
 *
 * `since=0` 每次全量重放：服务端是**唯一事实源**，客户端不持有跨会话的增量游标
 * （游标错一次就永久丢事件，而丢掉的那条永远不会自己回来）。
 */
export function openRun(
  runId: string,
  onStep: (step: Step) => void,
  onErr: (msg: string) => void,
): () => void {
  const es = new EventSource(`/api/runs/${encodeURIComponent(runId)}/events?since=0`)
  let state = emptyLive(runId)
  es.onmessage = (m) => {
    let ev: Record<string, unknown>
    try {
      ev = JSON.parse(m.data) as Record<string, unknown>
    } catch {
      return
    }
    const step = applyEvent(state, ev)
    state = step.state
    onStep(step)
  }
  es.onerror = () => {
    // 服务端在终态后主动关流是**正常**的：区分「已结束」与「真断线」。
    if (state.status === 'done' || state.status === 'cancelled' || state.status === 'error') {
      es.close()
      return
    }
    onErr('事件流中断，正在自动重连…')
  }
  return () => es.close()
}
