import type { ChatEvent, TerminalEvent } from '@/api/types'

/**
 * 事件归约：**纯函数**（ADR-05）。输入「上一状态 + 一条事件 + 上下文」，输出新状态，
 * 无 IO、无 ref、无 setTimeout。所有可见行为都由这个函数的单测钉住。
 *
 * 三条必须成立的规则（都对应用户见过的真实故障）：
 * - **I1**：`done` 携带的 `text` 是权威全文，必须**覆盖**流式累积值（收尾时打字机队列
 *   没 flush 会让 DOM 比 DB 少一截）。
 * - **I4**：`seq` 不得回退；回退说明这是重放到的陈旧帧，整条丢弃。
 * - **I8**：错误/取消不得被渲染成「成功」——状态机里 `done` 与 `error` 是两个终态。
 *
 * 归一化：服务端发的是「typed block」（block_start/block_delta/block_done）事件，
 * 它是那个事实的**唯一**来源（2026-10-29：早先每个事实都双发 legacy + typed 两条，
 * 已归一，理由见 `crates/app/src/event.rs` 文件头）。未知类型走 `default` 忽略。
 */

type ToolStatus = 'running' | 'ok' | 'error'

export type Block =
  | { id: string; kind: 'text'; text: string; streaming: boolean }
  | { id: string; kind: 'reasoning'; text: string; streaming: boolean; elapsedMs?: number }
  | {
      id: string
      kind: 'tool'
      callId: string
      tool: string
      /**
       * 展示器键（**后端归一化后的工具名**，`block_start.data.view`）。
       *
       * 与历史路径同源：`messages[].render.view` 由同一个归一化函数产出
       * （`agent::message_view`），因此流式期与 F5 之后必然选中同一张卡。
       * 缺席 = 事件没带（旧事件 / 非工具块），渲染层退通用卡片，不在前端猜。
       */
      view?: string
      args: unknown
      result?: string
      status: ToolStatus
      elapsedMs?: number
    }
  | { id: string; kind: 'notice'; tone: 'info' | 'warn' | 'err'; text: string }

export type LiveStatus = 'connecting' | 'running' | 'done' | 'cancelled' | 'error'

type Usage = {
  promptTokens: number
  completionTokens: number
  billed: number
  cacheRead: number
  cacheWrite: number
  currentPromptTokens: number
  reasoningTokens?: number
}

type RetryInfo = {
  attempt: number
  maxAttempts: number
  nextAt: string
  kind: string
  message: string
}

export type LiveState = {
  owner: string
  sessionId: string
  runId: string
  status: LiveStatus
  blocks: Block[]
  /** 已处理的最大 seq（重连时从这里续） */
  seq: number
  usage: Usage | null
  retry: RetryInfo | null
  error: string | null
  /** 需要重拉消息列表的信号（压缩/上下文注入/补入落库/块已落库） */
  refreshMessages: number
  /**
   * 后端声明的「这个 live 块已落成哪条消息行」（`block_persisted`，blockId → messageId）。
   *
   * **这是「live 块 ↔ 历史行」对应关系的唯一来源**。不要在这里加任何「按正文全等/
   * `call_id` 猜」的旁路：DB 与 live 的内容来源不同（截断续写拼接、`finish_task` 轮
   * DB 存 headline 而 live 是正文、压缩取代让行消失），猜错就会把某一块的 live 副本
   * 留在 `rows` 之后——表现为「插入的气泡跑到了更早的内容之前」。
   */
  persisted: Readonly<Record<string, number>>
  /**
   * **订阅那一刻就已经落库**的块 id（来自 `blocks_persisted` 起点快照）。
   *
   * 与 `persisted` 的差别是**时机**：这些块在本端订阅之前就是历史了，本端从未把它们
   * 当过「正在流式的内容」渲染。因此它们不需要「等历史快照确认再摘」的保护——那条
   * 保护是为了避免**刚流过的**内容闪一下；若对重放块也照此办理，反而会把整段历史
   * 先画成「运行中」再摘掉，制造相反的闪烁（2026-12-08 实测症状）。
   *
   * 判据见 `features/thread/pendingLive.ts::pendingBlocksWith`。
   */
  persistedAtSubscribe: ReadonlySet<string>
  /** 需要重拉会话列表的信号（标题生成） */
  refreshSessions: number
  /**
   * 当前目标的最新状态（`goal_updated` 事件；从未收到过则为 null）。
   *
   * 收尾判定用它而不是 Query 缓存：缓存可能落后一整轮，而「这一轮结束后目标还会不会
   * 自动续跑」决定了要不要响提示音/弹通知（见 `live/finalize.ts`）。
   */
  goalStatus: string | null
  startedAt: number
}

