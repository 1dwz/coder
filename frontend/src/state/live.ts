import { create } from 'zustand'

import { api, ApiError } from '@/api/client'
import { isTerminalEvent, subscribeRun } from '@/api/sse'
import type { ChatEvent, RunStatus, TerminalEvent } from '@/api/types'
import { CUE, playCue, readSoundEnabled } from '@/app/sound'
import { initLive, isStale, reduce, type LiveState, type LiveStatus } from '@/live/reduce'
import { signalRunAskNow } from '@/live/runEnd'

/**
 * 流式状态（ADR-04）：**只装「正在发生的这一回合」**，绝不写进 Query 缓存。
 *
 * 为什么单独一个 store 而不是塞进 Query：
 * - Query 里的事物都是「后端已确认的事实」；流式半成品写进去，一旦失败就会毒化历史
 *   （本仓真实事故：失败被写进缓存后「读不到 ≠ 没有」）。
 * - 刷新时 live 自然消失、视图由 DB 重建——这正是「F5 后正常、流式期错」这类缺陷的
 *   结构性防线（I2/I9）。
 *
 * 归属（I3）：每个状态带 `owner = sessionId:runId`。切换会话时旧 run 的事件在
 * `apply` 里被 `isStale` + owner 双重拒绝，结构上写不进新视图。
 */

type State = {
  /** 当前订阅的 owner（`sessionId:runId`） */
  owner: string | null
  live: LiveState | null
  /** 被丢弃的跨归属/陈旧事件计数（调试用；>0 说明有竞态被挡住了，不是错误） */
  dropped: number
  /** 重连次数（UI 显示「重连中 n」） */
  reconnects: number
  /** 连接失败原因（非终态错误） */
  streamError: string | null
}

type Actions = {
  begin: (sessionId: string, runId: string) => void
  apply: (ev: ChatEvent | TerminalEvent, seq: number | null) => void
  end: () => void
  /** 订阅一个 run 的事件流（自动重连直到终态或取消） */
  subscribe: (
    sessionId: string,
    runId: string,
    opts?: {
      since?: number
      onTerminal?: (s: LiveState) => void
      /**
       * 落库类事件（`input_inserted` / `compacted` / `context_injected`）到达时的回调。
       *
       * **在 store 内部直接触发**，不等组件从累计值里发现变化：
       * 那条路要求 `mine` 非空且值在本组件生命周期内增长，实测会漏掉
       * （插入后 `/messages` 请求数全程为 1，页面必须 F5）。
       */
      onPersisted?: (type: string) => void
    },
  ) => () => void
}

const MAX_FAST_RECONNECTS = 8
/**
 * 快速退避预算耗尽后的慢速自愈间隔。
 *
 * 为什么不能「报错后永久放弃」（2026-10-29 优化服务器终止重连场景）：
 * 快速预算只覆盖约 24 秒，而 `build.ps1` 重启、看门狗替换、短暂断网都可能把断流窗口
 * 拉到分钟级。放弃之后界面上就是「流式输出停在半路，什么提示都没有」，而任务在后端
 * 可能还在跑。慢速自愈每 10 秒先问一次 `/status`：已终态就地收尾，否则重连事件流，
 * 直到终态或用户切走（`stopped`）。
 */
const SLOW_HEAL_MS = 10_000

/**
 * `/status` 探到的终态 → 前端的 `LiveStatus`。
 *
 * 为什么不能写成 `status === 'done' ? 'done' : 'error'`：取消不是失败。
 * 压成 error 后 Thread 会渲染红色「执行失败」并给出「重试」，收尾通知也会说
 * 「任务失败」——而 `notify.ts` 的 STATUS_LABEL 早就为 cancelled 准备了
 * 「任务已取消」。判据与正常 SSE 路径（`reduce.ts` 的 outcome 分支）保持一致：
 * cancelled 保持 cancelled；interrupted 仍在协议层归 error（事件流同样用 error
 * 承载，见 `routes/runs.rs` 的 `terminal_payload_json`），但它与普通失败的区别
 * 由 `live.error` 承载（调用方把 `/status` 给的终态原因并入）。
 */
function terminalStatusOf(st: RunStatus): LiveStatus {
  if (st.status === 'done') return 'done'
  if (st.status === 'cancelled') return 'cancelled'
  return 'error'
}

/**
 * 把 `/status` 的终态如实写进 live。
 *
 * 两条 re-detect 路径（慢速自愈、订阅前的探测）必须共用这一份映射：旧实现两处
 * 各写一遍 `done ? 'done' : 'error'`，于是与 SSE 路径漂移了同一处判据。
 * `st.error` 是终态原因（interrupted 时就是中断原因，后端 `/status` 原样返回），
 * 丢弃它用户只看到一句「执行失败」，不知道发生了什么、还能不能继续。
 */
