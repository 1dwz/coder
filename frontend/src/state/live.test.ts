import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { initLive, reduce } from '@/live/reduce'
import { useLive } from '@/state/live'

/**
 * 回归：**切回运行中的会话必须 since=0 全量重放**。
 *
 * 真实缺陷（2026-10-28 操作者报「切换会话会导致提问消失」）：
 * `subscribe()` 里无条件用 `/api/runs/:id/status` 返回的 `seq` 当续传起点。
 * 而 `useLiveStream` 在切走会话时会 `end()` 把 live 清成 `null` —— 切回来时
 * 手上**没有任何**已消费的事件，从 `st.seq` 续传等于把所有已发生的事件全部跳过。
 * 于是此前发过的 `tool_start` 再也不会重建：
 *
 * - `ask_user_question` 的提问卡凭空消失（工具在后端仍然阻塞，
 *   用户再也没有作答入口 —— 正是本轮被报出来的症状）；
 * - 工具行的 args / 结果、思考块同样消失；
 * - 只剩 `done` 之后的正文，看起来像「这轮什么都没做」。
 *
 * 契约在 `crates/app/src/db/storage.rs`：**前端对活跃 run 从 `since=0` 重放重建视图**
 * （活跃 run 只裁流式帧，结构性事件不裁，所以全量重放是设计内的路径）。
 *
 * 两种情形必须分开，缺一条都会坏：
 * ① 手上没有本站 live（首次进入 / 切走再切回）→ `since=0`；
 * ② 手上已有本站 live（同一 key 重复 subscribe）→ 从 `live.seq` 续传，
 *    否则事件被重放一遍，正文块被追加第二遍。
 */

const seen: { runId: string; since: number }[] = []

/** 最近一次 `subscribeRun` 的回调句柄（测试用它模拟断流/来事件）。 */
let handlers: {
  onEvent?: (ev: unknown, seq: number | null) => void
  onEnd?: (reason: string, detail?: string) => void
} = {}

vi.mock('@/api/sse', () => ({
  isTerminalEvent: vi.fn(() => false),
  subscribeRun: vi.fn((opts: { runId: string; since?: number; onEvent?: unknown; onEnd?: unknown }) => {
    seen.push({ runId: opts.runId, since: opts.since ?? 0 })
    handlers = opts as typeof handlers
    return () => {}
  }),
}))

/** `/status` 报一个**已经走远**的 seq：它是「服务端现在到哪了」，不是「我消费到哪了」。 */
function stubStatus(seq: number) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string) => {
      const path = String(url)
      if (path.includes('/api/runs/')) {
        return new Response(JSON.stringify({ id: 'r1', status: 'running', seq, terminal: false }), {
          status: 200,
        })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    }),
  )
}

/** 等异步的 `/status` 与 `connect` 落地（两者都在 void async 里）。 */
async function flush() {
  for (let i = 0; i < 8; i++) await Promise.resolve()
  await new Promise((r) => setTimeout(r, 0))
}

describe('live.subscribe：重放起点', () => {
  beforeEach(() => {
    seen.length = 0
    useLive.setState({ owner: null, live: null, dropped: 0, reconnects: 0, streamError: null })
    stubStatus(42)
  })

  it('没有本站 live（切走再切回）→ since=0，不能拿服务端 seq 续传', async () => {
    // 模拟「刚才在别的会话」：owner 是另一条 session，live 已随清理消失
    useLive.setState({ owner: null, live: null })

    useLive.getState().subscribe('s1', 'r1')
    await flush()

    expect(seen).toHaveLength(1)
    expect(seen[0]).toEqual({ runId: 'r1', since: 0 })
  })

  it('手上已有本站 live（同 key 重复 subscribe）→ 从 live.seq 续传，不重放', async () => {
    // 先造一份「已消费到 seq=7」的 live，并让 owner 与本次订阅同 key
    const live = { ...initLive({ sessionId: 's1', runId: 'r1', now: 0 }), seq: 7 }
    useLive.setState({ owner: 's1:r1', live })

    useLive.getState().subscribe('s1', 'r1')
    await flush()

    expect(seen).toHaveLength(1)
    expect(seen[0]).toEqual({ runId: 'r1', since: 7 })
  })

  it('全量重放确实能把提问卡重建出来（typed block_start 进 blocks）', () => {
    // 这条不测时序，只钉「重放物化后卡片有数据」——cards 的渲染判据是
    // blocks 里存在 `kind:'tool'` 且 `tool:'ask_user_question'` 的块。
    //
    // 事件形状取现行的唯一来源（2026-10-29 双发归一后）：工具开始只由
    // typed `block_start(block_type='tool')` 承载，`call_id` / `tool` / `args` 都在 `data` 里。
    const live = initLive({ sessionId: 's1', runId: 'r1', now: 0 })
    const next = reduce(
      live,
      {
        type: 'block_start',
        block_id: 'run:r1:tool:c1',
        block_type: 'tool',
        status: 'running',
        data: {
          call_id: 'c1',
          tool: 'ask_user_question',
          args: { questions: [{ question: '要继续吗', header: '确认', multiSelect: false, options: [] }] },
        },
      },
      { sessionId: 's1', runId: 'r1', seq: 1, now: 1 },
    )
    const block = next.blocks.find((b) => b.kind === 'tool')
    expect(block).toBeTruthy()
    expect(block && block.kind === 'tool' && block.tool).toBe('ask_user_question')
    expect(block && block.kind === 'tool' && block.callId).toBe('c1')
  })
})