type Ctx = {
  sessionId: string
  runId: string
  /** 帧上带的 seq；null 表示服务端没给（合成终态事件） */
  seq: number | null
  now: number
}

export function initLive(ctx: { sessionId: string; runId: string; now: number }): LiveState {
  return {
    owner: `${ctx.sessionId}:${ctx.runId}`,
    sessionId: ctx.sessionId,
    runId: ctx.runId,
    status: 'connecting',
    blocks: [],
    seq: 0,
    usage: null,
    retry: null,
    error: null,
    refreshMessages: 0,
    refreshSessions: 0,
    persisted: {},
    persistedAtSubscribe: new Set(),
    goalStatus: null,
    startedAt: ctx.now,
  }
}

/** 文本块的最小可用性：`data.text`（block_delta）与 `data.content`（block_done）都认。 */
function textOf(data: Record<string, unknown> | undefined): string {
  if (!data) return ''
  const v = data.text ?? data.content ?? data.delta
  return typeof v === 'string' ? v : ''
}

/** 丢弃陈旧帧（I4）：seq 必须严格递增。 */
export function isStale(state: LiveState, seq: number | null): boolean {
  return seq !== null && seq <= state.seq
}

/**
 * 这些事件证明**上游这次请求成功了**，因此必须清掉「正在重试」。
 *
 * 为什么必须有（2026-11 操作者截图报「上游 超时，第 1/6 次重试… 这个成功之后也不会消失」）：
 * `retry` 只在 `error` / `cancelled` / `done` 三个**终态**里被清空，而重试成功的路径是
 * 「上游恢复 → 继续流式输出」，**一条终态事件都没有**。于是那条横幅会一直挂到任务结束
 * ——用户看到的是「它在重试第 1 次」定格几十分钟，而实际上它早就开始正常输出了。
 *
 * 判据取「有正文/思考/工具/用量流出」而不是「收到任何事件」：`retry` 事件本身也会
 * 到达（同一轮的第 2 次重试），把它算进来就会在重试途中把横幅抹掉。
 */
const RETRY_CLEARING: ReadonlySet<string> = new Set([
  'block_start',
  'block_delta',
  'block_done',
  'usage',
])

/**
 * 事件归约的**唯一入口**：先归约，再按「上游是否已恢复」摘掉重试横幅。
 *
 * 摘除放在归约之外（而不是抄进四个 case 里）：四个分支各写一次 `retry: null`
 * 就是四份判据，漏一处就退化成旧缺陷，而漏掉的那一处不会有任何报错。
 */
export function reduce(state: LiveState, ev: ChatEvent | TerminalEvent, ctx: Ctx): LiveState {
  const next = reduceCore(state, ev, ctx)
  const type = (ev as { type?: string }).type
  if (next.retry !== null && type !== undefined && RETRY_CLEARING.has(type)) {
    return { ...next, retry: null }
  }
  return next
}

