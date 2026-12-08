import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { renderMarkdown } from '@/text/markdown'
import { cut } from '@/features/thread/cut'
import { ToolRow } from '@/features/thread/ToolRow'
import { ReadOnlyRun } from '@/features/thread/ReadOnlyRun'
import { splitReadOnlyRuns, type ToolProbe } from '@/features/thread/toolGroup'
import { describeError } from '@/live/finalize'
import type { Block } from '@/live/reduce'
import type { ChatMessage } from '@/api/types'
import { earlierBatch, mergeEarlier } from '@/features/thread/earlierMessages'
import { useLive } from '@/state/live'
import { useRunActions } from '@/state/actions'
import { queryKeys, useMessages, useMessagesFull } from '@/state/query'
import { Bar, Button } from '@/ui'
import { RowList, ReasoningBlock, groupToolRows, type CheckpointRow } from '@/features/thread/RowView'
import { CheckpointCard, type EarlierState } from '@/features/thread/CheckpointCard'
import { pendingBlocksWith, indexHistory, pendingCallIds } from '@/features/thread/pendingLive'
import { insertedDomId, checkpointDomId, checkpointBanner } from '@/features/thread/insertedLanding'
import { useInsertedLanding } from '@/features/thread/useInsertedLanding'
import { useActiveRunId } from '@/features/thread/hooks'
import { useCheckpointLanding } from '@/features/thread/useCheckpointLanding'
import { useStickToBottom } from '@/features/thread/useStickToBottom'

/**
 * Thread：对话流。
 *
 * 渲染顺序与 F5 后重建**必须一致**（I5/I9）：两边都走同一个 `cut()`，
 * 历史（Query）与进行中（live）在渲染层按「历史行 + live 块」拼接。
 *
 * 虚拟化（ADR-07）：首版用 `content-visibility: auto` + 行级 memo，而不是
 * react-virtual。理由是可验证性——虚拟滚动的收益只能在真浏览器里量（1000 行滚动长任务），
 * 而测量工具（DevTools Performance）不在本环境；先落地正确性，M8 前用真实会话补测，
 * 达不到「无 >50ms 长任务」再换 react-virtual。**不预置未验证的复杂度。**
 */
