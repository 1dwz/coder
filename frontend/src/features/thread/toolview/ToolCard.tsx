import { useState } from 'react'

import type { ToolState, ToolView } from '@/features/thread/toolview/types'
import { TeamView } from '@/features/thread/toolview/TeamView'
import { CodeView, DiffView, EntriesView, KvView, MatchesView, TerminalView, TextView, TodoView } from '@/features/thread/toolview/views'

/**
 * 工具行：**折叠态是一条表格行**（`▸ 编辑 path/to.rs  3 处 +6 −4  ok`），点开展开。
 *
 * ## 版式取自 `frontend/public/preview-layout.html`（2026-11 版式预览稿）
 *
 * 折叠态是五列栅格：
 *
 * | 列 | 内容 | 宽度 |
 * |---|---|---|
 * | ① 箭头 | `▸` / `▾` | `--f-caret` |
 * | ② 短词 | 图标 + 一族短词（「读取」「MCP」） | `--f-verb` |
 * | ③ 目标 | 说明（有 `info`）或 归属 + 目标 + 行范围 | `minmax(0, 1fr)` |
 * | ④ 读数 | 定长两格 | `--f-meter` |
 * | ⑤ 状态 | 胶囊 | `--f-state` |
 *
 * 三条与旧版（卡片 + 三槽读数 + 耗时列）的差别，每条都有理由：
 *
 * 1. **没有耗时列**。一次任务几十个工具调用，耗时那一列把「做了什么」压掉一大截宽度，
 *    而它几乎从不是人扫这一列时要找的东西。耗时仍在 `elapsedMs` 里（结论卡与诊断用），
 *    只是**任何位置都不在折叠行上显示**。
 * 2. **状态只有一个来源**。旧版徽标 + 读数里的「失败」是两条判断，会出现
 *    「徽标说 ok、读数说失败」；现在 `resolveState` 一处算出 `{label, tone}`，
 *    读数格只放规模类数字。
 * 3. **行与行之间是分隔线，不是空隙**。一堆 `gap` 隔开的圆角卡片读起来像十几张
 *    互不相干的卡；贴成分隔线之后，「这一轮做了哪些事」才是一列可扫的记录。
 *    归拢成 stack 由 `Thread.tsx` 负责（`.f-thread__tools`），组件只画自己那一行。
 *
 * 栅格的具体列宽与窄屏回落见 `features.css` 的 `.f-tool__head`；判据在
 * `gates/toolCardLayout.test.mjs`（反向对照：把列宽改回 `auto`、或去掉分隔线即红）。
 */
/**
 * 读数格位的下标表：**下标即列**（见 `types.ts::Stat`）。
 *
 * 为什么写死两格而不是 `view.stats.map`：后者渲染几个格子取决于这一行有几个读数，
 * 于是同一列读数起点随内容跳动（2026-11 操作者报「完全不对称」的机制）。
 * 固定两个格子 + 空串占位，列的位置就与内容无关了。CSS 侧两档宽度由
 * `--f-meter-c1/c2` 钉住，改这里要同步改 `features.css`。
 */
const STAT_SLOTS = [0, 1] as const

/**
 * 状态胶囊的唯一判据（**不是**分散在展示器与组件两处）。
 *
 * 优先级：平台给的 → 工具没跑成（`error`）→ 还在跑（`running`）→ 完成。
 * 展示器只在有更多信息时覆盖它（`mcp_reconnect` 的「已连接」、`todo_write`
 * 的「无效」），因为那些结论它才知道，而组件不该猜。
 *
 * 文案固定为三个短词：`ok` / `失败` / `进行中`。旧版用 `running` / `fail`
 * 两个英文词，与旁边的中文动词混排看着像两个系统拼起来的（预览稿统一成中文）。
 * 预览稿里的第四档「待确认」没有进来：本仓没有工具审批门，没有任何入口能产出它
 * （见 `types.ts::ToolState`）。
 */
