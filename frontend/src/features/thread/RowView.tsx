import { Fragment, useMemo, useState } from 'react'
import type { ReactNode } from 'react'

import { isImeComposing } from '@/text/keyboard'
import { renderMarkdown } from '@/text/markdown'
import { CheckpointCard } from '@/features/thread/CheckpointCard'
import { MessageImages } from '@/features/thread/MessageImages'
import { ReadOnlyRun } from '@/features/thread/ReadOnlyRun'
import { ToolRow } from '@/features/thread/ToolRow'
import { splitReadOnlyRuns, type ToolProbe } from '@/features/thread/toolGroup'
import type { Row as ThreadRow } from '@/features/thread/cut'
import { insertedDomId } from '@/features/thread/insertedLanding'
import { describeError, useRewindAndSend } from '@/live/finalize'
import { Badge, Bar, Button } from '@/ui'

/**
 * **历史行的唯一渲染实现**（`Thread` 与检查点卡的「加载更早的消息」共用）。
 *
 * 为什么从 `Thread.tsx` 里搬出来：压缩之后，被折叠的那批行在对话流里看不见，
 * 检查点卡上写着「原文仍在库中，可恢复」，但界面上**没有任何入口**能看见它们
 * （2026-12 操作者报「这个压缩后消息完全看不到了」）。补入口就要把同一批行
 * 再渲染一遍，而「再写一份渲染器」正是本仓反复记过的缺陷形态
 * （流式期与 F5 后长得不一样、用户以为刷新把内容弄丢了）。
 *
 * 搬出来时**语义一行未改**，只把 `RowView` 与它依赖的工具段分组一起挪到本文件，
 * 让两个调用点走同一份代码。模块依赖是单向的：
 * `RowView → {CheckpointCard, FoldedRange}`，`FoldedRange` **不** import `RowView`
 * （它接收 `renderRow` 回调），因此没有模块环。
 */

/**
 * 一组历史行。**工具行连续时会归拢进同一个 `.f-thread__tools` 密集列表**。
 *
 * 为什么要分组（2026-11 版式）：工具行是一条条带分隔线的表格行，归拢后
 * 「这一轮做了哪些事」读起来是一列记录；若仍按 `.f-thread__scroll` 的 `gap`
 * 一行一空，就变成十几个互不相干的碎片（而且那个 `gap` 会把本该连续的
 * 1px 分隔线拉开成空隙）。
 *
 * 为什么在渲染层分组而不是在 `cut()` 里建块：`cut()` 的产物被大量用例与
 * `insertedLanding` / `stick` 的逻辑依赖，改它的形状会把不相关的路径一起带动；
 * 而「哪些行是工具行」只影响排版。
 *
 * **也只在这里折叠只读调用**（`ReadOnlyRun` + `splitReadOnlyRuns`）：折叠是
 * 读时投影，不增删条目（`I6`），历史与被折叠区间两条路径都走同一套判据，
 * 因此 F5 前后、展开前后长得一致。
 */
