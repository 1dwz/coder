import { useState, type ReactNode } from 'react'

import type { ToolState, ToolView } from '@/features/thread/toolview/types'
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
 * 栅格的具体列宽与窄屏回落见 `styles/feature/thread.css` 的 `.f-tool__head`；判据在
 * `gates/toolCardLayout.test.mjs`（反向对照：把列宽改回 `auto`、或去掉分隔线即红）。
 */
/**
 * 读数格位的下标表：**下标即列**（见 `types.ts::Stat`）。
 *
 * 为什么写死两格而不是 `view.stats.map`：后者渲染几个格子取决于这一行有几个读数，
 * 于是同一列读数起点随内容跳动（2026-11 操作者报「完全不对称」的机制）。
 * 固定两个格子 + 空串占位，列的位置就与内容无关了。CSS 侧两档宽度由
 * `--f-meter-c1/c2` 钉住，改这里要同步改 `styles/feature/thread.css`。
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
  /**
   * 这次调用**不可能再有结果**了（历史里被中断：run 已结束、被用户停止、或服务重启过）。
   *
   * 必须单独一档，不能靠 `running: false` 收尾：没有 `state` / `error` 时那条路会落到
   * `ok`——把一次**根本没跑完**的调用宣告成成功，比原来的「进行中」更坏
   * （2026-12 实测：历史里被中断的工具行永久显示「进行中」，刷新多少次都一样）。
   */
  missing?: boolean
  state?: ToolState
}): ToolState {
  // **「还没回来」与「已经不可能回来」优先于展示器声明**：这两种情形下结果根本不在场，
  // 展示器只能凭缺省值（`parseEnvelope(undefined).ok = true`）自报成功，
  // 于是 `running` / `missing` 两档同时失效（2026-12 审查 P1）。
  //
  // 反过来，**有结果时展示器优先**：「`run_command` 退出 1」比笼统的「失败」信息量大得多
  //（旧实现就是为此才让 `state` 排在最前）。所以 `error` 放在 `state` **之后**：
  // 曾经把它提到最前，实测红的是 `ToolRow.toolview.test.tsx` 的「用退出码表达成败」。
  if (o.missing) return { label: '已中断', tone: 'fail' }
  if (o.running) return { label: '进行中', tone: 'run' }
  if (o.state) return o.state
  if (o.error) return { label: '失败', tone: 'fail' }
  return { label: 'ok', tone: 'ok' }
}

/**
 * 折叠行外壳：**五列栅格的唯一 DOM 实现**（`.f-tool` + `.f-tool__head` 的形状）。
 *
 * 两个调用点：单条工具行（`ToolCard`）与只读折叠组（`ReadOnlyRun`）。
 * 为什么必须共用：五列是**定宽栅格**（列宽、省略号、左侧语义条、手机端两行回落全在
 * `styles/feature/thread.css` 里按这套 class 写死）。两个组件各拼一份 DOM，就会出现「组头那行
 * 读数竖线比别人偏几像素」——而这类偏差没有任何用例会红，只有截图能看出来。
 *
 * 各格内容由调用方给（`verb` / `target` / `meter` / `state` 都是节点）：本组件负责
 * **结构与顺序**，不解析业务字段，因此两条路径不会在「怎么算」上分叉。
 */
export function ToolHead({
  open,
  onToggle,
  sev,
  tone,
  title,
  dataTool,
  group = false,
  verb,
  target,
  meter,
  state,
  children,
}: {
  open: boolean
  onToggle: () => void
  /** 左侧语义条档位（0 最低，3 最高）。 */
  sev: number
  /** 胶囊语义色（`data-state`，与胶囊 tone 同源）。 */
  tone: ToolState['tone']
  title: string
  /** 原始工具名（机器事实）。**折叠组没有它**——那一行不对应任何一次工具调用。 */
  dataTool?: string
  /**
   * 这是**聚合行**（只读折叠组），不是某一次工具调用。
   *
   * 只影响一个 class（`.f-tool--group`）：展开体里的子行靠它拿到分隔线与缩进
   * （`.f-thread__tools > .f-tool` 只匹配容器的直接子元素，盖不到嵌套行）。
   */
  group?: boolean
  verb: ReactNode
  target: ReactNode
  meter: ReactNode
  state: ReactNode
  children?: ReactNode
}) {
  return (
    <div
      className={`f-tool${group ? ' f-tool--group' : ''}`}
      data-open={open ? 'true' : 'false'}
      {...(dataTool ? { 'data-tool': dataTool } : {})}
      data-sev={sev}
      data-state={tone}
    >
      <button
        type="button"
        className="f-tool__head"
        onClick={onToggle}
        aria-expanded={open}
        title={title}
      >
        <span className="f-tool__caret" aria-hidden="true" />
        <span className="f-tool__verb">{verb}</span>
        {target}
        <span className="f-tool__meter">{meter}</span>
        <span className="f-tool__state">{state}</span>
      </button>
      {open && children ? <div className="f-tool__body">{children}</div> : null}
    </div>
  )
}

export function ToolCard({
  name,
  view,
  running,
  error,
  noResult,
  callId,
  defaultOpen = false,
}: {
  /** 原始工具名（**机器事实**，展开体首行原样给出，不做美化）。 */
  name: string
  view: ToolView
  running?: boolean
  error?: boolean
  /** 这次调用不可能再有结果（见 `resolveState` 的 `missing`）。 */
  noResult?: boolean
  /** 这次工具调用的 id（展开体首行的机器事实）。 */
  callId?: string
  defaultOpen?: boolean
}) {
  const [open, setOpen] = useState(defaultOpen)
  const state = resolveState({ running, error, missing: noResult, state: view.state })
  // 左侧语义条：展示器自报的档位与「工具本身失败」取较高的一档（3 最高）。
  // 取 max 而不是覆盖：一条命令非零退出（展示器给 3）与工具调用失败（组件知道）
  // 是两种不同的坏，但都该亮起来——亮成同一档是对的，谁压掉谁不是。
  const sev = Math.max(error ? 3 : 0, view.sev ?? 0)
  // 折叠行只有一格文字：有 `info` 时显示说明，否则显示目标（文件 + 行范围）。
  const headline = view.info ?? view.target

  return (
    <ToolHead
      open={open}
      onToggle={() => setOpen((v) => !v)}
      sev={sev}
      tone={state.tone}
      dataTool={name}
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
      verb={
        <>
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
        </>
      }
      target={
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
      }
      meter={STAT_SLOTS.map((i) => {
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
      state={<span className={`f-tool__pill f-tool__pill--${state.tone}`}>{state.label}</span>}
    >
      <>
        {/* 机器事实：原始工具名 + 调用 id。想核对「到底调了什么」的人在这里拿到。 */}
        <div className="f-tool__raw">
          <code>{name}</code>
          {callId ? <span>call_id={callId}</span> : null}
        </div>
        <Body view={view} />
      </>
    </ToolHead>
  )
}

/**
 * 展开体分派。
 *
 * `matches` 从 `view` 里取搜索词——它由展示器塞进 `body`（不是重新解析一遍），
 * 保证高亮用的词与实际搜索的词**同源**。
 */
function Body({ view }: { view: ToolView }) {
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
