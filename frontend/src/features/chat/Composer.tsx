/** 输入区：草稿 / 附图 / @ 与 / 补全 / 发送·排队·插入·停止 / 附件 / 工具行（会话角色、会话模型、优化指令、压缩上下文，平铺不折叠）。 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { api, type ImagePart } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { LiveState } from '../../api/sse'
import type { CommandCfg, SessionRow } from '../../api/types'
import type { SkillRow } from '../../api/types.extra'
import { fmtTokens } from '../../text/fmt'
import { Button } from '../../components/kit'
import { useModelMenu } from './ModelMenu'
import { useRoleMenu } from './RoleMenu'
import { decidePaste, spillInsertText, spillNotice } from './paste'

/** 分块转 base64：整张图一次 `String.fromCharCode(...bytes)` 会在约 10 万字节以上栈溢出。 */
function toBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf)
  let bin = ''
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(bin)
}

/** 草稿按会话隔离，切来切去不丢（模块级，随页面生命周期存活）。 */
const DRAFTS = new Map<string, string>()

/** 把 chip 的「主读数 · 次读数」串拆开：主读数始终显示；次读数（已锁定 / 思考等级）窄屏收起。 */
function splitChipSummary(summary: string): { main: string; rest: string } {
  const [main = '', ...rest] = summary.split(' · ')
  return { main, rest: rest.join(' · ') }
}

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
  // 这个标签页的「压缩上下文」正在跑（拿到响应前）：期间按 Enter 发消息会先告知用户
  // 「压完才会发」——服务端确实会等那次压缩结束再建 run（不会打断压缩）。
  const [compacting, setCompacting] = useState(false)
  const [spilling, setSpilling] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [query, setQuery] = useState<{ kind: '@' | '/'; text: string } | null>(null)
  const [files, setFiles] = useState<string[]>([])
  const [commands, setCommands] = useState<CommandCfg[]>([])
  const [skills, setSkills] = useState<SkillRow[]>([])
  const [pick, setPick] = useState(0)
  const modelMenu = useModelMenu(session, onSessions)
  const roleMenu = useRoleMenu(session)
  // chip 读数是「主读数 · 次读数」串：次读数（已锁定 / 思考等级）在窄屏收起（见 settings.css 900px 块）。
  const roleParts = splitChipSummary(roleMenu.summary)
  const modelParts = splitChipSummary(modelMenu.summary)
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

  // ---- @ 文件 / / 命令 补全 ----
  const refreshCandidates = useCallback(
    async (q: { kind: '@' | '/'; text: string }) => {
      try {
        if (q.kind === '@') {
          const files = await api.files(session.id, q.text)
          setFiles(files.slice(0, 12))
        } else {
          const [r, sk] = await Promise.all([
            api.commands(session.cwd),
            api.skills(session.id).catch(() => null),
          ])
          setCommands(r.commands ?? [])
          setSkills(sk?.skills ?? [])
        }
        setPick(0)
      } catch (e) {
        if (q.kind === '@') {
          setFiles([])
          setNotice(`读取文件候选失败：${describeError(e)}`)
        } else {
          setCommands([])
          setSkills([])
          setNotice(`读取命令候选失败：${describeError(e)}`)
        }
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
        apply: () => setDraftBoth(draft.replace(/@[^\s@]*$/, `@${f} `)),
      }))
    }
    const skillItems: Candidate[] = skills
      .filter((s) => s.name?.includes(query.text))
      .map((s) => ({
        key: `skill:${s.name}`,
        title: `/${s.name}`,
        hint: `技能 · ${s.description ?? ''}`,
        apply: () => setDraftBoth(`${draft.replace(/\/[^\s/]*$/, `/${s.name} `)}`),
      }))
    const skillNames = new Set(skills.map((s) => s.name))
    const commandItems: Candidate[] = commands
      .filter((c) => c.name?.includes(query.text) && !skillNames.has(c.name))
      .map((c) => ({
        key: `cmd:${c.name}`,
        title: `/${c.name}`,
        hint: c.description ?? '',
        apply: () => setDraftBoth(`${draft.replace(/\/[^\s/]*$/, `/${c.name} `)}`),
      }))
    // 内置 `/goal` 提示：它是会话级斜杠命令，不在服务端自定义命令清单里——没有候选时用户只能
    // 靠记住语法。前缀匹配时列出来，选中即插入 `/goal `；输入完整 `goal` 后不再提示（回车仍照旧
    // 执行 `/goal` 的状态查询）。
    const q = query.text.toLowerCase()
    const goalItems: Candidate[] =
      q !== 'goal' && 'goal'.startsWith(q)
        ? [
            {
              key: 'builtin:goal',
              title: '/goal',
              hint: '目标：/goal <目标> · pause · resume · clear',
              apply: () => setDraftBoth(`${draft.replace(/\/[^\s/]*$/, '/goal ')}`),
            },
          ]
        : []
    return [...goalItems, ...skillItems, ...commandItems].slice(0, 12)
  }, [query, files, commands, skills, draft])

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
      try {
        const buf = await f.arrayBuffer()
        next.push({ part: { mime: f.type || 'image/png', data: toBase64(buf) }, url: URL.createObjectURL(f) })
      } catch (e) {
        setNotice(`读取图片 ${f.name} 失败：${describeError(e)}`)
      }
    }
    if (next.length) setImages((p) => [...p, ...next])
  }

  const clearDraft = () => {
    setDraftBoth('')
    setImages([])
    setNotice(null)
  }

  // 当前活跃 run 的权威来源：`session.active_run` 是会话列表轮询给的；`live.runId` 在
  // `active_run` 活跃而 SSE 首帧未到时由占位 live 先填上（`sse.ts::liveForRun`），首帧到达后
  // 由真实事件接管。这里仍保留 `session.active_run` 兜底——会话列表刚刷到、占位 live 还没
  // 跟上的那一拍，只看 `live` 会让「插入」报「当前没有运行中的任务」、点「停止」静默不动，
  // 而任务其实正在跑。
  const activeRunId = live?.runId ?? session.active_run?.id ?? null

  /** 长文本粘贴落盘：合成 `@相对路径 ` 插到光标处（草稿按会话最新值重算）。 */
  const spillPaste = async (text: string, at: number) => {
    setSpilling(true)
    setNotice(null)
    try {
      const r = await api.paste(session.id, text)
      const insert = spillInsertText(r.path)
      const cur = DRAFTS.get(session.id) ?? ''
      const pos = Math.min(Math.max(at, 0), cur.length)
      setDraftBoth(`${cur.slice(0, pos)}${insert}${cur.slice(pos)}`)
      setNotice(spillNotice(r.path, r.bytes))
    } catch (e) {
      setNotice(`长文本落盘失败：${describeError(e)}`)
    } finally {
      setSpilling(false)
    }
  }

  // ---- 提交 ----
  const submit = async (mode: 'send' | 'queue' | 'insert') => {
    const text = draft.trim()
    if (!text && images.length === 0) return
    setBusy(true)
    setNotice(null)
    try {
      // 裸 `/goal`（无尾文）也是一条命令：交给目标端点而不是当普通消息发到 /api/chat
      // （走 chat 的兜底分支会丢掉回执 notice，也不触发 onGoal 刷新）。
      if (text === '/goal' || text.startsWith('/goal ')) {
        const r = await api.goalCommand(session.id, text)
        clearDraft()
        onGoal()
        onSessions()
        // 命令回执走本地 notice（不引入全局提示通道）；无回执时保持清空。
        if (r.notice) setNotice(r.notice)
        return
      }
      const parts = images.map((i) => i.part)
      if (mode === 'send' && compacting) {
        setNotice('上下文压缩中：压缩完成后自动发送这条消息…')
      }
      if (mode === 'insert') {
        if (!activeRunId) throw new Error('当前没有运行中的任务')
        await api.inputToRun(activeRunId, text, parts)
        setNotice('已插入——模型正在等待（后台任务/队友）时立即打断处理，否则下一轮边界并入')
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
    if (!activeRunId) return
    try {
      await api.cancel(activeRunId)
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
    setCompacting(true)
    setNotice('正在检查上下文…')
    try {
      const pre = await api.compactPreview(session.id)
      if (pre.active_run) {
        setNotice('有任务正在运行，无法压缩上下文；等它结束再试')
        return
      }
      setNotice(
        `正在压缩上下文（估算 ${fmtTokens(pre.est_tokens)} / 窗口 ${fmtTokens(pre.context_window) || '未知'} tokens，${pre.message_count} 条消息）…`,
      )
      const r = await api.compactNow(session.id)
      if (r.compacted) {
        setNotice(`已压缩${typeof r.dropped_count === 'number' ? ` ${r.dropped_count} 条` : ''}`)
        onRefetch()
      } else {
        setNotice(`未压缩：${r.reason || '没有可压缩的内容'}`)
      }
    } catch (e) {
      setNotice(describeError(e))
    } finally {
      setCompacting(false)
      setBusy(false)
    }
  }

  const canSend = Boolean(draft.trim() || images.length > 0) && !spilling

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
              return
            }
            // 文本粘贴：只在「不落盘就一定发不出去」那一档拦截（图片/短文本保持原生行为）。
            const raw = e.clipboardData.getData('text/plain')
            if (!raw) return
            const decision = decidePaste(raw)
            if (decision.kind === 'inline') return
            e.preventDefault()
            if (decision.kind === 'reject') {
              setNotice(decision.error)
              return
            }
            void spillPaste(raw, e.currentTarget.selectionStart ?? raw.length)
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

        <div className={`composer__row${running ? ' composer__row--running' : ''}`}>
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

          {/* 工具平铺在工具栏上（不再收进「⋯」二级菜单）。 */}
          <button
            type="button"
            className="composer__chip"
            data-rolemenu-trigger
            title="会话角色：只作用当前会话；发出第一条消息后锁定"
            onClick={() => roleMenu.open()}
          >
            <span aria-hidden="true">◈</span>
            <span className="composer__chiplabel">
              角色：{roleParts.main}
              {roleParts.rest ? <span className="composer__chipx"> · {roleParts.rest}</span> : null}
            </span>
          </button>
          <button
            type="button"
            className="composer__chip"
            title={`会话模型与思考等级：只作用当前会话。当前：${modelMenu.summary}`}
            onClick={() => modelMenu.open()}
          >
            <span aria-hidden="true">⚡</span>
            <span className="composer__chiplabel">
              {modelParts.main}
              {modelParts.rest ? <span className="composer__chipx"> · {modelParts.rest}</span> : null}
            </span>
          </button>
          <button
            type="button"
            className="composer__chip"
            title="把草稿改写成更可执行的指令"
            disabled={busy || spilling || !draft.trim()}
            onClick={() => void polish()}
          >
            <span aria-hidden="true">✨</span>
            <span className="composer__chiplabel">优化指令</span>
          </button>
          <button
            type="button"
            className="composer__chip"
            title="把早期消息折叠成检查点（先预览估算再压缩）"
            disabled={busy || spilling || running}
            onClick={() => void compact()}
          >
            <span aria-hidden="true">⇣</span>
            <span className="composer__chiplabel">压缩上下文</span>
          </button>

          {/* 右侧操作组整组换行：停止按钮不再被拆出来单独落到下一行左侧。 */}
          <div className="composer__actions">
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

      {modelMenu.menu}
      {modelMenu.card}
      {roleMenu.menu}
    </div>
  )
}
