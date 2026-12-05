import { Fragment, useEffect, useMemo, useRef, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { isImeComposing } from '@/text/keyboard'
import { renderMarkdown } from '@/text/markdown'
import { cut, type Row as ThreadRow } from '@/features/thread/cut'
import { ToolRow } from '@/features/thread/ToolRow'
import { ReadOnlyRun } from '@/features/thread/ReadOnlyRun'
import { splitReadOnlyRuns, type ToolProbe } from '@/features/thread/toolGroup'
import { describeError, useRewindAndSend } from '@/live/finalize'
import type { Block } from '@/live/reduce'
import { useLive } from '@/state/live'
import { queryKeys, useMessages } from '@/state/query'
import { Badge, Bar, Button } from '@/ui'
import { useLiveStream } from '@/features/thread/hooks'
import { CheckpointCard } from '@/features/thread/CheckpointCard'
import { MessageImages } from '@/features/thread/MessageImages'
import { pendingBlocksWith, indexHistory, pendingCallIds } from '@/features/thread/pendingLive'
import { insertedDomId, checkpointDomId, checkpointBanner } from '@/features/thread/insertedLanding'
import { useInsertedLanding } from '@/features/thread/useInsertedLanding'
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
  const stream = useLiveStream(sessionId)
  /**
   * `cut()` 只做映射：折叠与回声的标记来自每行的 `render` 声明（服务端权威），
   * 这里不再跑任何装饰 / 推断。
   */
  const rows = useMemo(() => cut(data?.messages ?? []), [data?.messages])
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
    () => (mine ? pendingBlocksWith(historyIndex, mine.blocks, mine.persisted) : []),
    [historyIndex, mine?.blocks, mine?.persisted],
  )
  /**
   * 交给 DOM 的历史行。
   *
   * 与 `rows` 的唯一差别：**live 里正在渲染的那次工具调用**，其在历史里的占位行
   * （`result === undefined`）要藏掉——否则同一次调用会同时出现两张卡：历史那张是
   * 只读占位（拿不到 `runId`，也就没有作答入口与进度），live 那张才是完整的。
   *
   * 只藏**没有结果**的占位行；有结果的是历史事实。
   */
  const pendingCalls = useMemo(() => pendingCallIds(liveBlocks), [liveBlocks])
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
  const landing = useInsertedLanding(rows, sessionId, pinned, isSuccess)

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
  const ckLanding = useCheckpointLanding(rows, sessionId, isSuccess)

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
   * `mine` 为 null 时（`useLiveStream` 尚未建立 live / 已 `end()`）它被强制成 0，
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
  if (error) {
    return (
      <Bar tone="err" role="alert" action={<Button size="sm" onClick={() => void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })}>重试</Button>}>
        {describeError(error)}
      </Bar>
    )
  }

  return (
    <div className="f-thread" data-pinned={String(pinned)}>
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
        {groupToolRows(renderRows).map((g) =>
          g.tool ? (
            <HistoryTools
              key={`tools-${g.items[0]!.key}`}
              items={g.items.filter(isToolRow)}
              sessionId={sessionId}
            />
          ) : (
            <RowView key={g.items[0]!.key} row={g.items[0]!} sessionId={sessionId} />
          ),
        )}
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
        「↓ 跳到最新」：浮在对话流右下，**不得压住正文**。

        旧实现 `left: 50%` 居中，实测压住一行工具行的文字
        （相交 76×7px，`elementsFromPoint` 确认胶囊在最上层）——那正是操作者看到的
        「滚动重叠」。现在靠右并留出 `--sp-4` 边距，那里是消息区右侧的空白：
        所有行都有 `max-width: var(--read-width)` 且左对齐，右侧本就不放内容。
        另加了底部内边距（见 `.f-thread__scroll` 的注释），保证滚到底时
        最后一行不会被胶囊盖住。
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
        <Bar tone="err" role="alert" action={<Button size="sm" onClick={() => stream.retry()}>重试</Button>}>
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

function RowView({ row, sessionId }: { row: ThreadRow; sessionId: string }) {
  const rewindAndSend = useRewindAndSend(sessionId)
  // 编辑态只属于用户消息；其它 kind 用不到，但 hooks 不能条件调用，所以放在顶层。
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState('')
  const [pending, setPending] = useState(false)
  const [editError, setEditError] = useState<string | null>(null)
  if (row.kind === 'user') {
    const messageId = row.msg.id
    const commit = () => {
      const next = draft.trim()
      if (!next || pending) return
      setPending(true)
      setEditError(null)
      void rewindAndSend(messageId, next)
        .then(() => setEditing(false))
        .catch((e: unknown) => setEditError(describeError(e)))
        .finally(() => setPending(false))
    }
    // 正文与图片**各自独立**存在：只有图片的消息（后端允许「空正文 + 有图」）正文是空串，
    // 旧实现无条件渲染 `<div class="f-msg__body"></div>`，于是那条消息在屏幕上是个空气泡
    // ——操作者把它描述成「卡住」（2026-11 实测：`.f-msg--user` 里 `textContent` 为空、零个 `img`）。
    const text = row.msg.content ?? ''
    if (editing) {
      return (
        <div className="f-msg f-msg--editing">
          <textarea
            className="u-input f-msg__edit"
            value={draft}
            autoFocus
            rows={Math.min(10, Math.max(2, draft.split('\n').length))}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (isImeComposing(e)) return
              if (e.key === 'Escape') {
                e.preventDefault()
                setEditing(false)
                return
              }
              // Ctrl+Enter 提交：与输入区「运行中补入」同一手势，避免与换行冲突。
              if (e.key === 'Enter' && e.ctrlKey) {
                e.preventDefault()
                commit()
              }
            }}
          />
          <div className="f-msg__edit-actions">
            <Button size="sm" tone="primary" disabled={!draft.trim() || pending} onClick={commit}>
              {pending ? '提交中…' : '从这里重发'}
            </Button>
            <Button size="sm" tone="ghost" onClick={() => setEditing(false)}>
              取消
            </Button>
            <span className="f-msg__edit-hint">
              这条之后的历史会被删除（Ctrl+Enter 提交，Esc 取消）
            </span>
          </div>
          {editError ? <Bar tone="err">{editError}</Bar> : null}
        </div>
      )
    }
    return (
      <div className="f-msg f-msg--user">
        {text ? <div className="f-msg__body">{text}</div> : null}
        <MessageImages raw={row.msg.images} />
        <div className="f-msg__meta">
          <Button
            size="sm"
            tone="ghost"
            title="改写这条消息并从这一点重新开始（之后的历史会被删除）"
            onClick={() => {
              setDraft(text)
              setEditError(null)
              setEditing(true)
            }}
          >
            编辑
          </Button>
        </div>
      </div>
    )
  }
  if (row.kind === 'inserted') {
    // 运行中插入：与普通提问只差一条边 + 一个徽标。不写成「待生效」——
    // 能走到这里就说明模型已经看到了它（它是 DB 里 kind='input' 的真实消息）。
    //
    // **必须给一个稳定的 DOM id**：这条消息落位在「上一轮输出之后」那条缝里，
    // 而用户此刻盯着页面底部，它往往在视口上方几十条（实测 57/40/35 条）。
    // `Thread` 的插入提示要能把它滚进视野，靠的就是这个 id。
    const text = row.msg.content ?? ''
    return (
      <div className="f-msg f-msg--inserted" id={insertedDomId(row.msg.id)}>
        {text ? <div className="f-msg__body">{text}</div> : null}
        {/* 插入的图同样是「用户发出去的东西」：旧实现连这里也只有正文，
            纯图片插入在历史里就是一条只剩徽标的空行。 */}
        <MessageImages raw={row.msg.images} />
        <div className="f-msg__meta">
          <Badge tone="dim">↩ 任务执行中插入</Badge>
        </div>
      </div>
    )
  }
  if (row.kind === 'checkpoint') {
    // 压缩检查点：被折叠的那段历史只剩这一条。**必须**画出来——否则压缩对用户
    // 就是「消息凭空消失」（成因见 `CheckpointCard` 文件头）。
    //
    // `messageId` 给的是一个稳定 DOM 锛点：这张卡落在被折叠区间的**起点**
    // （后端 `surface_seq = MIN - 0.5`，即对话流最上面），而用户盯着底部。
    // `Thread` 的「已折叠 N 条」提示条靠它把卡滚进视野。
    return <CheckpointCard info={row.summary} messageId={row.msg.id} />
  }
  if (row.kind === 'notice') {
    // 上下文注入（⟦ctx⟧ ## 可用技能…）动辄几十行：默认折叠成一行，点开才看全文。
    // 展开渲染会把整段历史推走，用户滚到"最新"却看到一屏技能清单（截图实测）。
    const text = row.msg.content ?? ''
    // 标签必须按 **kind** 分流，不能只按正文前缀猜：
    //
    // 旧实现是二元判据（`startsWith('⟦ctx⟧') ? '工作区上下文' : '后台回注'`），于是任何
    // 新增的 notice kind 都会被标成「后台回注」——用户会以为跨会话消息是自己某个后台任务的结果。
    // 正文前缀只能当**兵底**（旧库里没有 kind 的上下文段）。
    //
    const label =
      row.msg.kind === 'goal_continuation'
        ? '目标续跑'
        : row.msg.kind === 'goal_objective'
          ? '目标更新'
          : row.msg.kind === 'goal_resumed'
            ? '目标恢复'
            : row.msg.kind === 'goal_notice'
              ? '目标提示'
          : row.msg.kind === 'background_task'
            ? '后台回注'
            : row.msg.kind === 'subagent_result'
              ? '子代理交付'
              : text.startsWith('⟦ctx⟧')
                ? '工作区上下文'
                : '后台回注'
    const firstLine = text.split('\n').find((l) => l.trim()) ?? '（空上下文）'
    return (
      <details className="f-msg f-msg--notice f-notice-fold">
        <summary>
          <span className="f-notice-fold__label">{label}</span>
          {firstLine.replace('⟦ctx⟧', '').trim().slice(0, 80)}
        </summary>
        <div className="f-msg__body f-notice-fold__body">{text}</div>
      </details>
    )
  }
  if (row.kind === 'assistant') {
    return (
      <AssistantText
        text={row.msg.content ?? ''}
        reasoning={row.msg.reasoning ?? null}
      />
    )
  }
  return (
    <ToolRow
      name={row.name}
      view={row.view}
      args={row.args}
      result={row.result}
      running={row.result === undefined}
      // 历史路径不传 `elapsedMs`：`messages` 表没有耗时列，`Row` 上也就没有这个字段。
      callId={row.callId}
      // 历史路径**不传 runId**（已结束的 run 里的提问无法再作答，后端注册表
      // 条目只在工具调用期间存在，渲染可点按钮只会让用户拿到 409）。
      // 但**已作答**的那些仍要显示只读摘要 —— 否则用户回看时看不到
      // 「模型当时问了我什么、我答了什么」（本轮实测踩到：只传 callId
      // 会让整张卡消失，历史里只剩一行裸 tool 行）。
      answeredOnly={row.result !== undefined}
      sessionId={sessionId}
    />
  )
}

