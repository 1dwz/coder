import { useState, type ReactNode } from 'react'

import { Badge, Box, Row } from '@/ui'
import { fmtMs } from '@/text/format'
import { renderMarkdown } from '@/text/markdown'

import { FilePeek, type PeekTarget } from './FilePeek'

/**
 * 结论卡：`finish_task` 的**唯一**交付结论（v4 DSL：`{status, blocks[]}`）。
 *
 * 协议只有一种形状：`status` 与 `blocks` 都在**外层**。没有 summary（2026-11 删除），
 * 也没有 `report` 包装层；第一块就是用户读到的开头。
 * 每块 `t` 是渲染器名。九种块住在本文件末尾的 `BLOCK_RENDERERS` 注册表里——
 * **加一种块只改那里与后端 `finish::BLOCK_TYPES` 两处**
 * （`finishBlockContract.test.mjs` 有一条跨语言守卫比对两侧清单，漏改即红）。
 *
 * **只做一种形状，不做旧格式兼容**（2026-10-28 决定）：`blocks` 必须是数组。
 * v1（HTML 串）、v2（`sections`）、v3（`{summary, status, report:{blocks}}`）都只属于
 * 历史形状，没有专门渲染路径，也不迁移线上 `messages.tool_result`（改写风险高于收益）。
 * 旧卡今天仍能显示：**块列表取哪个键**由 `blocksOf` 一处兜底（v3 的 `report.blocks`），
 * 其余（v1/v2）显示标题栏与「没有分块内容」，不会整张消失。
 *
 * **v3 卡还带一份 `summary`**（当时的一句话结论）。块列表本身通常只有分组标题
 * （「做了什么」「验证」），把结论说出来的那句在 `summary` 里——所以历史卡额外渲染
 * `legacySummaryOf`（v3 且无外层 `blocks` 时才有值）。v4 新卡永远没有它。
 *
 * 实测依据（2026-11-22 线上库存量快照）：4/4 条 `finish_task` 结果都是外层
 * `status` + 块列表（当时在 `report.blocks` 里）；v4 起块列表直接在外层 `blocks`。
 */

type FinishCheck = { label?: string; value?: string; ok?: boolean }
/** `line` 在 `path` 之后：`path:line` 是结论卡里可点的定位入口。 */
type FinishFile = { path?: string; line?: number; add?: number; del?: number }
type FinishKv = { k?: string; v?: string }

type FinishBlock = {
  t?: string
  title?: string
  v?: string
  items?: Array<string | FinishCheck | FinishFile | FinishKv>
  head?: string[]
  rows?: string[][]
  lang?: string
  tone?: string
}

/** v3 历史形状的包装层（只用于读出块列表，不渲染）。 */
type FinishReport = {
  blocks?: FinishBlock[]
}

export type FinishResult = {
  ok?: boolean
  finished?: boolean
  /** 结果形状版本（4 = 当前形状）。**只用于人读调试**：渲染判据一律看 `blocks` 在不在，不看它。 */
  v?: number
  /** `done | partial | blocked`（外层，与 blocks 平级） */
  status?: string
  blocks?: FinishBlock[]
  /** 历史形状（v3）的包装层；读块时兜底，不渲染。 */
  report?: FinishReport
  /** 历史形状（v3）的一句话结论；**只对历史卡**用 `legacySummaryOf` 取，见模块文档。 */
  summary?: string
  truncated?: boolean
  outcome?: string
  blocked_count?: number
  blocked_limit?: number
}

const STATUS_LABEL: Record<string, string> = { done: '完成', partial: '部分完成', blocked: '受阻' }
const STATUS_TONE: Record<string, 'ok' | 'warn' | 'err' | 'dim'> = {
  done: 'ok',
  partial: 'warn',
  blocked: 'err',
}

