/** 输入区：草稿 / 附图 / @ 与 / 补全 / 发送·排队·插入·停止 / 优化指令 / 压缩上下文 / 会话模型。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { api, type ImagePart } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { LiveState } from '../../api/sse'
import type { CommandCfg, ModelCfg, SessionRow } from '../../api/types'
import { Button, Spinner } from '../../components/kit'

/** 草稿按会话隔离，切来切去不丢（模块级，随页面生命周期存活）。 */
const DRAFTS = new Map<string, string>()

type Candidate = { key: string; title: string; hint: string; apply: () => void }

export function Composer({
  session,
  running,
  live,
  onSessions,
  onRefetch,
  onGoal,
}: {
  session: SessionRow
  running: boolean
  live: LiveState | null
  onSessions: () => void
  onRefetch: () => void
  onGoal: () => void
}) {
  const [draft, setDraft] = useState(() => DRAFTS.get(session.id) ?? '')
  const [images, setImages] = useState<{ part: ImagePart; url: string }[]>([])
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [query, setQuery] = useState<{ kind: '@' | '/'; text: string } | null>(null)
  const [files, setFiles] = useState<string[]>([])
  const [commands, setCommands] = useState<CommandCfg[]>([])
  const [pick, setPick] = useState(0)
  const [models, setModels] = useState<ModelCfg[] | null>(null)
  const [modelMenu, setModelMenu] = useState(false)
  const ta = useRef<HTMLTextAreaElement>(null)
  const fileInput = useRef<HTMLInputElement>(null)

  const setDraftBoth = (v: string) => {
    DRAFTS.set(session.id, v)
    setDraft(v)
  }

  // 自动高度：先归零再按内容长，最大 40vh（超过就自己滚，键盘不遮输入）。
  useEffect(() => {
    const el = ta.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, window.innerHeight * 0.4)}px`
  }, [draft])

  useEffect(() => {
    if (!modelMenu || models) return
    void api
      .settings()
      .then((s) => setModels(s.llm_models ?? []))
      .catch(() => setModels([]))
  }, [modelMenu, models])

  // ---- @ 文件 / / 命令 补全 ----
  const refreshCandidates = useCallback(
    async (q: { kind: '@' | '/'; text: string }) => {
      try {
        if (q.kind === '@') {
          const r = await api.files(session.id, q.text)
          setFiles(r.files.map((f) => f.path).slice(0, 12))
        } else {
          const r = await api.commands(session.cwd)
          setCommands(r.commands ?? [])
        }
        setPick(0)
      } catch {
        setFiles([])
        setCommands([])
      }
    },
    [session.id, session.cwd],
  )

  useEffect(() => {
    if (!query) return
    const t = window.setTimeout(() => void refreshCandidates(query), 150)
    return () => window.clearTimeout(t)
  }, [query, refreshCandidates])

  const candidates: Candidate[] = useMemo(() => {
    if (!query) return []
    if (query.kind === '@') {
      return files.map((f) => ({
        key: f,
        title: `@${f}`,
        hint: '文件',
        apply: () => setDraftBoth(`${draft}@${f} `.replace(/@[^\s@]*$/, `@${f} `)),
      }))
    }
    return commands
      .filter((c) => c.name?.includes(query.text))
      .slice(0, 12)
      .map((c) => ({
        key: c.name,
        title: `/${c.name}`,
        hint: c.description ?? '',
        apply: () => setDraftBoth(`${draft.replace(/\/[^\s/]*$/, `/${c.name} `)}`),
      }))
  }, [query, files, commands, draft])

  const detect = (value: string, caret: number) => {
    const before = value.slice(0, caret)
    const at = /@([^\s@]*)$/.exec(before)
    if (at) {
      setQuery({ kind: '@', text: at[1] ?? '' })
      return
    }
    const slash = /(?:^|\n)\/([^\s/]*)$/.exec(before)
    if (slash) {
      setQuery({ kind: '/', text: slash[1] ?? '' })
      return
    }
    setQuery(null)
  }

  // ---- 图片 ----
  const addImages = async (list: FileList | File[] | null) => {
    if (!list) return
    const arr = Array.from(list).filter((f) => f.type.startsWith('image/'))
    const next: { part: ImagePart; url: string }[] = []
    for (const f of arr) {
      if (f.size > 8 * 1024 * 1024) {
        setNotice(`图片 ${f.name} 超过 8MB，已跳过`)
        continue
      }
      const buf = await f.arrayBuffer()
      const b64 = btoa(String.fromCharCode(...new Uint8Array(buf)))
      next.push({ part: { mime: f.type || 'image/png', data: b64 }, url: URL.createObjectURL(f) })
    }
    if (next.length) setImages((p) => [...p, ...next])
  }

  const clearDraft = () => {
    setDraftBoth('')
    setImages([])
    setNotice(null)
  }

  // ---- 提交 ----
  const submit = async (mode: 'send' | 'queue' | 'insert') => {
    const text = draft.trim()
    if (!text && images.length === 0) return
    setBusy(true)
    setNotice(null)
    try {
      if (text.startsWith('/goal ')) {
        await api.goalCommand(session.id, text)
        clearDraft()
        onGoal()
        onSessions()
        return
      }
      const parts = images.map((i) => i.part)
      if (mode === 'insert') {
        if (!live?.runId) throw new Error('当前没有运行中的任务')
        await api.inputToRun(live.runId, text, parts)
        setNotice('已插入：模型走到下一轮边界时并入，不会丢')
      } else if (mode === 'queue' || running) {
        await api.enqueue(session.id, text, parts)
        setNotice('已排队：当前任务结束后自动开始')
      } else {
        await api.chat(session.id, text, parts)
      }
      clearDraft()
      onSessions()
      onRefetch()
    } catch (e) {
      setNotice(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  const stop = async () => {
    if (!live?.runId) return
    try {
      await api.cancel(live.runId)
      setNotice('已请求停止')
    } catch (e) {
      setNotice(describeError(e))
    }
  }

  const polish = async () => {
    if (!draft.trim()) return
    setBusy(true)
    setNotice('正在优化指令…')
    try {
      const r = await api.polish(session.id, draft, images.map((i) => i.part))
      setDraftBoth(r.instruction)
      setNotice('已改写，确认后再发送')
    } catch (e) {
      setNotice(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  const compact = async () => {
    setBusy(true)
    setNotice('正在压缩上下文…')
    try {
      const r = await api.compactNow(session.id)
      setNotice(`已压缩${typeof r?.dropped === 'number' ? ` ${r.dropped} 条` : ''}`)
      onRefetch()
    } catch (e) {
      setNotice(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  const canSend = Boolean(draft.trim() || images.length > 0)

  return (
    <div className="composer">
      {notice ? <p className="receipt">{notice}</p> : null}
      <div className="composer__box">
        {images.length > 0 ? (
          <div className="thumbs">
            {images.map((im, i) => (
              <div className="thumb" key={i}>
                <img src={im.url} alt={`待发送图片 ${i + 1}`} />
                <button
                  type="button"
                  aria-label={`移除第 ${i + 1} 张图片`}
                  onClick={() => setImages((p) => p.filter((_, j) => j !== i))}
                >
                  ✕
                </button>
              </div>
            ))}
          </div>
        ) : null}

        <textarea
          ref={ta}
          className="composer__input"
          value={draft}
          rows={1}
          placeholder={
            running
              ? '任务执行中：Enter 排队 · Ctrl+Enter 立即插入当前任务'
              : '有什么要改的？Enter 发送 · Shift+Enter 换行 · @ 引用文件 · / 命令 · 可粘贴截图'
          }
          aria-label="输入消息"
          onChange={(e) => {
            const v = e.target.value
            setDraftBoth(v)
            detect(v, e.target.selectionStart ?? v.length)
          }}
          onPaste={(e) => {
            const files = Array.from(e.clipboardData.files)
            if (files.some((f) => f.type.startsWith('image/'))) {
              e.preventDefault()
              void addImages(files)
            }
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return
            if (query && candidates.length > 0) {
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                setPick((i) => (i + 1) % candidates.length)
                return
              }
              if (e.key === 'ArrowUp') {
                e.preventDefault()
                setPick((i) => (i - 1 + candidates.length) % candidates.length)
                return
              }
              if (e.key === 'Enter' || e.key === 'Tab') {
                e.preventDefault()
                candidates[pick]?.apply()
                setQuery(null)
                return
              }
            }
            if (e.key === 'Escape') {
              if (query) setQuery(null)
              else if (running) void stop()
              return
            }
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault()
              void submit(e.ctrlKey || e.metaKey ? 'insert' : running ? 'queue' : 'send')
            }
          }}
        />

        <div className="composer__row">
          <input
            ref={fileInput}
            type="file"
            accept="image/*"
            multiple
            className="sr-only"
            aria-label="选择图片"
            onChange={(e) => {
              void addImages(e.target.files)
              e.target.value = ''
            }}
          />
          <button
            type="button"
            className="iconbtn"
            title="添加图片"
            onClick={() => fileInput.current?.click()}
          >
            ＋
          </button>

          <button
            type="button"
            className="composer__chip"
            title="会话模型（跟随设置为空）"
            onClick={() => setModelMenu((v) => !v)}
          >
            {session.model ?? '跟随默认'}
          </button>

          <button type="button" className="composer__chip" title="把草稿改写成更可执行的指令" onClick={() => void polish()} disabled={busy || !draft.trim()}>
            {busy ? <Spinner /> : '✨'} 优化指令
          </button>

          <button type="button" className="composer__chip" title="把早期消息折叠成检查点" onClick={() => void compact()} disabled={busy || running}>
            压缩上下文
          </button>

          <span className="composer__grow" />

          {running ? (
            <>
              <Button size="sm" onClick={() => void submit('insert')} disabled={!canSend || busy}>
                插入
              </Button>
              <Button size="sm" onClick={() => void submit('queue')} disabled={!canSend || busy}>
                排队
              </Button>
              <button type="button" className="send send--stop" title="停止任务" onClick={() => void stop()}>
                ■
              </button>
            </>
          ) : (
            <button
              type="button"
              className="send"
              aria-label="发送"
              title="发送（Enter）"
              disabled={!canSend || busy}
              onClick={() => void submit('send')}
            >
              ↑
            </button>
          )}
        </div>
      </div>

      {query && candidates.length > 0 ? (
        <div className="composer__menu" role="listbox" aria-label={query.kind === '@' ? '引用文件' : '命令'}>
          {candidates.map((c, i) => (
            <button
              key={c.key}
              type="button"
              role="option"
              aria-selected={i === pick}
              onMouseEnter={() => setPick(i)}
              onMouseDown={(e) => {
                e.preventDefault()
                c.apply()
                setQuery(null)
              }}
            >
              {c.title}
              {c.hint ? <small>{c.hint.slice(0, 24)}</small> : null}
            </button>
          ))}
        </div>
      ) : null}

      {modelMenu ? (
        <div className="composer__menu" role="listbox" aria-label="会话模型">
          <button
            type="button"
            role="option"
            aria-selected={!session.model}
            onClick={async () => {
              await api.setSessionModel(session.id, '')
              setModelMenu(false)
              onSessions()
            }}
          >
            跟随默认
          </button>
          {(models ?? []).map((m) => (
            <button
              key={m.name}
              type="button"
              role="option"
              aria-selected={session.model === m.name}
              onClick={async () => {
                await api.setSessionModel(session.id, m.name)
                setModelMenu(false)
                onSessions()
              }}
            >
              {m.name}
              <small>{m.model || ''}</small>
            </button>
          ))}
          {models && models.length === 0 ? <button type="button" disabled>（未配置模型）</button> : null}
        </div>
      ) : null}
    </div>
  )
}
