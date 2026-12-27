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
 */
import { renderMarkdown } from '../../text/md'
import { statusLabel, type BlockView, type Report } from './report-plan'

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
      return (
        <div className="report__checks">
          {block.items.map((it, i) => (
            <div className="report__check" key={i} data-ok={it.ok === undefined ? undefined : it.ok ? 'true' : 'false'}>
              <span className="report__mark" aria-hidden="true">
                {it.ok === undefined ? '·' : CHECK_MARK[it.ok ? 'true' : 'false']}
              </span>
              {/* 标签 + 读数放同一个格子再各自换行：三列栅格时第三列 `max-content` 会把标签列
                  挤成 1 字宽的竖排（长读数如「13/13 文件全绿（…）」实测把整行压成竖文）。 */}
              <span className="report__checkbody">
                <span className="report__label">{it.label}</span>
                {it.value ? <code className="report__value">{it.value}</code> : null}
              </span>
            </div>
          ))}
        </div>
      )
    case 'files':
      return (
        <div className="report__files">
          {block.items.map((it, i) => {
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
                key={i}
                title="点开预览改动位置附近的原文"
                onClick={() => onPeek(it.path, it.line)}
              >
                {inner}
              </button>
            ) : (
              <div className="report__file" key={i}>
                {inner}
              </div>
            )
          })}
        </div>
      )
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
          <pre className="report__code">{block.text}</pre>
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
