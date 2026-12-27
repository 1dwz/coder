/**
 * `finish_task` 的交付卡片：把 `report-plan.ts` 归一好的块画出来。
 *
 * 只吃 `Report`，不碰原始参数——九种块各一个渲染器，未知 `t` 在归一化时已经降级成
 * `text`，所以这里没有「其他」分支。
 *
 * 漏写一档必须**编译不过**（而不是运行时画出一个没正文的块）：`tsconfig` 没开
 * `noImplicitReturns`，光靠「九档都手写了」不构成判据，所以末尾的 `assertNever` 把
 * 「所有档都覆盖」变成一次真实的类型检查。
 *
 * **`text` 与 `md` 走同一条 Markdown 管线**（`renderMarkdown`：marked + DOMPurify）。
 * 理由：模型读到的契约里 `text` 明写「支持 `行内代码` 与 **粗体**」——用纯文本渲染会把
 * 反引号和星号原样显示出来，等于契约承诺了却不兑现。两套解释器（一套 Markdown、一套
 * 自己写的行内替换）意味着两条信任边界，迟早分叉。其余七种块的字符串**一律按字面渲染**，
 * 所以「哪一块会被解释成 Markdown」是可预期的：只有 `text` / `md`。
 *
 * 不截断、不折叠：结论卡是交付物本身（见 `finish.rs` 的「不截断」段）。
 * 例外是 `files` 的「智能折叠」：变更行数 < 5 的小改动（文档、配置）默认收起，按钮可展开——
 * 折叠只影响初始可见性，原文一字不丢。
 */
import { useState } from 'react'

import { Button } from '../../components/kit'
import { renderMarkdown } from '../../text/md'
import { CodeText } from './Code'
import { foldFiles, SMALL_CHANGE_LINES, statusLabel, type BlockView, type CheckItem, type FileItem, type Report } from './report-plan'

/** 检查项的记号：通过 / 不通过 / 只报读数。 */
const CHECK_MARK = { true: '✓', false: '✗' } as const

/**
 * 穷尽检查：`block` 在这里已被窄化成 `never`，一旦 `BlockView` 多出没写 `case` 的一档，
 * 这一行就是编译错误（`tsconfig` 没有 `noImplicitReturns`，不靠它就只是「恰好写全了」）。
 */
function assertNever(block: never): never {
  throw new Error(`未处理的交付块：${JSON.stringify(block)}`)
}

function Block({ block, onPeek }: { block: BlockView; onPeek?: (path: string, line?: number) => void }) {
  return (
    <section className="report__block" data-t={block.kind}>
      {block.title ? <h4 className="report__h">{block.title}</h4> : null}
      <Body block={block} onPeek={onPeek} />
    </section>
  )
}