export function FinishCard({
  result,
  elapsed,
  sessionId,
}: {
  result: FinishResult
  elapsed?: number
  /** 文件预览按会话定位工作区；没有它时 `files` 只显示路径、不给可点入口。 */
  sessionId?: string
}) {
  // status 只认外层；旧形状在线上库零命中，不做内层回落。
  const status = result.status ?? (result.outcome === 'blocked' ? 'blocked' : 'done')
  const { blocks, legacySummary } = shapeOf(result)
  const [peek, setPeek] = useState<PeekTarget | null>(null)

  return (
    <Box
      tone="band"
      title={
        <Row between>
          <span className="f-finish__head">
            ▣ finish_task
            {' · '}
            {STATUS_LABEL[status] ?? status}
            {elapsed ? ` · ${fmtMs(elapsed)}` : ''}
          </span>
          <span className="f-finish__marks">
            {/*
              只对**历史卡片**有意义：2026-11 起宿主不再裁剪结论内容，新结果里没有这个键。
              库里已存的旧卡带着 `truncated:true`，那是它们被砍过的真实历史——照旧提示，
              不篡改事实。
            */}
            {result.truncated ? <Badge tone="warn">已截断</Badge> : null}
            <Badge tone={STATUS_TONE[status] ?? 'dim'}>{STATUS_LABEL[status] ?? status}</Badge>
          </span>
        </Row>
      }
    >
      <div className="f-finish">
        {legacySummary ? <p className="f-finish__headline">{legacySummary}</p> : null}
        {blocks.length ? (
          blocks.map((b, i) => (
            <Block
              key={`${b.t ?? 'b'}-${i}`}
              block={b}
              onPeek={sessionId ? (file) => setPeek({ sessionId, ...file }) : undefined}
            />
          ))
        ) : legacySummary ? null : (
          // v4 的 `blocks` 必填非空；走到这里只可能是更早的历史形状（v1/v2）或结果被截断。
          // 不编造一句「旧格式」的解释，只说这一轮没有可显示的块。
          // v3 历史卡已有 `summary` 作正文时不再补这句——那会变成「结论 + 一行‘没有内容’」。
          <p className="f-finish__headline">（本轮没有分块内容）</p>
        )}
        {result.outcome === 'blocked' && result.blocked_limit ? (
          <p className="f-finish__blocked">
            ⚠ 受阻计数 {result.blocked_count ?? 0}/{result.blocked_limit}：同一条件连续 N 轮才会终止目标
          </p>
        ) : null}
      </div>
      {/* 只在真的点开时才挂载预览：不点就不建 query、也不要求外层有 QueryClient。 */}
      {peek ? <FilePeek target={peek} onClose={() => setPeek(null)} /> : null}
    </Box>
  )
}

/**
 * 解出「这张卡是什么形状」：块列表 + 历史卡的一句话结论。**唯一判据**。
 *
 * 之前这份判断写了两遍（`blocksOf` 判一次 `Array.isArray(blocks)`、`legacySummaryOf`
 * 再判一次），组件里又用 `blocks.length ? … : legacySummary ? …` 判第三次：同一张卡
 * 被三个地方各判一次形状，加一种形状就要改三处，漏一处就会「块显示了、句子也显示了」。
 *
 * 两条分支的含义：
 * - 外层 `blocks` 是数组 → v4 卡，`legacySummary` 恒为空串。这样即使某条历史行里
 *   残留了 `summary` 键，也不会在 v4 卡上冒出一段不该有的文字；
 * - 否则是 v3 历史卡：块在 `report.blocks` 里，结论那句话在 `summary` 里。
 */
export function shapeOf(result: FinishResult): {
  blocks: FinishBlock[]
  legacySummary: string
} {
  if (Array.isArray(result.blocks)) return { blocks: result.blocks, legacySummary: '' }
  const s = typeof result.summary === 'string' ? result.summary.trim() : ''
  return { blocks: result.report?.blocks ?? [], legacySummary: s }
}

/**
 * 从结果里读块列表：v4 在 `result.blocks`，v3 历史形状在 `result.report.blocks`。
 *
 * 读侧兼容的目的只有一个——**历史卡片仍能显示它的块**。写入侧只产出 v4（`finish.rs`）。
 */