function resolveState(o: {
  running?: boolean
  error?: boolean
  state?: ToolState
}): ToolState {
  if (o.state) return o.state
  if (o.error) return { label: '失败', tone: 'fail' }
  if (o.running) return { label: '进行中', tone: 'run' }
  return { label: 'ok', tone: 'ok' }
}

export function ToolCard({
  name,
  view,
  running,
  error,
  callId,
  sessionId,
  defaultOpen = false,
}: {
  /** 原始工具名（**机器事实**，展开体首行原样给出，不做美化）。 */
  name: string
  view: ToolView
  running?: boolean
  error?: boolean
  /** 这次工具调用的 id（展开体首行的机器事实）。 */
  callId?: string
  /**
   * 所属会话：`team_delegate_task` 的展开体据此轮询成员执行读数
   * （`GET /api/sessions/:id/agents`）。别的展示器用不到它。
   */
  sessionId?: string
  defaultOpen?: boolean
}) {
  const [open, setOpen] = useState(defaultOpen)
  const state = resolveState({ running, error, state: view.state })
  // 左侧语义条：展示器自报的档位与「工具本身失败」取较高的一档（3 最高）。
  // 取 max 而不是覆盖：一条命令非零退出（展示器给 3）与工具调用失败（组件知道）
  // 是两种不同的坏，但都该亮起来——亮成同一档是对的，谁压掉谁不是。
  const sev = Math.max(error ? 3 : 0, view.sev ?? 0)
  // 折叠行只有一格文字：有 `info` 时显示说明，否则显示目标（文件 + 行范围）。
  const headline = view.info ?? view.target

  return (
    <div
      className="f-tool"
      data-open={open ? 'true' : 'false'}
      data-tool={name}
      data-sev={sev}
      data-state={state.tone}
    >
      <button
        type="button"
        className="f-tool__head"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={
          // 说明「整行可点」与「点开有什么」：那个 ▸ 看起来像交互元素，但用户
          // 无法判断它是不是（2026-11-17 用户评审「看不清是否为交互元素」）。
          // 整行确实是按钮（`<button>`），所以 title 直接写清动作与展开后的内容。
          //
          // 有 `info` 时**命令正文只能在这里拿到**（折叠行上那一格留给说明），
          // 所以 title 必须涵盖 `info`、命令正文与机器事实工具名三样 ——
          // 拼错一处就等于把一条信息从折叠态弄丢了。
          `${open ? '折叠' : '展开'} · ${name}` +
          (view.info ? ` · ${view.info}` : '') +
          (view.info && view.target ? ` · ${view.target}` : '') +
          // 有 `info` 时 `view.target` 是空串（命令正文不占折叠行），真正的命令正文
          // 只在 `body.command` 里——所以这里把它接出来，否则折叠态把命令丢了一次。
          (view.body.kind === 'terminal' && view.body.command ? ` · ${view.body.command}` : '')
        }
      >
        <span className="f-tool__caret" aria-hidden="true" />
        <span className="f-tool__verb">
          <span className="f-tool__glyph" aria-hidden="true">
            {view.glyph}
          </span>
          {/*
            短词包一层 `.f-tool__verb-text` 而不是直接铺文本节点：单元格是**定宽**的，
            文本子必需自己带 `overflow: hidden` + 省略号，否则真出现超长词时它会**画到
            格子外面**、盖住下一列的目标名（2026-11 实测：`⇄windows-mcp` 墨迹 89px
            压进目标列 17px）。文本子的 `title` 不要加：折叠行整行已经有一个 `title`。
          */}
          <span className="f-tool__verb-text">{view.verb}</span>
        </span>
        <span
          className={`f-tool__target${view.info ? ' f-tool__target--info' : ''}`}
          // 单行 + 省略号是版式决定（一行一条记录），所以完整内容必须另有一处：
          // 折叠行的 `title` 与展开体。路径类在这里给的是**全路径**（目录 + 文件），
          // 而不是只给文件名——只给文件名等于把「不展开看不到路径」这个问题还回去。
          // 说明类（`info`）不给 `title`：它的全文就在这一格里，且整行 `title`
          // 已经写了说明 + 命令正文，重复一遍只会把浏览器提示框撞成两大块。
          title={view.info ? undefined : `${view.detail ?? ''}${view.target}${view.targetRange ?? ''}`}
        >
          {view.detail ? <span className="f-tool__dir">{view.detail}</span> : null}
          {/* 说明类没有文件名可言，用朴素 span：给它 `.f-tool__file` 的加粗会把
              一句人话读成标题（2026-11 预览稿里说明是常规字重）。 */}
          {view.info ? <span>{headline}</span> : <span className="f-tool__file">{headline}</span>}
          {view.targetRange ? <span className="f-tool__range">{view.targetRange}</span> : null}
        </span>
        {/*
          读数格位：**下标即列**（见 `types.ts::Stat`）。固定两格，缺的补空——
          补空是关键：少一个格子会让后面的槽位左移，那正是「不对称」的机制。
          包一层 `.f-tool__meter` 而不是把两格直接摆进折叠头的栅格：后者会让读数
          变成折叠头的两**列**，列数随工具变化，右侧那块就要跟着重排。
        */}
        <span className="f-tool__meter">
          {STAT_SLOTS.map((i) => {
            const s = view.stats[i]
            return (
              <span
                key={i}
                className={`f-tool__stat${s?.tone ? ` f-tool__${s.tone}` : ''}${
                  s?.role ? ` f-tool__stat--${s.role}` : ''
                }`}
              >
                {s?.text ?? ''}
              </span>
            )
          })}
        </span>
        <span className="f-tool__state">
          <span className={`f-tool__pill f-tool__pill--${state.tone}`}>{state.label}</span>
        </span>
      </button>
      {open ? (
        <div className="f-tool__body">
          {/* 机器事实：原始工具名 + 调用 id。想核对「到底调了什么」的人在这里拿到。 */}
          <div className="f-tool__raw">
            <code>{name}</code>
            {callId ? <span>call_id={callId}</span> : null}
          </div>
          <Body view={view} sessionId={sessionId} running={running} />
        </div>
      ) : null}
    </div>
  )
}

