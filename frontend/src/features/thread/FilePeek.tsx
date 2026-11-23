import { useFilePreview } from '@/state/query'
import { Badge, Modal } from '@/ui'

/**
 * 文件预览：结论卡里 `files` 的 `path:line` 点开的那一眼。
 *
 * 为什么不做「在编辑器里打开」：本仓前端是服务端托管的一个页面，没有任何
 * 编辑器集成（没有 `vscode://` 处理器、也没有 host 侧的开文件能力）。
 * 硬塞一个协议链接只会得到一个点不动的东西。而结论卡要回答的问题是
 * 「它改的这几行到底长什么样」——就地给出带行号的窗口就够了。
 *
 * 三条边界：
 * - 只请求**窗口**（后端 `preview_file` 切好 `line ± N` 行），不是整文件；
 * - 行号用后端给的**绝对行号**（`n`），不用数组下标：窗口从第 40 行开始时
 *   下标从 0 起会让用户对着错位的行号看代码；
 * - 复用一个 query key（`['file-peek', session, path, line]`），同一个目标反复
 *   点开不重复请求；换目标自然换 key。
 */

export type PeekTarget = { sessionId: string; path: string; line?: number }

export function FilePeek({ target, onClose }: { target: PeekTarget | null; onClose: () => void }) {
  // 取数走 `state/query` 的 hook（ADR：features 不直接 import api 的运行期值）。
  const q = useFilePreview(target)

  const title = target ? (
    <span className="f-peek__title">
      <code>{target.path}</code>
      {target.line ? <span className="f-peek__at">:{target.line}</span> : null}
    </span>
  ) : (
    '文件预览'
  )

  return (
    <Modal open={target !== null} title={title} onClose={onClose} size="xl">
      <div className="f-peek" data-testid="file-peek">
        {target === null ? null : q.isLoading ? (
          <p className="f-peek__hint">读取中…</p>
        ) : q.error ? (
          <p className="f-peek__hint f-peek__hint--bad">
            {q.error instanceof Error ? q.error.message : String(q.error)}
          </p>
        ) : q.data ? (
          <>
            <div className="f-peek__meta">
              <span>
                第 {q.data.first}–{q.data.last} 行
                {q.data.total_lines === null ? '' : ` / 共 ${q.data.total_lines} 行`}
              </span>
              <span className="f-peek__meta-right">
                {q.data.truncated ? <Badge tone="warn">窗口已截断</Badge> : null}
                <span className="f-peek__enc">{q.data.encoding}</span>
              </span>
            </div>
            <div className="f-peek__code" role="region" aria-label="文件内容">
              {q.data.lines.map((l) => (
                <div
                  key={l.n}
                  className={
                    l.n === q.data.line ? 'f-peek__line f-peek__line--target' : 'f-peek__line'
                  }
                >
                  <span className="f-peek__n">{l.n}</span>
                  <span className="f-peek__t">{l.t}</span>
                </div>
              ))}
            </div>
          </>
        ) : null}
      </div>
    </Modal>
  )
}