export function blocksOf(result: FinishResult): FinishBlock[] {
  return shapeOf(result).blocks
}

/**
 * v3 历史卡的一句话结论；v4 新卡**永远**返回空串（判据见 [`shapeOf`]）。
 *
 * 为什么需要（2026-11 删 summary 时漏掉的一处）：v3 卡的结构是
 * `{summary, status, report:{blocks}}`，`summary` 是「结论」，`blocks` 往往只有
 * 「做了什么 / 验证」这类**分组标题**。删 summary 后若只渲染 blocks，历史卡就只剩
 * 一堆小标题、看不到结论——用户回看时读到的是一张「什么都没说」的卡。
 */
export function legacySummaryOf(result: FinishResult): string {
  return shapeOf(result).legacySummary
}

/**
 * 单块分派。**未知 `t` 不丢**：降级成「标题 + 原样文本」，并标一个 `未识别` 徽标。
 *
 * 为什么必须降级而不是跳过：跳过是静默的——模型写了 `{t:"chart"}`，界面上什么都不出现，
 * 用户以为它没交付。而后端已把未知 `t` 放行（不让模型为猜枚举反复重试），所以渲染侧
 * 是唯一能兜住的地方。
 */
function Block({
  block,
  onPeek,
}: {
  block: FinishBlock
  onPeek?: (file: { path: string; line?: number }) => void
}) {
  const renderer = BLOCK_RENDERERS[block.t ?? '']
  if (!renderer) return <UnknownBlock block={block} />
  return <>{renderer(block, { onPeek })}</>
}

type BlockCtx = { onPeek?: (file: { path: string; line?: number }) => void }

/**
 * 块标题栏：标题 + 右侧徽标 / 汇总读数。
 *
 * 为什么标题栏要能承载「汇总」（`+182 −45`）：结论卡里最占地方的是 `files` 块，
 * 一个真实的交付可能列 20 个文件（2026-11 操作者截图里它占了大半屏）。折叠它
 * 之后，用户需要**在不展开的情况下**读到「改了多少」，否则默认收起等于隐藏信息。
 *
 * `tone` 决定标题的视觉层级（**不是**装饰）：
 * - `tag`（缺省）：短语式标签（「做了什么」「验证」），小号大写 + 字距—— 它是抽屉的名字，不是内容。
 * - `heading`：**正文的小节标题**（`md` 块的 `title`，模型写的是「三、一个关键的
 *   踩坑…」）。用标签样式渲染它会把一句人话压成 11px 大写小字，
 *   而它本来该是这份报告里最醒目的一行之一。
 */
function Sec({
  block,
  summary,
  children,
  tone = 'tag',
}: {
  block: FinishBlock
  summary?: ReactNode
  children: ReactNode
  tone?: 'tag' | 'heading'
}) {
  return (
    <section className="f-finish__sec">
      {block.title || summary ? (
        <header className={`f-finish__sec-title f-finish__sec-title--${tone}`}>
          <span className="f-finish__sec-name">{block.title}</span>
          {summary}
        </header>
      ) : null}
      {children}
    </section>
  )
}

function itemsOf(block: FinishBlock): Array<string | FinishCheck | FinishFile | FinishKv> {
  return Array.isArray(block.items) ? block.items : []
}

/**
 * 行内 Markdown（粗体 / 行内代码）：结论正文里这两样最常见，走统一的净化通路。
 *
 * 用在**所有**「一句话」位置——段落、条目、`checks` 读数、`kv` 的值、表格单元格。
 * 早先只有 list 条目走它，于是模型在 `kv` 里写的 `**已验证**` 会原样露出星号，
 * 表格里的 `\`code\`` 露反引号：同一份报告里一半渲染、一半不渲染，看着像坏了。
 */
function Inline({ text }: { text: string }) {
  return <span className="f-finish__inline" dangerouslySetInnerHTML={{ __html: renderInline(text) }} />
}