function withTerminalStatus(live: LiveState, st: RunStatus): LiveState {
  return {
    ...live,
    status: terminalStatusOf(st),
    // 与 `reduce` 的 outcome 分支同口径：done/cancelled 不改写已有的 error。
    error: st.error ?? live.error,
    seq: st.seq,
  }
}

/**
 * 「提问卡出现」的提示音去重状态。
 *
 * 触发点：旧树是 `tool_start`（该事件已删除），新树唯一的时机是 typed
 * `block_start(block_type='tool', data.tool='ask_user_question')`。
 *
 * 判据是「本端是否见过这个 call_id」而不是「是否在重放」：后者在断线重连/切回后
 * 重放**仍等待作答**的提问时，会把该响的那次也吞掉。集合只在 run 变化时清空，
 * 所以长度有界（一条 run 的提问数），且切走再切回同一 run 不会重复响。
 */
let seenAskRunId: string | null = null
const seenAskCalls = new Set<string>()

/**
 * 提问正文（通知里要告诉人「问的是什么」，不能只说「需要你作答」）。
 *
 * `args.questions` 的形状由后端 `ask.rs::parse_questions` 定义；这里只取第一个问题的
 * `question`，折叠空白并截到 60 个字符——系统通知的可见宽度有限，长问题会只剩省略号。
 */
const ASK_DETAIL_MAX = 60

export function askDetail(args: unknown): string | null {
  const list = (args as { questions?: unknown } | null | undefined)?.questions
  if (!Array.isArray(list) || list.length === 0) return null
  const q = (list[0] as { question?: unknown } | null | undefined)?.question
  if (typeof q !== 'string') return null
  const s = q.replace(/\s+/g, ' ').trim()
  if (!s) return null
  const chars = Array.from(s)
  return chars.length > ASK_DETAIL_MAX ? `${chars.slice(0, ASK_DETAIL_MAX).join('')}…` : s
}

function cueAsk(next: LiveState, ev: ChatEvent | TerminalEvent): void {
  // 合成终态事件的 `type` 不是字面量联合，直接比较不会收窄（与 `reduceCore` 同一手法）
  if ((ev as { type?: string }).type !== 'block_start') return
  const e = ev as Extract<ChatEvent, { type: 'block_start' }>
  if (e.block_type !== 'tool') return
  const data = e.data ?? {}
  if (data.tool !== 'ask_user_question') return
  const callId = typeof data.call_id === 'string' && data.call_id ? data.call_id : e.block_id
  if (seenAskRunId !== next.runId) {
    seenAskRunId = next.runId
    seenAskCalls.clear()
  }
  if (seenAskCalls.has(callId)) return
  seenAskCalls.add(callId)
  // 开关在播放那一刻现读：用户中途改设置时重放/重连路径也读到最新值
  playCue(CUE.ASK, { enabled: readSoundEnabled() })
  // 提问会**阻塞**这一轮：人切走时没有任何收尾事件，补一次「需要你作答」的徽标/通知。
  // 与音效一样按 call_id 去重（上面已经拦过重复投递）；前台不打扰由信号内部判。
  signalRunAskNow(next.sessionId, next.runId, callId, askDetail(data.args))
}