export function RowList({
  rows,
  sessionId,
  ckpt,
  liveCalls,
  runActive,
}: {
  rows: ThreadRow[]
  sessionId: string
  /**
   * 此刻 live 层**还在等结果**的 call id 集合（“调用已发出、结果还没到”）。
   *
   * 缺省（空集）= live 层没有 info：历史里没结果的行**不一定是**被中断的。
   * 为何要它：`messages` 表里只有「结果行存在与否」，没有状态列——
   * 「没有结果」既可能是“此刻在跑”，也可能是“跑了一半就没了”。
   */
  liveCalls?: ReadonlySet<string>
  /**
   * 本会话此刻还有活跃 run。
   *
   * 为何与 `liveCalls` 并存（2026-12 审查 P3）：活跃 run 超过 `ACTIVE_RUN_EVENT_CAP`
   * 后服务端会裁掉旧的 `block_start`/`block_done`（有界性要求），于是重连重放拿不到
   * 那些块 → `liveCalls` 里没有它们 → 一个**真正在跑**的调用在历史里被标成「已中断」。
   * 多一个信号不靠猜：「还有 run 在跑」时，无结果的行宁可显示「进行中」。
   */
  runActive?: boolean
  /**
   * 检查点卡的渲染覆盖（可选）。
   *
   * `Thread` 用它把「哪些批次已加载 / 加载按钮该显示什么」接进卡片；
   * 不传时退化成一张只有摘要的卡（历史里那些没有任何加载能力的调用点）。
   */
  ckpt?: (row: CheckpointRow) => ReactNode
}) {
  /**
   * 每轮（两次用户发言之间）的工具调用总数。
   *
   * 用途只有一个：在轮首画一行「本轮 N 次调用」的摘要。参考稿的轮首有
   * 「已完成 1m15s」那一行，它是整轮活动的温度计；我们手里**没有**可信的耗时
   * （`messages` 表只有 `created_at`，而工具调用的时间戳散在多行里，
   * 算出来的是「最后一行到第一行」的跨度，不是执行时长），所以只报**能数准的**：
   * 调用条数。宁可少报一项，不编一个假时长。
   */
  const groups = groupToolRows(rows)
  const turnCalls = groups.map((g, i) => {
    if (g.tool) return 0
    const kind = g.items[0]!.kind
    if (!TURN_START.has(kind)) return 0
    let n = 0
    for (let j = i + 1; j < groups.length; j++) {
      const gj = groups[j]!
      if (!gj.tool && TURN_START.has(gj.items[0]!.kind)) break
      if (gj.tool) n += gj.items.length
    }
    return n
  })

  return (
    <>
      {(() => {
        /*
         * 每轮只画一次「头像 + 名字」+ 一行调用数摘要（参考稿的口径）。
         *
         * 一轮里模型会写多条 assistant 消息（每次工具调用前后各一段），逐条挂头会让
         * 屏幕上出现「C coder」叠七八行；只在**这一轮的第一条**挂，头就变成了
         * 「这一轮从这里开始」的锚点。判据只看前一条的 kind。
         */
        let lastKind: string | undefined
        return groups.map((g, i) => {
          const first = g.items[0]!
          const turnHead = !g.tool && TURN_START.has(first.kind)
          const head =
            !g.tool && first.kind === 'assistant' && lastKind !== 'assistant' && lastKind !== 'tool'
          lastKind = g.items[g.items.length - 1]!.kind
          return (
            <Fragment key={g.tool ? `tools-${first.key}` : first.key}>
              {turnHead && turnCalls[i]! > 0 ? (
                <div className="f-turn__bar" aria-hidden="true">
                  <span className="f-turn__count">{turnCalls[i]} 次调用</span>
                </div>
              ) : null}
              {g.tool ? (
                <HistoryTools
                  items={g.items.filter(isToolRow)}
                  sessionId={sessionId}
                  liveCalls={liveCalls}
                  runActive={runActive}
                />
              ) : (
                <RowView
                  row={first}
                  sessionId={sessionId}
                  ckpt={ckpt}
                  liveCalls={liveCalls}
                  runActive={runActive}
                  head={head}
                />
              )}
            </Fragment>
          )
        })
      })()}
    </>
  )
}

/** 哪些行算「一轮的开始」（用户发言 / 运行中插入 / 回注 / 检查点）。 */
const TURN_START = new Set(['user', 'inserted', 'notice', 'checkpoint'])

/**
 * 把连续的工具行归拢成组（`tool: true` = 这一组要包进 `.f-thread__tools`）。
 *
 * 非工具行各自成组（`tool: false`），顺序原样保留——分组**不改变行的先后**，
 * 只把相邻的工具行包进同一个容器（“连续 tool 归为一组”是并行工具调用的分组头，
 * 打散它会让同一次并行调用看起来像先后发生的两轮）。
 */