/**
 * 块级 Markdown（`note` 用）。
 *
 * 为什么 note 不能只走 `Inline`：操作者截图里那张黄色警示卡是**一坨长文字**，
 * 里面本来就有列表与分段（模型写的是 Markdown），而 `Inline` 会把所有块级语法
 * 压成一段——列表的 `-` 原样露出来、段落之间没有间距，于是「信息负荷过重」。
 * 这里走完整的 `renderMarkdown`（与 `md` 块同一条 `marked + DOMPurify` 通路），
 * 由 `.f-finish__note .f-md` 承担排版。
 */
function Markdown({ text }: { text: string }) {
  return <div className="f-md" dangerouslySetInnerHTML={{ __html: renderMarkdown(text) }} />
}

function renderInline(text: string): string {
  // 复用全站唯一那条 `marked + DOMPurify` 通路；它只会产出段落/强调/代码这类标签，
  // 且 `FORBID_TAGS` 已挡掉 style/script/iframe。这里再掐掉外层 `<p>`，让行内内容
  // 能嵌在 `<li>` / `<td>` / `<dd>` 里（块级元素塞进 li 是非法嵌套，浏览器会自作主张重排）。
  const html = renderMarkdown(text)
  const m = /^\s*<p>([\s\S]*)<\/p>\s*$/.exec(html)
  // `m[1]` 在 `noUncheckedIndexedAccess` 下是 `string | undefined`：正则里明明有捕获组，
  // 但类型系统不知道。给个显式回落（空组 → 原文），而不是用 `!` 赌它非空。
  return m ? (m[1] ?? html) : html
}

/** `path:line` 的可点入口（没有会话 id 时退化成纯文本，不做一个点不动的按钮）。 */
function FilePath({
  file,
  onPeek,
}: {
  file: FinishFile
  onPeek?: (f: { path: string; line?: number }) => void
}) {
  const path = file.path ?? ''
  const line = typeof file.line === 'number' && file.line > 0 ? file.line : undefined
  const label = line === undefined ? path : `${path}:${line}`
  if (!path) return null
  if (!onPeek) return <code className="f-finish__filepath">{label}</code>
  return (
    <button
      type="button"
      className="f-finish__filepath f-finish__filepath--link"
      title={`预览 ${label}`}
      onClick={() => onPeek({ path, line })}
    >
      {label}
    </button>
  )
}

/**
 * 九种块的渲染器。
 *
 * 键必须与后端 `finish::BLOCK_TYPES` 逐字一致（`finishBlockContract.test.mjs` 解析源码比对）。
 */