export const useLive = create<State & Actions>((set, get) => ({
  owner: null,
  live: null,
  dropped: 0,
  reconnects: 0,
  streamError: null,

  begin: (sessionId, runId) => {
    const owner = `${sessionId}:${runId}`
    if (get().owner === owner) return
    set({
      owner,
      live: initLive({ sessionId, runId, now: Date.now() }),
      reconnects: 0,
      streamError: null,
    })
  },

  apply: (ev, seq) => {
    const { live, owner } = get()
    if (!live || !owner) {
      set((s) => ({ dropped: s.dropped + 1 }))
      return
    }
    // 归属校验：事件的 session/run 必须与当前 owner 一致（跨会话写入一律丢弃）
    const evSession = (ev as { session_id?: string }).session_id
    if (evSession && evSession !== live.sessionId) {
      set((s) => ({ dropped: s.dropped + 1 }))
      return
    }
    // I4：seq 回退 = 陈旧帧
    if (isStale(live, seq)) {
      set((s) => ({ dropped: s.dropped + 1 }))
      return
    }
    const next = reduce(live, ev, {
      sessionId: live.sessionId,
      runId: live.runId,
      seq,
      now: Date.now(),
    })
    const withSeq = seq !== null ? { ...next, seq } : next
    set({ live: withSeq, ...(isTerminalEvent(ev) ? { streamError: null } : {}) })
    cueAsk(next, ev)
  },

  end: () => set({ owner: null, live: null, streamError: null }),

  subscribe: (sessionId, runId, opts = {}) => {
    /**
     * 订阅**之前**先记下「手上是否已有一份属于本站的 live 状态」。
     *
     * 两种进入方式必须分开（2026-10-28 实测缺陷）：
     * - **断线重连**：`live` 还在（`onEnd` 的退避重连走 `connect`，根本不进这段），
     *   或调用方显式带 `since`——从游标续传即可。
     * - **切换会话再切回**：`useLiveStream` 的清理会 `end()` 把 `live` 清成 `null`，
     *   此时**必须 since=0 全量重放**。旧实现无条件用 `/status` 给的 `seq` 续传，
     *   于是切回运行中的会话时，之前发过的 `tool_start` 永远不会重建——
     *   最典型的症状是「切走再切回，正在等回答的提问卡凭空消失」，
     *   而工具在后端仍然阻塞，用户再也没有任何作答入口。
     *   后端 `db/storage.rs` 的契约写的就是「前端对活跃 run 从 since=0 重放重建视图」。
     */
    const hadLive = get().owner === `${sessionId}:${runId}` && get().live !== null
    get().begin(sessionId, runId)
    const outer = new AbortController()
    /**
     * 初始重放起点（提升到 subscribe 作用域：`slowHeal` 在 `connect` 之外，
     * 拿不到 `connect` 的参数 `since`）。判据见下方 IIFE 的注释。
     */
    const initialSince = opts.since ?? (hadLive ? (get().live?.seq ?? 0) : 0)
    let fastReconnects = 0
    let dispose: (() => void) | null = null
    let stopped = false

    /**
     * 慢速自愈：快速预算耗尽后的兼底路径（见 `SLOW_HEAL_MS` 的注释）。
     * 先问 `/status` 而不是直接建流：断流期间任务可能已终态（重启后清理为
     * interrupted、或在别的客户端被取消），直接建流只会拿到一条重复的收尾事件；
     * 而 `/status` 是一条便宜短请求，服务还没回来时它也只是失败，保持慢节奏即可。
     */
    const slowHeal = async () => {
      if (stopped) return
      try {
        const st = await api.runStatus(runId, outer.signal)
        if (st.terminal) {
          const { live } = get()
          if (live) {
            const next = withTerminalStatus(live, st)
            set({ live: next, reconnects: 0, streamError: null })
            opts.onTerminal?.(next)
          }
          return
        }
      } catch (e) {
        if (e instanceof ApiError && e.code === 'aborted') return
        // 服务仍不可达：保持慢节奏，不放弃
        set((s) => ({ reconnects: s.reconnects + 1 }))
        setTimeout(() => void slowHeal(), SLOW_HEAL_MS)
        return
      }
      // 服务回来了：重连事件流（快速预算恢复；`streamError` 的语义是「服务不可达、
      // 慢速重试中」，连上了就该摘掉；若再断，`onEnd` 会重新走快速→慢速的完整链路）。
      fastReconnects = 0
      set({ streamError: null })
      connect(get().live?.seq ?? initialSince)
    }

    const connect = (since: number) => {
      if (stopped) return
      dispose = subscribeRun({
        runId,
        since,
        signal: outer.signal,
        onEvent: (ev, seq) => {
          // 收到事件 = 连接恢复：清零快速预算。长任务里早期的一次抖断不该把
          // 预算耗光，否则后半程再断流就直接落入「永久放弃」的旧缺陷形态。
          if (fastReconnects > 0 || get().reconnects > 0 || get().streamError) {
            fastReconnects = 0
            set({ reconnects: 0, streamError: null })
          }
          /**
           * 「落库类」事件直接从**事件到达这一层**触发重拉，不依赖组件把累计值读出来。
           *
           * 为何不能只靠 `Thread` 里的 `refreshTick`（2026-10-29 实测缺陷）：
           * 那条路径要求 `mine` 非空（`owner === sessionId:runId`）且累计值在**本组件
           * 的生命期内**增长。而实测（CDP）：`POST /api/runs/:id/input` 返回 202、
           * SSE 确实下发了 `input_inserted`、库里那行已是 `kind=input`，
           * 但 `/messages` 请求数全程为 **1**（只有初次加载那次），页面 50 秒不出现，
           * 必须 F5。事件到了、却没人因此向西端再要一次数据。
           *
           * 这里在 store 内部直接失效缓存：只要事件流活着就一定生效，
           * 与会话是否被切走、组件是否重挂无关。
           *
           * **判据来自归约结果，不再手写类型清单**：`reduce` 里给 `refreshMessages` 自增的
           * 那些类型就是「该重拉消息列表」的全部（`compacted` / `context_injected` /
           * `input_inserted` / `block_persisted`）。此前这里另有一份手写的类型清单——
           * 两份清单必然漏一边，而漏的那一边只表现为「页面必须 F5」，不会有任何报错
           * （2026-10-29 与 2026-11 各踩过一次）。
           *
           * 旧清单里还列过一个 `session_message` 事件——那个类型随跨会话信箱在 schema v7
           * 整份移除（`db/schema.rs::migrate_v6_to_v7`），后端 `ChatEvent` 里已不存在。
           * 在注释里继续列它，会让人以为还有一条「跨会话消息」的重拉路径。
           *
           * `goal_updated` 单独判：它不落消息，只改目标行（`reduce` 不自增 `refreshMessages`），
           * 由 `hooks.ts` 按类型失效目标查询。
           */
          const prevRefresh = get().live?.refreshMessages ?? 0
          get().apply(ev, seq)
          const next = get().live
          const t = (ev as { type?: string }).type
          if ((next !== null && next.refreshMessages > prevRefresh) || t === 'goal_updated') {
            void opts.onPersisted?.(t ?? '')
          }
          const s = get().live
          if (s && s.status !== 'connecting' && s.status !== 'running') {
            opts.onTerminal?.(s)
          }
        },
        onEnd: (reason, detail) => {
          if (stopped) return
          if (reason === 'terminal') return
          // 'eof' / 'error'：服务端在任务未终态时关流（重启、网络抖动）。
          // 快速段：指数退避（上限 5s）重连；预算耗尽后转入慢速自愈，
          // **不再永久放弃**（旧实现只 set 一条没人显示的 streamError 就停了）。
          const s = get().live
          if (!s) return
          if (fastReconnects < MAX_FAST_RECONNECTS) {
            fastReconnects += 1
            set({ reconnects: fastReconnects })
            const delay = Math.min(5_000, 300 * 2 ** (fastReconnects - 1))
            setTimeout(() => connect(get().live?.seq ?? since), delay)
            return
          }
          set({ streamError: detail ?? '事件流多次中断' })
          setTimeout(() => void slowHeal(), SLOW_HEAL_MS)
        },
      })
    }

    // 先向服务端确认「这个 run 还在不在跑」；**不要**拿它的 `seq` 当续传起点。
    //
    // `since` 的判据只有一条：**手上是否已经有本站的 live 状态**（`hadLive`）。
    // - 有（断线重连 / 同 key 重复 subscribe）→ 从 `live.seq` 续传；否则已消费过的
    //   事件会被重放一遍，正文块被追加第二遍。
    // - 没有（首次进入，或切走再切回——`useLiveStream` 的清理已经 `end()` 清空了它）
    //   → **必须 since=0 全量重放**。
    //
    // 旧实现在这里**无条件**用 `st.seq` 续传，于是切回一个正在跑的会话时，之前发过的
    // `tool_start` 永远不会重建：最典型的症状是「切走再切回，正在等回答的提问卡凭空消失」
    // ——而工具在后端仍然阻塞，用户再也没有任何作答入口（2026-10-28 操作者报的缺陷）。
    // 这也是 `crates/app/src/db/storage.rs` 写下的既有契约：
    // 「前端对活跃 run 从 `since=0` 重放事件重建视图」，活跃 run 的流式帧有上限
    // （`ACTIVE_RUN_STREAM_CAP`），结构性事件不裁，全量重放是设计内的路径。
    void (async () => {
      let since = initialSince
      try {
        const st = await api.runStatus(runId, outer.signal)
        // 已终态：不必连流，直接拉一次消息即可（onTerminal 让调用方刷新）
        if (st.terminal) {
          const { live } = get()
          if (live) {
            const next = withTerminalStatus(live, st)
            set({ live: next })
            opts.onTerminal?.(next)
          }
          return
        }
        // **不覆盖 since**：`st.seq` 是「服务端到哪了」，不是「本端消费到哪了」。
      } catch (e) {
        if (e instanceof ApiError && e.code === 'aborted') return
        // 拿不到 status 也继续连流（沿用上面算好的 since）；不能因此不显示任何内容
      }
      connect(since)
    })()

    return () => {
      stopped = true
      dispose?.()
      outer.abort()
    }
  },
}))