function reduceCore(state: LiveState, ev: ChatEvent | TerminalEvent, ctx: Ctx): LiveState {
  // 合成终态事件的 type 是 'outcome'：只更新状态，不碰 blocks 之外的东西。
  const type = (ev as { type?: string }).type

  if (type === 'outcome') {
    const t = ev as TerminalEvent
    const ok = t.outcome === 'done' || t.status === 'done'
    const cancelled = t.outcome === 'cancelled' || t.status === 'cancelled'
    return {
      ...state,
      status: ok ? 'done' : cancelled ? 'cancelled' : 'error',
      error: ok || cancelled ? state.error : (t.message ?? t.error ?? '任务异常结束'),
    }
  }

  const e = ev as ChatEvent
  switch (e.type) {
    case 'block_start': {
      // 重连重放会重复投递同一个 block_start（`since=0` 全量重放），已有同 id 的块就原样返回。
      if (state.blocks.some((b) => b.id === e.block_id)) return state
      const block = startBlock(e.block_id, e.block_type, e.data)
      return {
        ...state,
        status: state.status === 'connecting' ? 'running' : state.status,
        blocks: [...state.blocks, block],
      }
    }
    case 'block_delta': {
      const idx = state.blocks.findIndex((b) => b.id === e.block_id)
      if (idx < 0) {
        // 没收到 block_start 就先来 delta（重放被截断）：补一个文本块，别丢内容。
        const block: Block = { id: e.block_id, kind: 'text', text: textOf(e.data), streaming: true }
        return { ...state, blocks: [...state.blocks, block] }
      }
      const cur = state.blocks[idx] as Block
      if (cur.kind !== 'text' && cur.kind !== 'reasoning') return state
      const next: Block = { ...cur, text: cur.text + textOf(e.data) }
      return { ...state, blocks: replaceAt(state.blocks, idx, next) }
    }
    case 'block_done': {
      const idx = state.blocks.findIndex((b) => b.id === e.block_id)
      if (idx < 0) return state
      const cur = state.blocks[idx] as Block
      const next = finishBlock(cur, e)
      return { ...state, blocks: replaceAt(state.blocks, idx, next) }
    }
    case 'retry':
      return {
        ...state,
        status: state.status === 'connecting' ? 'running' : state.status,
        retry: {
          attempt: e.attempt,
          maxAttempts: e.max_attempts,
          nextAt: e.next_at,
          kind: e.kind,
          message: e.message,
        },
      }
    case 'error': {
      // 服务端瞬时读失败（DB 故障）不是 run 的终态：保持 status 不变，让 SSE 的
      // onEnd 走重连；把它写成 error 会让 useFinalize 误以为任务结束并清空 live。
      if ((e as { retryable?: boolean }).retryable === true) {
        return { ...state, retry: null }
      }
      return { ...state, status: 'error', error: e.message, retry: null }
    }
    case 'cancelled':
      return { ...state, status: 'cancelled', retry: null }
    case 'done': {
      // I1：权威全文覆盖。找最后一个文本块替换它的正文（不要新增块，否则 F5 前后
      // 气泡数量不一致）。没有文本块（纯工具轮）就造一个，保证结论文本可见。
      //
      // **空正文不覆盖任何东西**：删掉 summary（2026-11）之后，「只调 finish_task、
      // 本轮一个字正文都不写」是正常收尾形态，`done.text` 就是空串。照旧把它当成
      // 「权威全文」会把最后一个正文块——通常是**更早那一轮**的正文——替换成空串，
      // 表现为正文闪一下再回来（那一行还没进历史快照时更明显）。没有权威全文，
      // 就没有需要覆盖的东西。
      const authoritative = e.text ?? ''
      if (!authoritative) return { ...state, status: 'done', retry: null }
      for (let i = state.blocks.length - 1; i >= 0; i--) {
        const b = state.blocks[i]!
        if (b.kind === 'text') {
          /**
           * **已落库的块不再覆盖**（2026-12 审查 P3，已用探针复现）。
           *
           * 截断续写（`carry`）那一轮：被截断的 `r1:text` 与续写的 `r2:text` 会被后端拼成
           * 一行落库并**两个块 id 一起声明**（`block_persisted: [r2:text, r1:text]`），
           * 而 `Done.text` 同样带着拼接后的全文。旧实现在这里无条件覆盖最后一个正文块：
           * `r2` 变成全文、`r1` 仍是前半段——屏幕读作 **"AAB"**，直到那次 `/messages` 重拉落地。
           * 窗口一次 GET 往返，若恰好落在重拉失败路径上就是 7s+。
           *
           * 有 `persisted` 声明时 I1 要防的「DOM 比 DB 少一截」并不成立：那份正文由历史行
           * 承载，live 副本马上要被 `pendingLive` 摘掉，**不需要也不应该再覆盖**。
           */
          if (state.persisted[b.id] !== undefined) {
            return { ...state, status: 'done', retry: null }
          }
          return {
            ...state,
            status: 'done',
            retry: null,
            blocks: replaceAt(state.blocks, i, { ...b, text: authoritative, streaming: false }),
          }
        }
      }
      return {
        ...state,
        status: 'done',
        retry: null,
        blocks: [
          ...state.blocks,
          { id: `final-${ctx.now}`, kind: 'text', text: authoritative, streaming: false },
        ],
      }
    }
    case 'usage':
      return {
        ...state,
        usage: {
          promptTokens: e.prompt_tokens,
          completionTokens: e.completion_tokens,
          billed: e.prompt_tokens_billed,
          cacheRead: e.cache_read_tokens,
          cacheWrite: e.cache_write_tokens,
          currentPromptTokens: e.current_prompt_tokens,
          reasoningTokens: e.reasoning_tokens,
        },
      }
    case 'goal_updated':
      // 只记状态，不碰 blocks：目标事件不影响对话流。`null` = 目标被清除。
      return { ...state, goalStatus: e.goal?.status ?? null }
    case 'notice': {
      // 宿主的瞬时提示（Qoder `ui.addItem({type:"info"})`）：作为独立块进对话流，
      // 不新增字段。
      //
      // **存活窗口只到本 run 终态**：`Notice` 不落消息表（`event.rs` 的 Notice 文档：
      // 不进入 LLM 上下文，也不落库），而终态时 `finish_run` 会把该 run 的整个
      // `run_events` 收敛成一条 outcome 摘要。所以在**活跃 run 期间**切会话 / F5 会按 seq
      // 原样再见到它，**终态之后**就再也不会有——那一小类需要长期可见的提示，服务端会
      // 改写成 `kind = "goal_notice"` 的消息行（同一条文档的后半句），它走历史快照而不是
      // 走本分支。
      const block: Block = { id: `notice-${ctx.seq ?? ctx.now}`, kind: 'notice', tone: 'info', text: e.text }
      if (state.blocks.some((b) => b.id === block.id)) return state
      return { ...state, blocks: [...state.blocks, block] }
    }
    case 'block_persisted': {
      // 后端的权威声明：这些块的内容已成历史行。只记下来，摘不摘由渲染层判
      // （渲染层还要看那一行有没有真的进入当前的历史快照——先摘会让内容闪一下再回来）。
      const ids = e.block_ids ?? []
      if (ids.length === 0) return state
      const persisted: Record<string, number> = { ...state.persisted }
      for (const id of ids) persisted[id] = e.message_id
      return { ...state, persisted, refreshMessages: state.refreshMessages + 1 }
    }
    case 'blocks_persisted': {
      // 订阅起点快照（`since=0` 重放的首帧，先于任何 `block_start`）。
      // 合并进映射，并把这些 id 记进「订阅前就已经是历史」的集合——渲染层对它们
      // 不再等历史快照确认（见 `pendingLive.ts` 的判据与实测症状）。
      //
      // **不自增 `refreshMessages`**：这些行属于挂载时那次 `/messages` 拉取，
      // 逐条触发重拉只会在重放期间制造请求风暴；后续逐条到达的 `block_persisted`
      // 仍照旧自增（它们才是「刚刚落库」的信号）。
      const entries = Object.entries(e.blocks ?? {})
      if (entries.length === 0) return state
      const persisted: Record<string, number> = { ...state.persisted }
      const atSubscribe = new Set(state.persistedAtSubscribe)
      for (const [id, messageId] of entries) {
        persisted[id] = messageId
        atSubscribe.add(id)
      }
      return { ...state, persisted, persistedAtSubscribe: atSubscribe }
    }
    case 'compacted':
    case 'context_injected':
    case 'input_inserted':
      return { ...state, refreshMessages: state.refreshMessages + 1 }
    case 'session_title':
      return { ...state, refreshSessions: state.refreshSessions + 1 }
    default:
      return state
  }
}

