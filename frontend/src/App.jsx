import React, { useEffect, useMemo, useRef, useState } from 'react'
import { marked } from 'marked'
import katex from 'katex'
import 'katex/dist/katex.min.css'
import DOMPurify from 'dompurify'
import {
  getSessions, getMessages, createSession, deleteSession, getRoles, getAgents,
  getSettings, putSettings, getTools, getSkills, getFiles,
  getRules, getSessionTokens,
  pickWorkspace, newWorkspace,
  getMcpServers, mcpAction, mcpSetEnabled,
  listDirs, addBookmark, removeBookmark,
  startChat, getActiveRun, cancelRun, subscribeRun,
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
const IcoTerminal = (p) => <Svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M7 10l2.5 2L7 14M12.5 14H17" /></Svg>
const IcoFolder = (p) => <Svg {...p}><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></Svg>
const IcoFile = (p) => <Svg {...p}><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" /><path d="M14 3v5h5" /></Svg>
const IcoEdit = (p) => <Svg {...p}><path d="M12 20h9" /><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" /></Svg>
const IcoWrench = (p) => <Svg {...p}><path d="M14.7 6.3a4 4 0 0 0 5 5l-9.4 9.4a2.8 2.8 0 0 1-4-4z" /></Svg>
const IcoClock = (p) => <Svg {...p}><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></Svg>
const IcoChevron = ({ size = 13 }) => <Svg size={size}><path d="M6 9l6 6 6-6" /></Svg>
const IcoUp = (p) => <Svg strokeWidth="2.2" {...p}><path d="M12 19V5M5 12l7-7 7 7" /></Svg>

/// Token 数紧凑格式：&lt;1000 → "950"；&lt;10k → "9.5k"；&lt;10m → "150k"；&ge;10m → "8.1m"。
/// 与 octopus 顶栏展示口径一致，用于「输入总 / 输出总 / 当前上下文」四段。
const fmtToken = (n) => {
  const v = Math.max(0, Number(n) || 0)
  if (v < 1000) return String(v)
  if (v < 10_000) return (v / 1000).toFixed(1).replace(/\.0$/, '') + 'k'
  if (v < 10_000_000) return (v / 1000).toFixed(v < 100_000 ? 1 : 0).replace(/\.0$/, '') + 'k'
  return (v / 1_000_000).toFixed(1).replace(/\.0$/, '') + 'm'
}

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
function MarkdownBody({ html }) {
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
  }, [html])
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

function Markdown({ text }) {
  if (!text) return null
  const html = DOMPurify.sanitize(marked.parse(String(text)))
  return <MarkdownBody html={html} />
}

/// 消息装饰：为渲染补充展示派生字段（不改后端数据）：
/// 1. 同轮（同一 assistant tool_calls）并发的多个 tool 消息，首个标记 group_start + group_size，
///    渲染时插入「本轮 N 个工具并行执行」分组头，避免被读成先后依赖。
/// 2. run_background 启动的后台任务与后续 wait_task / get_task_output / kill_task 关联：
///    按 task_id 精确匹配（从 run_background 的 tool_result 提取），
///    把后台命令注入 wait 系卡片（msg.bg_cmd），摘要不再显示裸 task_id。
function decorateMessages(msgs) {
  const out = [...msgs]
  // --- 并行分组：同一个 assistant tool_calls 轮连续排布的多个 tool 消息归为一组 ---
  // 后端按 calls 顺序落库：assistant(带 tool_calls) → tool × N（连续）→ 下一轮 assistant/文本。
  // 因此连续 tool 且前一个是 assistant(tool_calls) 的第一条，就是该组起点。
  for (let i = 0; i < out.length; i++) {
    const m = out[i]
    if (m.role !== 'tool') continue
    const prev = out[i - 1]
    const isFirstAfterAssistant = prev && prev.role === 'assistant'
    const nxtTool = out[i + 1] && out[i + 1].role === 'tool'
    if (isFirstAfterAssistant && nxtTool) {
      let size = 1
      for (let j = i + 1; j < out.length && out[j].role === 'tool'; j++) size++
      m.group_start = true
      m.group_size = size
    }
  }
  // --- 后台任务：run_background → task_id → 命令 映射（task_id 出自其 tool_result 的“任务 ID:”行）---
  const cmdByTask = {}
  for (const m of out) {
    if (m.role !== 'tool' || m.tool_name !== 'run_background') continue
    const res = parseJson(m.tool_result)
    const outText = typeof res?.output === 'string' ? res.output : ''
    const mm = /任务\s*ID[:：]\s*(\S+)/.exec(outText)
    if (!mm) continue
    const args = parseJson(m.tool_args) || {}
    if (typeof args.command === 'string' && args.command.trim()) {
      cmdByTask[mm[1]] = args.command.trim()
    }
  }
  for (const m of out) {
    if (m.role !== 'tool' || !(m.tool_name === 'wait_task' || m.tool_name === 'get_task_output' || m.tool_name === 'kill_task')) continue
    const args = parseJson(m.tool_args) || {}
    const id = String(args.task_id || '')
    if (cmdByTask[id]) m.bg_cmd = cmdByTask[id]
  }
  return out
}

// ---------------- 工具调用：紧凑可折叠行 ----------------
/// 本地时区日期（toISOString 是 UTC，UTC+8 早上 8 点前会显示前一天）
const fmtLocalDate = (d) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
/// 工作目录显示名（取最后一段路径）
const wsBasename = (cwd) => cwd.split(/[\\/]/).filter(Boolean).pop() || cwd

