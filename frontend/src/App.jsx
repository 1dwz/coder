import React, { useEffect, useRef, useState } from 'react'
import { marked } from 'marked'
import katex from 'katex'
import 'katex/dist/katex.min.css'
import DOMPurify from 'dompurify'
import {
  getSessions, getMessages, createSession, deleteSession,
  getSettings, putSettings, getTools, getSkills, getFiles, streamChat, pickWorkspace, newWorkspace,
} from './api.js'

// ---------------- Markdown 渲染（marked + DOMPurify，离线打包） ----------------
// 标题生成 GitHub 风格 slug id，供正文内 [x](#标题) 锚点跳转
const slugify = (s) => s.toLowerCase().trim()
  .replace(/\s+/g, '-')
  .replace(/[^\p{L}\p{N}_-]/gu, '')
marked.use({
  gfm: true,
  breaks: true,
  renderer: {
    heading(token) {
      const text = this.parser.parseInline(token.tokens)
      return `<h${token.depth} id="${slugify(text)}">${text}</h${token.depth}>\n`
    },
  },
})
// 数学公式扩展：$$...$$ 块级 + $...$ 行内（在 marked 里走自定义 token，避免被 breaks/gfm 拆碎）
const renderMath = (tex, displayMode) => {
  try {
    return katex.renderToString(tex, { displayMode, throwOnError: false, output: 'html' })
  } catch (e) {
    return `<code class="math-error">${tex}</code>`
  }
}
marked.use({
  extensions: [
    {
      name: 'mathBlock',
      level: 'block',
      start(src) { return src.indexOf('$$') },
      tokenizer(src) {
        // 必须整段 $$...$$ 闭合，末尾允许一个换行
        const m = /^\$\$([\s\S]+?)\$\$(?:\n|$)/.exec(src)
        if (!m) return
        return { type: 'mathBlock', raw: m[0], text: m[1].trim() }
      },
      renderer(token) { return `${renderMath(token.text, true)}\n` },
    },
    {
      name: 'mathInline',
      level: 'inline',
      start(src) { return src.indexOf('$') },
      tokenizer(src) {
        // 行内：拒绝 $$、单 $、空内容、跨行；右侧必须紧跟非 $
        const m = /^\$([^$\n]+?)\$(?!\$)/.exec(src)
        if (!m) return
        return { type: 'mathInline', raw: m[0], text: m[1] }
      },
      renderer(token) { return renderMath(token.text, false) },
    },
  ],
})
// 外部链接新窗口打开；页内锚点（#开头）由 MarkdownBody 内点击委托做平滑滚动
DOMPurify.addHook('afterSanitizeAttributes', (node) => {
  if (node.tagName === 'A') {
    const href = node.getAttribute('href') || ''
    if (href && !href.startsWith('#')) {
      node.setAttribute('target', '_blank')
      node.setAttribute('rel', 'noopener noreferrer')
    }
  }
})

// ---------------- 图标 ----------------
const Svg = ({ children, size = 15, ...rest }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" {...rest}>{children}</svg>
)
const IcoBot = (p) => <Svg {...p}><rect x="4" y="8" width="16" height="12" rx="4" /><path d="M12 4v4M9 14h.01M15 14h.01M9.5 17.5h5" /></Svg>
const IcoTerminal = (p) => <Svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M7 10l2.5 2L7 14M12.5 14H17" /></Svg>
const IcoFolder = (p) => <Svg {...p}><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></Svg>
const IcoFile = (p) => <Svg {...p}><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" /><path d="M14 3v5h5" /></Svg>
const IcoEdit = (p) => <Svg {...p}><path d="M12 20h9" /><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" /></Svg>
const IcoWrench = (p) => <Svg {...p}><path d="M14.7 6.3a4 4 0 0 0 5 5l-9.4 9.4a2.8 2.8 0 0 1-4-4z" /></Svg>
const IcoClock = (p) => <Svg {...p}><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></Svg>
const IcoChevron = ({ size = 13 }) => <Svg size={size}><path d="M6 9l6 6 6-6" /></Svg>
const IcoUp = (p) => <Svg strokeWidth="2.2" {...p}><path d="M12 19V5M5 12l7-7 7 7" /></Svg>