const BLOCK_RENDERERS: Record<string, (b: FinishBlock, ctx: BlockCtx) => ReactNode> = {
  text: (b) => <p className="f-finish__text">{b.v ? <Inline text={b.v} /> : null}</p>,

  list: (b) => (
    <Sec block={b}>
      <ul className="f-finish__items">
        {itemsOf(b).map((it, i) => (
          <li key={i}>{typeof it === 'string' ? <Inline text={it} /> : <Inline text={itemText(it)} />}</li>
        ))}
      </ul>
    </Sec>
  ),

  checks: (b) => (
    <Sec block={b}>
      <ul className="f-finish__items">
        {itemsOf(b).map((it, i) => {
          const c = typeof it === 'string' ? { label: it } : (it as FinishCheck)
          const mark = c.ok === true ? '✓' : c.ok === false ? '✗' : '·'
          return (
            <li
              key={i}
              className={c.ok === false ? 'f-finish__bad' : c.ok === true ? 'f-finish__good' : undefined}
            >
              <span className="f-finish__mark">{mark}</span>
              {c.label ? <span className="f-finish__label">{c.label}</span> : null}
              {c.value ? (
                <span className="f-finish__value">
                  <Inline text={c.value} />
                </span>
              ) : null}
            </li>
          )
        })}
      </ul>
    </Sec>
  ),

  /*
   * files：**可折叠 + 汇总读数 + 内部限高滚动**。
   *
   * 为什么必须折叠（2026-11 操作者截图）：一个真实交付列 20+ 个文件，每个一行，
   * 直接占掉大半屏，而它恰恰是「最不需要逐行读」的一块——用户要的是「改了哪些目录、
   * 加了删了多少行」。所以默认收起，标题栏给出 `20 个文件 +182 −45`。
   *
   * 标题栏的汇总**不依赖展开**：收起态也要能读到，否则折叠等于隐藏信息。
   * 超过 `FILES_PREVIEW` 个时只列前几条——详情给「展开全部」。
   *
   * `path:line` 可点（`FilePath`）：点开是这一行的预览窗口。为什么是预览而不是
   * 「在编辑器里打开」——本仓没有编辑器集成，见 `FilePeek` 的文档。
   */
  files: (b, ctx) => {
    const items = itemsOf(b).map((it) =>
      typeof it === 'string' ? { path: it } : (it as FinishFile),
    )
    const add = items.reduce((n, f) => n + (typeof f.add === 'number' ? f.add : 0), 0)
    const del = items.reduce((n, f) => n + (typeof f.del === 'number' ? f.del : 0), 0)
    const hasLines = items.some((f) => f.add !== undefined || f.del !== undefined)
    const title = b.title || '改动文件'
    const summary = (
      <span className="f-finish__sec-sum">
        {items.length} 个
        {hasLines ? (
          <>
            {' '}
            <span className="f-finish__add">+{add}</span>{' '}
            <span className="f-finish__del">−{del}</span>
          </>
        ) : null}
      </span>
    )
    return (
      <Sec block={{ ...b, title }} summary={summary}>
        <details className="f-finish__fold" open={items.length <= FILES_PREVIEW}>
          {/*
            `summary` 的文案随开合状态切换（CSS 两段，`display:none` 的那一半不进
            无障碍树）。**不能**按 `items.length` 写死一句：那样默认收起时写着
            「收起明细」，而用户点开后它仍写着「收起」—— 一个按钮的文字必须描述
            点下去会发生什么，否则它就是在骗人。
          */}
          <summary className="f-finish__fold-head">
            <span className="f-finish__fold-more">展开全部 {items.length} 个文件</span>
            <span className="f-finish__fold-less">收起明细</span>
          </summary>
          <ul className="f-finish__items f-finish__files">
            {items.map((f, i) => (
              <li key={i} className="f-finish__file">
                <FilePath file={f} onPeek={ctx.onPeek} />
                {f.add !== undefined ? <span className="f-finish__add"> +{f.add}</span> : null}
                {f.del !== undefined ? <span className="f-finish__del"> −{f.del}</span> : null}
              </li>
            ))}
          </ul>
        </details>
      </Sec>
    )
  },

  kv: (b) => (
    <Sec block={b}>
      <dl className="f-finish__kv">
        {itemsOf(b).map((it, i) => {
          const kv = it as FinishKv
          return (
            <div key={i} className="f-finish__kv-row">
              <dt>{kv.k}</dt>
              <dd>{kv.v ? <Inline text={kv.v} /> : null}</dd>
            </div>
          )
        })}
      </dl>
    </Sec>
  ),

  table: (b) => {
    const head = b.head ?? []
    const rows = b.rows ?? []
    if (head.length === 0 && rows.length === 0) return null
    return (
      <Sec block={b}>
        <div className="f-finish__table-wrap">
          <table className="f-finish__table">
            {head.length > 0 ? (
              <thead>
                <tr>
                  {head.map((h, i) => (
                    <th key={i}>{h}</th>
                  ))}
                </tr>
              </thead>
            ) : null}
            <tbody>
              {rows.map((row, i) => (
                <tr key={i}>
                  {row.map((c, j) => (
                    <td key={j}>
                      <Inline text={c} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Sec>
    )
  },

  code: (b) => (
    <Sec block={b}>
      <pre className="f-finish__code" data-lang={b.lang || undefined}>
        <code>{b.v ?? ''}</code>
      </pre>
    </Sec>
  ),

  /*
   * `md`：**正文，不折叠**（2026-11 操作者报「每段挂一个展开完整报告」后改）。
   *
   * 旧实现把它渲成默认收起的 `<details>`、文案写死「展开完整报告」。
   * 而模型的报告是一份连贯 Markdown —— 于是被切成几段、每段一个开关，
   * 「报告」出现三次而内容一次看不见。
   *
   * 修法是**删掉折叠本身**，不是改默认值：默认展开只是把开关初始化成打开，
   * 语义仍然是「这里有份东西被藏起来」。有 `title` 时它就是一段带小节标题的正文
   * （与 `list` / `checks` 同一种节结构），没有 `title` 时直接是正文。
   *
   * **也不换成限高内滚**：本仓既有硬结论是「结论卡正文一律不限高、不内滚」
   * （`前端窄屏布局` 记忆 + `narrowLayout.test.mjs`，反向对照做过三组）。
   * 折叠与内滚都把内容挡在二次操作后面；纵向溢出交给会话流自己滚。
   */
  md: (b) => (
    <Sec block={b} tone="heading">
      <div
        className="f-finish__md f-md"
        dangerouslySetInnerHTML={{ __html: renderMarkdown(b.v ?? '') }}
      />
    </Sec>
  ),

  note: (b) => (
    <div className={`f-finish__note f-finish__note--${b.tone ?? 'info'}`}>
      <Badge tone={NOTE_TONE[b.tone ?? 'info'] ?? 'dim'} className="f-finish__note-tag">
        {NOTE_TAG[b.tone ?? 'info'] ?? '提示'}
      </Badge>
      <div className="f-finish__note-body">
        <Markdown text={b.v ?? ''} />
      </div>
    </div>
  ),
}

/**
 * `files` 块默认展开的阈值：**不超过 8 个文件时展开，超过则默认收起**。
 *
 * 取 8 的判据：一屏（1440×900，结论卡约占一半）能完整放下 8 行文件而不触发内滚。
 * 更长的列表默认收起，标题栏给出 `N 个文件 +add −del`——这样既不会把下面的
 * 验证与警告推到视口外（那两块才是用户最该读的），也不隐藏「改了多少」这个读数。
 *
 * 无论展开与否，超长列表容器都限高并自己滚（`.f-finish__files`）：一个 60 文件的
 * 交付即使展开也不该把整张卡撑成几千像素。
 */
const FILES_PREVIEW = 8

/** `note` 的语气标签（`info` 是模型没写 tone 时的缺省）。 */
const NOTE_TAG: Record<string, string> = {
  info: '说明',
  ok: '已完成',
  warn: '注意',
  err: '问题',
}

/** 标签语气 → Badge 语气（`info` 在 Badge 里没有专门档，用 dim 而不是 ok/warn）。 */
const NOTE_TONE: Record<string, 'dim' | 'ok' | 'warn' | 'err'> = {
  info: 'dim',
  ok: 'ok',
  warn: 'warn',
  err: 'err',
}

function UnknownBlock({ block }: { block: FinishBlock }) {
  const text = block.v ?? itemsOf(block).map(itemText).filter(Boolean).join('\n')
  return (
    <Sec block={block}>
      <p className="f-finish__unknown">
        <Badge tone="warn">未识别的块 {block.t}</Badge>
        {text ? <Inline text={text} /> : null}
      </p>
    </Sec>
  )
}

/** 条目转文本：未知形状也尽量给出可读内容（对象就展开成 `键: 值`）。 */
function itemText(it: string | FinishCheck | FinishFile | FinishKv): string {
  if (typeof it === 'string') return it
  const o = it as Record<string, unknown>
  if (typeof o.path === 'string') {
    return typeof o.line === 'number' ? `${o.path}:${o.line}` : o.path
  }
  if (typeof o.k === 'string') return `${o.k}: ${o.v ?? ''}`
  if (typeof o.label === 'string') return [o.label, o.value].filter(Boolean).join(' — ')
  if (typeof o.v === 'string') return o.v
  return Object.values(o).map((v) => String(v)).join(' ')
}

