/** 文件预览弹窗：结论卡 `path:line` 点开的那一眼（后端切好的窗口）。 */
import { useEffect, useRef } from 'react'

import { api } from '../../api/client'
import { usePoll } from '../../state/hooks'
import { copyText } from '../../text/clipboard'
import { Badge, Button, Modal } from '../../components/kit'

export type PeekTarget = { path: string; line?: number }

function splitPath(p: string): { dir: string; name: string } {
  const parts = p.replace(/\\/g, '/').split('/').filter(Boolean)
  const name = parts[parts.length - 1] ?? p
  const dir = parts.slice(0, -1).join('/')
  return { dir, name }
}

export function FilePeek({
  sessionId,
  target,
  onClose,
}: {
  sessionId: string
  target: PeekTarget
  onClose: () => void
}) {
  const q = usePoll(
    () => api.filePreview(sessionId, target.path, target.line),
    [sessionId, target.path, target.line],
    0,
  )
  const codeRef = useRef<HTMLDivElement>(null)
  const { dir, name } = splitPath(target.path)

  useEffect(() => {
    const box = codeRef.current
    if (!box || !q.data) return
    const el = box.querySelector<HTMLElement>('.peek__line--target')
    if (!el) return
    const delta = el.getBoundingClientRect().top - box.getBoundingClientRect().top
    box.scrollTop = box.scrollTop + delta - (box.clientHeight - el.offsetHeight) / 2
  }, [q.data])

  const copy = async (what: 'path' | 'body') => {
    const text =
      what === 'path'
        ? target.path
        : (q.data?.lines ?? []).map((l) => l.t).join('\n')
    if (!text) return
    const ok = await copyText(text)
    if (!ok) window.alert('浏览器拒绝了写剪贴板，请手动复制')
  }

  const title = `${name}${dir ? ` · ${dir}` : ''}${target.line ? `:${target.line}` : ''}`

  return (
    <Modal title={title} onClose={onClose} wide footer={<Button onClick={onClose}>关闭</Button>}>
      <div className="peek">
        <div className="peek__bar">
          <span className="peek__pos">
            {q.data
              ? `第 ${q.data.first}–${q.data.last} 行${q.data.total_lines === null ? '' : ` / 共 ${q.data.total_lines} 行`}`
              : '—'}
          </span>
          {q.data?.truncated ? <Badge tone="warn">窗口已截断</Badge> : null}
          {q.data?.encoding ? <span className="peek__enc">{q.data.encoding}</span> : null}
          <span className="app__grow" />
          <Button size="sm" tone="ghost" onClick={() => void copy('path')}>
            复制路径
          </Button>
          <Button size="sm" tone="ghost" onClick={() => void copy('body')} disabled={!q.data}>
            复制内容
          </Button>
        </div>
        {q.error ? (
          <div className="peek__fail">
            <p className="notice notice--err">读取失败：{q.error}</p>
            <Button size="sm" onClick={q.reload}>
              重试
            </Button>
          </div>
        ) : !q.data ? (
          <p className="set__rowhint">读取中…</p>
        ) : (
          <div className="peek__code" role="region" aria-label="文件内容" ref={codeRef}>
            {q.data.lines.map((l) => (
              <div
                key={l.n}
                className={`peek__line${q.data && l.n === q.data.line ? ' peek__line--target' : ''}`}
              >
                <span className="peek__n">{l.n}</span>
                <span className="peek__t">{l.t}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </Modal>
  )
}