function SessionRow({ s, current, onOpen, onDelete }) {
  // 运行标记由后端最新任务摘要提供（active_run）：刷新/切换会话后仍准确
  const running = s.active_run && (s.active_run.status === 'pending' || s.active_run.status === 'running')
  return (
    <div
      className={`session ${current?.id === s.id ? 'active' : ''}`}
      onClick={() => onOpen(s)}
      title={s.cwd}
    >
      <span className="s-title">{s.title || '任务'}</span>
      {running && <span className="s-run" title="该会话正在执行中" />}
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
  run_background: { label: '后台运行命令', icon: 'terminal', kind: 'command', key: 'command' },
  wait_task: { label: '等待后台任务完成', icon: 'clock', kind: 'path', key: 'task_id' },
  get_task_output: { label: '读取后台任务输出', icon: 'file', kind: 'path', key: 'task_id' },
  kill_task: { label: '终止后台任务', icon: 'wrench', kind: 'path', key: 'task_id' },
  read_file: { label: '读取文件', icon: 'file', kind: 'path', key: 'path' },
  write_file: { label: '写入文件', icon: 'pencil', kind: 'path', key: 'path' },
  list_dir: { label: '列出目录', icon: 'folder', kind: 'path', key: 'path' },
  use_skill: { label: '读取技能', icon: 'file', kind: 'name', key: 'name' },
  spawn_subagent: { label: '派发子代理', icon: 'tool', kind: 'subagent' },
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

/// wait_task / get_task_output / kill_task 摘要：关联同组 run_background 的真实命令，否则显示裸 task_id。
/// （无 run_background 的记录如旧版历史会回退到裸 task_id。）
function describeTaskCard(msg, args, meta) {
  const id = String(args[meta.key] || '')
  if (!id) return ''
  const cmd = msg.bg_cmd
  return cmd ? `#${id.slice(-4)} ${cmd}` : id
}

function ToolRow({ msg }) {
  const args = parseJson(msg.tool_args) || {}
  const meta = TOOL_META[msg.tool_name] || { label: msg.tool_name || '工具', icon: 'tool', kind: 'path', key: 'path' }
  const Icon = TOOL_ICONS[meta.icon] || IcoWrench
  const res = parseJson(msg.tool_result)
  const failed = res && res.ok === false
  const done = !!msg.tool_result
  const [open, setOpen] = useState(false)
  const startRef = useRef(Date.now())   // 运行计时起点（挂载时刻 ≈ tool_start 到达）
  const [nowMs, setNowMs] = useState(() => Date.now())

  // 工具运行中：每秒刷新当前时间，驱动「⚙ 运行中 · 12s」计时；tool_result 到达后停表
  useEffect(() => {
    if (!msg.running) return
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [msg.running])

  useEffect(() => { if (failed) setOpen(true) }, [failed])

  let summary = ''
  if (meta.kind === 'subagent') {
    const tasks = Array.isArray(args.tasks) ? args.tasks : []
    summary = tasks.length ? `${tasks.length} 个子任务` : (args.task || '')
  } else if (msg.tool_name === 'wait_task' || msg.tool_name === 'get_task_output' || msg.tool_name === 'kill_task') {
    summary = describeTaskCard(msg, args, meta)
  } else {
    summary = args[meta.key] || ''
  }
  const body = res ? (res.output ?? res.error) : ''
  const bodyText = typeof body === 'string' ? body : JSON.stringify(body ?? '', null, 2)
  const duration = msg.elapsed_ms ?? (res && res.duration_ms)

  return (
    <div className={`tool ${open ? 'open' : ''}`}>
      <div className="tool-row" onClick={() => setOpen(!open)}>
        <span className="ico"><Icon /></span>
        <span className="label">{meta.label}</span>
        {summary && <span className="meta" title={String(summary)}>{String(summary)}</span>}
        {msg.running && <span className="state running"><span className="spinner" />运行中 · {fmtDuration(nowMs - startRef.current)}</span>}
        {(failed || done) && <span className="state">
          {failed && <span className="err-text">✗ 运行失败{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
          {!failed && done && <span className="ok-text">✓ 运行成功{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
        </span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="tool-body">
        {meta.kind === 'command' && args.command && <CodeBlock lang="bash" code={String(args.command)} />}
        {meta.kind === 'path' && args.path && <div className="kv">路径：<code>{String(args.path)}</code></div>}
        {meta.kind === 'name' && summary && <div className="kv">技能：<code>{String(summary)}</code></div>}
        {meta.kind === 'subagent' && Array.isArray(args.tasks) && args.tasks.map((t, i) => (
          <div key={i} className="kv">子任务 {i + 1}：<code>{String(t.name || t.task || '')}</code></div>
        ))}
        {done && meta.kind === 'subagent' && Array.isArray(res?.results) && res.results.map((r, i) => (
          <div key={i} className="subagent-result">
            <div className="kv">返回 · {String(r.name || '')} · <span className={r.status === 'failed' ? 'err-text' : (r.status === 'done' ? 'ok-text' : 'dim-text')}>{r.status || 'done'}</span></div>
            {typeof r.result === 'string' && r.result && <pre className="result-preview">{r.result.length > 4000 ? `${r.result.slice(0, 4000)}\n…（已截断）` : r.result}</pre>}
            {r.status === 'failed' && typeof r.error === 'string' && r.error && <pre className="result-preview">{r.error}</pre>}
          </div>
        ))}
        {done && bodyText && <pre className="result-preview">{bodyText.length > 4000 ? `${bodyText.slice(0, 4000)}\n…（已截断）` : bodyText}</pre>}
      </div>
    </div>
  )
}

// ---------------- 消息 ----------------
function fmtDuration(ms) {
  const s = Math.max(1, Math.round(ms / 1000))
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`
}

/// 流式中显示原始文本，避免每个 delta 都跑 marked + DOMPurify。
/// 注意：流式与最终（Markdown）两态必须**同样剥掉开头换行**，否则 streaming→done 切换瞬间
/// 内容会因空行差一跳（视觉闪烁）。
function AssistantBody({ msg }) {
  // pre-wrap 会把文本开头的换行(模型常以 \n 开头/工具后先空行)渲染成整行空白 → 剥掉，避免工具卡与文字间出现大空隙
  const text = (msg.content || '').replace(/^\n+/, '')
  if (msg.streaming) {
    return <div className="assistant-body assistant-body-streaming">{text}</div>
  }
  return <div className="assistant-body"><Markdown text={text} /></div>
}

/// 阶段指示（发送后/思考/工具执行等空白期给用户反馈，避免"发送了却没反应"）
/// 渲染为底部固定状态条，不插入消息流 → 永不批量、不与工具卡片纠缠。
/// 仅当当前活跃气泡为空（没有文字在流）时才显示，文字流式出现后自动隐藏。
const PHASE_LABEL = { thinking: '正在思考…', tool: '工具执行中…', subagent: '子代理执行中…' }
function WorkChip({ phase, visible }) {
  if (!phase || !visible) return null
  return (
    <div className="work-chip">
      <span className="work-dots"><i /><i /><i /></span>
      <span>{PHASE_LABEL[phase] || '工作中…'}</span>
    </div>
  )
}

/// MCP server 卡片（设置页）：连接状态 + 工具清单（可展开）+ 重连/断开/启用。
/// 状态语义：connected 正常 / failed 连接失败（红色，展示原因）/ idle 未连接（灰，lazy 未触发）/
/// connecting 连接中（脉冲）。未连接时高亮「重连」以引导操作。
function McpCard({ s, busy, onReconnect, onStop, onToggle }) {
  const [toolsOpen, setToolsOpen] = useState(false)
  const connected = s.status === 'connected'
  const tools = Array.isArray(s.tools) ? s.tools : []
  const statusText = { connected: '已连接', connecting: '连接中', failed: '失败', idle: '未连接' }[s.status] || s.status
  return (
    <div className={`mcp-card ${connected ? 'ok' : ''} ${s.status === 'failed' ? 'bad' : ''}`}>
      <div className="mcp-head">
        <span className={`mcp-dot ${s.status}`} title={s.status} />
        <b className="mcp-name" title={s.name}>{s.name}</b>
        <span className="mcp-meta" title={`传输：${s.transport}；生命周期：${s.lifecycle}`}>{s.transport} · {s.lifecycle}</span>
        <span className={`mcp-status ${s.status}`}>{statusText}</span>
        {s.enabled === false && <span className="mcp-off">已禁用</span>}
      </div>
      {s.error && <div className="mcp-error" title={s.error}>{s.error}</div>}
      <div className="mcp-tools">
        {connected
          ? (tools.length
            ? <>
                <span className="mcp-tools-sum" onClick={() => setToolsOpen(!toolsOpen)}>
                  共 {tools.length} 个工具 {tools.length > 6 && <span className={`chev ${toolsOpen ? 'open' : ''}`}><IcoChevron size={11} /></span>}
                </span>
                <span className="mcp-tools-names">
                  <code>{toolsOpen ? tools.join('</code> <code>') : tools.slice(0, 6).join('</code> <code>')}{!toolsOpen && tools.length > 6 ? ' …' : ''}</code>
                </span>
              </>
            : '0 个工具')
          : (s.enabled === false ? '已禁用' : '未连接，无工具')}
      </div>
      <div className="mcp-actions">
        <label className="chk" title="启用/禁用该 server（禁用立即断开并移除工具）">
          <input type="checkbox" checked={s.enabled !== false} disabled={busy}
            onChange={(e) => onToggle(e.target.checked)} /> 启用
        </label>
        <span className="spacer" />
        <button className="btn small" disabled={busy || s.status === 'connecting'}
          onClick={onReconnect}>重连</button>
        <button className="btn small" disabled={busy || !connected}
          onClick={onStop}>断开</button>
      </div>
    </div>
  )
}

/// 压缩检查点卡片：展示 role="summary" 的上下文压缩结果（默认折叠，点击展开摘要正文）。
/// content 可能是检查点纯文本（<compacted-summary>…</compacted-summary>）或旧版 JSON。
function SummaryCard({ msg }) {
  const meta = parseJson(msg.content)
  // 新版持久化是 JSON 信封 {summary, checkpoint, tokens_before, tokens_after, dropped_count}
  const env = meta && typeof meta === 'object' && !Array.isArray(meta) ? meta : null
  const summary = (env && typeof env.summary === 'string') ? env.summary : (msg.content || '')
  const dropped = env ? env.dropped_count : null
  const before = env ? env.tokens_before : null
  const after = env ? env.tokens_after : null
  const [open, setOpen] = useState(false)
  // 被取代的历史行（替换语义下不再进入上下文），前端默认隐藏；此卡片是它们的替身。
  return (
    <div className={`summary-card ${open ? 'open' : ''}`}>
      <div className="summary-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">上下文压缩检查点</span>
        {dropped > 0 && <span className="meta">{dropped} 条早期消息已折叠</span>}
        {before > 0 && after > 0 && <span className="meta dim-text">≈{before} → {after} tokens</span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="summary-body">
        <Markdown text={summary} />
      </div>
    </div>
  )
}

/// 角色标记解析：正文以 ⟦role:<名>|<指纹>⟧ 开头（默认身份名 = `*`）时返回 {name, body}。
const ROLE_MARK_RE = /^⟦role:([^|⟧]*)\|([^⟧]*)⟧\n?/

function parseRoleNotice(content) {
  const m = ROLE_MARK_RE.exec(content || '')
  if (!m) return null
  return { name: m[1] === '*' ? '' : m[1], body: (content || '').slice(m[0].length) }
}

/// 角色指令消息卡片：主 agent 采纳/切换角色时由服务端追加（末尾 user 消息）。
/// 默认身份 + 空正文 = 「恢复默认身份」的收尾标记，不渲染。
function RoleNoticeCard({ msg, parsed }) {
  const [open, setOpen] = useState(false)
  if (!parsed.name) return null
  return (
    <div className={`role-notice ${open ? 'open' : ''}`}>
      <div className="role-notice-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">角色指令</span>
        <span className="name">{parsed.name}</span>
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="role-notice-body">
        <Markdown text={parsed.body} />
      </div>
    </div>
  )
}

/// 上下文段标记：正文以 ⟦ctx⟧ 开头（首轮注入的 user 消息：技能 / 项目规则 / MCP 状态 等）。
/// 单独解析以便渲染为可折叠卡片，避免大段工作区规则以裸气泡淹没对话。
const CTX_MARK = '⟦ctx⟧'

function parseContextNotice(content) {
  const c = content || ''
  if (!c.startsWith(CTX_MARK)) return null
  return { body: c.slice(CTX_MARK.length).replace(/^\n+/, '') }
}

/// 工作区上下文卡片：内容随工作区变化（技能/项目规则/MCP 连接状态），默认折叠。
function ContextCard({ parsed }) {
  const [open, setOpen] = useState(false)
  // 概要用**已知的顶层分段名**（正文内的 AGENTS.md 标题不算），只在存在时展示
  const KNOWN = ['可用技能', '子代理协作', '项目规则', 'MCP 连接状态']
  const sections = KNOWN.filter((t) => parsed.body.includes(`## ${t}`))
  const bytes = new Blob([parsed.body]).size
  return (
    <div className={`ctx-notice ${open ? 'open' : ''}`}>
      <div className="ctx-notice-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">工作区上下文</span>
        {sections.length > 0 && <span className="meta">{sections.join(' · ')}</span>}
        <span className="meta dim-text">{bytes > 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${bytes} B`}</span>
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="ctx-notice-body">
        <Markdown text={parsed.body} />
      </div>
    </div>
  )
}

function MessageView({ msg }) {
  if (msg.role === 'summary') {
    return <SummaryCard msg={msg} />
  }
  if (msg.role === 'user') {
    const cn = parseContextNotice(msg.content)
    if (cn) return <ContextCard parsed={cn} />
    const rn = parseRoleNotice(msg.content)
    if (rn) {
      const card = <RoleNoticeCard msg={msg} parsed={rn} />
      // 恢复默认身份的标记（无角色名）无需渲染；但若正文非空（如普通消息以标记开头）仍按普通消息走
      return rn.name ? card : null
    }
    return <div className="msg-user"><div className="bubble"><Markdown text={msg.content} /></div></div>
  }
  if (msg.role === 'assistant') {
    const text = (msg.content || '').trim()
    if (!text) return null
    return <div className="msg-assistant"><AssistantBody msg={msg} /></div>
  }
  if (msg.group_start) {
    return <><div className="tool-group">↳ 本轮 {msg.group_size} 个工具并行执行</div><ToolRow msg={msg} /></>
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
  const [busy, setBusy] = useState(false)   // 当前视图会话是否有回合在跑（切到运行中会话时恢复 true）
  const [runPhase, setRunPhase] = useState(null)   // 回合反馈阶段：thinking / tool / subagent / null
  const [showNew, setShowNew] = useState(false)
  const [showTasks, setShowTasks] = useState(true)     // 侧栏「任务」列表折叠
  const [wsOpen, setWsOpen] = useState({})             // 各工作区分组折叠（默认展开）
  const [settings, setSettings] = useState(null)
  const [showSettings, setShowSettings] = useState(false)
  const [showTools, setShowTools] = useState(false)
  const [modelSecOpen, setModelSecOpen] = useState(true)    // 设置页：模型分区折叠
  const [genSecOpen, setGenSecOpen] = useState(true)        // 设置页：通用分区折叠
  const [mcpSecOpen, setMcpSecOpen] = useState(true)        // 设置页：MCP 分区折叠
  const [mcpServers, setMcpServers] = useState([])
  const [mcpBusy, setMcpBusy] = useState('')                // 正在操作（重连/断开/启停）的 server 名
  const [modelPickerOpen, setModelPickerOpen] = useState(false) // 输入框模型切换下拉
  const [roles, setRoles] = useState([])                        // 当前工作区可用角色（.coder/roles/）
  const [role, setRole] = useState('')                          // 本次任务扮演的角色（空 = 默认身份）
  const [rolePickerOpen, setRolePickerOpen] = useState(false)   // 输入框角色切换下拉
  // 子代理执行窗口：{[saRunId]: { name, status, session_id, summary, tools:[{id,tool,args,result,elapsed_ms,running}] }}
  const [subagents, setSubagents] = useState({})
  const [subagentOpen, setSubagentOpen] = useState(true)  // 子代理窗口折叠
  const subagentSubsRef = useRef({})                      // saRunId → EventSource（子代理 run 事件）
  const subagentPollRef = useRef({})                      // saRunId → 轮询定时器
  // 网页内置文件夹选择器
  const [dirPicker, setDirPicker] = useState(null)        // { path, dirs, files, parent, is_root, base, drives, bookmarks, loading, error }
  const [expandedModels, setExpandedModels] = useState({})  // 设置页：各模型卡展开状态（默认仅当前模型展开）
  const [wsRules, setWsRules] = useState([])                // 工具弹窗：当前工作区规则列表
  const [wsAgents, setWsAgents] = useState([])              // 工具弹窗：当前工作区可用子代理类型
  const [error, setError] = useState('')
  const [sessionTokens, setSessionTokens] = useState({
    prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0,
  })                                       // 顶栏 token 面板：切会话读历史汇总，流式期间累加本轮
  const [mention, setMention] = useState(null)          // { type: '@'|'/', start, query }
  const [mentionItems, setMentionItems] = useState([])
  const [mentionIdx, setMentionIdx] = useState(0)
  const allFilesRef = useRef(null)                      // 当前会话文件列表缓存
  const bottomRef = useRef(null)
  const runSubRef = useRef(null)                        // 当前会话活跃 run 的 EventSource 订阅
  const replayingRunRef = useRef(false)                // 恢复任务的历史事件直接落地，不播放打字机
  const activeRunRef = useRef(null)                     // 当前回合 run id（停止按钮 → cancelRun）
  const cancelRequestedRef = useRef(false)              // POST /api/chat 尚未返回时记录停止意图
  const taRef = useRef(null)
  const pickerRef = useRef(null)                            // 输入框模型切换下拉（点击外部收起）
  const rolePickerRef = useRef(null)                        // 输入框角色切换下拉（点击外部收起）
  const turnRef = useRef({ assistantId: null })        // 当前回合：用于工具调用插在 assistant 气泡之间
  const busyRef = useRef(false)                        // busy 镜像：定时器回调里读最新值
  busyRef.current = busy
  const currentIdRef = useRef(null)                    // 最新 current.id 镜像：流式回调/状态条判定是否仍对应当前会话
  currentIdRef.current = current?.id ?? null
  const turnSessionIdRef = useRef(null)                // 当前回合所属会话：切换会话后不再污染旧会话状态/视图
  const turnNoRef = useRef(0)                          // 回合递增序号：旧回合 finally 不得复位新回合状态（代际守卫）
  const lastEventAtRef = useRef(0)                     // 最近一次收到 SSE 事件的时间戳（delta/工具起止/子代理等）
  const runningToolsRef = useRef(0)                    // 正在执行中的工具数（含并行、含 spawn_subagent）

  // ---- 共享打字机队列（提交/恢复共用；tool_start/done 边界等队列排空保持事件顺序） ----
  const TYPEWRITER_INTERVAL = 16
  const TYPEWRITER_STEP = 3
  const twRef = useRef({ queuedText: '', timer: null, stopped: false, waiters: [] })
  const typewriterTick = () => {
    const tw = twRef.current
    if (tw.stopped) { tw.queuedText = ''; tw.timer = null; tw.waiters.splice(0).forEach((r) => r()); return }
    if (!tw.queuedText) { tw.timer = null; tw.waiters.splice(0).forEach((r) => r()); return }
    // 按 Unicode code point 切分，避免 emoji/扩展字符被 UTF-16 slice 拆坏
    const points = Array.from(tw.queuedText)
    const chunk = points.slice(0, TYPEWRITER_STEP).join('')
    tw.queuedText = tw.queuedText.slice(chunk.length)
    setMessages((prev) => {
      const idx = prev.findIndex((m) => m.id === turnRef.current.assistantId)
      if (idx < 0) return prev
      const copy = [...prev]
      copy[idx] = { ...copy[idx], content: (copy[idx].content || '') + chunk }
      return copy
    })
    tw.timer = setTimeout(typewriterTick, TYPEWRITER_INTERVAL)
  }
  const enqueueText = (text) => {
    const tw = twRef.current
    if (!text || tw.stopped) return
    tw.queuedText = (tw.queuedText || '') + text
    if (tw.timer === null) tw.timer = setTimeout(typewriterTick, 0)
  }
  const drainText = () => {
    const tw = twRef.current
    if (!tw.queuedText) return Promise.resolve()
    return new Promise((resolve) => {
      tw.waiters.push(resolve)
      if (tw.timer === null) tw.timer = setTimeout(typewriterTick, 0)
    })
  }
  const resetTypewriter = () => { twRef.current = { queuedText: '', timer: null, stopped: false, waiters: [] } }
  const stopTypewriter = () => {
    const tw = twRef.current
    tw.stopped = true
    if (tw.timer !== null) clearTimeout(tw.timer)
    tw.timer = null
    tw.queuedText = ''
    tw.waiters.splice(0).forEach((r) => r())
  }

  // busy 期间兜底驱动 runPhase：超过 3s 无任何事件时，按「是否有工具在跑」给出反馈——
  // 有工具在跑 → tool（长时间工具执行也有反馈）；否则 → thinking（等待 LLM 首 delta/思考）。
  // 仅当仍在回合所属会话时设置 runPhase（切走后不更新旧会话的反馈状态）。
  useEffect(() => {
    if (!busy) { setRunPhase(null); return }
    const tick = () => {
      if (!busyRef.current) return
      if (turnSessionIdRef.current !== currentIdRef.current) return
      if (Date.now() - lastEventAtRef.current > 3000) {
        setRunPhase(runningToolsRef.current > 0 ? 'tool' : 'thinking')
      }
    }
    const timer = setInterval(tick, 1000)
    return () => clearInterval(timer)
  }, [busy])

  const refreshSessions = () => getSessions().then(setSessions).catch((e) => setError(String(e.message || e)))
  const refreshTools = () => getTools().then((r) => {
    // 内置工具 + MCP 外部工具（全名 `<server>__<tool>`）合并展示
    setTools([...(r.tools || []), ...(r.mcp_tools || [])])
  }).catch(() => {})
  const refreshSkills = () => getSkills().then((r) => setSkills(r.skills || [])).catch(() => {})
  const refreshMcp = () => getMcpServers().then((r) => setMcpServers(r.servers || [])).catch(() => {})

  // 输入框模型切换：直接持久化 llm_active，不打开设置页
  async function switchModel(name) {
    if (!name || name === settings?.llm_active) { setModelPickerOpen(false); return }
    const prev = settings.llm_active
    setSettings((s) => ({ ...s, llm_active: name })) // 乐观更新
    setModelPickerOpen(false)
    try {
      await putSettings({ llm_active: name })
    } catch (e) {
      setSettings((s) => ({ ...s, llm_active: prev })) // 失败回滚
      setError(String(e.message || e))
    }
  }

  // MCP 管理操作（设置页 MCP 分区）；完成后刷新状态与工具列表
  async function mcpOp(name, op) {
    setMcpBusy(name)
    try {
      if (op === 'reconnect') await mcpAction(name, 'reconnect')
      else if (op === 'stop') await mcpAction(name, 'stop')
      await refreshMcp(); await refreshTools()
    } catch (e) { setError(String(e.message || e)) }
    finally { setMcpBusy('') }
  }
  async function toggleMcpEnabled(name, enabled) {
    setMcpBusy(name)
    try {
      await mcpSetEnabled(name, enabled)
      await refreshMcp(); await refreshTools()
    } catch (e) { setError(String(e.message || e)) }
    finally { setMcpBusy('') }
  }

  // ---------------- 子代理执行窗口：订阅子代理 run 的工具调用事件流 ----------------
  // 子代理 run 由 runner 在其子会话中创建（时序晚于 subagent_start 事件），
  // 因此先轮询 active-run 拿到 run id，再 EventSource 订阅其 tool_start/tool_result。
  function watchSubagent(saRunId, sessionId) {
    let tries = 0
    const poll = async () => {
      if (tries++ > 50) return // ~10s 超时（子代理 run 创建很快，正常 1-2 次即中）
      try {
        const r = await getActiveRun(sessionId)
        if (r?.run?.id) { attachSubagentRun(saRunId, r.run.id); return }
      } catch { /* 会话瞬态，继续轮询 */ }
      subagentPollRef.current[saRunId] = setTimeout(poll, 400)
    }
    subagentPollRef.current[saRunId] = setTimeout(poll, 400)
  }
  function attachSubagentRun(saRunId, runId) {
    if (subagentSubsRef.current[saRunId]) return
    const es = subscribeRun(runId, (ev) => {
      setSubagents((m) => {
        const cur = m[saRunId]
        if (!cur) return m
        if (ev.type === 'tool_start') {
          const id = ev.call_id || `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`
          return { ...m, [saRunId]: { ...cur, tools: [...cur.tools, { id, tool: ev.tool, args: ev.args, running: true }] } }
        }
        if (ev.type === 'tool_result') {
          return {
            ...m,
            [saRunId]: {
              ...cur,
              tools: cur.tools.map((t) => (t.id === ev.call_id ? { ...t, result: ev.result, elapsed_ms: ev.elapsed_ms, running: false } : t)),
            },
          }
        }
        return m
      })
    }, () => { delete subagentSubsRef.current[saRunId] })
    subagentSubsRef.current[saRunId] = es
  }
  function detachSubagent(saRunId) {
    if (subagentPollRef.current[saRunId]) { clearTimeout(subagentPollRef.current[saRunId]); delete subagentPollRef.current[saRunId] }
    const es = subagentSubsRef.current[saRunId]
    if (es) { es.close(); delete subagentSubsRef.current[saRunId] }
  }
  // 回合结束 / 切会话：清理全部子代理订阅与窗口
  function resetSubagents() {
    Object.keys(subagentPollRef.current).forEach((k) => { clearTimeout(subagentPollRef.current[k]); delete subagentPollRef.current[k] })
    Object.keys(subagentSubsRef.current).forEach((k) => { subagentSubsRef.current[k].close(); delete subagentSubsRef.current[k] })
    setSubagents({})
  }

  // ---------------- 网页内置文件夹选择器（替换系统对话框） ----------------
  /** 路径末尾斜杠归一后忽略大小写比较（Windows 下 D:\a 与 d:\a/ 视为同一处） */
  function samePath(a, b) {
    const norm = (p) => String(p || '').replace(/[\\/]+$/, '').toLowerCase()
    return !!norm(a) && norm(a) === norm(b)
  }
  /** 拼接当前目录与子目录名（兼容 Windows 反斜杠与已带尾斜杠的路径） */
  function joinPath(base, name) {
    const b = String(base || '').replace(/[\\/]+$/, '')
    return b ? `${b}\\${name}` : name
  }
  async function loadDirs(path) {
    setDirPicker((d) => ({ ...d, loading: true, error: '' }))
    try {
      const r = await listDirs(path)
      setDirPicker({
        path: r.path, dirs: r.dirs || [], files: r.files || [], parent: r.parent, is_root: r.is_root,
        base: r.base || '', drives: r.drives || [], bookmarks: r.bookmarks || [],
        loading: false, error: '',
      })
    } catch (e) {
      setDirPicker((d) => ({ ...d, loading: false, error: String(e.message || e) }))
    }
  }
  function openDirPicker() {
    // 空路径交给后端解析为默认基础路径（文档目录）
    setDirPicker({ path: '', dirs: [], files: [], parent: null, is_root: false, base: '', drives: [], bookmarks: [], loading: true, error: '' })
    loadDirs('')
  }

  useEffect(() => {
    // 首屏并行加载基础数据；会话列表完成后恢复上次打开的会话。
    getSessions().then((ss) => {
      setSessions(ss)
      const saved = localStorage.getItem('coder:session')
      const session = ss.find((x) => x.id === saved)
      if (session) openSession(session)
    }).catch((e) => setError(String(e.message || e)))
    refreshTools()
    refreshSkills()
    refreshMcp()
    getSettings().then(setSettings).catch(() => {})
    const t = setInterval(refreshTools, 8000) // 插件热替换后自动刷新状态
    const onDocClick = (e) => {
      if (pickerRef.current && !pickerRef.current.contains(e.target)) setModelPickerOpen(false)
      if (rolePickerRef.current && !rolePickerRef.current.contains(e.target)) setRolePickerOpen(false)
    }
    document.addEventListener('mousedown', onDocClick)
    return () => { clearInterval(t); document.removeEventListener('mousedown', onDocClick) }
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

  // 关闭当前会话的 run 订阅（切换/删除/新建会话时调用；后台任务不受影响，回来重新订阅即恢复）
  function closeRunSub() {
    if (runSubRef.current) {
      runSubRef.current.close()
      runSubRef.current = null
    }
  }

  // 恢复运行中任务：user 行 + 空 assistant，后续由事件重放（seq 0 起）逐步重建工具卡/文本/usage。
  // 重放完整覆盖 run 已产生的事件（delta 中间文本、进行中工具卡等都在事件日志里），因此视图可精确还原。
  function restoreRun(s, run, history = []) {
    closeRunSub()
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    turnSessionIdRef.current = s.id
    const initialAssistantId = `r-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    activeRunRef.current = run.id
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    resetTypewriter()
    replayingRunRef.current = true
    setRunPhase(run.phase === 'tool' || run.phase === 'subagent' ? run.phase : 'thinking')
    setBusy(true)
    // 先一次性显示已落库历史，再把当前运行回合的输出接在末尾。
    // 不重复插入 user：任务提交时用户消息通常已经落库。
    const hasRunUser = history.some((m) => m.role === 'user' && m.content === run.user_content)
    setMessages([
      ...history,
      ...(hasRunUser ? [] : [{ id: turnId, role: 'user', content: run.user_content }]),
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    runSubRef.current = subscribeRun(run.id,
      (ev) => handleRunEvent(ev, turnNo, turnId),
      () => handleRunEnd(turnNo, turnId, s.id))
  }

  async function openSession(s) {
    setCurrent(s)
    allFilesRef.current = null
    closeRunSub() // 切走旧会话订阅；后台任务不受影响
    resetSubagents() // 子代理执行窗口属于旧回合，切换会话即清空
    localStorage.setItem('coder:session', s.id) // 记住当前会话：F5 后自动回来并恢复运行中任务
    // 角色清单随工作区变化：拉取当前会话所属工作区的可用角色
    getRoles(s.id)
      .then((r) => {
        const list = r?.roles || []
        setRoles(list)
        // 已选角色在新工作区不存在 → 回落默认身份，避免误用同名/失效角色
        setRole((cur) => (cur && !list.some((x) => x.name === cur) ? '' : cur))
      })
      .catch(() => setRoles([]))
    // 切会话先清 token 面板，再从后端拉历史汇总（含最近一次 prompt_tokens 作为"当前上下文占用"）
    setSessionTokens({ prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 })
    // 切走后旧回合不再影响新会话视图；若新会话本身有回合在跑，恢复其 busy/反馈
    setRunPhase(turnSessionIdRef.current === s.id ? runPhase : null)
    setBusy(turnSessionIdRef.current === s.id)
    turnRef.current = { assistantId: null }
    try {
      // 三个独立请求并行，且历史默认包含被压缩取代的消息，保证 UI 不丢旧记录。
      const [tokens, ar, rawMessages] = await Promise.all([
        getSessionTokens(s.id),
        getActiveRun(s.id),
        getMessages(s.id, { includeSuperseded: true }),
      ])
      setSessionTokens({
        prompt_tokens_billed: tokens.prompt_tokens_billed || 0,
        completion_tokens: tokens.completion_tokens || 0,
        current_prompt_tokens: tokens.current_prompt_tokens || 0,
        cache_read_tokens: tokens.cache_read_tokens || 0,
        cache_write_tokens: tokens.cache_write_tokens || 0,
      })
      const history = backfillToolArgs(rawMessages)
      if (ar?.run && (ar.run.status === 'pending' || ar.run.status === 'running')) {
        restoreRun(s, ar.run, history)
      } else {
        replayingRunRef.current = false
        setMessages(history)
      }
    } catch (e) { setError(String(e.message || e)) }
  }

  async function startSession(cwd) {
    if (!cwd) return
    try {
      const s = await createSession(cwd)
      setShowNew(false)
      closeRunSub()
      await refreshSessions()
      allFilesRef.current = null
      localStorage.setItem('coder:session', s.id)
      setCurrent(s); setMessages([])
      setBusy(false); setRunPhase(null)
      setSessionTokens({ prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 })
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
      if (!r.cwd) return
      await startSession(r.cwd)
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handleDelete(s, ev) {
    ev.stopPropagation()
    try {
      if (current?.id === s.id) closeRunSub()
      await deleteSession(s.id)
      if (current?.id === s.id) {
        setCurrent(null); setMessages([]); setBusy(false); setRunPhase(null)
        localStorage.removeItem('coder:session')
      }
      refreshSessions()
    } catch (e) { setError(String(e.message || e)) }
  }

  // 事件分发（提交与恢复共用）：返回 Promise（subscribeRun 内部 promise 链保证串行处理）
  async function handleRunEvent(ev, turnNo, turnId) {
    // 回合代际守卫：若期间又发起了新回合（切到别的会话发送），本回合事件不再触碰视图
    if (turnNoRef.current !== turnNo) return
    // delta 只进队列；tool_start/done 先等队列排空，保持事件与文字顺序
    if (ev.type !== 'delta' && (ev.type === 'tool_start' || ev.type === 'done')) await drainText()
    if (ev.type === 'delta') {
      lastEventAtRef.current = Date.now()
      if (replayingRunRef.current) {
        // SSE 首次连接会重放已落库事件；恢复时直接更新，不让旧内容逐字播放。
        setMessages((prev) => {
          const idx = prev.findIndex((m) => m.id === turnRef.current.assistantId)
          if (idx < 0) return prev
          const copy = [...prev]
          copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}${ev.text || ''}` }
          return copy
        })
      } else {
        enqueueText(ev.text)
      }
      return
    }
    // usage 事件：本轮 LLM 调用真实用量（后端已从 provider 响应提取，不手动计算）。
    // 一轮对话可能触发多次 LLM 调用（工具回合），对每个 usage 增量累加；
    // 恢复重放时同样从 usage 累加（done 后由 handleRunEnd 以 DB 汇总统一刷新，不会重复）。
    if (ev.type === 'usage') {
      lastEventAtRef.current = Date.now()
      setSessionTokens((t) => ({
        ...t,
        prompt_tokens_billed: (t.prompt_tokens_billed || 0) + (ev.prompt_tokens_billed || 0),
        completion_tokens: (t.completion_tokens || 0) + (ev.completion_tokens || 0),
        current_prompt_tokens: ev.current_prompt_tokens || (ev.prompt_tokens || 0),
        cache_read_tokens: (t.cache_read_tokens || 0) + (ev.cache_read_tokens || 0),
        cache_write_tokens: (t.cache_write_tokens || 0) + (ev.cache_write_tokens || 0),
      }))
      return
    }
    // 压缩落地：被压缩的历史行已在 DB 标记 superseded，界面必须重新拉取，
    // 否则仍显示已被折叠掉的旧消息。合并策略：保留在飞的 streaming/running 气泡
    // （它们尚未入库，refetch 拿不到），新列表打头。
    if (ev.type === 'compacted') {
      lastEventAtRef.current = Date.now()
      const sid = turnSessionIdRef.current
      if (sid) {
        getMessages(sid).then((fresh) => {
          if (turnNoRef.current !== turnNo) return
          setMessages((prev) => {
            const inflight = prev.filter((m) => m.streaming || m.running)
            const body = backfillToolArgs(fresh)
            return inflight.length ? [...body, ...inflight] : body
          })
        }).catch(() => { /* 拉取失败：保持当前视图，下轮事件会再次触发 */ })
      }
      return
    }
    // 阶段反馈（在消息更新外设置，避免 updater 副作用）
    if (ev.type === 'tool_start') {
      runningToolsRef.current += 1
      lastEventAtRef.current = Date.now()
      setRunPhase(ev.tool === 'spawn_subagent' ? 'subagent' : 'tool')
    } else if (ev.type === 'tool_result') {
      runningToolsRef.current = Math.max(0, runningToolsRef.current - 1)
      lastEventAtRef.current = Date.now()
      // 工具结束 → 回到思考；若同轮还有并行工具在跑则保持 tool
      setRunPhase(runningToolsRef.current > 0 ? 'tool' : 'thinking')
    } else if (ev.type === 'subagent_start' || ev.type === 'subagent_done') {
      lastEventAtRef.current = Date.now()
      if (ev.type === 'subagent_start' || runningToolsRef.current > 0) setRunPhase('subagent')
      // 子代理执行窗口：Start 记录并订阅其工具调用；Done 标记终态并释放订阅
      if (ev.type === 'subagent_start') {
        setSubagents((m) => ({ ...m, [ev.run_id]: { name: ev.name, status: 'running', session_id: ev.session_id, summary: '', tools: [] } }))
        setSubagentOpen(true)
        watchSubagent(ev.run_id, ev.session_id)
      } else {
        setSubagents((m) => ({ ...m, [ev.run_id]: { ...(m[ev.run_id] || { name: ev.name, tools: [] }), name: ev.name, status: ev.status, summary: ev.summary } }))
        detachSubagent(ev.run_id)
      }
    }
    setMessages((prev) => {
      const copy = [...prev]
      if (ev.type === 'tool_start') {
        // 工具调用插在「当前正在流式的 assistant 气泡」前面。
        // 若当前 assistant 已有内容，先把它「冻结」(streaming=false) 再新建一个空 assistant 放在工具之后，
        // 让 post-tool 文本自然出现在工具卡片下方（与对话流对齐，避免工具永远置顶）。
        const idx = copy.findIndex((m) => m.id === turnRef.current.assistantId)
        if (idx < 0) return prev
        const hasContent = (copy[idx].content || '').length > 0
        copy.splice(idx, 0, {
          id: `t-${ev.call_id || Date.now()}`, role: 'tool', call_id: ev.call_id,
          tool_name: ev.tool, tool_args: JSON.stringify(ev.args), running: true,
        })
        if (hasContent) {
          copy[idx] = { ...copy[idx], streaming: false }
          const nextAssistantId = `a-${turnId}-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
          turnRef.current = { assistantId: nextAssistantId }
          copy.splice(idx + 2, 0, { id: nextAssistantId, role: 'assistant', content: '', streaming: true })
        }
      } else if (ev.type === 'tool_result') {
        let ti = copy.findIndex((m) => m.role === 'tool' && m.call_id && m.call_id === ev.call_id)
        if (ti < 0) ti = copy.findIndex((m) => m.role === 'tool' && m.tool_name === ev.tool && m.tool_result === undefined)
        if (ti >= 0) copy[ti] = { ...copy[ti], tool_result: ev.result, running: false, elapsed_ms: ev.elapsed_ms }
      } else if (ev.type === 'error') {
        const idx = copy.findIndex((m) => m.id === turnRef.current.assistantId)
        if (idx >= 0) copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}\n\n[错误] ${ev.message}` }
      } else if (ev.type === 'cancelled') {
        const idx = copy.findIndex((m) => m.id === turnRef.current.assistantId)
        if (idx >= 0) copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}\n\n[已取消]` }
      } else if (ev.type === 'subagent_start') {
        // 子代理进度事件：不影响消息流（spawn_subagent 工具卡片已展示执行中）
      } else if (ev.type === 'done') {
        // done 事件只是兜底收尾，文本已通过 delta 实时下发：只冻结当前 assistant 气泡
        const idx = copy.findIndex((m) => m.id === turnRef.current.assistantId)
        if (idx >= 0) {
          const text = ev.text && copy[idx].content !== ev.text ? ev.text : copy[idx].content
          copy[idx] = { ...copy[idx], content: text, streaming: false }
        }
      }
      return copy
    })
  }

  // 回合收尾（终态事件后触发）：代际守卫 + 复位视图 + 以 DB 权威汇总刷新 token 面板 + 刷新侧栏
  function handleRunEnd(turnNo, turnId, sid) {
    replayingRunRef.current = false
    const isLastTurn = turnNoRef.current === turnNo
    const wasCurrentSession = turnSessionIdRef.current === sid
    stopTypewriter()
    runningToolsRef.current = 0
    if (isLastTurn) turnSessionIdRef.current = null
    if (isLastTurn && wasCurrentSession) {
      // 本回合仍是当前会话 → 复位视图并以后端 DB 权威汇总刷新 token 面板
      setRunPhase(null)
      setBusy(false)
      turnRef.current = { assistantId: null }
      activeRunRef.current = null
      cancelRequestedRef.current = false
      resetSubagents() // 回合结束：子代理全部到达终态，清空执行窗口
      setMessages((prev) => prev.map((m) => ({
        ...m, streaming: false, running: m.role === 'tool' ? false : m.running,
      })))
      refreshSessions()
      if (sid) {
        getSessionTokens(sid).then((t) => {
          setSessionTokens({
            prompt_tokens_billed: t.prompt_tokens_billed || 0,
            completion_tokens: t.completion_tokens || 0,
            current_prompt_tokens: t.current_prompt_tokens || 0,
            cache_read_tokens: t.cache_read_tokens || 0,
            cache_write_tokens: t.cache_write_tokens || 0,
          })
        }).catch(() => {})
      }
    } else if (isLastTurn) {
      // 回合结束但用户已切到别的会话：只刷新侧栏，不触碰新会话视图
      refreshSessions()
    }
  }

  async function handleSend() {
    if (!current || !input.trim() || busy) return
    cancelRequestedRef.current = false
    replayingRunRef.current = false
    const content = input.trim()
    setInput(''); setBusy(true); setError(''); setMention(null)
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    turnSessionIdRef.current = current.id
    const initialAssistantId = `a-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    setRunPhase('thinking')
    resetTypewriter()
    setMessages((m) => [...m,
      { id: turnId, role: 'user', content },
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    // 提交任务：后端立即返回 run（后台执行，与前端连接解耦——刷新/切走均不影响）
    let run
    try {
      run = await startChat(current.id, content, role)
    } catch (e) {
      setError(String(e.message || e))
      setRunPhase(null); setBusy(false)
      turnRef.current = { assistantId: null }
      setMessages((m) => m.map((x) => ({ ...x, streaming: false })))
      return
    }
    activeRunRef.current = run.id
    const sid = current.id
    // 停止按钮可能在 POST /api/chat 返回前被点击；run id 到手后补发取消，避免竞态漏取消。
    if (cancelRequestedRef.current) {
      cancelRun(run.id).catch(() => {})
    }
    // 订阅事件流：EventSource 自动重连 + Last-Event-ID 断点续传
    runSubRef.current = subscribeRun(run.id,
      (ev) => handleRunEvent(ev, turnNo, turnId),
      () => handleRunEnd(turnNo, turnId, sid))
  }

  function handleStop() {
    // 先记录意图，再发送协作式取消；覆盖 POST /api/chat 尚未返回的竞态窗口。
    cancelRequestedRef.current = true
    const runId = activeRunRef.current
    if (runId) {
      cancelRun(runId).catch(() => {})
    }
    setBusy(false) // 乐观复位；最终由 handleRunEnd 确认
  }

  async function openSettings() {
    try { setSettings(await getSettings()) } catch { /* 保留已有值 */ }
    setExpandedModels({}) // 重置模型卡展开状态（回落到"仅当前模型展开"）
    setShowSettings(true)
  }

  // 工具/技能弹窗顺带加载当前工作区的项目规则（AGENTS.md + .coder/rules/）与可用子代理类型
  function openTools() {
    setShowTools(true)
    if (current?.cwd) {
      getRules(current.cwd).then((r) => setWsRules(r.rules || [])).catch(() => setWsRules([]))
    } else {
      setWsRules([])
    }
    if (current?.id) {
      getAgents(current.id).then((r) => setWsAgents(r.agents || [])).catch(() => setWsAgents([]))
    } else {
      setWsAgents([])
    }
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
  // 上下文窗口：从当前激活模型取；0 表示未配置（不显示 /context_window）
  const contextWindow = Number(activeModel?.context_window) || 0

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

  // 当前回合活跃气泡是否为空（无文字在流）：状态条仅在此情况下显示
  // busy 与 runPhase 均对应当前会话（回合已切走则清零）
  const phaseActive = busy && turnSessionIdRef.current === currentIdRef.current ? runPhase : null
  const activeEmpty = !!(turnRef.current.assistantId &&
    !(messages.find((m) => m.id === turnRef.current.assistantId)?.content || '').trim())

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
          <button className="footer-btn" onClick={openTools}>🧰 工具 <span className="badge">{tools.length} 个</span></button>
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
              {/* Token 面板：输入总（实收，扣除缓存读写）· 输出总 · 当前上下文占用/context_window。
                  数据源：切会话时从 GET /api/sessions/:id/tokens 读历史汇总，
                  流式期间由 SSE usage 事件（后端从 provider 响应提取）逐次累加。 */}
              {((sessionTokens.prompt_tokens_billed || 0) > 0 ||
                (sessionTokens.completion_tokens || 0) > 0 ||
                (sessionTokens.current_prompt_tokens || 0) > 0) && (
                <span className="tokens-chip" title={[
                  `输入总（实收，已扣除缓存读写）: ${fmtToken(sessionTokens.prompt_tokens_billed || 0)} tokens`,
                  `输出总: ${fmtToken(sessionTokens.completion_tokens || 0)} tokens`,
                  contextWindow > 0
                    ? `当前上下文占用 / 上下文窗口: ${fmtToken(sessionTokens.current_prompt_tokens || 0)}/${fmtToken(contextWindow)}`
                    : `当前上下文占用: ${fmtToken(sessionTokens.current_prompt_tokens || 0)} tokens（未配置上下文窗口）`,
                  (sessionTokens.cache_read_tokens || sessionTokens.cache_write_tokens)
                    ? `缓存: 命中 ${fmtToken(sessionTokens.cache_read_tokens || 0)} · 新写 ${fmtToken(sessionTokens.cache_write_tokens || 0)}`
                    : '',
                ].filter(Boolean).join('\n')}>
                  <span className="tk up" title="输入（实收，已扣除缓存读写）"><b>↑ {fmtToken(sessionTokens.prompt_tokens_billed || 0)}</b></span>
                  <span className="tk down" title="输出"><b>↓ {fmtToken(sessionTokens.completion_tokens || 0)}</b></span>
                  {contextWindow > 0
                    ? <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b>/{fmtToken(contextWindow)}</span>
                    : <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b></span>}
                </span>
              )}
              {/* 子代理执行窗口开关：有子代理活动/记录时显示 */}
              {Object.keys(subagents).length > 0 && (
                <span
                  className={`subagent-chip ${subagentOpen ? 'open' : ''}`}
                  title="子代理执行窗口（工具调用实时滚动）"
                  onClick={() => setSubagentOpen((v) => !v)}
                >
                  🤖 子代理 {Object.keys(subagents).length}
                  <IcoChevron size={11} />
                </span>
              )}
            </div>
            <div className="messages">
              <div className="messages-inner">
                {decorateMessages(messages).map((m) => (
                  <MessageView key={m.id} msg={m} />
                ))}
                {messages.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
                <div ref={bottomRef} />
              </div>
              {/* 子代理执行窗口：固定在消息区右侧，内部滚动展示每个子代理的工具调用 */}
              {subagentOpen && Object.keys(subagents).length > 0 && (
                <div className="subagent-panel">
                  <div className="sp-head">
                    <span className="sp-title">🤖 子代理执行</span>
                    <button className="sp-close" title="收起" onClick={() => setSubagentOpen(false)}>×</button>
                  </div>
                  <div className="sp-body">
                    {Object.entries(subagents).map(([rid, sa]) => (
                      <div key={rid} className={`sp-agent ${sa.status}`}>
                        <div className="spa-head">
                          <span className={`mcp-dot ${sa.status === 'running' ? 'connecting' : (sa.status === 'done' ? 'connected' : 'failed')}`} />
                          <b className="spa-name">{sa.name || '子代理'}</b>
                          <span className={`spa-status ${sa.status}`}>{sa.status}</span>
                        </div>
                        <div className="spa-tools">
                          {sa.tools.length === 0 && sa.status === 'running' && (
                            <div className="spa-empty">等待工具调用…</div>
                          )}
                          {sa.tools.map((t) => (
                            <div key={t.id} className={`spa-tool ${t.running ? 'running' : ''}`}>
                              <div className="spat-head">
                                <span className={`spat-dot ${t.running ? 'spin' : 'ok'}`} />
                                <code className="spat-name">{t.tool}</code>
                                <span className="spat-state">{t.running ? '执行中…' : `${t.elapsed_ms ?? '?'}ms`}</span>
                              </div>
                              {t.args && (
                                <div className="spat-args">{typeof t.args === 'string' ? t.args : JSON.stringify(t.args)}</div>
                              )}
                              {t.result && (
                                <div className="spat-result">
                                  {String(t.result).slice(0, 300)}{String(t.result).length > 300 ? '…' : ''}
                                </div>
                              )}
                            </div>
                          ))}
                        </div>
                        {sa.status !== 'running' && sa.summary && (
                          <div className="spa-summary">{String(sa.summary).slice(0, 240)}{String(sa.summary).length > 240 ? '…' : ''}</div>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
            {/* 底部固定阶段状态条：仅当活跃气泡为空时显示（有文字流出自动隐去） */}
            <WorkChip phase={phaseActive} visible={activeEmpty} />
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
                  {/* 角色切换：选中的角色决定本次任务主 agent 采纳哪套指令；
                      角色文件里的「子代理专属指令」只在派发子代理时注入，主上下文不可见。
                      工作区无 .coder/roles/ 时也常显，下拉给出建角色指引，避免开关「凭空消失」。 */}
                  <div className="picker" ref={rolePickerRef}>
                    <button
                      type="button"
                      className={`picker-btn role ${rolePickerOpen ? 'open' : ''} ${role ? 'set' : ''}`}
                      title="以某个角色身份执行本次任务（.coder/roles/）"
                      onClick={() => setRolePickerOpen((v) => !v)}
                    >
                      <span className="pk-ico">🎭</span>
                      <span className="pk-text">{role || '默认身份'}</span>
                      <IcoChevron size={11} />
                    </button>
                    {rolePickerOpen && (
                      <div className="picker-pop role-pop">
                        <div className="pk-head">
                          <span className="pk-head-title">以角色身份执行</span>
                          <span className="pk-count">{roles.length}</span>
                        </div>
                        <div className="pk-list">
                          <button
                            type="button"
                            className={`pk-item ${!role ? 'active' : ''}`}
                            onClick={() => { setRole(''); setRolePickerOpen(false) }}
                          >
                            <span className="pk-item-main">
                              <span className="pk-item-name">默认身份</span>
                              <span className="pk-item-desc">不注入任何角色指令</span>
                            </span>
                            {!role && <span className="active-tag">当前</span>}
                          </button>
                          {roles.map((r) => (
                            <button
                              type="button"
                              key={r.name}
                              className={`pk-item ${role === r.name ? 'active' : ''}`}
                              title={r.description || ''}
                              onClick={() => { setRole(r.name); setRolePickerOpen(false) }}
                            >
                              <span className="pk-item-main">
                                <span className="pk-item-name">
                                  {r.name}
                                  {r.has_subagent_only && (
                                    <span className="role-badge" title="该角色含只在子代理中执行的专属指令">专属</span>
                                  )}
                                </span>
                                <span className="pk-item-desc">{r.description || '（无描述）'}</span>
                              </span>
                              {role === r.name && <span className="active-tag">当前</span>}
                            </button>
                          ))}
                          {roles.length === 0 && (
                            <div className="pk-tip">
                              <div className="pk-tip-title">当前工作区还没有角色</div>
                              <div className="pk-tip-body">
                                在工作区根目录的 <code>.coder/roles/</code> 或全局目录
                                <code>%APPDATA%\coder\roles\</code> 下新建
                                <code>&lt;角色名&gt;.md</code>，写入 frontmatter
                                （<code>name</code> / <code>description</code>）与正文指令即可。
                              </div>
                            </div>
                          )}
                        </div>
                        <div className="pk-foot" title="工作区 .coder/roles/ 优先，其次全局 %APPDATA%\coder\roles\">
                          📁 角色定义于 .coder/roles/（工作区优先）与 %APPDATA%\coder\roles/
                        </div>
                      </div>
                    )}
                  </div>
                  {/* 模型切换：独立下拉，直接切换并持久化，不打开设置页 */}
                  <div className="picker" ref={pickerRef}>
                    <button
                      type="button"
                      className={`picker-btn model ${modelPickerOpen ? 'open' : ''}`}
                      title={activeModel?.base_url || '切换模型'}
                      onClick={() => setModelPickerOpen((v) => !v)}
                    >
                      <span className="pk-ico">✦</span>
                      <span className="pk-text">{modelLabel}</span>
                      <IcoChevron size={11} />
                    </button>
                    {modelPickerOpen && (
                      <div className="picker-pop model-pop">
                        <div className="pk-head">
                          <span className="pk-head-title">切换模型</span>
                          <span className="pk-count">{(settings?.llm_models || []).length}</span>
                        </div>
                        <div className="pk-list">
                          {(settings?.llm_models || []).map((m) => {
                            const enabled = !!m.base_url?.trim()
                            return (
                              <button
                                type="button"
                                key={m.name || m.model || m.base_url}
                                className={`pk-item ${settings.llm_active === m.name ? 'active' : ''}`}
                                title={m.base_url || ''}
                                onClick={() => switchModel(m.name)}
                              >
                                <span className={`pk-dot ${enabled ? 'ok' : ''}`}
                                  title={enabled ? '已启用' : '未启用（Base URL 为空）'} />
                                <span className="pk-item-main">
                                  <span className="pk-item-name">{m.name || '未命名模型'}</span>
                                  <span className="pk-item-desc">{m.model || m.base_url || '未配置模型 ID'}</span>
                                </span>
                                {settings.llm_active === m.name && <span className="active-tag">当前</span>}
                              </button>
                            )
                          })}
                          {(settings?.llm_models || []).length === 0 && (
                            <div className="pk-empty">未配置模型（当前为内置 mock，仅演示流程）</div>
                          )}
                        </div>
                        <button
                          type="button"
                          className="pk-foot"
                          onClick={() => { setModelPickerOpen(false); openSettings() }}
                        >
                          ⚙ 管理模型…
                        </button>
                      </div>
                    )}
                  </div>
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
            <p className="hint" style={{ marginTop: 0 }}>选择任务的工作区（即执行隔离边界）。</p>
            <div className="new-actions">
              <button className="btn primary full" onClick={openDirPicker}>📂 打开已有工作区…</button>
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

      {/* 网页内置文件夹选择器：盘符快捷条 + 书签 + 目录树逐层浏览，选中目录后创建会话 */}
      {dirPicker && (
        <div className="modal-mask" onClick={() => setDirPicker(null)}>
          <div className="modal dir-picker" onClick={(e) => e.stopPropagation()}>
            <h3>选择工作区目录</h3>

            {/* 常用位置：盘符 + 默认基础路径（文档目录） */}
            <div className="dp-quick">
              <button className="dp-chip" onClick={() => loadDirs(dirPicker.base)}
                title={dirPicker.base || ''}>📄 文档</button>
              {(dirPicker.drives || []).map((d) => (
                <button key={d.path} className="dp-chip" onClick={() => loadDirs(d.path)} title={d.path}>
                  💾 {d.label}
                </button>
              ))}
            </div>

            {/* 书签：点击跳转，⭐ 收藏当前目录，× 删除 */}
            <div className="dp-bm-head">
              <span>书签</span>
              <span className="spacer" />
              {dirPicker.bookmarks.some((b) => samePath(b.path, dirPicker.path))
                ? <button className="btn small" title="取消收藏当前目录"
                    onClick={() => removeBookmark(dirPicker.path).then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>
                    ★ 已收藏
                  </button>
                : <button className="btn small" title="收藏当前目录"
                    onClick={() => addBookmark(dirPicker.path, '').then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>
                    ☆ 收藏当前目录
                  </button>}
            </div>
            <div className="dp-bookmarks">
              {dirPicker.bookmarks.length === 0 && <span className="dp-bm-empty">（点击「☆ 收藏当前目录」把常用工作区钉在这里）</span>}
              {dirPicker.bookmarks.map((b) => (
                <span key={b.path} className="dp-bm">
                  <button className="dp-bm-name" title={b.path} onClick={() => loadDirs(b.path)}>⭐ {b.name}</button>
                  <button className="dp-bm-del" title="删除书签"
                    onClick={() => removeBookmark(b.path).then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>×</button>
                </span>
              ))}
            </div>

            <div className="dp-pathbar">
              <button className="btn small" disabled={dirPicker.is_root} onClick={() => dirPicker.parent && loadDirs(dirPicker.parent)}
                title="上级目录">↑ 上级</button>
              <input
                value={dirPicker.path}
                placeholder="输入路径后回车（如 D:\workspace）"
                onChange={(e) => setDirPicker((d) => ({ ...d, path: e.target.value }))}
                onKeyDown={(e) => { if (e.key === 'Enter') loadDirs(dirPicker.path) }}
              />
              <button className="btn small" disabled={dirPicker.loading} onClick={() => loadDirs(dirPicker.path)}>跳转</button>
            </div>
            {dirPicker.error && <p className="dp-error">{dirPicker.error}</p>}
            <div className="dp-list">
              {dirPicker.loading && <div className="dp-empty">加载中…</div>}
              {!dirPicker.loading && dirPicker.dirs.length === 0 && dirPicker.files.length === 0 && (
                <div className="dp-empty">（空目录，可直接选择）</div>
              )}
              {!dirPicker.loading && dirPicker.dirs.map((d) => (
                <div key={d} className="dp-row dir" title="进入此目录" onClick={() => loadDirs(joinPath(dirPicker.path, d))}>
                  <span className="dp-ico">📁</span><span className="dp-name">{d}</span>
                </div>
              ))}
              {!dirPicker.loading && dirPicker.files.slice(0, 8).map((f) => (
                <div key={f} className="dp-row file" title="文件（不可选为工作区）">
                  <span className="dp-ico">📄</span><span className="dp-name">{f}</span>
                </div>
              ))}
              {!dirPicker.loading && dirPicker.files.length > 8 && (
                <div className="dp-empty">… 及另外 {dirPicker.files.length - 8} 个文件</div>
              )}
            </div>
            <div className="modal-actions">
              <button className="btn" onClick={() => setDirPicker(null)}>取消</button>
              <button className="btn primary" disabled={dirPicker.loading || !dirPicker.path}
                onClick={() => { const p = dirPicker.path; setDirPicker(null); setShowNew(false); startSession(p) }}>
                选择此目录
              </button>
            </div>
          </div>
        </div>
      )}

      {showSettings && settings && (
        <div className="modal-mask" onClick={() => setShowSettings(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>设置</h3>

            {/* ---- 模型分区：分区可折叠，模型卡可折叠（收起显示摘要行） ---- */}
            <div className="settings-sec" onClick={() => setModelSecOpen(!modelSecOpen)}>
              <span className={`chev ${modelSecOpen ? 'open' : ''}`}><IcoChevron size={12} /></span>
              <span>模型</span>
              <span className="badge">{settings.llm_models?.length || 0}</span>
              <span className="sec-extra" onClick={(e) => e.stopPropagation()}>
                <button className="btn small" onClick={addModel}>＋ 添加模型</button>
              </span>
            </div>
            {modelSecOpen && (settings.llm_models || []).map((m, i) => {
              const open = expandedModels[i] ?? settings.llm_active === m.name
              const enabled = !!m.base_url?.trim()
              return (
                <div key={i} className={`model-card ${settings.llm_active === m.name ? 'active' : ''}`}>
                  <div className="model-head" onClick={() => setExpandedModels((s) => ({ ...s, [i]: !open }))}>
                    <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={12} /></span>
                    <span className="mh-name">{m.name || '未命名模型'}</span>
                    <span className="mh-model" title={m.model || ''}>{m.model || '未配置模型 ID'}</span>
                    <span className={`mh-dot ${enabled ? 'ok' : ''}`}
                      title={enabled ? '已启用' : '未启用（Base URL 为空时不参与调用）'} />
                    {settings.llm_active === m.name && <span className="active-tag">当前</span>}
                  </div>
                  {open && (
                    <div className="model-body">
                      <div className="mf-group">
                        <div className="mf-title">连接</div>
                        <label>Base URL
                          <input value={m.base_url} placeholder="https://api.example.com/v1（留空该模型不启用）"
                            onChange={(e) => updateModel(i, { base_url: e.target.value })} />
                        </label>
                        <label>API Key
                          <input type="password" value={m.api_key} placeholder="API Key"
                            onChange={(e) => updateModel(i, { api_key: e.target.value })} />
                        </label>
                      </div>
                      <div className="mf-group">
                        <div className="mf-title">模型参数</div>
                        <label>显示名称
                          <input className="model-name" value={m.name} placeholder="如：DeepSeek V4"
                            onChange={(e) => updateModel(i, { name: e.target.value })} />
                        </label>
                        <label>模型 ID
                          <input value={m.model} placeholder="如 gpt-4o / claude-opus-4-6-thinking"
                            onChange={(e) => updateModel(i, { model: e.target.value })} />
                        </label>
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
                        <label className="chk" style={{ marginTop: 6 }} title="该模型是否支持图片输入">
                          <input type="checkbox" checked={!!m.vision}
                            onChange={(e) => updateModel(i, { vision: e.target.checked })} /> 支持图片输入
                        </label>
                      </div>
                      <div className="model-row model-foot">
                        {settings.llm_active === m.name
                          ? <span className="active-tag">当前使用</span>
                          : <button className="btn small" onClick={() => setActiveModel(m.name)}>设为当前</button>}
                        <span className="spacer" />
                        <button className="btn small danger" onClick={() => removeModel(i)}>删除</button>
                      </div>
                    </div>
                  )}
                </div>
              )
            })}
            {modelSecOpen && (
              <p className="hint">上下文窗口用于自动压缩/裁剪历史（0 = 不限制）；最大输出为 0 时使用上游默认；Base URL 为空的模型不参与调用。</p>
            )}

            {/* ---- MCP 分区：server 连接状态 + 重连/断开/启用开关 ---- */}
            <div className="settings-sec" onClick={() => setMcpSecOpen(!mcpSecOpen)}>
              <span className={`chev ${mcpSecOpen ? 'open' : ''}`}><IcoChevron size={12} /></span>
              <span>MCP 服务器</span>
              <span className="badge">{mcpServers.length}</span>
              <span className="sec-extra" onClick={(e) => e.stopPropagation()}>
                <button className="btn small" onClick={refreshMcp} title="重新读取连接状态">刷新</button>
              </span>
            </div>
            {mcpSecOpen && (
              <div className="mcp-list">
                <p className="hint" style={{ marginTop: 0 }}>外部 MCP server 工具以 <code>&lt;server&gt;__&lt;tool&gt;</code> 注入 agent 循环；禁用将断开连接并移除其工具（配置写回 <code>%APPDATA%\coder\mcp.json</code>）。</p>
                {mcpServers.length === 0 && <p className="hint">未配置 MCP server（<code>%APPDATA%\coder\mcp.json</code>）</p>}
                {mcpServers.map((s) => (
                  <McpCard key={s.name} s={s} busy={!!mcpBusy}
                    onReconnect={() => mcpOp(s.name, 'reconnect')}
                    onStop={() => mcpOp(s.name, 'stop')}
                    onToggle={(en) => toggleMcpEnabled(s.name, en)} />
                ))}
              </div>
            )}

            {/* ---- 通用分区 ---- */}
            <div className="settings-sec" onClick={() => setGenSecOpen(!genSecOpen)}>
              <span className={`chev ${genSecOpen ? 'open' : ''}`}><IcoChevron size={12} /></span>
              <span>通用</span>
            </div>
            {genSecOpen && (
              <>
                <label>Agent 最大迭代次数（一轮 LLM 调用 + 工具执行计一次，留空/0 = 默认 200）</label>
                <input type="number" min="0" step="1" value={settings.max_iterations ?? ''}
                  placeholder="默认 200"
                  onChange={(e) => setSettings({ ...settings, max_iterations: Number(e.target.value) || 0 })} />

                <label>技能目录（Skills）</label>
                <input value={settings.skills_dir || ''} placeholder="%APPDATA%\coder\skills"
                  onChange={(e) => setSettings({ ...settings, skills_dir: e.target.value })} />

                <label>系统附加指令</label>
                <textarea rows={3} value={settings.system_prompt}
                  onChange={(e) => setSettings({ ...settings, system_prompt: e.target.value })} />
              </>
            )}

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
            <h3>工具（{tools.length}）</h3>
            <p className="hint" style={{ marginTop: 0 }}>文件与命令工具内置于主程序，永远在线；<code>MCP ××</code> 前缀的为外部 MCP server 工具（配置于 <code>%APPDATA%\coder\mcp.json</code>，按需连接）。</p>
            {tools.map((t) => (
              <div key={t.name} className="tool-card">
                <div className="tool-head">
                  <span className="dot ok" />
                  {t.mcp && <span className="hint" style={{ marginRight: 6 }}>MCP</span>}
                  <b><code>{t.name}</code></b>
                </div>
                <div className="skill-desc">{t.description || '（无描述）'}</div>
              </div>
            ))}

            <h3 style={{ marginTop: 18 }}>技能（{skills.length}）</h3>
            {skills.length === 0 && <p className="hint">技能目录下暂无技能（每个技能 = 一个含 SKILL.md 的子目录）</p>}
            {skills.map((s) => (
              <div key={s.name} className="tool-card">
                <div className="tool-head">
                  <span className="dot ok" /><b>{s.name}</b>
                </div>
                <div className="skill-desc">{s.description || '（无描述）'}</div>
              </div>
            ))}

            <h3 style={{ marginTop: 18 }}>子代理类型（{wsAgents.length}）</h3>
            <p className="hint" style={{ marginTop: 4 }}>
              主 agent 用 <code>spawn_subagent</code> 派发子任务时的可选类型：内置 <code>general</code>
              （通用）与 <code>research</code>（研究分析），或工作区 <code>.coder/agents/*.md</code> / 全局
              <code>%APPDATA%\coder\agents\*.md</code> 自定义。文件用 frontmatter 写
              <code>name</code>/<code>description</code>/<code>when_to_use</code>/<code>tools</code>，正文即子代理系统指令。
            </p>
            {!current && <p className="hint">打开一个任务会话后可查看该工作区的子代理类型。</p>}
            {wsAgents.map((a) => (
              <div key={a.name} className="tool-card">
                <div className="tool-head">
                  <span className="dot ok" />
                  {a.builtin && <span className="hint" style={{ marginRight: 6 }}>内置</span>}
                  <b><code>{a.name}</code></b>
                </div>
                <div className="skill-desc">{a.description || '（无描述）'}</div>
                {a.when_to_use && <div className="skill-desc dim-text">何时用：{a.when_to_use}</div>}
                {Array.isArray(a.tools) && a.tools.length > 0 && (
                  <div className="skill-desc">工具：<code>{a.tools.join(', ')}</code></div>
                )}
              </div>
            ))}

            <h3 style={{ marginTop: 18 }}>项目规则（当前工作区，{wsRules.length}）</h3>
            <p className="hint" style={{ marginTop: 4 }}>
              工作区根目录 <code>AGENTS.md</code> 与 <code>.coder/rules/*.md</code> 自动载入并注入系统提示词（含无人值守与子代理）。
            </p>
            {!current && <p className="hint">打开一个任务会话后可查看该工作区的规则。</p>}
            {current && wsRules.length === 0 && <p className="hint">当前工作区暂无规则文件。</p>}
            {wsRules.map((r) => (
              <div key={r.name} className="tool-card">
                <div className="tool-head">
                  <span className="dot ok" /><b>{r.name}</b>
                  <span className="hint">{r.bytes} 字节{r.truncated ? ' · 已截断' : ''}</span>
                </div>
                <div className="skill-desc">{r.preview}</div>
              </div>
            ))}
            <div className="modal-actions"><button className="btn" onClick={() => setShowTools(false)}>关闭</button></div>
          </div>
        </div>
      )}
    </div>
  )
}