/**
 * 服务器终止重连（2026-10-29）：快速退避预算耗尽后**不得永久放弃**。
 *
 * 旧实现：8 次快速重连失败后只 `set({ streamError })` 就停了——而 `streamError`
 * 没有任何界面消费，任务在后端还在跑，界面上却永远停在断流那一刻。
 * 新行为：转入慢速自愈（每 10s 问一次 `/status`），已终态就地收尾，
 * 服务回来则重连事件流。
 */
describe('live.subscribe：快速预算耗尽后的慢速自愈', () => {
  /** 假定时器下推进时钟并冲刷微任务（替代真实定时器版的 `flush`）。 */
  const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms)

  beforeEach(() => {
    seen.length = 0
    handlers = {}
    vi.useFakeTimers()
    useLive.setState({ owner: null, live: null, dropped: 0, reconnects: 0, streamError: null })
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  /** 让 `/status` 返回可控的终态读数。 */
  function stubStatus(terminal: boolean) {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.includes('/status')) {
          return new Response(
            JSON.stringify({ id: 'r1', status: terminal ? 'done' : 'running', seq: 42, terminal }),
            { status: 200 },
          )
        }
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
  }

  /** 模拟一次断流（服务端在未终态时关流）。 */
  const drop = () => handlers.onEnd?.('eof', '停在 seq=7')

  /** 断流一次并让那次快速重连落地（退避上限 5s，推 6s 必中）。 */
  const dropAndHeal = async () => {
    drop()
    await tick(6_000)
  }

  it('8 次快速退避耗尽后转入慢速自愈：服务回来且已终态 → 就地收尾、不再建流', async () => {
    stubStatus(false)
    useLive.getState().subscribe('s1', 'r1')
    await tick(0)
    expect(seen).toHaveLength(1)

    // 8 次快速重连：每次都真的再建流（预算内）
    for (let i = 0; i < 8; i++) await dropAndHeal()
    expect(seen).toHaveLength(9)
    const before = seen.length

    // 第 9 次断流：预算耗尽 → 写 streamError（横幅文案的数据源），**不再快速重连**
    drop()
    await tick(6_000)
    expect(useLive.getState().streamError).toBeTruthy()
    expect(seen).toHaveLength(before)

    // 服务回来了，且任务已终态（重启后被清理为终态的典型形态）
    stubStatus(true)
    await tick(10_000)

    const s = useLive.getState()
    expect(s.live?.status).toBe('done')
    expect(s.streamError).toBeNull()
    // 终态不需要再建流
    expect(seen).toHaveLength(before)
  })

  it('慢速自愈时服务仍在跑 → 重连事件流并从本站 seq 续传', async () => {
    stubStatus(false)
    useLive.getState().subscribe('s1', 'r1')
    await tick(0)

    // 把本站游标推到 7（模拟已消费到 seq=7）
    useLive.setState((s) => ({ live: s.live ? { ...s.live, seq: 7 } : s.live }))

    for (let i = 0; i < 8; i++) await dropAndHeal()
    const before = seen.length
    drop()
    await tick(6_000)
    expect(useLive.getState().streamError).toBeTruthy()
    expect(seen).toHaveLength(before)

    // 服务仍在跑（terminal=false）→ 慢速自愈重连，且从本站 seq 续传（不重放已消费的）
    await tick(10_000)
    expect(seen).toHaveLength(before + 1)
    expect(seen[seen.length - 1]).toEqual({ runId: 'r1', since: 7 })
    expect(useLive.getState().streamError).toBeNull()
  })

  it('收到事件即清零快速预算（长任务里早期抖断不得耗光后半程的预算）', async () => {
    stubStatus(false)
    useLive.getState().subscribe('s1', 'r1')
    await tick(0)

    drop()
    await tick(6_000)
    expect(useLive.getState().reconnects).toBe(1)

    // 重连成功（收到一条事件）：计数必须清零——旧实现只增不减，
    // 长任务里早期抖断几次就把 8 次预算耗光，后半程再断流直接落入永久放弃。
    handlers.onEvent?.({ type: 'block_start', block_id: 'b1', kind: 'text' }, 8)
    expect(useLive.getState().reconnects).toBe(0)
  })
})

