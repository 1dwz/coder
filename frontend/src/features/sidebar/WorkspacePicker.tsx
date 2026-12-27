/** 工作区选择弹窗：已知工作区快捷列表 + 网页内目录浏览，不再打开系统文件夹对话框。 */
import { useEffect, useMemo, useState } from 'react'

import { api } from '../../api/client'
import type { DirsView, SessionRow } from '../../api/types'
import { describeError } from '../../state/hooks'
import { baseName } from '../../text/fmt'
import { Button, Modal } from '../../components/kit'

/** 路径归一（用于置顶 / 已知工作区去重）：统一斜杠、去尾斜杠、忽略大小写。 */
export function normCwd(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()
}

function joinPath(base: string, name: string): string {
  if (/[\\/]$/.test(base)) return `${base}${name}`
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/'
  return `${base}${sep}${name}`
}

export function WorkspacePicker({
  sessions,
  pins,
  onClose,
  onNew,
}: {
  sessions: SessionRow[]
  pins: string[]
  onClose: () => void
  onNew: (id: string) => void
}) {
  const [view, setView] = useState<DirsView | null>(null)
  const [loading, setLoading] = useState(false)
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  // 路径栏可编辑：输入框用草稿态，回车/「前往」才跳转；目录浏览成功后回填成真实路径。
  const [draft, setDraft] = useState('')

  useEffect(() => {
    if (view) setDraft(view.path)
  }, [view])

  useEffect(() => {
    let alive = true
    setLoading(true)
    setErr(null)
    api.dirs('')
      .then((v) => {
        if (alive) setView(v)
      })
      .catch((e: unknown) => {
        if (alive) setErr(describeError(e))
      })
      .finally(() => {
        if (alive) setLoading(false)
      })
    return () => {
      alive = false
    }
  }, [])

  const known = useMemo(() => {
    const seen = new Set<string>()
    const out: string[] = []
    for (const p of [...pins, ...sessions.map((s) => s.cwd)]) {
      if (!p) continue
      const k = normCwd(p)
      if (!k || seen.has(k)) continue
      seen.add(k)
      out.push(p)
    }
    return out
  }, [pins, sessions])

  const browse = async (path: string) => {
    setLoading(true)
    setErr(null)
    try {
      const v = await api.dirs(path)
      setView(v)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setLoading(false)
    }
  }

  const doCreate = async (cwd: string) => {
    const s = await api.createSession(cwd)
    onNew(s.id)
    onClose()
  }

  const createHere = async () => {
    if (busy) return
    setBusy(true)
    setErr(null)
    try {
      let cwd = view?.path ?? ''
      const want = draft.trim()
      // 路径栏里手输了还没跳转的目录：先用它调一次 /api/dirs 验证目录存在，避免给不存在的工作区建会话。
      if (want && normCwd(want) !== normCwd(cwd)) {
        const v = await api.dirs(want)
        setView(v)
        cwd = v.path
      }
      if (!cwd) {
        setErr('请先选择一个存在的目录')
        return
      }
      await doCreate(cwd)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  const createEmpty = async () => {
    if (busy) return
    setBusy(true)
    setErr(null)
    try {
      const r = await api.newWorkspace()
      if (!r.cwd) {
        setErr('后端未返回新建工作区路径')
        return
      }
      await doCreate(r.cwd)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal
      title="选择工作区"
      onClose={onClose}
      footer={
        <>
          <Button tone="ghost" onClick={() => void createEmpty()} disabled={busy}>
            新建空工作区
          </Button>
          <Button
            tone="primary"
            onClick={() => void createHere()}
            disabled={busy || loading || !view}
          >
            在此工作区新建会话
          </Button>
        </>
      }
    >
      {err ? <p className="notice notice--err">{err}</p> : null}

      {known.length > 0 ? (
        <section className="wspick__section">
          <h3 className="wspick__title">已知工作区</h3>
          <div className="wspick__known">
            {known.map((p) => {
              const on = view !== null && normCwd(view.path) === normCwd(p)
              return (
                <button
                  key={normCwd(p)}
                  type="button"
                  className={`wspick__knownrow${on ? ' wspick__knownrow--on' : ''}`}
                  title={p}
                  onClick={() => void browse(p)}
                >
                  <span className="wspick__name">{baseName(p) || p}</span>
                  <span className="wspick__path">{p}</span>
                </button>
              )
            })}
          </div>
        </section>
      ) : null}

      <section className="wspick__section">
        <h3 className="wspick__title">浏览目录</h3>
        <div className="wspick__bar">
          <Button
            size="sm"
            tone="ghost"
            onClick={() => {
              if (view?.parent) void browse(view.parent)
            }}
            disabled={!view || view.is_root || !view.parent || loading}
          >
            ↑ 上级
          </Button>
          <Button size="sm" tone="ghost" onClick={() => void browse('')} disabled={loading}>
            默认目录
          </Button>
          <Button size="sm" tone="ghost" onClick={() => void browse(draft.trim())} disabled={loading}>
            前往
          </Button>
          <div className="wspick__drives">
            {view?.drives.map((d) => (
              <Button
                key={d.path}
                size="sm"
                tone="ghost"
                title={d.path}
                onClick={() => void browse(d.path)}
                disabled={loading}
              >
                {d.label}
              </Button>
            ))}
          </div>
        </div>

        <input
          className="wspick__current"
          type="text"
          value={draft}
          placeholder="输入目录路径，回车跳转"
          aria-label="当前目录路径（可编辑）"
          spellCheck={false}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
              e.preventDefault()
              void browse(draft.trim())
            }
          }}
        />

        {loading ? <p className="wspick__hint">正在读取目录…</p> : null}

        {view && !loading ? (
          view.dirs.length === 0 ? (
            <p className="wspick__hint">这个目录下没有子目录</p>
          ) : (
            <div className="wspick__list">
              {view.dirs.map((name) => (
                <button
                  key={name}
                  type="button"
                  className="wspick__dir"
                  onClick={() => void browse(joinPath(view.path, name))}
                >
                  <span className="wspick__folder" aria-hidden="true">
                    ▸
                  </span>
                  <span className="wspick__name">{name}</span>
                </button>
              ))}
            </div>
          )
        ) : null}
      </section>
    </Modal>
  )
}