/**
 * 展开体分派。
 *
 * `matches` 从 `view` 里取搜索词——它由展示器塞进 `body`（不是重新解析一遍），
 * 保证高亮用的词与实际搜索的词**同源**。
 */
function Body({
  view,
  sessionId,
  running,
}: {
  view: ToolView
  sessionId?: string
  running?: boolean
}) {
  const b = view.body
  switch (b.kind) {
    case 'diff':
      return <DiffView rows={b.rows} anchor={b.anchor} />
    case 'code':
      return <CodeView lines={b.lines} truncated={b.truncated} />
    case 'terminal':
      return <TerminalView command={b.command} stdout={b.stdout} stderr={b.stderr} exit={b.exit} />
    case 'entries':
      return <EntriesView entries={b.entries} note={b.note} />
    case 'matches':
      return <MatchesView groups={b.groups} note={b.note} needles={needlesOf(view)} />
    case 'todos':
      return <TodoView items={b.items} completed={b.completed} total={b.total} />
    case 'team':
      return (
        <TeamView
          agents={b.agents}
          elapsedSecs={b.elapsedSecs}
          timedOut={b.timedOut}
          cancelled={b.cancelled}
          pending={b.pending}
          rejected={b.rejected}
          sessionId={sessionId}
          running={running}
        />
      )
    case 'kv':
      return <KvView items={b.items} tail={b.tail} />
    case 'text':
      return <TextView text={b.text} />
  }
}

/** 搜索词：从展示器写进 `target` 的那串 `"a" | "b"` 里取回（唯一来源，不另存一份）。 */
function needlesOf(view: ToolView): string[] {
  return [...view.target.matchAll(/"([^"]*)"/g)].map((m) => m[1]!).filter(Boolean)
}
