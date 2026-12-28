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
  /** 订阅起点快照声明已落库的块 id（历史行承载，不再渲染 live 副本）。 */
  persisted: Set<string>
  /** 实时 `block_persisted`：块 id → 落库后的 messages.id（等历史重拉跨过这一行再摘）。 */
  pendingPersist: Map<string, number>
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
    pendingPersist: new Map<string, number>(),
    retry: null,
    streamError: null,
    pendingAsk: false,
  }
}

/**
 * 服务端 `active_run.status` 是否说明这次 run 还在跑（`pending` 已建未开跑 /
 * `running` / `connecting`）。`done` / `error` / `cancelled` / `interrupted` 都不算。
 *
 * 判据只有这一份：`useRun` 的活跃探测、`liveForRun` 的占位、侧栏运行点与对话区空态都读它。
 */
export function runIsActive(status: string | null | undefined): boolean {
  return status === 'pending' || status === 'running' || status === 'connecting'
}

/**
 * 本会话此刻该画哪一份 live 状态。
 *
 * 真实 SSE 状态优先（`live` 非空就原样返回）：它已经说了 done / error / cancelled，
 * 哪怕会话列表的 `active_run` 还停在 `running`（3s 轮询晚一拍），也不能拿它覆盖终态。
 *
 * 而 `live` 为空、服务端 `active_run` 又确实在跑时，**先给一份空的运行中状态占位**。
 * `useRun` 的 entry 只在 SSE 第一帧到达时才建，而新会话第一条消息的首帧可能晚几十秒
 * （2026-12-28 实测 27.8s：首条消息触发标题生成，标题调用与主 run 的首个上游请求排队，
 * `run_events` 里那段时间一条事件都没有）。静默期若 `live` 仍是 null，`Chat` 的
 * `running = live?.status === 'running'` 就是 false——界面只剩用户气泡：没有列尾状态行、
 * 输入区也没有停止按钮，看起来像「没发出去」，用户会去按 F5。
 *
 * 判据只认服务端读数（`runIsActive`），前端不按「我发过消息」猜。
 */
export function liveForRun(
  live: LiveState | null,
  runId: string | null,
  status: string | null | undefined,
): LiveState | null {
  if (live) return live
  if (!runId || !runIsActive(status)) return null
  return emptyLive(runId)
}

/**
 * live 块是否已经由历史承载、可以从 live 层摘掉。
 *
 * - 快照声明的块直接由历史承载（订阅起点已在库里）；
 * - 实时 `block_persisted` 声明的块要等历史重拉跨过它的 `messages.id`：等于该行已到，
 *   大于该行说明它已被压缩取代（历史同样不再显示它）。重拉失败时旧列表仍小于该 id，
 *   live 副本继续留着——不能因为一次失败让内容从界面上消失。
 */
export function liveBlockLanded(
  live: LiveState,
  blockId: string,
  messages: { id: number }[],
): boolean {
  if (live.persisted.has(blockId)) return true
  const mid = live.pendingPersist.get(blockId)
  if (mid === undefined) return false
  return messages.some((m) => m.id >= mid)
}

/**
 * live 块该不该出现在界面上（`Chat.tsx` 拼接 live 层时唯一的过滤判据）。
 *
 * 除了「已由历史承载」（`liveBlockLanded`），还挡一类**永远摘不掉的空思考**：
 * 模型偶尔只吐一个空格级的 `reasoning_content`，后端按 `reasoning_text_or_none`
 * 把它归一成 `None`、不落库（也不认它有内容），于是那条 `block_persisted` 不会出现——
 * live 里就永远留着一条「思考过程 · Xs」空胶囊，和历史行里的「思考过程」并排出现两遍
 * （2026-12-27 实测：一屏两条重复的思考）。空白思考本来就没有可读内容，不渲染。
 */
export function liveBlockVisible(
  live: LiveState,
  b: LiveBlock,
  messages: { id: number }[],
): boolean {
  if (liveBlockLanded(live, b.id, messages)) return false
  if (b.kind === 'reasoning' && b.done && !b.text.trim()) return false
  return true
}