function Body({ block, onPeek }: { block: BlockView; onPeek?: (path: string, line?: number) => void }) {
  switch (block.kind) {
    case 'text':
      return <div className="report__text" dangerouslySetInnerHTML={{ __html: renderMarkdown(block.text) }} />
    case 'md':
      return <div className="report__md" dangerouslySetInnerHTML={{ __html: renderMarkdown(block.text) }} />
    case 'list':
      return (
        <ul className="report__list">
          {block.items.map((it, i) => (
            <li key={i}>{it}</li>
          ))}
        </ul>
      )
    case 'checks':
      return <Checks items={block.items} />
    case 'files':
      return <Files items={block.items} onPeek={onPeek} />
    case 'kv':
      return (
        <dl className="report__kv">
          {block.items.map((it, i) => (
            <div className="report__kvrow" key={i}>
              <dt>{it.k}</dt>
              <dd>{it.v ?? ''}</dd>
            </div>
          ))}
        </dl>
      )
    case 'table':
      return (
        <div className="report__tablewrap">
          <table className="report__table">
            {block.head.length > 0 ? (
              <thead>
                <tr>
                  {block.head.map((h, i) => (
                    <th key={i}>{h}</th>
                  ))}
                </tr>
              </thead>
            ) : null}
            <tbody>
              {block.rows.map((row, i) => (
                <tr key={i}>
                  {row.map((c, j) => (
                    <td key={j}>{c}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )
    case 'code':
      return (
        <div className="report__codewrap">
          {block.lang ? <span className="report__lang">{block.lang}</span> : null}
          <pre className="report__code">
            <CodeText text={block.text} lang={block.lang} />
          </pre>
        </div>
      )
    case 'note':
      return (
        <p className="report__note" data-tone={block.tone}>
          {block.text}
        </p>
      )
    default:
      return assertNever(block)
  }
}

/**
 * 检查项清单：✓ 绿 / ✗ 红 / · 灰；带 `detail` 的行整行可点，展开后在同处显示完整日志
 * （同一时刻只开一行，再点收起）。
 *
 * 守的失败模式：明细只在模型写 `detail` 时出现（模型没写就不给「点了什么都没有」的按钮）。
 */
function Checks({ items }: { items: CheckItem[] }) {
  const [open, setOpen] = useState<number | null>(null)
  return (
    <div className="report__checks">
      {items.map((it, i) => {
        const okState = it.ok === undefined ? undefined : it.ok ? 'true' : 'false'
        const mark = it.ok === undefined ? '·' : CHECK_MARK[it.ok ? 'true' : 'false']
        const head = (
          <>
            <span
              className="report__mark"
              aria-hidden="true"
              title={it.ok === undefined ? '读数' : it.ok ? '通过' : '未通过'}
            >
              {mark}
            </span>
            {/* 标签 + 读数放同一个格子再各自换行：三列栅格时第三列 `max-content` 会把标签列
                挤成 1 字宽的竖排（长读数如「13/13 文件全绿（…）」实测把整行压成竖文）。 */}
            <span className="report__checkbody">
              <span className="report__label">{it.label}</span>
              {it.value ? <code className="report__value">{it.value}</code> : null}
            </span>
          </>
        )
        const detail = it.detail
        if (!detail) {
          return (
            <div className="report__check" key={i} data-ok={okState}>
              {head}
            </div>
          )
        }
        const isOpen = open === i
        return (
          <div className="report__checkitem" key={i}>
            <button
              type="button"
              className="report__check report__check--toggle"
              data-ok={okState}
              aria-expanded={isOpen}
              title={isOpen ? '收起详细日志' : '展开详细日志'}
              onClick={() => setOpen(isOpen ? null : i)}
            >
              {head}
            </button>
            {isOpen ? <pre className="report__checkdetail">{detail}</pre> : null}
          </div>
        )
      })}
    </div>
  )
}

/**
 * 改动文件列表：默认只列主要改动（`add + del ≥ 5`），小改动（文档 / 配置）收进「展开」按钮。
 * 判据在 `report-plan.ts::foldFiles`（`gates/report-card.test.mjs` 把守）；完全展开后按原顺序全列。
 */
function Files({
  items,
  onPeek,
}: {
  items: FileItem[]
  onPeek?: (path: string, line?: number) => void
}) {
  const [expanded, setExpanded] = useState(false)
  const { shown, folded } = foldFiles(items)
  const visible = expanded ? items : shown
  return (
    <div className="report__files">
      {visible.map((it, i) => {
        const inner = (
          <>
            <code className="report__path">
              {it.path}
              {it.line === undefined ? '' : `:${it.line}`}
            </code>
            <span className="report__nums">
              {/* 0 不画符号：纯新增文件的 `del` 就是 0，`−0` 是噪声（后端 `line_diff` 会给 0）。 */}
              {it.add ? <span className="tool__add">+{it.add}</span> : null}
              {it.del ? <span className="tool__del">−{it.del}</span> : null}
            </span>
          </>
        )
        return onPeek ? (
          <button
            type="button"
            className="report__file report__file--peek"
            key={`${it.path}:${i}`}
            title="点开预览改动位置附近的原文"
            onClick={() => onPeek(it.path, it.line)}
          >
            {inner}
          </button>
        ) : (
          <div className="report__file" key={`${it.path}:${i}`}>
            {inner}
          </div>
        )
      })}
      {folded.length > 0 ? (
        <Button size="sm" tone="ghost" className="report__fold" onClick={() => setExpanded((v) => !v)}>
          {expanded ? '收起小改动' : `展开其余 ${folded.length} 个文件（变更 < ${SMALL_CHANGE_LINES} 行）`}
        </Button>
      ) : null}
    </div>
  )
}

export function ReportCard({
  report,
  onPeek,
}: {
  report: Report
  onPeek?: (path: string, line?: number) => void
}) {
  if (report.blocks.length === 0) return null
  const label = statusLabel(report.status)
  return (
    <div className="report">
      {label ? (
        <div className="report__head">
          <span className="report__status" data-status={report.status ?? undefined}>
            {label}
          </span>
        </div>
      ) : null}
      {report.blocks.map((b, i) => (
        <Block block={b} key={i} onPeek={onPeek} />
      ))}
    </div>
  )
}
