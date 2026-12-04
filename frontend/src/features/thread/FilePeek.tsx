import { useEffect, useRef } from 'react'

import { splitPath } from '@/features/thread/toolview/types'
import { useNotice } from '@/state/notify'
import { useFilePreview } from '@/state/query'
import { copyText } from '@/text/clipboard'
import { Badge, Button, Modal } from '@/ui'
import { centerScrollTop } from './peekScroll'

/**
 * 文件预览：结论卡里 `files` 的 `path:line` 点开的那一眼。
 *
 * 为什么不做「在编辑器里打开」：本仓前端是服务端托管的一个页面，没有任何
 * 编辑器集成（没有 `vscode://` 处理器、也没有 host 侧的开文件能力）。
 * 硬塞一个协议链接只会得到一个点不动的东西。而结论卡要回答的问题是
 * 「它改的这几行到底长什么样」——就地给出带行号的窗口就够了。
 *
 * 五条边界：
 * - 只请求**窗口**（后端 `preview_file` 切好 `line ± N` 行），不是整文件；
 * - 行号用后端给的**绝对行号**（`n`），不用数组下标：窗口从第 40 行开始时
 *   下标从 0 起会让用户对着错位的行号看代码；
 * - 复用一个 query key（`['file-peek', session, path, line]`），同一个目标反复
 *   点开不重复请求；换目标自然换 key；
 * - **打开就把目标行滚到中间**：窗口是「目标行前 40 行」起头，一屏只放得下
 *   二十来行，不滚的话点开看到的是高亮行上面那一段（算落点的判据在
 *   `peekScroll.ts`，那里也写了为什么不用 `scrollIntoView`）；
 * - **标题先给文件名、再给目录**：`files` 条目常是几十上百字符的绝对路径
 *   （`C:/Users/…/skills/<技能>/references/<文件>.md`），整条塞进标题栏后
 *   文件名会被挤到看不见——用户最想确认的恰恰是「这是哪个文件」。
 *
 * 工具栏（复制路径 / 复制内容 / 位置读数）放在**滚动区外面**：代码区自己滚，
 * 条形读数就不需要 sticky，也就不必关心祖先的 `contain` / `transform`。
 */

export type PeekTarget = { sessionId: string; path: string; line?: number }

export function FilePeek({ target, onClose }: { target: PeekTarget | null; onClose: () => void }) {
  // 取数走 `state/query` 的 hook（ADR：features 不直接 import api 的运行期值）。
  const q = useFilePreview(target)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const notifyError = useNotice((s) => s.notifyError)
  const codeRef = useRef<HTMLDivElement | null>(null)
  const targetLine = target?.line
  const { dir, name } = splitPath(target?.path ?? '')

  // 依赖里放 `q.data` 而不是 `targetLine`：同一个目标重拉、或窗口换了内容时也要重新落位。
  useEffect(() => {
    const box = codeRef.current
    if (!box) return
    const el = box.querySelector<HTMLElement>('.f-peek__line--target')
    if (!el) return
    const er = el.getBoundingClientRect()
    const br = box.getBoundingClientRect()
    box.scrollTop = centerScrollTop({
      boxTop: br.top,
      boxClientHeight: box.clientHeight,
      boxScrollHeight: box.scrollHeight,
      scrollTop: box.scrollTop,
      lineTop: er.top,
      lineHeight: er.height,
    })
  }, [q.data, targetLine])

  const copy = async (what: 'path' | 'body') => {
    const text = what === 'path' ? (target?.path ?? '') : (q.data?.lines ?? []).map((l) => l.t).join('\n')
    if (!text) return
    if (await copyText(text)) notifyInfo(what === 'path' ? '已复制路径' : '已复制窗口内容')
    // 失败必须说清楚是哪一步：静默失败会让人粘出一份旧内容还以为复制成功了。
    else notifyError(new Error('浏览器拒绝了写剪贴板'), '复制失败')
  }

  const title = target ? (
    <span className="f-peek__title">
      <span className="f-peek__name">{name}</span>
      {dir ? (
        <>
          {/* 分隔符不可省：两段直接相邻会读成 `files.rscrates/app/…`（真机标题栏就是这样）。 */}
          <span className="f-peek__sep">·</span>
          <span className="f-peek__dir" title={dir}>
            {dir}
          </span>
        </>
      ) : null}
      {target.line ? <span className="f-peek__at">:{target.line}</span> : null}
    </span>
  ) : (
    '文件预览'
  )

  return (
    <Modal open={target !== null} title={title} onClose={onClose} size="xl">
      <div className="f-peek" data-testid="file-peek">
        <div className="f-peek__bar">
          <span className="f-peek__pos">
            {q.data ? (
              <>
                第 {q.data.first}–{q.data.last} 行
                {q.data.total_lines === null ? '' : ` / 共 ${q.data.total_lines} 行`}
              </>
            ) : (
              '—'
            )}
          </span>
          {q.data?.truncated ? <Badge tone="warn">窗口已截断</Badge> : null}
          {q.data ? <span className="f-peek__enc">{q.data.encoding}</span> : null}
          <span className="f-peek__actions">
            <Button size="sm" tone="ghost" onClick={() => copy('path')} disabled={!target}>
              复制路径
            </Button>
            <Button size="sm" tone="ghost" onClick={() => copy('body')} disabled={!q.data}>
              复制内容
            </Button>
          </span>
        </div>

        {target === null ? null : q.isLoading ? (
          <p className="f-peek__hint">读取中…</p>
        ) : q.error ? (
          // 读不到时给的是**可执行的出口**（重试 + 复制路径），不是一句「失败」：
          // 常见成因（文件被删 / 超出允许范围）用户都能自己判断。
          <div className="f-peek__fail">
            <p className="f-peek__hint f-peek__hint--bad">
              ⚠ {q.error instanceof Error ? q.error.message : String(q.error)}
            </p>
            <Button size="sm" onClick={() => void q.refetch()}>
              重试
            </Button>
          </div>
        ) : q.data ? (
          <div className="f-peek__code" role="region" aria-label="文件内容" ref={codeRef}>
            {q.data.lines.map((l) => (
              <div
                key={l.n}
                className={l.n === q.data.line ? 'f-peek__line f-peek__line--target' : 'f-peek__line'}
              >
                <span className="f-peek__n">{l.n}</span>
                <span className="f-peek__t">{l.t}</span>
              </div>
            ))}
          </div>
        ) : null}
      </div>
    </Modal>
  )
}