function replaceAt<T>(arr: readonly T[], idx: number, value: T): T[] {
  const out = arr.slice()
  out[idx] = value
  return out
}

function startBlock(id: string, blockType: string, data: Record<string, unknown>): Block {
  switch (blockType) {
    case 'reasoning':
      return { id, kind: 'reasoning', text: textOf(data), streaming: true }
    case 'tool':
      return {
        id,
        kind: 'tool',
        callId: typeof data.call_id === 'string' ? data.call_id : id,
        tool: typeof data.tool === 'string' ? data.tool : 'tool',
        // 展示器键由后端声明（与历史路径同一归一化实现）。缺席时不在这里补猜。
        view: typeof data.view === 'string' ? data.view : undefined,
        args: data.args ?? null,
        status: 'running',
      }
    case 'notice':
      return {
        id,
        kind: 'notice',
        tone: data.tone === 'err' ? 'err' : data.tone === 'warn' ? 'warn' : 'info',
        text: textOf(data),
      }
    case 'text':
      return { id, kind: 'text', text: textOf(data), streaming: true }
    default:
      // 未知块类型：按文本处理（宁可多显示，也不要静默丢内容）
      return { id, kind: 'text', text: textOf(data) || `[${blockType}]`, streaming: true }
  }
}

function finishBlock(
  cur: Block,
  e: Extract<ChatEvent, { type: 'block_done' }>,
): Block {
  const failed = e.status === 'error' || Boolean(e.error)
  switch (cur.kind) {
    case 'text':
    case 'reasoning': {
      const final = textOf(e.data)
      return {
        ...cur,
        text: final || cur.text,
        streaming: false,
        ...(cur.kind === 'reasoning'
          ? { elapsedMs: typeof e.data.elapsed_ms === 'number' ? e.data.elapsed_ms : undefined }
          : {}),
      }
    }
    case 'tool':
      return {
        ...cur,
        status: failed ? 'error' : 'ok',
        result: typeof e.data.result === 'string' ? e.data.result : cur.result,
        elapsedMs: typeof e.data.elapsed_ms === 'number' ? e.data.elapsed_ms : cur.elapsedMs,
      }
    case 'notice':
      return { ...cur, text: textOf(e.data) || cur.text }
    default:
      return cur
  }
}