/**
 * 思考过程折叠块（流式期与历史重建**共用同一份实现**）。
 *
 * 为什么必须共用：流式期由 `LiveBlock` 渲染、刷新后由 `AssistantText` 渲染，
 * 两处各写一份时必然会漂移——而漂移的第一后果就是「刷新后样子不一样」，
 * 用户会以为内容丢了。这里把标题、折叠语义、转义方式定死在一处。
 *
 * 用 `<pre>` 而不是 Markdown：思考是模型的原始草稿，转成 Markdown 会把
 * `**` `#` 之类当成格式吃掉，反而看不出它本来写了什么。
 */
function ReasoningBlock({ text, elapsedMs }: { text: string; elapsedMs?: number }) {
  if (!text.trim()) return null
  return (
    <details className="f-reasoning">
      <summary>
        思考过程{elapsedMs ? ` · ${Math.round(elapsedMs / 100) / 10}s` : ''}
      </summary>
      <pre>{text}</pre>
    </details>
  )
}

function AssistantText({
  text,
  reasoning,
}: {
  text: string
  reasoning: string | null
}) {
  const html = useMemo(() => renderMarkdown(text), [text])
  // 没有正文就不渲染 `.f-msg__body`：一个空的 markdown 容器在界面上是一条空白行
  // （实测一个 40 轮的会话有 108 个空 body 框）。只有思考的轮次由 `ReasoningBlock` 表达。
  const hasText = text.trim().length > 0
  // **正文不折叠**（2026-11 操作者要求）：模型写出来的过程就是内容，收成一行会让
  // 「输出了一大段最后变成一小点」。结论在 `finish_task` 的工具卡里，那一块另有渲染器。
  return (
    <div className="f-msg f-msg--ai">
      <ReasoningBlock text={reasoning ?? ''} />
      {hasText ? (
        <div className="f-msg__body f-md" dangerouslySetInnerHTML={{ __html: html }} />
      ) : null}
    </div>
  )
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

/**
 * 把连续的工具行归拢成组（`tool: true` = 这一组要包进 `.f-thread__tools`）。
 *
 * 非工具行各自成组（`tool: false`），顺序原样保留——分组**不改变行的先后**，
 * 只把相邻的工具行包进同一个容器（“连续 tool 归为一组”是并行工具调用的分组头，
 * 打散它会让同一次并行调用看起来像先后发生的两轮）。
 */
function groupToolRows<T extends { kind: string }>(
  rows: T[],
  isTool: (r: T) => boolean = (r) => r.kind === 'tool',
): Array<{ tool: boolean; items: T[] }> {
  const out: Array<{ tool: boolean; items: T[] }> = []
  for (const r of rows) {
    const tool = isTool(r)
    const last = out[out.length - 1]
    if (tool && last?.tool) last.items.push(r)
    else out.push({ tool, items: [r] })
  }
  return out
}

/** `LiveView` 的分组入口：只是把 `kind === 'tool'` 这个判据固定下来（同一处实现）。 */
function groupLiveBlocks(blocks: Block[]): Array<{ tool: boolean; items: Block[] }> {
  return groupToolRows(blocks, (b) => b.kind === 'tool')
}

type ThreadToolRow = Extract<ThreadRow, { kind: 'tool' }>
type LiveToolBlock = Extract<Block, { kind: 'tool' }>

function isToolRow(r: ThreadRow): r is ThreadToolRow {
  return r.kind === 'tool'
}

function isToolBlock(b: Block): b is LiveToolBlock {
  return b.kind === 'tool'
}

/**
 * 历史行的折叠事实。
 *
 * `running` 只能由「有没有结果」推：`messages` 表没有状态列，而历史里的调用**本来就
 * 已经结束**——没有结果行的那条是被中断的，把它当「还在跑」正好让它不进折叠组
 * （不确定的东西不折）。
 */
function probeOfRow(r: ThreadToolRow): ToolProbe {
  return { view: r.view, args: r.args, result: r.result, running: r.result === undefined }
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

/**
 * 历史侧的工具段：一个 `.f-thread__tools` 容器 = 一串**连续**的工具行。
 *
 * 容器内再切「连续的只读调用」折成一行（`splitReadOnlyRuns`）：段是结构、折是策略，
 * 段内的写工具 / 命令始终逐条显示。
 */
function HistoryTools({ items, sessionId }: { items: ThreadToolRow[]; sessionId: string }) {
  return (
    <div className="f-thread__tools">
      {splitReadOnlyRuns(items).map((part) =>
        part.readonly ? (
          <ReadOnlyRun
            key={`ro-${part.items[0]!.key}`}
            items={part.items}
            keyOf={(r) => r.key}
            probe={probeOfRow}
            renderItem={(r) => <RowView row={r} sessionId={sessionId} />}
          />
        ) : (
          <Fragment key={`rest-${part.items[0]!.key}`}>
            {part.items.map((r) => (
              <RowView key={r.key} row={r} sessionId={sessionId} />
            ))}
          </Fragment>
        ),
      )}
    </div>
  )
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