/** 给当前 live（或新建的空 live）挂上流错误；下一条成功事件会把它清回 null。 */
export function withStreamError(live: LiveState | null, runId: string, msg: string): LiveState {
  return { ...(live ?? emptyLive(runId)), streamError: msg }
}

/**
 * 这些成功事件证明上游已恢复，到达时必须清掉「正在重试」横幅。
 * `retry` 事件本身不算（连续重试时横幅要继续留着）。
 */
const RETRY_CLEARING: ReadonlySet<string> = new Set([
  'block_start',
  'block_delta',
  'block_done',
  'usage',
])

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

/** `block_start.data.started_at_ms`：块出现时刻（Unix 毫秒）。缺失/非法一律 undefined——
 *  前端不拿「自己第一次看到这个块的时刻」冒充起点（刷新后计时会从头开始）。 */
function startedAtOf(d: Record<string, unknown>): number | undefined {
  const v = d.started_at_ms
  return typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : undefined
}

/**
 * 一次事件 → 新状态 + 需要触发的副作用。`ev` 是已解析的帧对象。
 * `seq` 来自 SSE 的 `id:` 行（重放幂等用）；缺省时通知块仍按旧形状编号。
 */
export function applyEvent(
  prev: LiveState,
  ev: Record<string, unknown>,
  seq?: number | null,
): Step {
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
          blocks: upsert(blocks, id, () => ({
            kind: 'reasoning',
            id,
            text: textOf(data),
            done: false,
            startedAtMs: startedAtOf(data),
          })),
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
            startedAtMs: startedAtOf(data),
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
      const mid = typeof ev.message_id === 'number' && Number.isFinite(ev.message_id) ? ev.message_id : null
      if (mid !== null) {
        const pendingPersist = new Map(prev.pendingPersist)
        for (const id of ids) pendingPersist.set(id, mid)
        state = { ...state, pendingPersist }
      } else {
        const persisted = new Set(prev.persisted)
        for (const id of ids) persisted.add(id)
        state = { ...state, persisted }
      }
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
      const text = String(ev.text ?? '')
      // 重放（断线重连 / 切回）会按 seq 重复投递同一条通知：按 seq 去重。
      const id = seq != null ? `notice-${seq}` : `notice-${blocks.length}-${text.slice(0, 8)}`
      if (blocks.some((b) => b.id === id)) break
      state = {
        ...state,
        blocks: [...blocks, { kind: 'notice', id, text }],
      }
      break
    }
    case 'done':
      state = { ...state, status: 'done', retry: null, streamError: null, pendingAsk: false }
      effects.push('refetch', 'sessions')
      break
    case 'cancelled':
      state = { ...state, status: 'cancelled', retry: null, streamError: null }
      effects.push('refetch', 'sessions')
      break
    case 'error':
      state = {
        ...state,
        status: ev.terminal === true ? 'error' : state.status,
        retry: null,
        streamError: String(ev.message ?? '执行失败'),
      }
      if (ev.terminal === true) effects.push('refetch', 'sessions')
      break
    default:
      break
  }
  // 成功事件（含 usage / 未知旁路不算 retry 清除，见 RETRY_CLEARING）到达 = 上游恢复。
  if (state.retry !== null && RETRY_CLEARING.has(type)) {
    state = { ...state, retry: null }
  }
  // 任何非 error 事件都说明流已重新连通（EventSource 重连后第一条事件），摘掉中断横幅。
  if (type !== 'error' && state.streamError !== null) {
    state = { ...state, streamError: null }
  }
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
    const raw = m.lastEventId
    const n = raw ? Number(raw) : NaN
    const step = applyEvent(state, ev, Number.isFinite(n) ? n : null)
    state = step.state
    onStep(step)
  }
  es.onerror = () => {
    // 服务端在终态后主动关流是**正常**的：区分「已结束」与「真断线」。
    if (state.status === 'done' || state.status === 'cancelled' || state.status === 'error') {
      es.close()
      return
    }
    const msg = '事件流中断，正在自动重连…'
    state = withStreamError(state, runId, msg)
    onStep({ state, effects: [] })
    onErr(msg)
  }
  return () => es.close()
}