/**
 * 回归：「落库类事件」必须在 store 内部直接触发重拉。
 *
 * 真实缺陷（2026-10-29 操作者报「插入了一段话 但是前端没有出现」）：
 * `POST /api/runs/:id/input` 返回 **202**、SSE 也 **确实**下发了 `input_inserted`
 * （CDP 实测两条都在）、库里那行已经是 `kind=input`——但 `/messages` 请求数
 * 全程为 **1**（只有初次加载那次），页面 50 秒内不出现，必须 F5。
 *
 * 旧实现只在 `Thread` 里靠 `refreshTick > 0` 发现变化，而 `refreshTick` 是
 * `mine?.refreshMessages ?? 0`：`mine` 为 null 时恒为 0，「0 → 2」与
 * 「2 → 0 → 2」两种真实序列都会被那个绝对值判据吞掉。
 *
 * 现在改成事件到达这一层就回调 `onPersisted`，只要事件流活着就一定生效。
 *
 * 反向对照：把 `onPersisted` 的调用从 `onEvent` 里删掉 → 本用例变红。
 */
describe('live.subscribe：落库类事件直接触发重拉', () => {
  beforeEach(() => {
    seen.length = 0
    useLive.setState({ owner: null, live: null, dropped: 0, reconnects: 0, streamError: null })
    stubStatus(1)
  })

  it('input_inserted 到达即回调 onPersisted（不依赖组件读出累计值）', async () => {
    const hits: string[] = []
    useLive.getState().subscribe('s1', 'r1', { onPersisted: (t) => hits.push(t) })
    await flush()

    handlers.onEvent?.({ type: 'input_inserted', message_id: 9, input_id: 3, content: 'x', kind: 'input' }, 2)
    expect(hits).toEqual(['input_inserted'])
  })

  it('compacted 与 context_injected 同样触发重拉', async () => {
    const hits: string[] = []
    useLive.getState().subscribe('s1', 'r1', { onPersisted: (t) => hits.push(t) })
    await flush()

    handlers.onEvent?.({ type: 'compacted', dropped_count: 3, tokens_before: 100, tokens_after: 20 }, 2)
    handlers.onEvent?.({ type: 'context_injected', session_id: 's1' }, 3)
    expect(hits).toEqual(['compacted', 'context_injected'])
  })

  it('block_persisted 也触发重拉——那一次重拉正是把 live 块换成历史行的时机', async () => {
    // 判据已收敛到「reduce 有没有给 refreshMessages 自增」，所以新增落库类事件
    // **不需要**在这里加分支。反向对照：把判据改回手写类型清单且漏掉它 → 本用例红，
    // 而界面上的症状只是「已落库的块永远留在 live 里」（内容重复、位置错乱），没有报错。
    const hits: string[] = []
    useLive.getState().subscribe('s1', 'r1', { onPersisted: (t) => hits.push(t) })
    await flush()

    handlers.onEvent?.({ type: 'block_persisted', message_id: 9, block_ids: ['b1'] }, 2)
    expect(hits).toEqual(['block_persisted'])
  })

  it('被丢弃的陈旧帧不得触发重拉（seq 回退 = 重放到底的旧帧）', async () => {
    // 判据从「按类型」改成「看归约结果」后，被 `isStale` 丢掉的帧不会自增
    // `refreshMessages`，因此也不会打一次多余的 `/messages`。
    const hits: string[] = []
    useLive.getState().subscribe('s1', 'r1', { onPersisted: (t) => hits.push(t) })
    await flush()

    handlers.onEvent?.({ type: 'input_inserted', message_id: 9, input_id: 3, content: 'x', kind: 'input' }, 5)
    expect(hits).toEqual(['input_inserted'])
    // 同一 seq 再来一次：陈旧帧，归约之前就被丢了
    handlers.onEvent?.({ type: 'input_inserted', message_id: 9, input_id: 3, content: 'x', kind: 'input' }, 5)
    expect(hits).toEqual(['input_inserted'])
  })

  it('普通流式事件不得重拉（否则每 token 都打一次 /messages）', async () => {
    const hits: string[] = []
    useLive.getState().subscribe('s1', 'r1', { onPersisted: (t) => hits.push(t) })
    await flush()

    handlers.onEvent?.({ type: 'block_start', block_id: 'b1', kind: 'text' }, 2)
    handlers.onEvent?.({ type: 'block_delta', block_id: 'b1', text: 'a' }, 3)
    handlers.onEvent?.({ type: 'block_done', block_id: 'b1' }, 4)
    handlers.onEvent?.({ type: 'usage', prompt_tokens: 1, completion_tokens: 1 }, 5)
    expect(hits).toEqual([])
  })
})