export function Thread({ sessionId }: { sessionId: string }) {
  const qc = useQueryClient()
  const { data, isLoading, error, isSuccess } = useMessages(sessionId)
  const live = useLive((s) => s.live)
  const owner = useLive((s) => s.owner)
  const streamError = useLive((s) => s.streamError)
  /**
   * **本组件不订阅事件流**（2026-12 审查 P3）。
   *
   * `App` 已经订过本会话的事件流（`features/thread/hooks` 的那个 hook）；这里以前也调一次，于是同一个
   * 活跃 run 恒有**两条** `GET /api/runs/:id/events` 长连接 + 两次 `/status` 探针，
   * 服务端为同一 run 持两份流、每条事件传两遍（第二份靠 `reduce.ts::isStale` 丢弃，
   * 但 `live.ts` 的 `onTerminal` / `onPersisted` 在**被丢弃的陈旧帧上照样触发**——
   * 每次落库多一轮 `/messages` 重拉，每次终态多一轮 `/sessions` 重拉）。
   *
   * 这里唯一用到的是「重试这一轮」——那是发一个 HTTP 动作，不需要订阅。
   */
  const liveRunId = useLive((s) => s.live?.runId ?? null)
  // 「本会话此刻还有活跃 run」的唯一判据（`hooks.ts`，不要在别处另写一份推导）：
  // 它参与「这条无结果的工具调用该显示进行中还是已中断」。
  const { activeRunId } = useActiveRunId(sessionId)
  const runActions = useRunActions()
  /**
   * 「加载更早的消息」：默认只读**压缩点之后**，更早的原文按需取回。
   *
   * 形态是操作者 2026-12 亲自纠正的（原话见 `earlierMessages.ts` 文件头）：
   * 时间线一条不少，压缩点只是**默认读取的起点**，不是把前半段藏起来换个抽屉。
   *
   * 两个状态、一个查询：
   * - `loadedIds`：用户点过「加载更早」的检查点 id（每点一次多一段）；
   * - `useMessagesFull`：只有点过之后才挂载（进会话不读上千行全量历史）。
   *
   * 合并走 `mergeEarlier`（插到卡**上方**，见它的文件头），渲染仍走同一个 `cut()`。
   */
  const [loadedIds, setLoadedIds] = useState<number[]>([])
  const full = useMessagesFull(sessionId, loadedIds.length > 0)
  const batches = useMemo(() => {
    const map = new Map<number, ChatMessage[]>()
    const all = full.data?.messages
    if (!all || loadedIds.length === 0) return map
    for (const id of loadedIds) map.set(id, earlierBatch(all, id))
    return map
  }, [full.data?.messages, loadedIds])
  /**
   * 已加载的更早行 id：两个 landing 检测要把它当**历史**，不能当「刚落地」。
   */
  const earlierIds = useMemo(() => {
    const out = new Set<number>()
    for (const batch of batches.values()) for (const m of batch) out.add(m.id)
    return out
  }, [batches])
  const merged = useMemo(
    () => mergeEarlier(data?.messages ?? [], batches),
    [data?.messages, batches],
  )
  /**
   * 已经在流里渲染的行 id。检查点卡的「已加载」判据用它，**不用** `batches` 有没有数据——
   * 「数据取回来了」与「这批行在不在时间线上」是两件事，用前者判会让嵌套压缩的内层卡
   * 谎报已加载（2026-12 审查 P2）。
   */
  const mergedIds = useMemo(() => new Set(merged.map((m) => m.id)), [merged])
  /**
   * `cut()` 只做映射：折叠与回声的标记来自每行的 `render` 声明（服务端权威），
   * 这里不再跑任何装饰 / 推断。
   *
   * 输入是 `merged`（可见集 + 已加载的更早批次），不是 `data.messages`——
   * 加载更早之后，那批行就是这条时间线的前半段，与正常历史行同一条渲染路径。
   */
  const rows = useMemo(() => cut(merged), [merged])
  /** 只认「属于本会话本 run」的 live（I3：跨会话写入结构上不可能进这里） */
  const mine = owner === `${sessionId}:${live?.runId}` ? live : null

  /**
   * live 里**尚未被历史承载**的块。
   *
   * 不能直接渲染 `mine.blocks`：事件流是 `since=0` 全量重放 + 增量累积（块只增不删），
   * 而此前各轮的 assistant 正文与 tool 结果此刻**已经落库**、已经在 `rows` 里了。
   * 两批一起渲染 = 同一内容出现两遍，且中途插入的消息（在 `rows` 末尾、已落库）
   * 会被夹在第一遍与第二遍之间——症状就是「插入消息跑到前面去了，停止会话后正常」。
   *
   * 判据完全来自**后端的 `block_persisted` 声明**（`mine.persisted`）+ 历史快照的
   * 可见 id，不再按正文全等/`call_id` 去猜——理由与实测见 `pendingLive.ts`。
   *
   * **两段 memo 而不是一段**：`rows` 在流式期是稳定的（只在落库类事件后重拉才变），
   * 而 `mine.blocks` 每收到一条 SSE 都会变。合在一起会让每次增量都重扫整段历史
   * （长会话 1400+ 行）。拆开后索引只在 `rows` 换新时重建。
   */
  const historyIndex = useMemo(() => indexHistory(rows), [rows])
  const liveBlocks = useMemo(
    () =>
      mine
        ? pendingBlocksWith(
            historyIndex,
            mine.blocks,
            mine.persisted,
            mine.persistedAtSubscribe,
          )
        : [],
    [historyIndex, mine?.blocks, mine?.persisted, mine?.persistedAtSubscribe],
  )
  /**
   * 交给 DOM 的历史行。
   *
   * 与 `rows` 的唯一差别：**live 里出现过的工具调用**，其在历史里的占位行
   * （`result === undefined`）要藏掉——否则同一次调用会同时出现两张卡：历史那张是
   * 只读占位（拿不到 `runId`，也就没有作答入口与进度），live 那张才是完整的。
   *
   * 只藏**没有结果**的占位行；有结果的是历史事实。
   *
   * 入参是**全部 live 块**而不是过滤后的 `liveBlocks`（2026-12-08）：已落库的调用
   * 虽不再渲染 live 副本，但它的结果行可能还没进当前历史快照（切会话读到旧缓存），
   * `cut()` 会为它产出一张「等待」占位——那张同样是假事实，必须一起藏掉。等
   * `/messages` 重拉把结果行带回来后，历史行照常渲染。
   */
  const pendingCalls = useMemo(
    () => pendingCallIds(mine?.blocks ?? []),
    [mine?.blocks],
  )
  const renderRows = useMemo(
    () =>
      pendingCalls.size === 0
        ? rows
        : rows.filter(
            (r) => !(r.kind === 'tool' && r.result === undefined && pendingCalls.has(r.callId)),
          ),
    [rows, pendingCalls],
  )

  /**
   * 贴底跟随 + 「↓ 跳到最新」（成因、实测读数与反向对照见 `useStickToBottom` 文件头）。
   *
   * 旧实现在本文件里手写了一个依赖 `[rows.length, liveBlocks.length, pinned]` 的
   * effect 来贴底。它漏掉了一整类内容增长：**展开卡片**、图片/KaTeX 撑高、
   * 流式文本在同一个块里变长——三类都不改那两个 length，于是视口停在半路，
   * 新内容堆到下方、浮动胶囊浮出并压在正文上（操作者报的「滚动重叠」）。
   *
   * 现在跟随改由**内容实际高度**驱动（`ResizeObserver` 观察每一行），
   * 而那两个 length 只充当「子项集合变了，重新观察」的信号。
   *
   * `sessionId` 走**第二个参数**而不是塞进 deps：它是「整体替换」的唯一判据——
   * 只有切会话才无条件贴底。行数变化不能触发无条件贴底，否则用户往上翻读历史时，
   * 来一条工具输出就会被拽回底部（2026-11-29 操作者报的缺陷）。
   */
  const stick = useStickToBottom([renderRows.length, liveBlocks.length], sessionId)
  const pinned = stick.pinned

  /**
   * 「加载更早」之后把哪张卡滚进视野（= 这次前插的分界处）。
   *
   * 为什么不按「距底部距离」锚定（第一版写法）：锚定的效果是**什么都不动**——
   * 贴底的人点完仍在底部、屏上内容一字未变，与「按钮坏了」无法区分。
   * 而用户点这个键的意图就是「我要看更早的那段」，所以把**卡片**（更早内容与之后
   * 内容的唯一分界）滚到视口中部：上半屏就是刚取回来的原文尾部，下半屏仍是原来那段
   * 对话，继续往上 / 往下滚都是连贯的。
   *
   * `block: 'center'` 而不是 `'start'`：`'start'` 会让卡片顶到视口最上沿，
   * 刚加载的内容一整屏都在视口之外——看起来同样像「没加载出东西」。
   */
  const prependTo = useRef<number | null>(null)
  const loadEarlier = useCallback((summaryId: number) => {
    prependTo.current = summaryId
    setLoadedIds((v) => (v.includes(summaryId) ? v : [...v, summaryId]))
  }, [])

  /**
   * 更早的批次进入 DOM 之后把卡片滚到视野中央（`useLayoutEffect`：在浏览器绘制之前，
   * 用 `useEffect` 会先让人看到顶上一批内容再跳一下）。
   *
   * **等两帧再算位置**：前插后元素高度要等布局结算（图片、卡片展开态、`content-visibility`
   * 的惰性测量都会改高度）。实测直接 `scrollIntoView({block:'center'})` 会在结算前算一次，
   * 结果把 `scrollTop` 甩成 0（滚到最顶），而卡片实际在 5401px 处——看起来就是「加载完跳到了会话开头」。
   * 与 `revealInserted` / `revealCheckpoint` 同一条细则：**先退到底、再等两帧**。
   *
   * 依赖 `batches` 而不是 `rows.length`：后者在普通新消息增长时也会变，
   * 拿它当判据会在别的场景里莫名其妙地滚动。
   *
   * `markDetached()` 不可省：人已经被送到「更早」的位置，若仍处于贴底跟随，
   * 下一条流式增量会立刻把人拽回底部（与 `revealCheckpoint` 同一条理由）。
   */
  useLayoutEffect(() => {
    const id = prependTo.current
    if (id === null) return
    /**
     * **数据还没到就不能消费掉这次请求**：`useMessagesFull` 从 disabled 变 enabled 时，
     * 第一帧是「查询在飞、`batches` 还是空 Map」——那时滚动一次等于滚到原位（卡片还没被
     * 推下去），而 `prependTo` 已被清空，真正的前插到了之后就不会再滚了
     * （实测症状：加载成功、内容插对了，但视口停在会话开头）。
     */
    const batch = batches.get(id)
    if (!batch || batch.length === 0) return
    prependTo.current = null
    stick.markDetached()
    /**
     * 用相对位移而不是 `scrollIntoView`：后者会滚动**整条祖先链**，
     * 而且在布局未结算时会给出错误的目标位置（实测把 `scrollTop` 甩成 0，
     * 人直接跳到会话开头，而卡片实际在 5401px 处）。
     */
    const center = () => {
      const scroller = stick.scrollRef.current
      const el = document.getElementById(checkpointDomId(id))
      if (!scroller || !el) return
      const delta = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
      scroller.scrollTop =
        scroller.scrollTop + delta - (scroller.clientHeight - el.offsetHeight) / 2
    }
    // 立刻算一次（layout 阶段 DOM 已更新），再补一帧——图片 / `content-visibility`
    // 的惰性测量会在下一帧才把高度定下来，只算一次会差半屏。
    // **不清理这个 rAF**：cleanup 会在 StrictMode 的双调用里把唯一那次补偿取消掉，
    // 而回调本身只做一次幂等赋值（`prependTo` 已被置空，重复调用不会再触发）。
    center()
    requestAnimationFrame(center)
  }, [batches, stick.markDetached])

  /**
   * 检查点卡：把「这一段加载了没有 / 按钮现在该显示什么」接进去。
   *
   * 状态判定必须按**优先级**：请求中 > 失败 > 拿到内容 > 拿到空。
   * 只看 `batches.get(id).length` 会把「还在飞」画成「库里查不到」——
   * 那是两件完全不同的事（后者会让人以为历史真的没了）。
   */
  const renderCheckpoint = useCallback(
    (row: CheckpointRow) => {
      const id = row.msg.id
      const requested = loadedIds.includes(id)
      const state: EarlierState = !requested
        ? 'idle'
        : full.isLoading
          ? 'loading'
          : full.error
            ? 'error'
            : batches.get(id)?.some((m) => mergedIds.has(m.id))
              ? 'done'
              : 'empty'
      return (
        <CheckpointCard
          info={row.summary}
          messageId={id}
          earlier={{
            total: row.summary.dropped,
            state,
            error: full.error ? describeError(full.error) : undefined,
            onLoad: () => loadEarlier(id),
          }}
        />
      )
    },
    [loadedIds, full.isLoading, full.error, batches, mergedIds, loadEarlier],
  )

  /**
   * 「运行中插入」消息落位后的去处（成因见 `insertedLanding.ts`）。
   *
   * 这里的 `pinned` 同时决定了两件事：要不要贴底跟随，以及插入落地时
   * 「直接滚过去」还是「只出提示」。后者是这条链接的存在理由——
   * 插入按轮边界落位，用户盯着底部时它在视口上方几十条（实测 57/40/35 条），
   * 界面在 pending 归零后全程沉默，于是「插入了消息 但是前端看不到」。
   *
   * 第四个参数 `isSuccess` 不可省：首帧 `data` 还是 `undefined`，`rows` 为空数组，
   * 若此时就确立基线，真实数据到达后整段历史都会被当成「刚落地」（已实测：
   * F5 后跳到历史深处、抢掉「打开会话落在底部」）。
   */
  const landing = useInsertedLanding(rows, sessionId, pinned, isSuccess, earlierIds)

  /**
   * 上下文检查点落地后的去处（成因见 `useCheckpointLanding` 文件头）。
   *
   * 为何与 `landing` 并列而不是合并：两者触发的是**不同的事**（插入了消息 /
   * 压缩把一段历史折成了一张卡），可以同时发生，合并会让一个顶掉另一个。
   *
   * 但**处置不同类**（2026-11-01 操作者报「手动点击压缩上下文 会聚焦跳转到
   * 🗜 上下文检查点 · 折叠 258 条 · 估算 386k → 33.4k，预期应该继续保持在底部」）：
   * 插入的消息是模型要读的新内容、本就在轮边界，用户没有等价去处，所以贴底时直接滚过去；
   * 而压缩只改了**上方**那段历史，流尾部一个字都不变——把人送到对话流第一行，
   * 等于把「压完接着说」的位置整个挪走。所以这里**贴底也不滚**，只出提示条。
   * 第三个参数 `isSuccess` 理由同上（首帧空 `rows` 不是「没有检查点」）。
   */
  const ckLanding = useCheckpointLanding(rows, sessionId, isSuccess, earlierIds)

  /**
   * 把某条插入消息滚进视野（点提示条上的「定位」时调用）。
   *
   * 滚过去之后界面就**不在底部**了：`pinned` 必须同步为 false，否则下一次
   * 流式增长会立刻把我们拽回底部——那正是「插入的消息看不到」的原始成因。
   */
  const revealInserted = (messageId: number) => {
    landing.reveal(messageId)
    stick.markDetached()
  }

  /**
   * 把检查点卡滚进视野（点「查看检查点」时调用）。
   *
   * 这是 `focus` 的**唯一**来源——程序自己不再产出它（见 `useCheckpointLanding`
   * 文件头「贴底就直接滚过去是错的」）。同样要把 `pinned` 同步为 false：
   * 否则下一次流式增长会立刻把我们拽回底部，卡又被推到屏外。
   */
  const revealCheckpoint = (messageId: number) => {
    ckLanding.reveal(messageId)
    stick.markDetached()
  }

  /**
   * 重拉信号：**取累计值数字**，不把整个 live 对象放进依赖。
   *
   * `live.apply` 对**每条** SSE 事件都会 `set({ live: withSeq })` 生成新对象，
   * 所以 `mine` 每帧都是新引用。把整个 `mine` 放进依赖数组会让这个 effect 每帧空跑一次。
   *
   * **不能用 `refreshTick > 0` 做判据**（2026-10-29 实测缺陷）：
   * `refreshMessages` 是**累计值**，而 effect 只在它**变化**时重跑。
   * `mine` 为 null 时（事件流尚未建起 live / 已 `end()`）它被强制成 0，
   * 于是「0 → 2」与「2 → 0 → 2」这两种真实序列都会被那个绝对值判据吞掉。
   * 实测症状（操作者报「插入了一段话 但是前端没有出现」）：
   * `POST /api/runs/:id/input` 返回 202、SSE 也确实下发了 `input_inserted`、
   * 库里那行已是 `kind=input`，但 `/messages` 请求数全程为 **1**（只有初次加载那次），
   * 页面 50 秒内不出现、必须 F5——正是本 effect 没发出重拉。
   *
   * 现在的判据是「这次的累计值比上次已处理的**大**」：只认增长，不认绝对值。
   * 首次挂载时 `lastTick` 初始为 0，若重放已把值推到 2，则首次就补一次重拉（正确：
   * 那次重放确实包含需重拉的事件）。
   */
  const refreshTick = mine?.refreshMessages ?? 0
  const lastRefreshTick = useRef(0)

  useEffect(() => {
    // 压缩 / 上下文注入 / 补入落库都要重拉（否则界面停在旧快照）
    if (refreshTick > lastRefreshTick.current) {
      lastRefreshTick.current = refreshTick
      void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    } else if (refreshTick < lastRefreshTick.current) {
      // live 被清掉（切会话 / 终态）时计数归零：跟着回退，不留下一个永远追不上的高水位。
      lastRefreshTick.current = refreshTick
    }
  }, [refreshTick, qc, sessionId])

  /**
   * 消费「请把这条插入消息滚进视野」的计划（`useInsertedLanding.focus`）。
   *
   * **两个约束，缺一条就退化成「滚了等于没滚」**：
   *
   * 1. **必须先让贴底不再生效**。贴底跟随现在由 `useStickToBottom` 的
   *    `ResizeObserver` 驱动，`scrollIntoView` 本身就会引起尺寸/滚动变化——
   *    若此时仍处于 `pinned`，下一次内容增长会立刻把位置拽回底部。
   *    所以点击「定位」时先 `markDetached()`（见 `revealInserted`）。
   * 2. **必须等两帧**。首次提交时布局尚未结算，`scrollIntoView` 会滚到一个
   *    随后被撑开的位置之上。
   */
  useEffect(() => {
    if (landing.focus === null) return
    const id = landing.focus
    const raf1 = requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const el = document.getElementById(insertedDomId(id))
        el?.scrollIntoView({ block: 'center', behavior: 'smooth' })
        landing.consumeFocus()
      })
    })
    return () => cancelAnimationFrame(raf1)
  }, [landing])

  /**
   * 把检查点卡滚进视野。
   *
   * 理由与上面那段插入落地滚动**完全相同**（先退到底、再等两帧）。
   * 两个 effect 分开而不合并：`focus` 分别属于不同 hook，
   * 合并会让一方的 `consumeFocus` 误清另一方的计划。
   *
   * `block: 'start'`：检查点卡是对话流**第一行**，滚到它那儿就是滚到顶——
   * 那是用户点「查看检查点」时想看的位置（被折叠区间从这里开始）。
   */
  useEffect(() => {
    if (ckLanding.focus === null) return
    const id = ckLanding.focus
    const raf1 = requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const el = document.getElementById(checkpointDomId(id))
        el?.scrollIntoView({ block: 'start', behavior: 'smooth' })
        ckLanding.consumeFocus()
      })
    })
    return () => cancelAnimationFrame(raf1)
  }, [ckLanding])

  /**
   * 「运行中插入」落地检测在 `useInsertedLanding` 里（可 `renderHook` 精确驱动）。
   *
   * 它做三件事，每一件都是本轮的修复点：
   * - 首屏 / 切会话把现有插入视为**历史**（不弹提示，那是几天前的事）；
   * - 用户在底部时直接把最新那条滚进视野（不让它静默落在上面）；
   * - 用户不在底部时只出提示条，**不抢滚动位置**。
   */

  if (isLoading) return <div className="f-thread__loading">读取会话…</div>
  /**
   * 全屏错误**只在完全没拿到过数据时**用。
   *
   * 2026-12 审查 P2（已用探针实测）：以前判据只是 `if (error)`，而 react-query
   * 在重拉失败时把 query 置成 `error` 却**保留上一份 data**（重试预算
   * 1+2+4s ≈ 7s，长会话里下一次成功可能要等一整个工具轮）。
   * 于是一次 /messages 时的瞬时失败就把整段对话连同正在流的正文一起隐藏，
   * 连 `live/finalize` 特意为「终态正文未落库时不能摘 live」建的 landed 门槛
   * 也随之失效（那段正文是唯一副本，而屏幕上什么也没有）。
   *
   * 有 data 时照常渲染（历史 + live），另出一条 warn 条说明读数已过期。
   * 会话真不存在（404）时 data 仍为空——那才该进全屏分支。
   */
  if (error && data === undefined) {
    return (
      <Bar tone="err" role="alert" action={<Button size="sm" onClick={() => void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })}>重试</Button>}>
        {describeError(error)}
      </Bar>
    )
  }

  return (
    <div className="f-thread" data-pinned={String(pinned)}>
      {/**
       * 读数已过期但手上还有上一份好快照：照常渲染，只出一条 warn 条。
       *
       * 不能默默不提示：用户会以为那就是最新状态；也不能全屏——那会把正文藏掉
       * （判据与理由见上方全屏分支的注释）。
       */}
      {error ? (
        <Bar
          tone="warn"
          role="status"
          action={
            <Button
              size="sm"
              onClick={() => void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })}
            >
              重试
            </Button>
          }
        >
          会话读数刷新失败，下面显示的是上一次成功读取的那份：{describeError(error)}
        </Bar>
      ) : null}
      <div
        className="f-thread__scroll"
        ref={stick.scrollRef}
        aria-live="polite"
      >
        {renderRows.length === 0 && !mine ? (
          <p className="f-thread__empty">这个会话还没有消息。在下面输入框里说点什么，或者用 @ 引用文件、/ 打开命令。</p>
        ) : null}
        {/*
          行分组：把**连续的工具行**归拢成一个 `.f-thread__tools` 密集列表。

          为什么要分组（2026-11 版式）：工具行现在是一条条带分隔线的表格行，
          归拢后「这一轮做了哪些事」读起来是一列记录；若仍按 `.f-thread__scroll`
          的 `gap` 一行一空，就变成十几个互不相干的碎片（而且那个 `gap` 会把
          本该连续的 1px 分隔线拉开成空隙）。

          为什么在渲染层分组而不是在 `cut()` 里建块：`cut()` 的产物被大量用例与
          `insertedLanding` / `stick` 的逻辑依赖，改它的形状会把不相关的路径一起带动；
          而「哪些行是工具行」只影响排版，在这里归拢是零风险的局部改动。
          并行调用的“连续 tool 归为一组”由这里保住了：同一次并行调用是相邻的，
          会被收进同一个容器，看起来仍是一组头部。

          **也只在这里折叠只读调用**（`ReadOnlyRun` + `splitReadOnlyRuns`）：折叠是
          读时投影，不增删条目（`I6`），历史与 live 两条路径都走同一套判据，
          因此流式期折成什么样、F5 之后还是什么样。
        */}
        {/* 行分组与只读折叠都只有一处实现（`RowView.tsx::RowList`）：
            「加载更早的消息」取回的那批原文也走同一个渲染器——
            两份渲染器会让「加载后」与 F5 之后长得不一样（本仓记过的形态）。 */}
        <RowList
          rows={renderRows}
          sessionId={sessionId}
          ckpt={renderCheckpoint}
          // 「这条无结果的工具调用还在跑吗」由 live 层回答：还在等结果的 call
          // 只有 live 知道（库里的形态只有「有没有结果行」）。不在里面的就是
          // 已被中断的——历史里显示「进行中」还是「已中断」，区别就在这里。
          liveCalls={pendingCalls}
          // 还有 run 在跑时，「没有结果」不判「已中断」：活跃 run 超过事件窗口后服务端会
          // 裁掉旧的 `block_start`/`block_done`（有界性要求），那时 `pendingCalls` 会
          // 漏掉真正在跑的调用（2026-12 审查 P3）。判据来自服务端，不靠猜。
          runActive={activeRunId !== null}
        />
        {/*
          **`pending_inputs` 不在这里渲染**（2026-10-27 设计决定）。
          它是「已提交服务端、模型还没看到」的那段窗口——可能长达一整轮 LLM 请求。
          对话流是「发生过什么」的记录，把尚未发生的事写进来（旧的「⏳ 待生效」气泡）
          等于让列表陈述一件还没发生的事；而且一旦落库，同一条内容会在列表里换一次身份。
          这段等待只由输入区的一行提示表达（见 `Composer` 的 pending 行），
          落库后由 `input_inserted` → 重拉 → `cut()` 产出 `inserted` 行，那一刻它才进列表。
        */}
        {mine ? (
          <LiveView blocks={liveBlocks} runId={mine.runId} sessionId={sessionId} />
        ) : null}
        {/*
          「正在生成」指示器：判据是**任务在跑**，不是「有块可渲染」。
          任务跑着但本轮内容都已落库（工具轮间隙）时，判据若是 `liveBlocks.length > 0`，
          指示器会闪灭——用户看到的是「明明在跑却像卡住了」。所以这里只看状态。

          反过来也不能省略：`liveBlocks` 为空而任务在跑时，它是界面上唯一还在动的信号。
        */}
        {mine?.status === 'running' || mine?.status === 'connecting' ? (
          <div className="f-thread__typing" aria-label="正在生成">
            <span /> <span /> <span />
          </div>
        ) : null}
      </div>

      {/*
        「↓ 跳到最新」：**在流内**，不是浮层。

        旧实现 `position: absolute; left: 50%; bottom: 72px` 居中浮着，实测压住一行
        工具行的文字（相交 76×7px，`elementsFromPoint` 确认胶囊在最上层）——那就是
        操作者报的「滚动重叠」。而「**改成靠右**」也躲不开：`--read-width` 是 `100%`，
        每一行都铺满宽度，屏幕上不存在「右侧空白带」可钻。

        所以它已退回流内（`justify-self: center`，见 `thread.css` 里 `.f-thread__jump`
        的注释）：高度由 `.f-thread` 的隐式栅格行承担，出现时只把滚动区压短一点，
        不遮任何像素。**别按这条注释把定位改回 absolute**——那会精确复原 2026-10-31
        那次事故，而现有门禁校验不到定位方式。
      */}
      {!pinned && rows.length > 0 ? (
        <button type="button" className="f-thread__jump" onClick={stick.jumpToLatest}>
          ↓ 跳到最新
        </button>
      ) : null}

      {/* 「插入的消息落在上面」的可见提示（2026-10-30 实测缺陷的修复点）。
          消息按轮边界落位，而用户此刻盯着页面底部 → 它在视口上方几十条；
          输入区那条「✓ 已插入 N 条」在 pending 归零后消失，界面于是全程沉默。
          这里给一个**能点过去的去处**，并说明它为什么不在底部。 */}
      {landing.prompt.length > 0 ? (
        <div className="f-thread__landed" role="status">
          <span>
            ↩ 已插入 {landing.prompt.length} 条消息，在上方（模型在轮边界收到了）
          </span>
          <Button size="sm" tone="ghost" onClick={() => revealInserted(landing.prompt[0]!)}>
            定位
          </Button>
          <Button size="sm" tone="ghost" onClick={landing.dismiss} aria-label="关闭提示">
            ✕
          </Button>
        </div>
      ) : null}

      {/* 「压缩后的检查点在上方」的可见提示。

          为何必须有（2026-10-31 操作者报「运行了压缩上下文… 没有变化 没有反应」，
          紧接着又说「上下文 56.1k/800k (7%) 有变化了 … 问题是界面没有任何反馈」）：
          压缩**成功了**、检查点卡也**渲染了**（CDP 探针在对话流里数出 3 张 `f-ckpt`），
          但它落在被折叠区间的**起点**（对话流最上面），而用户在底部——中间隔着
          整个被折叠区间（实测 343 条）。卡片在屏外，于是界面“什么都没变”。

          为何**不**像「已插入」那样贴底就滚过去（2026-11-01 操作者报「手动点击压缩
          上下文 会聚焦跳转到 🗜 上下文检查点 … 预期应该继续保持在底部」）：
          插入的消息是模型要读的新内容、本就在轮边界，用户没有等价去处；
          压缩只改了上方那段历史，流尾部一个字都不变，把人送到对话流第一行
          等于把「压完接着说」的位置整个挪走。所以这里只给一段话 + 一个可点的去处，
          视口就停在原来的底部（`useCheckpointLanding` 已不再产出 focus）。

          条数取 `dropped`（被折叠的消息条数，与卡片头的「折叠 N 条」同源），
          **不是** `prompt.length`（那是检查点卡的个数——一次压缩只产生 1 张卡，
          写成「已折叠 1 段」而卡片头写「折叠 258 条」就是两个数字自相矛盾）。 */}
      {ckLanding.prompt.length > 0 ? (
        <div className="f-thread__landed" role="status">
          <span>{checkpointBanner(ckLanding.dropped)}</span>
          <Button size="sm" tone="ghost" onClick={() => revealCheckpoint(ckLanding.prompt[0]!)}>
            查看检查点
          </Button>
          <Button size="sm" tone="ghost" onClick={ckLanding.dismiss} aria-label="关闭提示">
            ✕
          </Button>
        </div>
      ) : null}

      {mine?.status === 'error' ? (
        <Bar tone="err" role="alert" action={<Button size="sm" onClick={() => void (liveRunId && runActions.retry(liveRunId))}>重试</Button>}>
          {mine.error ?? '执行失败'}
        </Bar>
      ) : null}
      {/*
        事件流中断的**可见性**（2026-10-29 优化服务器终止重连场景）：
        `streamError` 由 `live.ts` 在快速退避预算耗尽、转入慢速自愈时写入。
        旧实现写了这个字段却没有任何界面消费，于是 `build.ps1` 重启 / 网络抖动把流打断后，
        用户看到的只是「输出停在半路，什么提示都没有」。这里如实说出来，并说明正在自愈。
      */}
      {mine && streamError ? (
        <Bar tone="warn" role="status">
          事件流中断（{streamError}），正在自动重连…
        </Bar>
      ) : null}
      {mine?.retry ? (
        <Bar tone="warn">
          上游 {kindLabel(mine.retry.kind)}，第 {mine.retry.attempt}/{mine.retry.maxAttempts} 次重试（{new Date(mine.retry.nextAt).toLocaleTimeString()}）
          <span className="f-thread__retry-msg"> {mine.retry.message}</span>
        </Bar>
      ) : null}
    </div>
  )
}