export function groupToolRows<T extends { kind: string }>(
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

type ThreadToolRow = Extract<ThreadRow, { kind: 'tool' }>
export type CheckpointRow = Extract<ThreadRow, { kind: 'checkpoint' }>

function isToolRow(r: ThreadRow): r is ThreadToolRow {
  return r.kind === 'tool'
}

export function RowView({
  row,
  sessionId,
  ckpt,
  liveCalls,
  runActive,
  head,
}: {
  row: ThreadRow
  sessionId: string
  /** 检查点卡的渲染覆盖（见 `RowList`）。 */
  ckpt?: (row: CheckpointRow) => ReactNode
  /** 此刻仍在等结果的 call id（见 `RowList`）。 */
  liveCalls?: ReadonlySet<string>
  /** 本会话此刻还有活跃 run（见 `RowList`）。 */
  runActive?: boolean
  /** 本条是这一轮的第一条 assistant（要画头像 + 名字）。判据在 `RowList`。 */
  head?: boolean
}) {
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
    // 「加载更早的消息」的取数与合并都在 `Thread`（唯一知道哪些批次已加载的地方），
    // 这里只把渲染权交出去。卡片自己持有加载态会让 `RowView → 卡片 → 取数 → RowView`
    // 成模块环；而加载出来的行要由 `RowView` 递归渲染，所以只能是"外部给渲染器"。
    return ckpt ? ckpt(row) : <CheckpointCard info={row.summary} messageId={row.msg.id} />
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
        head={head ?? false}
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
      // 没有结果行，且**当前没有任何 run 在等这个 call** → 这次调用不可能再有结果了。
      //
      // 两个判据必须分开看：把「没有结果」一律当进行中，会让被中断的调用**永久**
      // 显示「进行中」（刷新多少次都一样，因为库里的形态就是“只有调用、没有结果”）；
      // 把「没有结果」一律当已中断，则在刚发出、结果还没落库的那一瞬误报——
      // 所以判据取 live 层**此刻真的在等**的集合。它随 SSE 到货/结束自动纠正。
      noResult={
        row.result === undefined &&
        !(liveCalls?.has(row.callId) ?? false) &&
        // 还有 run 在跑时**不报已中断**（2026-12 审查 P3）：活跃 run 超过事件窗口后，
        // 服务端会裁掉旧的 `block_start`/`block_done`（有界性要求），重连重放拿不到
        // 那些块 → `liveCalls` 里没有它 → 一个真正在跑的调用会被标成「已中断」。
        // 多这个信号不靠猜：它来自服务端（`sessions[].active_run`）。
        !runActive
      }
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
 * `** ` `#` 之类当成格式吃掉，反而看不出它本来写了什么。
 */
export function ReasoningBlock({ text, elapsedMs }: { text: string; elapsedMs?: number }) {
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
  head = false,
}: {
  text: string
  reasoning: string | null
  /** 这一轮的第一条：画头像 + 名字（见 `RowList` 的判据）。 */
  head?: boolean
}) {
  const html = useMemo(() => renderMarkdown(text), [text])
  // 没有正文就不渲染 `.f-msg__body`：一个空的 markdown 容器在界面上是一条空白行
  // （实测一个 40 轮的会话有 108 个空 body 框）。只有思考的轮次由 `ReasoningBlock` 表达。
  const hasText = text.trim().length > 0
  // **正文不折叠**（2026-11 操作者要求）：模型写出来的过程就是内容，收成一行会让
  // 「输出了一大段最后变成一小点」。结论在 `finish_task` 的工具卡里，那一块另有渲染器。
  return (
    <div className="f-msg f-msg--ai">
      {/* 模型名字行：参考稿每条回答上面的「头像 + 名字」。只在轮首出现一次。 */}
      {head ? (
        <div className="f-msg__head">
          <span className="f-msg__avatar" aria-hidden="true">
            C
          </span>
          <span className="f-msg__name">coder</span>
        </div>
      ) : null}
      <ReasoningBlock text={reasoning ?? ''} />
      {hasText ? (
        <div className="f-msg__body f-md" dangerouslySetInnerHTML={{ __html: html }} />
      ) : null}
    </div>
  )
}

/**
 * 历史行的折叠事实。
 *
 * `running` 只能由「有没有结果」推：`messages` 表没有状态列，而历史里的调用**本来就
 * 已经结束**——没有结果行的那条是被中断的，把它当「还在跑」正好让它不进折叠组
 * （不确定的东西不折）。
 */
function probeOfRow(
  r: ThreadToolRow,
  liveCalls?: ReadonlySet<string>,
  runActive?: boolean,
): ToolProbe {
  // **「没有结果」不等于「正在跑」**：历史里没有结果行的调用是被中断的（`messages` 表
  // 没有状态列），只有 `liveCalls` 说它此刻真的还在等——**或者本会话还有 run 在跑**
  // （事件裁剪后 `liveCalls` 可能漏掉它）——才算 running。
  // 不分这两件事时，一段几天前被中断的只读调用在组头上永久写着「进行中」——
  // 刷新多少次都一样（2026-12 审查 P2）。判据与 `RowView` 的 `noResult` 同源。
  return {
    view: r.view,
    args: r.args,
    result: r.result,
    running: r.result === undefined && ((liveCalls?.has(r.callId) ?? false) || !!runActive),
  }
}

/**
 * 历史侧的工具段：一个 `.f-thread__tools` 容器 = 一串**连续**的工具行。
 *
 * 容器内再切「连续的只读调用」折成一行（`splitReadOnlyRuns`）：段是结构、折是策略，
 * 段内的写工具 / 命令始终逐条显示。
 */
function HistoryTools({
  items,
  sessionId,
  liveCalls,
  runActive,
}: {
  items: ThreadToolRow[]
  sessionId: string
  liveCalls?: ReadonlySet<string>
  /** 本会话此刻还有活跃 run（见 `RowList`）。 */
  runActive?: boolean
}) {
  return (
    <div className="f-thread__tools">
      {splitReadOnlyRuns(items).map((part) =>
        part.readonly ? (
          <ReadOnlyRun
            key={`ro-${part.items[0]!.key}`}
            items={part.items}
            keyOf={(r) => r.key}
            probe={(r) => probeOfRow(r, liveCalls, runActive)}
            renderItem={(r) => <RowView row={r} sessionId={sessionId} liveCalls={liveCalls} runActive={runActive} />}
          />
        ) : (
          <Fragment key={`rest-${part.items[0]!.key}`}>
            {part.items.map((r) => (
              <RowView key={r.key} row={r} sessionId={sessionId} liveCalls={liveCalls} runActive={runActive} />
            ))}
          </Fragment>
        ),
      )}
    </div>
  )
}