// ---------------- 模糊匹配 ----------------
/// query 是 text 的子序列即命中（如 "fs" → "find-skills"）。
/// 返回 { score, idx }（score 越大越靠前，idx 为命中字符下标供高亮），不命中返回 null。
function fuzzyMatch(query, text) {
  if (!query) return { score: 0, idx: [] }
  const t = text.toLowerCase()
  let ti = 0, score = 0, prev = -2
  const idx = []
  for (const qc of query.toLowerCase()) {
    const found = t.indexOf(qc, ti)
    if (found < 0) return null
    idx.push(found)
    score += 10
    if (found === prev + 1) score += 6                       // 连续命中
    if (found === 0 || /[\s\-_./]/.test(t[found - 1] || '')) score += 4 // 词首命中
    prev = found
    ti = found + 1
  }
  score -= (t.length - query.length) * 0.05                  // 同分时越短越靠前
  return { score, idx }
}

/// 按命中下标加粗渲染，用于补全候选里的模糊匹配高亮
function Fuzzy({ text, idx }) {
  if (!idx || !idx.length) return <>{text}</>
  const set = new Set(idx)
  return <>{[...text].map((c, i) => (set.has(i) ? <b key={i}>{c}</b> : c))}</>
}

// ---------------- Markdown 渲染体 ----------------
function MarkdownBody({ html, caret }) {
  const ref = useRef(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    // 给 marked 输出的 pre 包上「语言栏 + 复制按钮」外壳
    el.querySelectorAll('pre').forEach((pre) => {
      if (pre.closest('.code-block')) return
      const code = pre.querySelector('code')
      const lang = code?.className.match(/language-([\w+#.-]+)/)?.[1] || 'code'
      const wrap = document.createElement('div')
      wrap.className = 'code-block'
      const head = document.createElement('div')
      head.className = 'code-head'
      const langEl = document.createElement('span')
      langEl.textContent = lang
      const copyEl = document.createElement('span')
      copyEl.className = 'copy'
      copyEl.textContent = '复制'
      head.append(langEl, copyEl)
      pre.replaceWith(wrap)
      wrap.append(head, pre)
    })
    // 给 marked 输出的 table 包上可横向滚动的 wrapper（保留 table 的 display:table + width:100% 撑满算法）
    el.querySelectorAll('table').forEach((table) => {
      if (table.closest('.table-wrap')) return
      const wrap = document.createElement('div')
      wrap.className = 'table-wrap'
      table.replaceWith(wrap)
      wrap.append(table)
    })
    // 流式光标：追加到最后一个块级元素末尾
    if (caret) {
      const blocks = el.querySelectorAll('p, li, h1, h2, h3, h4, td, th, pre')
      const last = blocks[blocks.length - 1]
      if (last) {
        const s = document.createElement('span')
        s.className = 'caret'
        last.appendChild(s)
      } else {
        const p = document.createElement('p')
        p.innerHTML = '<span class="caret"></span>'
        el.appendChild(p)
      }
    }
  }, [html, caret])
  async function handleCopy(e) {
    // 页内锚点：就地平滑滚动到对应标题，不改 URL、不开新窗口
    const a = e.target.closest('a')
    if (a) {
      const href = a.getAttribute('href') || ''
      if (href.startsWith('#')) {
        e.preventDefault()
        let id = href.slice(1)
        try { id = decodeURIComponent(id) } catch { /* 已是明文 */ }
        const target = document.getElementById(id)
        target?.scrollIntoView({ behavior: 'smooth', block: 'start' })
        return
      }
      return // 外部链接走 target=_blank，不拦
    }
    const btn = e.target.closest('.copy')
    if (!btn) return
    const pre = btn.closest('.code-block')?.querySelector('pre')
    if (!pre) return
    try {
      await navigator.clipboard.writeText(pre.textContent)
      btn.textContent = '已复制'
      setTimeout(() => { btn.textContent = '复制' }, 1500)
    } catch { /* 忽略 */ }
  }
  return <div ref={ref} className="md-body" onClick={handleCopy} dangerouslySetInnerHTML={{ __html: html }} />
}

function CodeBlock({ lang, code }) {
  const [copied, setCopied] = useState(false)
  async function copy() {
    try { await navigator.clipboard.writeText(code); setCopied(true); setTimeout(() => setCopied(false), 1500) } catch { /* 忽略 */ }
  }
  return (
    <div className="code-block">
      <div className="code-head"><span>{lang || 'code'}</span><span className="copy" onClick={copy}>{copied ? '已复制' : '复制'}</span></div>
      <pre><code>{code}</code></pre>
    </div>
  )
}

function Markdown({ text, caret }) {
  if (!text) return caret ? <p><span className="caret" /></p> : null
  const html = DOMPurify.sanitize(marked.parse(String(text)))
  return <MarkdownBody html={html} caret={caret} />
}

// ---------------- 工具调用：紧凑可折叠行 ----------------
/// 本地时区日期（toISOString 是 UTC，UTC+8 早上 8 点前会显示前一天）
const fmtLocalDate = (d) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
/// 工作目录显示名（取最后一段路径）
const wsBasename = (cwd) => cwd.split(/[\\/]/).filter(Boolean).pop() || cwd

function SessionRow({ s, current, onOpen, onDelete }) {
  return (
    <div
      className={`session ${current?.id === s.id ? 'active' : ''}`}
      onClick={() => onOpen(s)}
      title={s.cwd}
    >
      <span className="s-title">{s.title || '任务'}</span>
      <span className="s-time" title={`创建于 ${(s.created_at || '').slice(0, 19).replace('T', ' ')}`}>
        {(s.updated_at || s.created_at || '').slice(5, 16).replace('T', ' ')}
      </span>
      <span className="s-del" onClick={(e) => onDelete(s, e)}>✕</span>
    </div>
  )
}
const TOOL_ICONS = { terminal: IcoTerminal, file: IcoFile, pencil: IcoEdit, folder: IcoFolder, tool: IcoWrench, clock: IcoClock }
const TOOL_META = {
  run_command: { label: '运行命令', icon: 'terminal', kind: 'command', key: 'command' },
  run_background: { label: '后台运行', icon: 'terminal', kind: 'command', key: 'command' },
  wait_task: { label: '等待任务完成', icon: 'clock', kind: 'path', key: 'task_id' },
  get_task_output: { label: '读取任务输出', icon: 'file', kind: 'path', key: 'task_id' },
  kill_task: { label: '终止任务', icon: 'wrench', kind: 'path', key: 'task_id' },
  read_file: { label: '读取文件', icon: 'file', kind: 'path', key: 'path' },
  write_file: { label: '写入文件', icon: 'pencil', kind: 'path', key: 'path' },
  list_dir: { label: '列出目录', icon: 'folder', kind: 'path', key: 'path' },
  use_skill: { label: '读取技能', icon: 'file', kind: 'name', key: 'name' },
}

function parseJson(s) { try { return JSON.parse(s) } catch { return null } }

/// 旧版历史记录的 tool 消息没存 tool_args，从同组 assistant 消息的 tool_calls 里按 call_id 回填，
/// 让刷新/重开会话后工具行仍能显示执行了什么命令。
function backfillToolArgs(msgs) {
  const argsById = {}
  for (const m of msgs) {
    if (m.role === 'assistant' && m.tool_calls) {
      for (const c of parseJson(m.tool_calls) || []) {
        if (c.id && c.function?.arguments) argsById[c.id] = c.function.arguments
      }
    }
  }
  return msgs.map((m) =>
    m.role === 'tool' && !m.tool_args && m.tool_call_id && argsById[m.tool_call_id]
      ? { ...m, tool_args: argsById[m.tool_call_id] }
      : m,
  )
}

function ToolRow({ msg }) {
  const args = parseJson(msg.tool_args) || {}
  const meta = TOOL_META[msg.tool_name] || { label: msg.tool_name || '工具', icon: 'tool', kind: 'path', key: 'path' }
  const Icon = TOOL_ICONS[meta.icon] || IcoWrench
  const res = parseJson(msg.tool_result)
  const failed = res && res.ok === false
  const done = !!msg.tool_result
  const [open, setOpen] = useState(false)

  useEffect(() => { if (failed) setOpen(true) }, [failed])

  const summary = args[meta.key] || ''
  const body = res ? (res.output ?? res.error) : ''
  const bodyText = typeof body === 'string' ? body : JSON.stringify(body ?? '', null, 2)
  const duration = msg.elapsed_ms ?? (res && res.duration_ms)

  return (
    <div className={`tool ${open ? 'open' : ''}`}>
      <div className="tool-row" onClick={() => setOpen(!open)}>
        <span className="ico"><Icon /></span>
        <span className="label">{meta.label}</span>
        {summary && <span className="meta" title={String(summary)}>{String(summary)}</span>}
        <span className="state">
          {msg.running && <><span className="dot-run" /> 运行中</>}
          {!msg.running && failed && <span className="err-text">✗ 运行失败{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
          {!msg.running && !failed && done && <span className="ok-text">✓ 运行成功{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
          {!msg.running && !done && <span className="dim-text">待执行</span>}
        </span>
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="tool-body">
        {meta.kind === 'command' && args.command && <CodeBlock lang="bash" code={String(args.command)} />}
        {meta.kind === 'path' && args.path && <div className="kv">路径：<code>{String(args.path)}</code></div>}
        {meta.kind === 'name' && summary && <div className="kv">技能：<code>{String(summary)}</code></div>}
        {done && (
          <>
            <div className="result-line">
              <span className={`badge ${failed ? 'badge-err' : 'badge-ok'}`}>{failed ? '✗' : '✓'}</span>
              <span className={failed ? 'err-text' : 'ok-text'}>{failed ? '运行失败' : '运行成功'}</span>
            </div>
            {bodyText && <pre className="result-preview">{bodyText.length > 4000 ? `${bodyText.slice(0, 4000)}\n…（已截断）` : bodyText}</pre>}
          </>
        )}
      </div>
    </div>
  )
}

// ---------------- 消息 ----------------
function fmtDuration(ms) {
  const s = Math.max(1, Math.round(ms / 1000))
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`
}

function AssistantStatus({ msg }) {
  if (msg.streaming) return <span className="assistant-status thinking"><span className="spin" /> 正在思考…</span>
  return (
    <span className="assistant-status">
      <span className="tick">✓</span> 已完成{msg.elapsed ? ` · ${msg.elapsed}` : ''}
    </span>
  )
}

function MessageView({ msg }) {
  if (msg.role === 'user') {
    return (
      <div className="msg-user"><div className="bubble"><Markdown text={msg.content} /></div></div>
    )
  }
  if (msg.role === 'assistant') {
    return (
      <div className="msg-assistant">
        <div className="assistant-head">
          <span className="avatar"><IcoBot size={15} /></span>
          <span className="assistant-name">Coder</span>
          <AssistantStatus msg={msg} />
        </div>
        <div className="assistant-body"><Markdown text={msg.content} caret={msg.streaming} /></div>
      </div>
    )
  }
  return <ToolRow msg={msg} />
}

// ---------------- 主界面 ----------------
export default function App() {
  const [sessions, setSessions] = useState([])
  const [tools, setTools] = useState([])
  const [skills, setSkills] = useState([])
  const [current, setCurrent] = useState(null)
  const [messages, setMessages] = useState([])
  const [input, setInput] = useState('')
  const [busy, setBusy] = useState(false)
  const [showNew, setShowNew] = useState(false)
  const [showTasks, setShowTasks] = useState(true)     // 侧栏「任务」列表折叠
  const [wsOpen, setWsOpen] = useState({})             // 各工作区分组折叠（默认展开）
  const [settings, setSettings] = useState(null)
  const [showSettings, setShowSettings] = useState(false)
  const [showTools, setShowTools] = useState(false)
  const [error, setError] = useState('')
  const [mention, setMention] = useState(null)          // { type: '@'|'/', start, query }
  const [mentionItems, setMentionItems] = useState([])
  const [mentionIdx, setMentionIdx] = useState(0)
  const allFilesRef = useRef(null)                      // 当前会话文件列表缓存
  const bottomRef = useRef(null)
  const abortRef = useRef(null)
  const taRef = useRef(null)

  const refreshSessions = () => getSessions().then(setSessions).catch((e) => setError(String(e.message || e)))
  const refreshTools = () => getTools().then(setTools).catch(() => {})
  const refreshSkills = () => getSkills().then((r) => setSkills(r.skills || [])).catch(() => {})

  useEffect(() => {
    refreshSessions()
    refreshTools()
    refreshSkills()
    getSettings().then(setSettings).catch(() => {})
    const t = setInterval(refreshTools, 8000) // 插件热替换后自动刷新状态
    return () => clearInterval(t)
  }, [])

  useEffect(() => { bottomRef.current?.scrollIntoView({ behavior: 'smooth' }) }, [messages])

  // ---------------- @ 引用文件 / / 调用技能 补全 ----------------
  /// 根据光标前的文本判断是否处于 @ 或 / 补全态
  function detectMention(text, pos) {
    const before = text.slice(0, pos)
    let m = before.match(/(^|\s)@([^\s]*)$/)
    if (m) return { type: '@', start: pos - m[2].length - 1, query: m[2] }
    m = before.match(/^\/([^\s]*)$/)
    if (m) return { type: '/', start: 0, query: m[1] }
    return null
  }

  async function ensureFiles() {
    if (allFilesRef.current || !current) return
    try { allFilesRef.current = await getFiles(current.id, '') } catch { allFilesRef.current = [] }
  }

  useEffect(() => {
    if (!mention) { setMentionItems([]); return }
    let alive = true
    if (mention.type === '/') {
      // 模糊匹配：技能名子序列命中（如 /fs → find-skills），其次描述命中；按评分排序
      const items = skills
        .map((s) => {
          const m = fuzzyMatch(mention.query, s.name)
          if (m) return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: m.score, hl: m.idx.map((i) => i + 1) }
          const d = s.description ? fuzzyMatch(mention.query, s.description) : null
          if (d) return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: d.score - 5, hl: [] }
          return null
        })
        .filter(Boolean)
        .sort((a, b) => b.score - a.score)
        .slice(0, 50)
      setMentionItems(items)
    } else {
      ensureFiles().then(() => {
        if (!alive) return
        const q = mention.query.toLowerCase()
        setMentionItems((allFilesRef.current || [])
          .filter((f) => f.toLowerCase().includes(q))
          .slice(0, 50)
          .map((f) => ({ key: f, title: f, sub: '', kind: '文件' })))
      })
    }
    return () => { alive = false }
  }, [mention, skills])

  function applyMention(item) {
    const ta = taRef.current
    if (!ta || !mention) return
    const pos = ta.selectionStart
    const m = detectMention(input, pos)
    const start = m ? m.start : mention.start
    const insert = mention.type === '@' ? `@${item.key} ` : `/${item.key} `
    const next = input.slice(0, start) + insert + input.slice(pos)
    setInput(next)
    setMention(null)
    const caret = start + insert.length
    requestAnimationFrame(() => { ta.focus(); ta.setSelectionRange(caret, caret) })
  }

  function insertTrigger(ch) {
    const ta = taRef.current
    const next = input + ch
    setInput(next)
    setMention(detectMention(next, next.length))
    setMentionIdx(0)
    ta?.focus()
  }

  useEffect(() => {
    const ta = taRef.current
    if (!ta) return
    ta.style.height = 'auto'
    ta.style.height = `${Math.min(ta.scrollHeight, 168)}px`
  }, [input])

  async function openSession(s) {
    setCurrent(s)
    allFilesRef.current = null
    try { setMessages(backfillToolArgs(await getMessages(s.id))) } catch (e) { setError(String(e.message || e)) }
  }

  async function startSession(cwd) {
    if (!cwd) return
    try {
      const s = await createSession(cwd)
      setShowNew(false)
      await refreshSessions()
      allFilesRef.current = null
      setCurrent(s); setMessages([])
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handlePickWorkspace() {
    try {
      const r = await pickWorkspace()
      if (!r.cwd) return // 用户取消
      await startSession(r.cwd)
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handleNewWorkspace() {
    try {
      const r = await newWorkspace()
      await startSession(r.cwd)
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handleDelete(s, ev) {
    ev.stopPropagation()
    try {
      await deleteSession(s.id)
      if (current?.id === s.id) { setCurrent(null); setMessages([]) }
      refreshSessions()
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handleSend() {
    if (!current || !input.trim() || busy) return
    const content = input.trim()
    setInput(''); setBusy(true); setError(''); setMention(null)
    const startedAt = Date.now()
    setMessages((m) => [...m,
      { id: Date.now(), role: 'user', content },
      { id: Date.now() + 1, role: 'assistant', content: '', streaming: true },
    ])
    const ctrl = new AbortController()
    abortRef.current = ctrl
    try {
      await streamChat(current.id, content, (ev) => {
        setMessages((prev) => {
          const copy = [...prev]
          const last = copy[copy.length - 1]
          if (ev.type === 'delta') {
            copy[copy.length - 1] = { ...last, content: (last.content || '') + ev.text }
          } else if (ev.type === 'tool_start') {
            copy.splice(copy.length - 1, 0, {
              id: `t-${ev.call_id || Date.now()}`, role: 'tool', call_id: ev.call_id,
              tool_name: ev.tool, tool_args: JSON.stringify(ev.args), running: true,
            })
          } else if (ev.type === 'tool_result') {
            let ti = copy.findIndex((m) => m.role === 'tool' && m.call_id && m.call_id === ev.call_id)
            if (ti < 0) ti = copy.findIndex((m) => m.role === 'tool' && m.tool_name === ev.tool && m.tool_result === undefined)
            if (ti >= 0) copy[ti] = { ...copy[ti], tool_result: ev.result, running: false, elapsed_ms: ev.elapsed_ms }
          } else if (ev.type === 'error') {
            copy[copy.length - 1] = { ...last, content: `${last.content || ''}\n\n[错误] ${ev.message}` }
          } else if (ev.type === 'done') {
            const text = ev.text && last.content !== ev.text ? ev.text : last.content
            copy[copy.length - 1] = { ...last, content: text, elapsed: fmtDuration(Date.now() - startedAt) }
          }
          return copy
        })
      }, ctrl.signal)
    } catch (e) {
      if (e.name !== 'AbortError') setError(String(e.message || e))
    } finally {
      setBusy(false)
      setMessages((prev) => prev.map((m) => ({
        ...m, streaming: false, running: m.role === 'tool' ? false : m.running,
      })))
      refreshSessions()
    }
  }

  function handleStop() {
    abortRef.current?.abort()
    setBusy(false)
  }

  async function openSettings() {
    try { setSettings(await getSettings()) } catch { /* 保留已有值 */ }
    setShowSettings(true)
  }

  async function saveSettings() {
    try {
      await putSettings(settings)
      setShowSettings(false)
    } catch (e) { setError(String(e.message || e)) }
  }

  // 侧边栏：任务（全部会话按时间倒序）与工作区（按 cwd 分组）
  const groups = {}
  for (const s of sessions) (groups[s.cwd] = groups[s.cwd] || []).push(s)
  const wsList = Object.entries(groups)
    .map(([cwd, list]) => ({ cwd, list: [...list].sort((a, b) => (b.updated_at || b.created_at || '').localeCompare(a.updated_at || a.created_at || '')) }))
    .sort((a, b) => (b.list[0]?.updated_at || b.list[0]?.created_at || '').localeCompare(a.list[0]?.updated_at || a.list[0]?.created_at || ''))
  const activeModel = settings?.llm_models?.find((m) => m.name === settings.llm_active) || settings?.llm_models?.[0]
  const modelLabel = activeModel ? (activeModel.name || activeModel.model || '未命名模型') : '内置 mock'

  function updateModel(i, patch) {
    setSettings((s) => ({ ...s, llm_models: s.llm_models.map((m, j) => (j === i ? { ...m, ...patch } : m)) }))
  }
  function addModel() {
    setSettings((s) => ({
      ...s,
      llm_models: [...(s.llm_models || []),
        { name: '新模型', base_url: '', api_key: '', model: '', context_window: 0, max_tokens: 0, vision: false }],
    }))
  }
  function removeModel(i) {
    setSettings((s) => {
      const models = s.llm_models.filter((_, j) => j !== i)
      const active = models.some((m) => m.name === s.llm_active) ? s.llm_active : (models[0]?.name || '')
      return { ...s, llm_models: models, llm_active: active }
    })
  }
  function setActiveModel(name) { setSettings((s) => ({ ...s, llm_active: name })) }

  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand"><span className="logo">C</span> Coder</div>
        <button className="new-btn" onClick={() => setShowNew(true)}>＋ 新建任务</button>
        <div className="session-list">
          {/* 任务：按工作区分组，展开显示各会话，右侧 + 直接开新会话 */}
          <div className="side-section">
            <div className="side-head" onClick={() => setShowTasks(!showTasks)}>
              <span className={`chev ${showTasks ? 'open' : ''}`}><IcoChevron size={12} /></span>
              <span className="side-head-title">任务</span>
              <span className="badge">{sessions.length}</span>
            </div>
            {showTasks && wsList.map(({ cwd, list }) => {
              const open = wsOpen[cwd] !== false
              return (
                <div key={cwd} className="ws-block">
                  <div className="ws-row" onClick={() => setWsOpen((m) => ({ ...m, [cwd]: !open }))} title={cwd}>
                    <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={12} /></span>
                    <span className="ws-icon"><IcoFolder size={14} /></span>
                    <span className="ws-name">{wsBasename(cwd)}</span>
                    <span className="badge">{list.length}</span>
                    <span
                      className="ws-plus"
                      title="在此工作区开启新会话"
                      onClick={(e) => { e.stopPropagation(); startSession(cwd) }}
                    >＋</span>
                  </div>
                  {open && list.map((s) => (
                    <SessionRow key={s.id} s={s} current={current} onOpen={openSession} onDelete={handleDelete} />
                  ))}
                </div>
              )
            })}
            {sessions.length === 0 && <div className="empty">暂无会话</div>}
          </div>
        </div>
        <div className="sidebar-footer">
          <button className="footer-btn" onClick={() => setShowTools(true)}>🔌 插件 <span className="badge">{tools.length} 在线</span></button>
          <button className="footer-btn" onClick={openSettings}>⚙ 设置</button>
        </div>
      </aside>

      <main className="main">
        {current ? (
          <>
            <div className="chat-head">
              <span>工作目录</span>
              <span className="chip">{current.cwd}</span>
              <span className="spacer" />
              <span className="dim-text">工具 {tools.reduce((n, p) => n + (p.tools?.length || 0), 0)} 个</span>
            </div>
            <div className="messages">
              <div className="messages-inner">
                {messages.map((m) => <MessageView key={m.id} msg={m} />)}
                {messages.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
                <div ref={bottomRef} />
              </div>
            </div>
            <div className="composer-wrap">
              <div className="composer">
                {mention && mentionItems.length > 0 && (
                  <div className="mention-pop">
                    {mentionItems.map((it, i) => (
                      <div
                        key={it.key}
                        className={`mention-item ${i === mentionIdx ? 'active' : ''}`}
                        onMouseDown={(e) => { e.preventDefault(); applyMention(it) }}
                        onMouseEnter={() => setMentionIdx(i)}
                      >
                        <span className="mi-kind">{it.kind}</span>
                        <span className="mi-title">{it.hl && it.hl.length ? <Fuzzy text={it.title} idx={it.hl} /> : it.title}</span>
                        {it.sub && <span className="mi-sub">{it.sub}</span>}
                      </div>
                    ))}
                  </div>
                )}
                <textarea
                  ref={taRef}
                  value={input}
                  rows={2}
                  placeholder={busy ? 'Agent 执行中…' : '输入任务，例如：给我写个 README（@ 引用文件 · / 调用技能 · Enter 发送）'}
                  onChange={(e) => {
                    setInput(e.target.value)
                    setMention(detectMention(e.target.value, e.target.selectionStart))
                    setMentionIdx(0)
                  }}
                  onKeyDown={(e) => {
                    if (mention && mentionItems.length > 0) {
                      if (e.key === 'ArrowDown') { e.preventDefault(); setMentionIdx((i) => (i + 1) % mentionItems.length); return }
                      if (e.key === 'ArrowUp') { e.preventDefault(); setMentionIdx((i) => (i - 1 + mentionItems.length) % mentionItems.length); return }
                      if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); applyMention(mentionItems[mentionIdx]); return }
                      if (e.key === 'Escape') { setMention(null); return }
                    }
                    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); handleSend() }
                  }}
                  onBlur={() => setTimeout(() => setMention(null), 150)}
                />
                <div className="composer-bar">
                  <span className="bar-hint">
                    <span className="hint-key" title="引用工作目录中的文件" onClick={() => insertTrigger('@')}>@ 引用文件</span>
                    {' · '}
                    <span className="hint-key" title="调用技能" onClick={() => insertTrigger('/')}>/ 调用技能</span>
                  </span>
                  <span className="spacer" />
                  <span className="model-chip" onClick={openSettings}>
                    {modelLabel} <IcoChevron size={11} />
                  </span>
                  {busy
                    ? <button className="send stop" title="停止" onClick={handleStop}><span className="stop-sq" /></button>
                    : <button className="send" title="发送" disabled={!input.trim()} onClick={handleSend}><IcoUp /></button>}
                </div>
              </div>
            </div>
          </>
        ) : (
          <div className="empty big">
            <h2>Coder — AI 编程服务器</h2>
            <p>网页即 GUI。选择或新建一个任务会话，工作目录即执行隔离边界。</p>
            <button className="btn primary" onClick={() => setShowNew(true)}>＋ 新建任务</button>
          </div>
        )}
        {error && <div className="error-bar" onClick={() => setError('')}>{error}（点击关闭）</div>}
      </main>

      {showNew && (
        <div className="modal-mask" onClick={() => setShowNew(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>新建任务</h3>
            <p className="hint" style={{ marginTop: 0 }}>选择任务的工作区（即执行隔离边界），无需手动输入路径。</p>
            <div className="new-actions">
              <button className="btn primary full" onClick={handlePickWorkspace}>📂 打开已有工作区…</button>
              <button className="btn full" onClick={handleNewWorkspace}>
                ✨ 新建工作区
                <div className="sub">~/.coder/workspace/{fmtLocalDate(new Date())}</div>
              </button>
            </div>
            <div className="modal-actions">
              <button className="btn" onClick={() => setShowNew(false)}>取消</button>
            </div>
          </div>
        </div>
      )}

      {showSettings && settings && (
        <div className="modal-mask" onClick={() => setShowSettings(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>设置</h3>

            <div className="section-title">
              模型（{settings.llm_models?.length || 0}）
              <button className="btn small" onClick={addModel}>＋ 添加模型</button>
            </div>
            {(settings.llm_models || []).map((m, i) => (
              <div key={i} className={`model-card ${settings.llm_active === m.name ? 'active' : ''}`}>
                <div className="model-row">
                  <input className="model-name" value={m.name} placeholder="模型显示名"
                    onChange={(e) => updateModel(i, { name: e.target.value })} />
                  <label className="chk" title="该模型是否支持图片输入">
                    <input type="checkbox" checked={!!m.vision}
                      onChange={(e) => updateModel(i, { vision: e.target.checked })} /> 支持图片
                  </label>
                  {settings.llm_active === m.name
                    ? <span className="active-tag">当前</span>
                    : <button className="btn small" onClick={() => setActiveModel(m.name)}>设为当前</button>}
                  <button className="btn small danger" onClick={() => removeModel(i)}>删除</button>
                </div>
                <input value={m.base_url} placeholder="Base URL，如 https://api.example.com/v1（留空该模型不启用）"
                  onChange={(e) => updateModel(i, { base_url: e.target.value })} />
                <input type="password" value={m.api_key} placeholder="API Key"
                  onChange={(e) => updateModel(i, { api_key: e.target.value })} />
                <input value={m.model} placeholder="模型 ID，如 gpt-4o / claude-opus-4-6-thinking"
                  onChange={(e) => updateModel(i, { model: e.target.value })} />
                <div className="model-row">
                  <label className="num">上下文窗口
                    <input type="number" min="0" step="1000" value={m.context_window || ''} placeholder="如 128000"
                      onChange={(e) => updateModel(i, { context_window: Number(e.target.value) || 0 })} />
                  </label>
                  <label className="num">最大输出
                    <input type="number" min="0" step="1000" value={m.max_tokens || ''} placeholder="如 8192（0=默认）"
                      onChange={(e) => updateModel(i, { max_tokens: Number(e.target.value) || 0 })} />
                  </label>
                </div>
              </div>
            ))}
            <p className="hint">上下文窗口用于自动裁剪历史（0 = 不限制）；最大输出为 0 时使用上游默认。</p>

            <label>Agent 最大迭代次数（一轮 LLM 调用 + 工具执行计一次，留空/0 = 默认 200）</label>
            <input type="number" min="0" step="1" value={settings.max_iterations ?? ''}
              placeholder="默认 200"
              onChange={(e) => setSettings({ ...settings, max_iterations: Number(e.target.value) || 0 })} />

            <label>技能目录（Skills）</label>
            <input value={settings.skills_dir || ''} placeholder="%USERPROFILE%\.agents\skills"
              onChange={(e) => setSettings({ ...settings, skills_dir: e.target.value })} />

            <label>系统附加指令</label>
            <textarea rows={3} value={settings.system_prompt}
              onChange={(e) => setSettings({ ...settings, system_prompt: e.target.value })} />

            <div className="modal-actions">
              <button className="btn" onClick={() => setShowSettings(false)}>取消</button>
              <button className="btn primary" onClick={saveSettings}>保存</button>
            </div>
          </div>
        </div>
      )}

      {showTools && (
        <div className="modal-mask" onClick={() => setShowTools(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>已注册插件（{tools.length}）</h3>
            {tools.length === 0 && <p className="hint">addon/ 目录下暂无在线插件</p>}
            {tools.map((p) => (
              <div key={p.name} className="plugin-card">
                <div className="plugin-head">
                  <span className="dot ok" /><b>{p.name}</b>
                  <span className="hint">v{p.version} · {p.base_url}</span>
                </div>
                <ul>
                  {p.tools.map((t) => <li key={t.name}><code>{t.name}</code> — {t.description}</li>)}
                </ul>
              </div>
            ))}
            <p className="hint">热替换：把新编译的 xxx-tool.exe 复制为 addon/xxx-tool.exe.new，主程序自动完成换装。</p>

            <h3 style={{ marginTop: 18 }}>技能（{skills.length}）</h3>
            {skills.length === 0 && <p className="hint">技能目录下暂无技能（每个技能 = 一个含 SKILL.md 的子目录）</p>}
            {skills.map((s) => (
              <div key={s.name} className="plugin-card">
                <div className="plugin-head">
                  <span className="dot ok" /><b>{s.name}</b>
                </div>
                <div className="skill-desc">{s.description || '（无描述）'}</div>
              </div>
            ))}
            <div className="modal-actions"><button className="btn" onClick={() => setShowTools(false)}>关闭</button></div>
          </div>
        </div>
      )}
    </div>
  )
}