function kindLabel(kind: string): string {
  const m: Record<string, string> = {
    rate_limit: '限流',
    server: '服务端错误',
    timeout: '超时',
    network: '网络错误',
    incomplete: '响应中断',
  }
  return m[kind] ?? kind
}

/** 进行中的一回合：只渲染 live 里尚未落库的块，终态后由 finalize 落进 Query。 */
function LiveView({
  blocks,
  runId,
  sessionId,
}: {
  blocks: Block[]
  runId: string
  /** 结论卡的 `files` 预览要按会话定位工作区。 */
  sessionId: string
}) {
  /**
   * 与历史路径**同一套分组**（`ThreadRow` 的 `kind === 'tool'` ↔ `Block` 的
   * `kind === 'tool'`）：连续工具块归拢进一个密集列表，文本块保持普通间距。
   *
   * 两条路径都走这里的原因与 `.f-msg` 共用组件同理：流式期与 F5 之后长得不一样，
   * 用户会以为刷新把内容弄丢了（本仓已记过同类事故）。
   */
  return (
    <div className="f-live">
      {groupLiveBlocks(blocks).map((g) =>
        g.tool ? (
          <LiveTools
            key={`ltools-${g.items[0]!.id}`}
            items={g.items.filter(isToolBlock)}
            runId={runId}
            sessionId={sessionId}
          />
        ) : (
          <LiveBlock key={g.items[0]!.id} block={g.items[0]!} runId={runId} sessionId={sessionId} />
        ),
      )}
    </div>
  )
}

/** `LiveView` 的分组入口：只是把 `kind === 'tool'` 这个判据固定下来（同一处实现）。 */
function groupLiveBlocks(blocks: Block[]): Array<{ tool: boolean; items: Block[] }> {
  return groupToolRows(blocks, (b) => b.kind === 'tool')
}

type LiveToolBlock = Extract<Block, { kind: 'tool' }>

function isToolBlock(b: Block): b is LiveToolBlock {
  return b.kind === 'tool'
}

/** live 块的折叠事实：`status` 是事件给的真值，失败与进行中都直接读它。 */
function probeOfBlock(b: LiveToolBlock): ToolProbe {
  return {
    view: b.view,
    args: b.args,
    result: b.result,
    running: b.status === 'running',
    failed: b.status === 'error',
  }
}

/** live 侧的工具段：与 `HistoryTools` 同构（同一套 `splitReadOnlyRuns` 与折叠判据）。 */
function LiveTools({
  items,
  runId,
  sessionId,
}: {
  items: LiveToolBlock[]
  runId: string
  sessionId: string
}) {
  return (
    <div className="f-thread__tools">
      {splitReadOnlyRuns(items).map((part) =>
        part.readonly ? (
          <ReadOnlyRun
            key={`lro-${part.items[0]!.id}`}
            items={part.items}
            keyOf={(b) => b.id}
            probe={probeOfBlock}
            renderItem={(b) => <LiveBlock block={b} runId={runId} sessionId={sessionId} />}
          />
        ) : (
          <Fragment key={`lrest-${part.items[0]!.id}`}>
            {part.items.map((b) => (
              <LiveBlock key={b.id} block={b} runId={runId} sessionId={sessionId} />
            ))}
          </Fragment>
        ),
      )}
    </div>
  )
}

function LiveBlock({
  block,
  runId,
  sessionId,
}: {
  block: Block
  runId: string
  sessionId: string
}) {
  if (block.kind === 'text') {
    const html = renderMarkdown(block.text)
    return (
      <div className="f-msg f-msg--ai f-msg--live">
        <div className="f-msg__body f-md" dangerouslySetInnerHTML={{ __html: html }} />
      </div>
    )
  }
  if (block.kind === 'reasoning') {
    // 与历史重建走**同一份**实现（`ReasoningBlock`）：流式期与刷新后长得一样，
    // 用户才不会以为刷新把内容弄丢了。
    return <ReasoningBlock text={block.text} elapsedMs={block.elapsedMs} />
  }
  if (block.kind === 'notice') {
    return (
      <div className={`f-msg f-msg--notice f-msg--${block.tone}`}>
        <div className="f-msg__body">{block.text}</div>
      </div>
    )
  }
  return (
    <ToolRow
      name={block.tool}
      view={block.view}
      args={block.args}
      result={block.result}
      running={block.status === 'running'}
      error={block.status === 'error'}
      elapsedMs={block.elapsedMs}
      runId={runId}
      callId={block.callId}
      sessionId={sessionId}
    />
  )
}
