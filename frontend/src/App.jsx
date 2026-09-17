import React, { useEffect, useMemo, useRef, useState } from 'react'
import { marked } from 'marked'
import katex from 'katex'
import 'katex/dist/katex.min.css'
import DOMPurify from 'dompurify'
import {
  getSessions, getMessages, createSession, deleteSession, togglePin, getPins, getAgents, setSessionModel,
  getWorkspaceNames, renameWorkspace,
  getSettings, putSettings, getTools, getSkills, getFiles,
  getRules, getSessionTokens, goalCommand,
  pickWorkspace, newWorkspace,
  getMcpServers, mcpAction, mcpSetEnabled,
  getPlugins, pluginAction, pluginSetEnabled, pluginUpsert, pluginDelete,
  getToolPolicy, putToolPolicy, reloadToolPolicy,
  listDirs, addBookmark, removeBookmark,
  startChat, getActiveRun, getRunStatus, cancelRun, subscribeRun, savePaste,
  insertRunInput, queueChat, getQueue, removeQueuedChat,
} from './api.js'
import { basename as wsBasename, disambiguateNames, samePath } from './wsName.js'
import { isPageHidden, watchVisibility, watchActivation } from './visibility.js'
import { isSessionRunning, sessionRunningPhase, hasAnyRunningSession } from './sessionRunning.js'
import { OFFLINE_MESSAGE, classifyRunStatus, isTransportError, isViewStale, isRunActive } from './connectivity.js'
import { parseChangeSets, summarize, diffLines, compactDiff } from './toolDiff.js'
import { findAssistantTargetIndex, finalizeAssistantContent, applyFinalize } from './streamFinalize.js'
import { renderMarkdownCached } from './markdownCache.js'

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
const IcoChevronRight = ({ size = 13 }) => <Svg size={size}><path d="M9 6l6 6-6 6" /></Svg>
const IcoSearch = (p) => <Svg {...p}><circle cx="11" cy="11" r="7" /><path d="M20 20l-3.2-3.2" /></Svg>
const IcoPlus = (p) => <Svg {...p}><path d="M12 5v14M5 12h14" /></Svg>
const IcoTrash = (p) => <Svg {...p}><path d="M4 7h16M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2M6 7l1 13a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-13" /></Svg>
const IcoPin = ({ filled, size = 13 }) => (
  <Svg size={size} fill={filled ? 'currentColor' : 'none'}>
    <path d="M9 4h6l-1 6 3.5 3.5H6.5L10 10z" /><path d="M12 13.5V20" />
  </Svg>
)
const IcoSidebar = (p) => <Svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M9.5 4v16" /></Svg>
const IcoBrain = (p) => <Svg {...p}><path d="M12 5a3 3 0 0 0-3 3v.5A2.5 2.5 0 0 0 7 11a2.5 2.5 0 0 0 .6 5A3 3 0 0 0 12 19V5z" /><path d="M12 5a3 3 0 0 1 3 3v.5A2.5 2.5 0 0 1 17 11a2.5 2.5 0 0 1-.6 5A3 3 0 0 1 12 19" /></Svg>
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

/// 缓存命中率（百分比文本）。入参为「全部输入」的构成三件套：
/// 命中(cache_read) / 实收(billed) / 新写(cache_write)。命中率 = 命中 / 三者之和。
/// 分母为 0（无任何输入）时返回 '—'，不谎报 0%。
const cacheHitRate = (read, billed, write) => {
  const r = Math.max(0, Number(read) || 0)
  const total = r + Math.max(0, Number(billed) || 0) + Math.max(0, Number(write) || 0)
  if (total <= 0) return '—'
  const pct = (r / total) * 100
  // 整数优先（87%）；不足 1 位小数时保留 1 位（87.5%）
  return `${pct >= 10 || pct === 0 ? Math.round(pct) : pct.toFixed(1)}%`
}

// ---------------- 图片：粘贴 / 拖拽 → base64 ----------------
/// 允许的图片 MIME（粘贴/拖拽过滤，非图片直接忽略）。
const IMAGE_MIME_RE = /^image\/(png|jpe?g|gif|webp|bmp)$/i
/// 文件名后缀兜底：部分剪贴板来源（截图工具、Office、某些浏览器）给出的 File.type 为空串，
/// 只能靠扩展名判定是否图片；同时把后缀映射为 MIME，供 image_url data URL 使用。
const IMAGE_EXT_MIME = {
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg',
  gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp',
}
/// 归一化图片 MIME：优先用 File.type；为空/非 image/* 时按文件名后缀推断。
/// 返回 null 表示判定为非图片（应忽略）。
function imageMimeOf(file) {
  if (!file) return null
  const t = (file.type || '').toLowerCase()
  if (IMAGE_MIME_RE.test(t)) return t
  // type 为空、或为不可识别的 image/* 时，用扩展名兜底
  const name = (file.name || '').toLowerCase()
  const ext = name.includes('.') ? name.slice(name.lastIndexOf('.') + 1) : ''
  return IMAGE_EXT_MIME[ext] || null
}

/// File → { mime, data, url }：data 为 base64（不含 data URL 前缀，供后端发 image_url），
/// url 为完整 data URL（供前端 <img> 预览）。超大图（>12MB）直接拒绝，避免请求体爆掉。
const MAX_IMAGE_BYTES = 12 * 1024 * 1024
/// 主动压缩：长边超过该像素值时等比缩放（分辨率无关的比例压缩，不改变画面信息结构）。
/// 1568 是主流视觉模型（GPT-4o/Claude）的分块基准，超过后再大的分辨率收益递减。
const IMAGE_MAX_DIM = 1568
/// 压缩后目标体积（字节）：JPEG 有损压缩的目标上限，超过则逐步降质。
const IMAGE_TARGET_BYTES = 1.5 * 1024 * 1024

/// 用 canvas 把图片等比缩放到长边 ≤ maxDim，并以 JPEG 重新编码（体积远小于原始 PNG/BMP）。
/// 返回 { dataUrl, mime }；无法解码（如 SVG）或环境不支持时返回 null（调用方回退原图）。
async function compressImage(dataUrl, maxDim = IMAGE_MAX_DIM, targetBytes = IMAGE_TARGET_BYTES) {
  const img = await new Promise((resolve) => {
    const el = new Image()
    el.onload = () => resolve(el)
    el.onerror = () => resolve(null)
    el.src = dataUrl
  })
  if (!img || !img.width || !img.height) return null
  const scale = Math.min(1, maxDim / Math.max(img.width, img.height))
  const w = Math.max(1, Math.round(img.width * scale))
  const h = Math.max(1, Math.round(img.height * scale))
  const canvas = document.createElement('canvas')
  canvas.width = w; canvas.height = h
  const ctx = canvas.getContext('2d')
  if (!ctx) return null
  // 白底填充：PNG 透明区域转 JPEG 会变黑，先铺白避免出现黑块
  ctx.fillStyle = '#fff'
  ctx.fillRect(0, 0, w, h)
  ctx.drawImage(img, 0, 0, w, h)
  // 逐步降质：先 0.85，仍超目标体积则继续降（下限 0.5）
  let quality = 0.85
  let out = canvas.toDataURL('image/jpeg', quality)
  while (out.length * 0.75 > targetBytes && quality > 0.5) {
    quality -= 0.1
    out = canvas.toDataURL('image/jpeg', quality)
  }
  return { dataUrl: out, mime: 'image/jpeg' }
}

/// File → { mime, data, url }：data 为 base64（不含 data URL 前缀，供后端发 image_url），
/// url 为完整 data URL（供前端 <img> 预览）。
/// 读入后**主动压缩**（等比缩放 + JPEG 重编码）以减小请求 body；压缩失败则回退原图。
async function fileToImage(file) {
  return new Promise((resolve) => {
    const mime = imageMimeOf(file)
    if (!mime) return resolve(null)
    if (file.size > MAX_IMAGE_BYTES) return resolve({ error: `图片过大（${(file.size / 1048576).toFixed(1)}MB > 12MB）` })
    const reader = new FileReader()
    reader.onload = async () => {
      const rawUrl = String(reader.result || '')
      const comma = rawUrl.indexOf(',')
      const rawData = comma >= 0 ? rawUrl.slice(comma + 1) : ''
      if (!rawData) return resolve(null)
      // data URL 自带真实 MIME（`data:image/png;base64,...`）：优先采用它，比 File.type 更可靠
      const urlMime = /^data:([^;,]+)[;,]/.exec(rawUrl)?.[1]
      const origMime = (urlMime && /^image\//i.test(urlMime) ? urlMime : mime)
      // GIF（动图）跳过压缩：canvas 重编码会丢失动画，直接保留原图
      let finalUrl = rawUrl
      let finalMime = origMime
      if (!/gif/i.test(origMime)) {
        try {
          const small = await compressImage(rawUrl)
          if (small && small.dataUrl.length < rawUrl.length) {
            finalUrl = small.dataUrl
            finalMime = small.mime
          }
        } catch { /* 压缩失败：回退原图 */ }
      }
      const c = finalUrl.indexOf(',')
      const data = c >= 0 ? finalUrl.slice(c + 1) : rawData
      if (!data) return resolve(null)
      resolve({ mime: finalMime, data, url: finalUrl })
    }
    reader.onerror = () => resolve(null)
    reader.readAsDataURL(file)
  })
}

/// 从粘贴/拖拽的 DataTransfer 提取图片 File 列表（不做类型转换，仅筛选）。
/// 兼容真实剪贴板的多种形态：items(kind=file) → files；两者的 File.type 可能为空，
/// 统一用 imageMimeOf（type + 扩展名兜底）判定。
function pickImageFiles(dt) {
  const out = []
  const pushIfImage = (f) => { if (f && imageMimeOf(f)) out.push(f) }
  const items = dt?.items
  if (items) {
    for (const it of items) {
      if (it.kind !== 'file') continue
      pushIfImage(it.getAsFile ? it.getAsFile() : null)
    }
  }
  if (!out.length && dt?.files?.length) {
    for (const f of dt.files) pushIfImage(f)
  }
  return out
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
const MarkdownBody = React.memo(function MarkdownBody({ html }) {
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
})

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

/// 单条 Markdown 的渲染配置版本号。渲染结果只取决于 `text` **和**本常量：
/// 若将来改动上方 `marked.use(...)` / `DOMPurify.addHook(...)` 的配置，必须递增此值，
/// 否则缓存会继续返回按旧配置渲染的结果（`renderMarkdownCached` 的键含此版本）。
const MARKDOWN_CONFIG_VERSION = 'v1'

/// Markdown 渲染入口。经 `renderMarkdownCached` 按内容缓存 `marked.parse` +
/// `DOMPurify.sanitize` 的结果——**这是消除长会话卡顿的关键**：
/// `App` 有 50+ 个 state，流式期间打字机每 16ms 触发一次整树重渲染，
/// 而全树无 memo，故每次都会重跑每个已定稿历史块的解析（实测单会话 1760 个块，
/// 即每秒约 6 万次重复解析，WebView2 内存涨到 1.6GB）。
function Markdown({ text }) {
  if (!text) return null
  const key = `${MARKDOWN_CONFIG_VERSION}\u0000${text}`
  const html = renderMarkdownCached(key, (k) =>
    DOMPurify.sanitize(marked.parse(k.slice(MARKDOWN_CONFIG_VERSION.length + 1))))
  return <MarkdownBody html={html} />
}

/// 消息装饰：为渲染补充展示派生字段（不改后端数据）：
/// 1. 同轮（同一 assistant tool_calls）并发的多个 tool 消息，首个标记 group_start + group_size，
///    渲染时插入「本轮 N 个工具并行执行」分组头，避免被读成先后依赖。
/// 2. run_background 启动的后台任务与后续 wait_task / get_task_output / kill_task 关联：
///    按 task_id 精确匹配（从 run_background 的 tool_result 提取），
///    把后台命令注入 wait 系卡片（msg.bg_cmd），摘要不再显示裸 task_id。
///
/// **纯函数，且必须保持纯**：只返回**新对象**（`{ ...m, ...patch }`），绝不原地写 `m.group_start`。
/// 这是 `MessageView` 用 `React.memo` 的正确性前提：若就地变异，`msg` 引用不变而内容已变，
/// memo 会漏更新（用户看到过期的分组头/后台命令）；反之若每次都造新对象，则 memo 永远失效，
/// 失去优化意义。返回新对象 + 调用侧 `useMemo` 缓存，两个目标同时满足。
function decorateMessages(msgs) {
  if (!msgs || !msgs.length) return msgs || []
  // --- 并行分组：同一个 assistant tool_calls 轮连续排布的多个 tool 消息归为一组 ---
  // 后端按 calls 顺序落库：assistant(带 tool_calls) → tool × N（连续）→ 下一轮 assistant/文本。
  // 因此连续 tool 且前一个是 assistant(tool_calls) 的第一条，就是该组起点。
  const groups = new Map()   // index → group_size
  for (let i = 0; i < msgs.length; i++) {
    const m = msgs[i]
    if (m.role !== 'tool') continue
    const prev = msgs[i - 1]
    const isFirstAfterAssistant = prev && prev.role === 'assistant'
    const nxtTool = msgs[i + 1] && msgs[i + 1].role === 'tool'
    if (isFirstAfterAssistant && nxtTool) {
      let size = 1
      for (let j = i + 1; j < msgs.length && msgs[j].role === 'tool'; j++) size++
      groups.set(i, size)
    }
  }
  // --- 后台任务：run_background → task_id → 命令 映射（task_id 出自其 tool_result 的“任务 ID:”行）---
  const cmdByTask = {}
  for (const m of msgs) {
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
  // 只有真正需要补充字段的消息才重建对象：其余保持原引用，
  // 这样 `MessageView` 的 memo 能拦住绝大多数未变更行。
  return msgs.map((m, i) => {
    const patch = {}
    const size = groups.get(i)
    if (size) { patch.group_start = true; patch.group_size = size }
    if (m.role === 'tool' && (m.tool_name === 'wait_task' || m.tool_name === 'get_task_output' || m.tool_name === 'kill_task')) {
      const args = parseJson(m.tool_args) || {}
      const id = String(args.task_id || '')
      if (cmdByTask[id]) patch.bg_cmd = cmdByTask[id]
    }
    return Object.keys(patch).length ? { ...m, ...patch } : m
  })
}

// ---------------- 工具调用：紧凑可折叠行 ----------------
/// 本地时区日期（toISOString 是 UTC，UTC+8 早上 8 点前会显示前一天）
const fmtLocalDate = (d) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
/// 本地时区时间（目录名用；Windows 目录名不允许冒号 → 用短横线分隔）
const fmtLocalTime = (d) =>
  [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join('-')
/// 工作目录显示名：目录名消歧与别名优先的实现见 `wsName.js`（纯函数、有单测）。
/// 这里仅保留侧栏表格行组件所需的少量视图逻辑。

/// 运行阶段文案（复用 run.phase：thinking/tool/subagent）——用于侧栏标记 tooltip 与相位样式。
const RUN_PHASE_LABEL = { thinking: '思考中', tool: '工具执行中', subagent: '子代理执行中' }

/// 侧栏工作区标题行（「置顶」与「工作区」两处共用）。
/// 展示别名（无别名回落目录名），支持内联重命名：点铅笔进入编辑，Enter/失焦提交、Esc 取消。
/// 重命名只改显示名，`cwd` 仍是真实工作目录（鼠标悬停 title 给出完整路径）。
function WsRow({ cwd, name, pinned, open, editing, editingName, onToggle, onStart, onPin, onBeginRename, onEditingName, onCommitRename }) {
  return (
    <div
      className={`ws-row ${pinned ? 'pinned' : ''} ${editing ? 'editing' : ''}`}
      onClick={() => !editing && onToggle()}
      onDoubleClick={(e) => onBeginRename(e)}
      title={editing ? undefined : `${cwd}\n双击或点铅笔图标重命名工作区`}
    >
      <span className={`chev ${open ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
      <span className="ws-icon"><IcoFolder size={14} /></span>
      {editing ? (
        <input
          className="ws-name-input"
          autoFocus
          value={editingName}
          placeholder="工作区名称（留空恢复默认）"
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => onEditingName(e.target.value)}
          onKeyDown={(e) => {
            e.stopPropagation()
            if (e.key === 'Enter') onCommitRename()
            else if (e.key === 'Escape') onCommitRename({ cancel: true })
          }}
          onBlur={() => onCommitRename()}
        />
      ) : (
        <span className="ws-name">{name}</span>
      )}
      <span className="ws-plus" title="在此工作区开启新会话"
        onClick={(e) => { e.stopPropagation(); onStart() }}>
        <IcoPlus size={13} />
      </span>
      <span className="ws-rename" title="重命名工作区" onClick={onBeginRename}>
        <IcoEdit size={12} />
      </span>
      <span className={`ws-pin ${pinned ? 'on' : ''}`}
        title={pinned ? '取消固定工作区' : '固定工作区（无会话也保留）'} onClick={onPin}>
        <IcoPin filled={pinned} size={13} />
      </span>
    </div>
  )
}

function SessionRow({ s, current, onOpen, onDelete }) {
  // 运行标记由后端最新任务摘要提供（active_run）：刷新/切换会话后仍准确。
  // 判定口径集中在 `sessionRunning.js`（含「队列待执行也算在跑」的交接窗口处理），
  // 与轮询节奏 `anyRunningRef` 共用同一函数，避免两处口径漂移。
  const running = isSessionRunning(s)
  const phase = sessionRunningPhase(s)
  const runTitle = running
    ? `该会话正在执行中${RUN_PHASE_LABEL[phase] ? ` · ${RUN_PHASE_LABEL[phase]}` : ''}`
    : undefined
  return (
    <div
      className={`session ${current?.id === s.id ? 'active' : ''} ${running ? 'running' : ''}`}
      onClick={() => onOpen(s)}
      title={s.title ? `${s.title}\n${s.cwd}` : s.cwd}
    >
      {running && <span className={`s-run ${phase || ''}`} title={runTitle} />}
      <span className="s-title">{s.title || '任务'}</span>
      <span className="s-actions">
        <span className="s-del" title="删除会话" onClick={(e) => onDelete(s, e)}>
          <IcoTrash size={13} />
        </span>
      </span>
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
  edit_file: { label: '编辑文件', icon: 'pencil', kind: 'path', key: 'path' },
  list_dir: { label: '列出目录', icon: 'folder', kind: 'path', key: 'path' },
  use_skill: { label: '读取技能', icon: 'file', kind: 'name', key: 'name', prefix: '技能' },
  spawn_subagent: { label: '派发子代理', icon: 'tool', kind: 'subagent' },
  update_plan: { label: '更新任务计划', icon: 'tool', kind: 'plan' },
  // 电脑控制工具（仅支持图片输入的模型可见）。截图结果以图片形式附在随后的消息中，
  // 由既有的 `bubble-images` 路径渲染，这里只需给出可读的标题与摘要。
  computer_screenshot: { label: '截取屏幕', icon: 'file', kind: 'name', key: 'monitor', prefix: '显示器' },
  computer_screens: { label: '列出显示器', icon: 'file', kind: 'name' },
  computer_windows: { label: '列出窗口', icon: 'folder', kind: 'name' },
  computer_focus: { label: '聚焦窗口', icon: 'tool', kind: 'name', key: 'handle', prefix: '窗口句柄' },
  computer_click: { label: '鼠标点击', icon: 'tool', kind: 'xy', key: 'x' },
  computer_move: { label: '移动鼠标', icon: 'tool', kind: 'xy', key: 'x' },
  computer_drag: { label: '鼠标拖拽', icon: 'tool', kind: 'xy', key: 'x1' },
  computer_scroll: { label: '滚动滚轮', icon: 'tool', kind: 'name', key: 'delta', prefix: '格数' },
  computer_keys: { label: '发送按键', icon: 'terminal', kind: 'name', key: 'keys', prefix: '按键' },
  computer_type: { label: '输入文本', icon: 'terminal', kind: 'name', key: 'text', prefix: '文本' },
  computer_clipboard: { label: '读取剪贴板', icon: 'file', kind: 'name' },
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

/// 电脑控制坐标摘要：把工具参数里的坐标编成一行可读文本。
/// 原因：这组工具的入参是裸数字（`x`/`y`/`x1`/`y1`…），直接 `args[key]` 只能显示一个数，
/// 无法看出「点哪里」「从哪拖到哪」；且这组工具的正确用法依赖模型理解坐标，用户看卡片
/// 也要能一眼核对坐标对不对。
function describeComputerPoint(toolName, args) {
  if (toolName === 'computer_drag') {
    return `(${args.x1}, ${args.y1}) → (${args.x2}, ${args.y2})`
  }
  const parts = []
  if (args.x != null) parts.push(`x=${args.x}`)
  if (args.y != null) parts.push(`y=${args.y}`)
  if (toolName === 'computer_click') {
    if (args.button && args.button !== 'left') parts.push(String(args.button))
    if (args.clicks && args.clicks !== 1) parts.push(`×${args.clicks}`)
  }
  return parts.length ? parts.join(' ') : '（未指定坐标）'
}

/// wait_task / get_task_output / kill_task 摘要：关联同组 run_background 的真实命令，否则显示裸 task_id。
/// （无 run_background 的记录如旧版历史会回退到裸 task_id。）
function describeTaskCard(msg, args, meta) {
  const id = String(args[meta.key] || '')
  if (!id) return ''
  const cmd = msg.bg_cmd
  return cmd ? `#${id.slice(-4)} ${cmd}` : id
}

/// 子代理任务卡：如实展示「派发了什么」与「模型漏写了什么」。
///
/// 参数有两个来源，**必须合并**（缺一都会说谎）：
/// - `task`  = 模型原始入参 `args.tasks[i]`（`agent` 可能是 `undefined`，这正是要展示的事实）；
/// - `result` = 后端结果条目 `res.results[i]`，额外携带 `description` / `agent`（生效类型）/
///   `agent_explicit`（是否显式指定）/ `warnings`（参数问题）——因为运行记录表不落这些字段。
///
/// 反例（旧实现）：标题写 `task.agent || 'general-subagent'`——`agent` 缺失时凭空捏造
/// 一个不存在的类型名，用户完全看不出模型漏传了参数；`description`（Schema 必填）
/// 也被采集、被校验，却从不渲染，卡片标题退化成英文 slug 形式的 `name`。
function SubagentTaskCard({ task, result, progress, running, index }) {
  const [open, setOpen] = useState(true)
  // 结果只在整批子任务结束后一次性返回；运行期间以 SSE 的 subagent block 为准。
  // 未知状态不能伪装成 pending，否则工具已成功而卡片会显示「等待执行」。
  const progressStatus = progress?.status === 'error' ? 'failed' : progress?.status
  const status = result?.status || progressStatus || (running ? 'running' : '')
  const statusLabel = status === 'done' ? '已完成' : status === 'failed' ? '执行失败' : status === 'running' ? 'Task is running' : ''
  // 参数字段：结果条目优先（后端权威），缺失时回落原始入参。
  const description = (typeof result?.description === 'string' && result.description)
    || (typeof task?.description === 'string' ? task.description : '')
  const agent = (typeof result?.agent === 'string' && result.agent)
    || (typeof task?.agent === 'string' ? task.agent : '')
  // `agent_explicit === false` = 模型没传 agent，后端回落了默认类型。
  // 只有后端明确回答时才判定为「未指定」；拿不到该字段（如重启后恢复）就不下断言。
  const agentOmitted = result && result.agent_explicit === false
  const warnings = Array.isArray(result?.warnings) ? result.warnings : []
  const title = description || task?.name || task?.task || `子任务 ${index + 1}`
  const body = task?.task || ''
  const resultText = typeof result?.result === 'string' ? result.result : ''
  const errorText = typeof result?.error === 'string' ? result.error : ''
  return (
    <div className={`subagent-task-card ${status}`}>
      <div className="subagent-task-head" onClick={() => setOpen((v) => !v)}>
        <span className="subagent-task-person">♙</span>
        <span className="subagent-task-title">{title}</span>
        <span className="subagent-task-chevron">{open ? '⌃' : '⌄'}</span>
      </div>
      {open && <div className="subagent-task-body">
        <div className="subagent-task-meta">
          <span className={agentOmitted ? 'subagent-task-agent missing' : 'subagent-task-agent'}>
            类型：<code>{agent || '?'}</code>{agentOmitted ? '（未指定，已回落默认）' : ''}
          </span>
          {task?.name && description && <span className="subagent-task-slug">标识：<code>{task.name}</code></span>}
          {task?.mode && <span>模式：<code>{task.mode}</code></span>}
          {Array.isArray(task?.tools) && <span>工具：<code>{task.tools.join(' · ')}</code></span>}
        </div>
        {warnings.length > 0 && <div className="subagent-task-warn">
          <span className="stw-ico">⚠</span>
          <span className="stw-items">
            {warnings.map((w, i) => <span key={i} className="stw-item">{String(w)}</span>)}
          </span>
        </div>}
        {body && <div className="subagent-task-copy">{body}</div>}
        {status === 'running' && <div className="subagent-task-status running"><span className="spinner" />{statusLabel}</div>}
        {status === 'pending' && <div className="subagent-task-status">{statusLabel || '等待执行'}</div>}
        {status === 'done' && <div className="subagent-task-summary">Execution Summary{resultText ? `: ${resultText}` : ''}</div>}
        {status === 'failed' && <div className="subagent-task-summary failed">Execution failed{errorText ? `: ${errorText}` : ''}</div>}
      </div>}
    </div>
  )
}

function SubagentTasks({ msg, args, res, progress = [] }) {
  const tasks = Array.isArray(args.tasks) ? args.tasks : []
  const results = Array.isArray(res?.results) ? res.results : []
  const resultsByIndex = new Map(results.map((r, i) => [Number.isInteger(r?.task_index) ? r.task_index : i, r]))
  const progressByName = new Map(progress
    .map((p) => [p?.data?.name || p?.name, p])
    .filter(([name]) => name))
  return <div className="subagent-task-list">
    {tasks.map((task, i) => {
      const progressItem = progressByName.get(task?.name)
      return <SubagentTaskCard
        key={i}
        task={task}
        result={resultsByIndex.get(i)}
        progress={progressItem}
        running={msg.running}
        index={i}
      />
    })}
  </div>
}

/// 单条 diff 行：前缀符号 + 文本（删除红、新增绿、上下文灰、gap 折叠行）。
function DiffLine({ line }) {
  if (line.type === 'gap') {
    return <div className="diff-gap">… 省略 {line.count} 行 …</div>
  }
  const prefix = line.type === 'del' ? '−' : line.type === 'add' ? '+' : ' '
  return (
    <div className={`diff-line ${line.type}`}>
      <span className="diff-sign">{prefix}</span>
      <span className="diff-text">{line.text || ' '}</span>
    </div>
  )
}

/// 展示「改了什么」：write_file 显示写入内容；edit_file 显示逐处 old→new 的行级 diff。
/// 数据来自工具参数（见 toolDiff.js），不依赖后端结果文案，因此折叠外的内容也完整可见。
function FileChangePreview({ toolName, args, res }) {
  const sets = parseChangeSets(toolName, args)
  if (!sets.length) return null
  // 写入失败时 diff 仍展示（用户需要看到「本打算改什么」），但加失败提示避免误解为已生效。
  const failed = res && res.ok === false
  return (
    <div className="file-changes">
      {failed && <div className="fc-warning">✗ 该次改动未成功，以下为原本要写入的内容（文件未被修改）</div>}
      {sets.map((s, si) => {
        const sum = summarize([s])
        return (
          <div key={si} className="fc-file">
            <div className="fc-head">
              <span className="fc-path" title={s.path}>{s.path}</span>
              {s.kind === 'write'
                ? <span className="fc-stat"><span className="add">+{sum.added}</span></span>
                : <span className="fc-stat">
                    {sum.added > 0 && <span className="add">+{sum.added}</span>}
                    {sum.removed > 0 && <span className="del">−{sum.removed}</span>}
                  </span>}
              {s.changes.length > 1 && <span className="fc-count">{s.changes.length} 处编辑</span>}
            </div>
            {s.kind === 'write' ? (
              <pre className="fc-content">{s.content || '（空内容）'}</pre>
            ) : (
              s.changes.map((ch, ci) => (
                <EditDiff key={ci} change={ch} index={ci} total={s.changes.length} />
              ))
            )}
          </div>
        )
      })}
    </div>
  )
}

/// 单处编辑的 diff 块：默认折叠（只留变化点上下各 2 行），可点击展开全部。
/// 展开状态按「这一处编辑」独立持有，互不影响。
function PlanCard({ args, result, running }) {
  const plan = result && result.ok !== false ? result : args
  const items = Array.isArray(plan?.items) ? plan.items : []
  const completed = items.filter((item) => item.status === 'completed').length
  const active = items.find((item) => item.status === 'in_progress')
  const goal = String(plan?.goal || args?.goal || '').trim()
  return (
    <div className="plan-card">
      <div className="plan-card-head">
        <span className="plan-icon">☷</span>
        <strong>{running ? '正在制定任务计划' : '任务计划'}</strong>
        {items.length > 0 && <span className="plan-progress">{completed}/{items.length} 已完成</span>}
      </div>
      {goal && <div className="plan-goal"><span>目标</span><b>{goal}</b></div>}
      {active && <div className="plan-active">当前：{active.step}</div>}
      {items.length > 0 && (
        <ol className="plan-items">
          {items.map((item, index) => (
            <li key={`${index}-${item.step}`} className={`plan-item ${item.status || 'pending'}`}>
              <span className="plan-status">{item.status === 'completed' ? '✓' : item.status === 'in_progress' ? '●' : '○'}</span>
              <span>{item.step}</span>
            </li>
          ))}
        </ol>
      )}
      {!items.length && running && <div className="plan-empty">正在生成步骤…</div>}
      {result?.ok === false && <div className="plan-error">{result.error || '计划更新失败'}</div>}
    </div>
  )
}

function EditDiff({ change, index, total }) {
  const [expandAll, setExpandAll] = useState(false)
  const diff = diffLines(change.old, change.new)
  const shown = expandAll ? diff : compactDiff(diff, 2)
  const kept = shown.filter((x) => x.type !== 'gap').length
  const hidden = diff.length - kept
  return (
    <div className="fc-edit">
      {total > 1 && <div className="fc-edit-idx">编辑 #{index + 1}</div>}
      <div className="diff-block">
        {shown.map((l, li) => <DiffLine key={li} line={l} />)}
      </div>
      {hidden > 0 && (
        <div className="fc-expand" onClick={() => setExpandAll(true)}>
          展开全部（还有 {hidden} 行）
        </div>
      )}
    </div>
  )
}

/// 工具调用行。`React.memo`：历史里的工具行数量巨大（实测单会话 2260 条），
/// 而它仅在自身 `msg` 变化时才需要重渲染——不加 memo 时，`App` 任一无关 state 变化
/// （打字机 tick、输入框键入）都会让全部工具行重解析 `tool_args`/`tool_result` 并重建
/// 上千个 `parseChangeSets` diff，是长会话卡顿的主要来源之一。
const ToolRow = React.memo(function ToolRow({ msg }) {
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
  } else if (meta.kind === 'xy') {
    summary = describeComputerPoint(msg.tool_name, args)
  } else {
    summary = args[meta.key] || ''
  }
  // 写文件类工具：折叠行即给出「改了多少」（+A −R），无需展开即可判断影响面。
  const changeSets = parseChangeSets(msg.tool_name, args)
  const changeStat = changeSets.length ? summarize(changeSets) : null
  const body = res ? (res.output ?? res.error) : ''
  const bodyText = typeof body === 'string' ? body : JSON.stringify(body ?? '', null, 2)
  const duration = msg.elapsed_ms ?? (res && res.duration_ms)

  if (meta.kind === 'subagent' && Array.isArray(args.tasks)) {
    return <SubagentTasks msg={msg} args={args} res={res} />
  }
  if (meta.kind === 'plan') {
    return (
      <div className="tool plan-tool">
        <div className="tool-row">
          <span className="ico"><Icon /></span>
          <span className="label">{meta.label}</span>
          {!done && msg.running && <span className="state running"><span className="spinner" />更新中</span>}
          {done && !failed && <span className="state"><span className="ok-text">✓ 已更新</span></span>}
          {failed && <span className="state"><span className="err-text">✗ 更新失败</span></span>}
        </div>
        <PlanCard args={args} result={res} running={!done && !!msg.running} />
      </div>
    )
  }

  return (
    <div className={`tool ${open ? 'open' : ''}`}>
      <div className="tool-row" onClick={() => setOpen(!open)}>
        <span className="ico"><Icon /></span>
        <span className="label">{meta.label}</span>
        {summary && <span className="meta" title={String(summary)}>{String(summary)}</span>}
        {changeStat && (changeStat.added > 0 || changeStat.removed > 0) && (
          <span className="row-diffstat" title="本次改动的行数增减（展开查看具体内容）">
            {changeStat.added > 0 && <span className="add">+{changeStat.added}</span>}
            {changeStat.removed > 0 && <span className="del">−{changeStat.removed}</span>}
          </span>
        )}
        {!done && !failed && msg.running && <span className="state running"><span className="spinner" />运行中 · {fmtDuration(nowMs - startRef.current)}</span>}
        {(failed || done) && <span className="state">
          {failed && <span className="err-text">✗ 运行失败{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
          {!failed && done && <span className="ok-text">✓ 运行成功{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
        </span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="tool-body">
        {meta.kind === 'command' && args.command && <CodeBlock lang="bash" code={String(args.command)} />}
        {meta.kind === 'path' && args.path && changeSets.length === 0 && <div className="kv">路径：<code>{String(args.path)}</code></div>}
        {changeSets.length > 0 && <FileChangePreview toolName={msg.tool_name} args={args} res={res} />}
        {meta.kind === 'name' && summary && <div className="kv">{meta.prefix || '名称'}：<code>{String(summary)}</code></div>}
        {meta.kind === 'xy' && <div className="kv">坐标：<code>{describeComputerPoint(msg.tool_name, args)}</code></div>}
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
})

// ---------------- 消息 ----------------
function fmtDuration(ms) {
  const s = Math.max(1, Math.round(ms / 1000))
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`
}

/// 流式中显示原始文本，避免每个 delta 都跑 marked + DOMPurify。
/// 注意：流式与最终（Markdown）两态必须**同样剥掉开头换行**，否则 streaming→done 切换瞬间
/// 内容会因空行差一跳（视觉闪烁）。
/// assistant 气泡正文。用 `React.memo` 包裹：`msg` 对象引用在历史列表中天然稳定
/// （`setMessages` 只在真正变更时才替换元素对象），因此 memo 能拦住
/// 「不相关 state 变化 → 全部气泡重渲染 → 全部 Markdown 重解析」。
const AssistantBody = React.memo(function AssistantBody({ msg }) {
  // pre-wrap 会把文本开头的换行(模型常以 \n 开头/工具后先空行)渲染成整行空白 → 剥掉，避免工具卡与文字间出现大空隙
  const text = (msg.content || '').replace(/^\n+/, '')
  if (msg.streaming) {
    return <div className="assistant-body assistant-body-streaming">{text}</div>
  }
  return <div className="assistant-body"><Markdown text={text} /></div>
})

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

/// HTTP 工具插件卡片（设置页 插件 分区）：连接状态 + 指令/工具清单（可展开）+ 重连/断开/启用。
/// 状态语义与 MCP 一致：connected / failed（红，展示原因）/ idle（灰，未连接）/ connecting（脉冲）。
function PluginCard({ s, busy, onReconnect, onStop, onToggle, onEdit, onDelete }) {
  const [open, setOpen] = useState(false)
  const connected = s.status === 'connected'
  const tools = Array.isArray(s.tools) ? s.tools : []
  const varsKeys = Array.isArray(s.vars_keys) ? s.vars_keys : []
  const vars = Array.isArray(s.vars) ? s.vars : []
  const statusText = { connected: '已连接', connecting: '连接中', failed: '失败', idle: '未连接' }[s.status] || s.status
  return (
    <div className={`mcp-card ${connected ? 'ok' : ''} ${s.status === 'failed' ? 'bad' : ''}`}>
      <div className="mcp-head">
        <span className={`mcp-dot ${s.status}`} title={s.status} />
        <b className="mcp-name" title={s.name}>{s.name}</b>
        <span className="mcp-meta" title={s.url}>{s.url}</span>
        <span className={`mcp-status ${s.status}`}>{statusText}</span>
        {s.enabled === false && <span className="mcp-off">已禁用</span>}
      </div>
      {s.error && <div className="mcp-error" title={s.error}>{s.error}</div>}
      <div className="mcp-tools">
        {connected
          ? (tools.length
            ? <span className="mcp-tools-sum" onClick={() => setOpen(!open)}>
                共 {tools.length} 个工具 <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={11} /></span>
              </span>
            : '0 个工具')
          : (s.enabled === false ? '已禁用' : '未连接，无工具')}
        {varsKeys.length > 0 && (
          <span className="mcp-tools-names plugin-vars-summary" title="变量值不会回显；编辑插件可查看插件声明的变量名称">
            {vars.length > 0 ? <>变量：<code>{vars.map((v) => v.label || v.name).join(' · ')}</code></> : varsKeys.length > 0 ? <>变量：<code>{varsKeys.join(', ')}</code></> : '未声明变量'}
          </span>
        )}
        {connected && s.has_instructions && (
          <span className="mcp-tools-names dim-text" title="该插件提供了系统指令片段，注入 system prompt 的「工具插件」段">
            含系统指令
          </span>
        )}
      </div>
      {connected && open && tools.length > 0 && (
        <div className="mcp-tools-names" style={{ marginTop: 6 }}>
          <code>{tools.join('</code> <code>')}</code>
        </div>
      )}
      <div className="mcp-actions">
        <label className="chk" title="启用/禁用该插件（禁用立即断开并移除工具；enabled 会写回 plugins.json）">
          <input type="checkbox" checked={s.enabled !== false} disabled={busy}
            onChange={(e) => onToggle(e.target.checked)} /> 启用
        </label>
        <span className="spacer" />
        <button className="btn small" disabled={busy} onClick={onEdit}>编辑</button>
        <button className="btn small" disabled={busy || s.status === 'connecting'}
          onClick={onReconnect}>重连</button>
        <button className="btn small" disabled={busy || !connected}
          onClick={onStop}>断开</button>
        <button className="btn small danger" disabled={busy} onClick={onDelete}>删除</button>
      </div>
    </div>
  )
}

/// 插件编辑表单（新增/编辑共用）：名称 + url + 启用 + vars 键值行。
/// **值不回显**：编辑时后端只回 vars 键名，键值行以空值展示（占位提示），
/// 留空即不修改该键（提交时剔除空值行）；要清除某键则点行尾「×」。
function PluginEditor({ init, busy, onSave, onCancel }) {
  const isEdit = !!init?.originalName
  const declared = Array.isArray(init?.vars) ? init.vars : []
  const legacyKeys = Array.isArray(init?.varsKeys) ? init.varsKeys : []
  const hasSchema = declared.length > 0
  const [name, setName] = useState(init?.name || '')
  const [url, setUrl] = useState(init?.url || '')
  const [enabled, setEnabled] = useState(init?.enabled !== false)
  const [showSecrets, setShowSecrets] = useState({})
  const [vars, setVars] = useState(() => {
    const rows = declared.map((v) => ({
      k: v.name || '',
      v: v.value || v.default || '',
      label: v.label || v.name || '',
      secret: !!v.secret,
      required: !!v.required,
      declared: true,
    }))
    if (rows.length) return rows
    return legacyKeys.map((k) => ({ k, v: '', label: k, secret: true, required: false, declared: false }))
  })
  const [customVars, setCustomVars] = useState([])
  const [removedVars, setRemovedVars] = useState([])
  const [showAdvanced, setShowAdvanced] = useState(!hasSchema && legacyKeys.length === 0)

  const updVar = (i, patch) => setVars((vs) => vs.map((x, j) => (j === i ? { ...x, ...patch } : x)))
  const configuredNames = new Set(vars.map((v) => (v.k || '').trim()).filter(Boolean))
  function submit() {
    const varsMap = {}
    for (const row of [...vars, ...customVars]) {
      const key = (row.k || '').trim()
      if (!key) continue
      if (row.required && !String(row.v || '').trim()) {
        window.alert(`变量「${row.label || key}」为必填项`)
        return
      }
      if (row.v !== '') varsMap[key] = row.v
    }
    onSave({
      name: name.trim(),
      url: url.trim(),
      enabled,
      vars: varsMap,
      // 后端契约字段为 snake_case（original_name / remove_vars）：
      // 曾发 camelCase originalName 被 serde 忽略 → 编辑保存误判为新增同名插件 → 400。
      original_name: init?.originalName || null,
      remove_vars: removedVars,
    })
  }
  return (
    <div className="plugin-editor">
      <div className="plugin-editor-head">
        <div>
          <div className="plugin-editor-title">{isEdit ? `编辑插件：${init.name}` : '添加工具插件'}</div>
          <div className="plugin-editor-sub">填写连接信息；变量名称由插件 manifest 自动提供，避免猜错键名。</div>
        </div>
        <span className="plugin-editor-badge">只读工具</span>
      </div>
      <div className="plugin-editor-body">
        <div className="plugin-basic-grid">
          <label><span>插件名 <b>*</b></span>
            <input value={name} placeholder="如 github" onChange={(e) => setName(e.target.value)} />
            <small>工具名前缀：{name.trim() || 'plugin'}__tool</small>
          </label>
          <label><span>插件地址 <b>*</b></span>
            <input value={url} placeholder="http://127.0.0.1:1234" onChange={(e) => setUrl(e.target.value)} />
            <small>coder 会访问此地址的 /manifest</small>
          </label>
        </div>
        <label className="plugin-enabled-row">
          <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
          <span><b>启用插件</b><small>保存后立即连接并加载工具</small></span>
        </label>

        <div className="plugin-vars-section">
          <div className="plugin-vars-head">
            <div>
              <div className="plugin-section-title">插件变量</div>
              <div className="plugin-section-help">值由 coder 注入每次工具调用的 JSON body，不再依赖自定义请求头。</div>
            </div>
            {hasSchema && <span className="plugin-schema-badge">manifest 已声明 {declared.length} 项</span>}
          </div>
          {hasSchema ? (
            <div className="plugin-vars-list">
              {vars.map((row, i) => {
                const visible = !!showSecrets[row.k]
                return (
                  <div key={row.k || i} className={`plugin-var-row ${row.required ? 'required' : ''}`}>
                    <div className="plugin-var-label">
                      <code>{row.k}</code>
                      <span>{row.label || row.k}</span>
                      {row.required && <em>必填</em>}
                    </div>
                    <div className="plugin-var-input-wrap">
                      <input
                        type={row.secret && !visible ? 'password' : 'text'}
                        value={row.v}
                        placeholder={row.default ? `默认：${row.default}` : (row.secret ? '输入后加密显示' : '输入值')}
                        onChange={(e) => updVar(i, { v: e.target.value })}
                      />
                      {row.secret && <button type="button" className="var-eye" title={visible ? '隐藏值' : '显示值'}
                        onClick={() => setShowSecrets((x) => ({ ...x, [row.k]: !visible }))}>{visible ? '隐藏' : '显示'}</button>}
                      {row.v && <button type="button" className="var-clear" title="清除值" onClick={() => { setRemovedVars((xs) => xs.includes(row.k) ? xs : [...xs, row.k]); updVar(i, { v: '' }) }}>×</button>}
                    </div>
                  </div>
                )
              })}
            </div>
          ) : (
            <div className="plugin-legacy-vars">
              <div className="plugin-legacy-tip">该插件尚未声明变量。你仍可以添加自定义变量；连接后如果插件提供 manifest 声明，会自动显示更清晰的表单。</div>
              {vars.map((row, i) => (
                <div key={i} className="plugin-var-row">
                  <div className="plugin-var-key"><input value={row.k} placeholder="变量名，如 token" onChange={(e) => updVar(i, { k: e.target.value })} /></div>
                  <div className="plugin-var-input-wrap"><input type="password" value={row.v} placeholder="变量值" onChange={(e) => updVar(i, { v: e.target.value })} />{row.v && <button type="button" className="var-clear" onClick={() => { setRemovedVars((xs) => xs.includes(row.k) ? xs : [...xs, row.k]); updVar(i, { v: '' }) }}>×</button>}</div>
                  <button type="button" className="btn small danger" title="移除变量" onClick={() => { setRemovedVars((xs) => row.k && !xs.includes(row.k) ? [...xs, row.k] : xs); setVars((vs) => vs.filter((_, j) => j !== i)) }}>删除</button>
                </div>
              ))}
              <button type="button" className="btn small" onClick={() => setVars((vs) => [...vs, { k: '', v: '', secret: true, required: false }])}>＋ 添加变量</button>
            </div>
          )}
          {hasSchema && <button type="button" className="plugin-advanced-toggle" onClick={() => setShowAdvanced((v) => !v)}>{showAdvanced ? '收起' : '展开'}高级变量选项</button>}
          {hasSchema && showAdvanced && (
            <div className="plugin-advanced-vars">
              {customVars.map((row, i) => (
                <div key={i} className="plugin-var-row">
                  <div className="plugin-var-key"><input value={row.k} placeholder="自定义变量名" onChange={(e) => setCustomVars((xs) => xs.map((x, j) => j === i ? { ...x, k: e.target.value } : x))} /></div>
                  <div className="plugin-var-input-wrap"><input type="password" value={row.v} placeholder="变量值" onChange={(e) => setCustomVars((xs) => xs.map((x, j) => j === i ? { ...x, v: e.target.value } : x))} /></div>
                  <button type="button" className="btn small danger" onClick={() => setCustomVars((xs) => xs.filter((_, j) => j !== i))}>删除</button>
                </div>
              ))}
              <button type="button" className="btn small" onClick={() => setCustomVars((xs) => [...xs, { k: '', v: '' }])}>＋ 添加自定义变量</button>
            </div>
          )}
        </div>
        <div className="plugin-editor-foot">
          <span className="plugin-save-hint">变量值只写入本机 plugins.json，不会出现在状态 API 或日志。</span>
          <span className="spacer" />
          <button className="btn small" disabled={busy} onClick={onCancel}>取消</button>
          <button className="btn small primary" disabled={busy || !name.trim() || !url.trim()} onClick={submit}>保存并连接</button>
        </div>
      </div>
    </div>
  )
}
/// 压缩检查点卡片：展示 role="summary" 的上下文压缩结果（默认折叠，点击展开摘要正文）。
/// content 可能是检查点纯文本（<compacted-summary>…</compacted-summary>）或旧版 JSON。
const SummaryCard = React.memo(function SummaryCard({ msg }) {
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
})

/// 上下文段标记：正文以 ⟦ctx⟧ 开头（首轮注入的 user 消息：技能 / 项目规则 / MCP 状态 等）。
/// 单独解析以便渲染为可折叠卡片，避免大段工作区规则以裸气泡淹没对话。
const CTX_MARK = '⟦ctx⟧'

function parseContextNotice(content) {
  const c = content || ''
  if (!c.startsWith(CTX_MARK)) return null
  return { body: c.slice(CTX_MARK.length).replace(/^\n+/, '') }
}

/// 工作区上下文卡片：内容随工作区变化（技能/项目规则/MCP 连接状态），默认折叠。
const ContextCard = React.memo(function ContextCard({ parsed }) {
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
})

/// 解析消息的图片列（后端存 JSON 字符串 `[{"mime","data"}]`）。
function parseMessageImages(raw) {
  if (!raw) return []
  try {
    const arr = typeof raw === 'string' ? JSON.parse(raw) : raw
    return Array.isArray(arr) ? arr.filter((x) => x && x.data) : []
  } catch { return [] }
}

/// 思考块（reasoning）：模型返回 reasoning_content 时由后端发出。
/// - 流式进行中：只显示「思考中 Ns」计时（不逐字抖动，丝滑），用紧凑胶囊样式；
/// - 已完成：定格「已思考 Ns」，默认折叠，点击展开思考全文（纯文本，避免 Markdown 误渲染）。
/// 计时器以块挂载时刻为起点，随秒自增；done 时用后端回传的真实 elapsed_ms 定格。
function ReasoningBlock({ block }) {
  const [open, setOpen] = useState(false)
  const [, forceTick] = useState(0)
  const running = block.status === 'streaming' || block.status === 'pending'
  const text = block.data?.content || ''
  const elapsedMs = block.data?.elapsed_ms
  // 运行中：每秒重渲染驱动计时显示；结束即清除。
  useEffect(() => {
    if (!running) return
    const t = setInterval(() => forceTick((n) => n + 1), 1000)
    return () => clearInterval(t)
  }, [running])
  const startRef = useRef(Date.now())
  const seconds = running
    ? Math.max(0, Math.round((Date.now() - startRef.current) / 1000))
    : (typeof elapsedMs === 'number' ? Math.round(elapsedMs / 1000) : 0)
  const expandable = !running && !!text
  return (
    <div className={`reasoning-block ${running ? 'running' : 'done'} ${open ? 'open' : ''}`}>
      <div
        className="reasoning-head"
        onClick={() => expandable && setOpen(!open)}
        title={expandable ? (open ? '收起思考过程' : '展开思考过程') : undefined}
      >
        {running
          ? <span className="work-dots"><i /><i /><i /></span>
          : <span className="reasoning-ico"><IcoBrain size={12} /></span>}
        <span className="reasoning-label">{running ? `思考中 ${seconds}s` : `已思考 ${seconds}s`}</span>
        {expandable && <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={11} /></span>}
      </div>
      {expandable && open && (
        <div className="reasoning-body">{text}</div>
      )}
    </div>
  )
}

/// 单条 UI block 渲染。`blocks` 为本轮全量 block 列表：spawn_subagent 的工具块需要它来
/// 关联**同一轮的 subagent 进度块**（按任务名匹配），把子代理的实时状态注入各自的子任务卡。
///
/// 注意（去重）：子代理任务卡**只由 spawn_subagent 工具块渲染一次**（见 SubagentTasks）。
/// `block_type === "subagent"` 的进度块不再单独渲染成卡片——它只作为上述工具块的「实时状态来源」，
/// 否则同一次派发会被渲染两遍（工具块 N 张 + 进度块 N 张 = 2N 张），任务结束后（blocks 清空、
/// 回退到历史消息路径）又只剩 N 张，用户看到「N 张 → 2N 张 → N 张」的跳动。
function BlockRenderer({ block, blocks }) {
  if (!block) return null
  if (block.type === 'reasoning') {
    return <ReasoningBlock block={block} />
  }
  if (block.type === 'text') {
    const content = block.data?.content || ''
    if (!content.trim()) return null
    return <div className="assistant-body"><Markdown text={content} /></div>
  }
  if (block.type === 'tool') {
    const d = block.data || {}
    // spawn_subagent 进度块：只作为「实时状态来源」注入同一轮的工具块；
    // 若本轮没有该工具块（历史重放边界）则自行渲染，避免子任务卡消失。
    if (d.tool === 'spawn_subagent' && !(d.args && typeof d.args === 'object')) {
      return <ToolRow msg={{
        id: block.id, role: 'tool', call_id: d.call_id, tool_name: d.tool,
        tool_args: '{}', tool_result: d.result != null ? JSON.stringify(d.result) : undefined,
        running: block.status !== 'done', elapsed_ms: d.elapsed_ms, started_at: block.startedAt,
      }} />
    }
    const args = d.args && typeof d.args === 'object' ? d.args : {}
    const toolResult = d.result != null ? JSON.stringify(d.result)
      : (block.status === 'done' ? '' : undefined)
    if (d.tool === 'spawn_subagent' && Array.isArray(args.tasks)) {
      // subagent 进度块由后端单独推送；按任务名合并，避免整批 tool_result 返回前显示「等待执行」。
      const progress = (blocks || []).filter((b) => b.type === 'subagent')
      const result = d.result != null ? (typeof d.result === 'string' ? parseJson(d.result) : d.result) : null
      return <SubagentTasks
        msg={{ running: block.status !== 'done' }}
        args={args}
        res={result}
        progress={progress}
      />
    }
    return <ToolRow msg={{
      id: block.id, role: 'tool', call_id: d.call_id, tool_name: d.tool,
      tool_args: JSON.stringify(args), tool_result: toolResult,
      running: block.status !== 'done', elapsed_ms: d.elapsed_ms,
    }} />
  }
  if (block.type === 'subagent') return null
  return null
}

/// 单条消息。`React.memo` 是关键分流点：否则 `App` 因任一无相关 state（`input` 每次
/// 键入、`queue`、`sessionTokens`、打字机 tick 的 `setMessages`）重渲染时，全部消息
/// 子树都会重跑——对长会话（实测 1760 个 Markdown 块）就是每帧数千次重复解析。
///
/// 安全性：`App` 侧已用 `useMemo` 稳定 `decorateMessages` 的输出与元素引用，
/// 且消息对象不会被原地变异（`decorateMessages` 返回新对象），故 `msg` 引用变化
/// 总是伴随真实内容变化，memo 不会漏更新。
const MessageView = React.memo(function MessageView({ msg }) {
  // 压缩检查点：role='summary' 是上下文压缩的替身卡（被取代的历史行默认不进入上下文）。
  if (msg.role === 'summary') return <SummaryCard msg={msg} />
  if (msg.role === 'system') return <div className="goal-notice">🎯 {msg.content}</div>
  if (msg.role === 'user') {
    const imgs = parseMessageImages(msg.images)
    const hasText = !!(msg.content || '').trim()
    // 服务端注入的工作区上下文（技能/项目规则/MCP 状态）：渲染为可折叠卡片，
    // 避免大段规则以裸气泡淹没对话。仅当没有附图时才降级为卡片。
    const ctx = imgs.length === 0 ? parseContextNotice(msg.content) : null
    if (ctx) return <ContextCard parsed={ctx} />
    // 运行中补入的消息（kind='input' 或本地乐观标记 inserted）：加标识，与普通提问区分，
    // 让用户一眼看出「这条是在任务执行中途插进去的纠偏信息」。
    const inserted = msg.kind === 'input' || msg.inserted
    return (
      <div className={`msg-user ${inserted ? 'inserted' : ''}`}>
        {inserted && <div className="inserted-tag">↩ 任务执行中插入</div>}
        {imgs.length > 0 && (
          <div className="bubble-images">
            {imgs.map((im, i) => (
              <img key={i} className="bubble-img" src={`data:${im.mime};base64,${im.data}`} alt="附图"
                onClick={() => window.open(`data:${im.mime};base64,${im.data}`, '_blank')} />
            ))}
          </div>
        )}
        {hasText && <div className="bubble"><Markdown text={msg.content} /></div>}
      </div>
    )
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
})

// ---------------- 工具查看弹窗 ----------------
/// 可折叠分区（默认折叠）：标题 + 计数 + 展开箭头。
function CollapsibleSection({ title, count, defaultOpen = false, children }) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <div className={`tool-section ${open ? 'open' : ''}`}>
      <div className="tool-section-head" onClick={() => setOpen(!open)}>
        <span className={`chev ${open ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
        <span className="tool-section-title">{title}</span>
        <span className="badge">{count}</span>
      </div>
      {open && <div className="tool-section-body">{children}</div>}
    </div>
  )
}

/// 工具查看弹窗正文：工具按来源（内置 / MCP / 插件）分三组折叠，技能 / 子代理 / 规则各一组。
/// 默认全部折叠，点击分区标题展开查看。
function ToolsModalBody({ tools, skills, wsAgents, wsRules, current }) {
  // 按来源拆分：MCP 工具带 mcp 标记，插件工具带 plugin 标记，其余为内置
  const builtinTools = tools.filter((t) => !t.mcp && !t.plugin)
  const mcpTools = tools.filter((t) => t.mcp)
  const pluginTools = tools.filter((t) => t.plugin)
  const toolCard = (t, extra) => (
    <div key={t.name} className="tool-card">
      <div className="tool-head">
        <span className="dot ok" />
        {extra}
        <b><code>{t.name}</code></b>
      </div>
      <div className="skill-desc">{t.description || '（无描述）'}</div>
    </div>
  )
  return (
    <>
      <h3>工具（{tools.length}）</h3>
              <p className="hint" style={{ marginTop: 0 }}>
                按来源分组：内置工具编译进主程序永远在线；<code>MCP ××</code> 为外部 MCP server 工具（<code>mcp__&lt;server&gt;__&lt;tool&gt;</code>）；
                <code>插件 ××</code> 为外部 HTTP 插件工具（<code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>）。点击分组标题展开。
              </p>

      <CollapsibleSection title="内置工具" count={builtinTools.length}>
        {builtinTools.length === 0 && <p className="hint">（无）</p>}
        {builtinTools.map((t) => toolCard(t))}
      </CollapsibleSection>

      <CollapsibleSection title="MCP 工具" count={mcpTools.length}>
        <p className="hint" style={{ marginTop: 0 }}>来自外部 MCP server（配置于 <code>%APPDATA%\coder\mcp.json</code>，工具名形如 <code>mcp__&lt;server&gt;__&lt;tool&gt;</code>）。</p>
        {mcpTools.length === 0 && <p className="hint">（无已连接 MCP 工具）</p>}
        {mcpTools.map((t) => toolCard(t, <span className="hint" style={{ marginRight: 6 }}>MCP</span>))}
      </CollapsibleSection>

      <CollapsibleSection title="插件工具" count={pluginTools.length}>
        <p className="hint" style={{ marginTop: 0 }}>来自外部 HTTP 插件（配置于 <code>%APPDATA%\coder\plugins.json</code>，工具名 <code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>）。</p>
        {pluginTools.length === 0 && <p className="hint">（无已连接插件工具）</p>}
        {pluginTools.map((t) => toolCard(t, <span className="hint" style={{ marginRight: 6 }}>插件</span>))}
      </CollapsibleSection>

      <CollapsibleSection title="技能" count={skills.length}>
        {skills.length === 0 && <p className="hint">技能目录下暂无技能（每个技能 = 一个含 SKILL.md 的子目录）</p>}
        {skills.map((s) => (
          <div key={s.name} className="tool-card">
            <div className="tool-head"><span className="dot ok" /><b>{s.name}</b></div>
            <div className="skill-desc">{s.description || '（无描述）'}</div>
          </div>
        ))}
      </CollapsibleSection>

      <CollapsibleSection title="子代理类型" count={wsAgents.length}>
        <p className="hint" style={{ marginTop: 0 }}>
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
      </CollapsibleSection>

      <CollapsibleSection title="项目规则（当前工作区）" count={wsRules.length}>
        <p className="hint" style={{ marginTop: 0 }}>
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
      </CollapsibleSection>
    </>
  )
}

// ---------------- 主界面 ----------------
export default function App() {
  const [sessions, setSessions] = useState([])
  const [pins, setPins] = useState([])   // 置顶工作区 cwd 列表（工作区级；无会话也常驻侧栏）
  const [wsNames, setWsNames] = useState([])  // 工作区别名列表 [{cwd,name}]（工作区级显示名，按 cwd）
  const [editingWs, setEditingWs] = useState(null)  // 正在重命名的工作区 cwd（内联输入框）
  const [editingName, setEditingName] = useState('') // 重命名输入框内容
  const [tools, setTools] = useState([])
  const [skills, setSkills] = useState([])
  const [current, setCurrent] = useState(null)
  const [messages, setMessages] = useState([])
  const [input, setInput] = useState('')
  const [images, setImages] = useState([])   // 待发送图片：[{ mime, data, url }]（粘贴/拖拽）
  const [pastes, setPastes] = useState([])   // 待发送大文本附件：[{ path, bytes, preview }]（超长粘贴落盘）
  // 会话级草稿（输入框隔离）：per-session 保存未发送的 input/images/pastes，
  // 切换会话时先存回旧会话、再恢复新会话的草稿，互不串扰。
  // 用 ref 存（切会话是同步读写，无需触发重渲染）；每条草稿形如 { input, images, pastes }。
  const draftsRef = useRef({})
  // 会话级模型选择：session_id → 模型名（来自 GET /api/sessions 的 model 字段）。
  // 未指定（无该键）= 跟随全局 llm_active；切换会话即切换当前生效模型。
  const [sessionModels, setSessionModels] = useState({})
  const [dragOver, setDragOver] = useState(false)   // 拖拽进入输入区高亮
  const [busy, setBusy] = useState(false)   // 当前视图会话是否有回合在跑（切到运行中会话时恢复 true）
  const [runPhase, setRunPhase] = useState(null)   // 回合反馈阶段：thinking / tool / subagent / null
  const [queue, setQueue] = useState([])    // 当前会话的待执行任务队列（完成后自动依次执行）
  // Typed UI Block：实时运行期间的统一渲染投影；历史 messages 仍作为 LLM/兼容事实源。
  const [blocks, setBlocks] = useState([])
  const blockSeqRef = useRef(0)
  const [showNew, setShowNew] = useState(false)
  const [showTasks, setShowTasks] = useState(true)     // 侧栏「任务」列表折叠
  const [wsOpen, setWsOpen] = useState({})             // 各工作区分组折叠（默认展开）
  const [pinnedOpen, setPinnedOpen] = useState(true)   // 侧栏「置顶」分组折叠
  const [searchOpen, setSearchOpen] = useState(false)  // 侧栏搜索框展开
  const [searchQ, setSearchQ] = useState('')           // 侧栏搜索关键字（过滤会话标题/工作区名）
  const [sidebarHidden, setSidebarHidden] = useState(
    // 移动端初始收起侧栏（抽屉式）；桌面默认展开
    typeof window !== 'undefined' && window.matchMedia('(max-width: 700px)').matches,
  ) // 侧栏收起：宽屏为折叠按钮，移动端为抽屉开关
  const [settings, setSettings] = useState(null)
  const [showSettings, setShowSettings] = useState(false)
  const [showTools, setShowTools] = useState(false)
  const [settingsTab, setSettingsTab] = useState('model')      // 设置页：当前分区（model / mcp / general）
  const [mcpServers, setMcpServers] = useState([])
  const [mcpBusy, setMcpBusy] = useState('')                // 正在操作（重连/断开/启停）的 server 名
  const [pluginServers, setPluginServers] = useState([])
  const [pluginBusy, setPluginBusy] = useState('')          // 正在操作的插件名
  const [toolPolicy, setToolPolicy] = useState(null)        // 项目级工具开关：{ path, exists, enabled, mode, builtin[], mcp_servers[], mcp_tools[], plugin_tools[], disabled_builtin[] }
  const [toolPolicyBusy, setToolPolicyBusy] = useState(false)
  const [toolPolicyErr, setToolPolicyErr] = useState('')    // 加载/保存失败提示（含「配置解析失败」这类后端如实读数）
  const [pluginEditor, setPluginEditor] = useState(null)    // 插件编辑表单：null=关闭；{originalName?, name, url, enabled, vars:[{k,v}]}
  const [modelPickerOpen, setModelPickerOpen] = useState(false) // 输入框模型切换下拉
  // 网页内置文件夹选择器
  const [dirPicker, setDirPicker] = useState(null)        // { path, dirs, files, parent, is_root, base, drives, bookmarks, loading, error }
  const [expandedModels, setExpandedModels] = useState({})  // 设置页：各模型卡展开状态（默认仅当前模型展开）
  const [wsRules, setWsRules] = useState([])                // 工具弹窗：当前工作区规则列表
  const [wsAgents, setWsAgents] = useState([])              // 工具弹窗：当前工作区可用子代理类型
  const [error, setError] = useState('')
  const [sessionTokens, setSessionTokens] = useState({
    prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0,
    // 子代理子会话消耗（来自 GET /tokens 的 subagent 段；流式期间不更新，
    // 因为它不在主会话 SSE 里 —— 运行结束时会刷新为 DB 权威值）
    subagent: { prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 },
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
  const turnRef = useRef({ assistantId: null })        // 当前回合：用于工具调用插在 assistant 气泡之间
  const busyRef = useRef(false)                        // busy 镜像：定时器回调里读最新值
  busyRef.current = busy
  const currentIdRef = useRef(null)                    // 最新 current.id 镜像：流式回调/状态条判定是否仍对应当前会话
  currentIdRef.current = current?.id ?? null
  // 最新 current.cwd 镜像：工具开关按会话工作目录解析，而 8 秒轮询的定时器只建立一次
  // （`useEffect(..., [])`），闭包里的 `current` 会锁死在首帧（null）。传 cwd 的地方
  // 必须走这个 ref，否则轮询永远读不到真实工作区的配置。
  const currentCwdRef = useRef(null)
  currentCwdRef.current = current?.cwd ?? null
  const turnSessionIdRef = useRef(null)                // 当前回合所属会话：切换会话后不再污染旧会话状态/视图
  const turnNoRef = useRef(0)                          // 回合递增序号：旧回合 finally 不得复位新回合状态（代际守卫）
  const sessionEpochRef = useRef(0)                    // 会话代际：切换/新建/删除会话时递增；异步回调捕获发起时代际，过期即丢弃（会话隔离守卫）
  const lastEventAtRef = useRef(0)                     // 最近一次收到 SSE 事件的时间戳（delta/usage/tool_start 等）
  const runningToolsRef = useRef(0)                    // 正在执行中的工具数（含并行、含 spawn_subagent）
  // 工具计时起点按 call_id 保存在回合级 ref 中，避免 SSE 重放/刷新重建组件后从 0 秒重计。
  const toolStartTimesRef = useRef(new Map())
  const toolStartedAt = (callId) => {
    if (!callId) return Date.now()
    const existing = toolStartTimesRef.current.get(callId)
    if (existing) return existing
    const startedAt = Date.now()
    toolStartTimesRef.current.set(callId, startedAt)
    return startedAt
  }
  // 终态权威正文：done 事件携带的 `text`（= 后端 run_exec 返回的完整正文）。
  // 存 ref 而非直接写消息，是为了让收尾（handleRunEnd）能**无条件**用它覆盖目标气泡，
  // 不依赖 done 分支里那次 findIndex 是否命中（指针失效时旧实现会静默丢弃全文）。
  const finalTextRef = useRef(null)
  const pinPendingRef = useRef(false)                  // 置顶请求在途：期间跳过 sessions 轮询覆盖（保乐观更新不闪回）
  const modelPendingRef = useRef(false)                // 模型切换请求在途：同上，避免轮询覆盖乐观值
  const anyRunningRef = useRef(false)                  // 是否有任一会话在跑：驱动轮询节奏（快/慢）
  // ---- 页面可见性与事件流健康（「切后台再回来就卡住 / 看着却不同步」的修复）----
  // 浏览器只对**隐藏**页面节流定时器并掐断 SSE；可见但未聚焦的窗口不受影响。
  // 因此「要不要继续轮询」的判据必须是 `pageHiddenRef`（仅 hidden 才跳过），
  // **不能**用 hasFocus——那会让用户在别的窗口操作时本页彻底停摆（已实测复现）。
  const pageHiddenRef = useRef(false)                  // 页面是否对用户隐藏（初值在挂载 effect 里同步）
  const lastSeqRef = useRef(0)                         // 本轮已消费到的最大事件 seq（重订阅起点 & 陈旧判定）
  const streamClosedRef = useRef(null)                 // 事件流关闭原因：有值即「流已不可信」
  const resubscribingRef = useRef(false)               // 正在重建订阅（幂等守卫，防并发建流）
  const resyncBusyRef = useRef(false)                  // 正在向后端重对齐（幂等守卫，防重入请求）
  const offlineRef = useRef(false)                     // 后端不可达（看门狗重启窗口）：横幅显示「正在重连」而非死错误
  const everConnectedRef = useRef(false)               // 是否成功访问过后端：用于区分「首次进不去」与「重启后回来」

  // ---- 共享打字机队列（提交/恢复共用；tool_start/done 边界等队列排空保持事件顺序） ----
  const TYPEWRITER_INTERVAL = 16
  const TYPEWRITER_STEP = 3
  // 事件流静默多久后，开始用权威 status+seq 核对（见下方心跳 effect 的注释）。
  // 长任务（如 wait_task 数分钟）期间事件日志本就不增长，静默条件会一直成立，
  // 因此核对后把时钟推到现在，实际频率即「每 REVISIT_INTERVAL_MS 一次」。
  // 不限频会导致每秒一次请求，长任务下累积成上万次（违反 7x24 有界性要求）。
  const REVISIT_INTERVAL_MS = 15000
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
      const idx = findAssistantTargetIndex(prev, turnRef.current.assistantId)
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
  // 终态事件已经证明不会再有后续 delta；直接提交剩余队列，避免长回复按打字机速度
  // 排空后才执行 onEnd（旧逻辑 3 字符/16ms，几千字回复会让状态条和停止按钮卡住数秒）。
  //
  // 目标气泡用 `findAssistantTargetIndex` 解析（指针命中 → 兜底末条 assistant），
  // 不依赖 `turnRef.current.assistantId` 在终态时刻仍然有效——指针失效时旧实现会
  // `findIndex` 返回 -1 并**静默丢弃**剩余文本，正是「输出展示不全、F5 才完整」的成因。
  const flushTypewriter = () => {
    const tw = twRef.current
    if (tw.timer !== null) clearTimeout(tw.timer)
    tw.timer = null
    const rest = tw.queuedText
    tw.queuedText = ''
    if (rest) {
      setMessages((prev) => {
        const idx = findAssistantTargetIndex(prev, turnRef.current.assistantId)
        if (idx < 0) return prev
        const copy = [...prev]
        copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}${rest}` }
        return copy
      })
    }
    tw.waiters.splice(0).forEach((resolve) => resolve())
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

  // busy 期间兜底驱动 runPhase，并周期校正状态：网络断线、空 EOF、浏览器睡眠/隐藏节流
  // 都不能让输入框永久卡在「执行中」，也不能让已过期的内容一直显示旧进度。
  //
  // 三条探测路径（都只在**页面可见**时执行——隐藏页的定时器会被浏览器压到约 1 次/分钟，
  // 空转只徒增唤醒开销，而重新可见时 watchVisibility 会立刻补一次）：
  // - 本地事件流 3s 无事件：兜底驱动 runPhase（阶段条不能停在旧相位）；
  // - 事件流已判定不可信（EventSource 进 CLOSED）：立即拉 `/api/runs/:id/status` 重对齐；
  // - 静默超过 REVISIT_IDLE_MS：拉 `/api/runs/:id/status` 做权威核对——它同时给出 status
  //   与 seq，既能发现「任务已结束但本端没收到终态」，也能发现「任务还在跑但事件流已静默失效」。
  //
  // ⚠️ 为什么不能用 `/api/active-run` 做这一步（已实测复现的反例）：
  // 移动端切到别的 App / 锁屏时，系统会掐断 TCP，而浏览器**未必**触发 EventSource 的
  // `onerror`（表现为静默挂起，readyState 长期停在 CONNECTING），于是 `streamClosedRef`
  // 始终为 null。此时 `/api/active-run` 只会如实回答「run 还在跑」，代码据此什么都不做
  // → 界面永远停在旧进度（工具卡计时器还在自增，看起来"活着"），必须 F5 才恢复。
  // 只有比对 seq 才能发现「本地视图已落后于事件日志」，这是唯一能察觉静默失效的判据。
  //
  // ⚠️ 核对必须**节流**（REVISIT_INTERVAL_MS）：silence 条件一旦成立就会持续成立
  // （长 wait_task 期间事件日志本来就不增长），若每拍都发就是每秒一次无谓请求，
  // 长任务下会累积成上万次。每次核对后把时钟推到现在，即「至多每 N 秒一次」。
  useEffect(() => {
    if (!busy) { setRunPhase(null); return }
    const tick = () => {
      if (!busyRef.current) return
      if (turnSessionIdRef.current !== currentIdRef.current) return
      if (pageHiddenRef.current) return   // 页面隐藏：不空转，重新可见时由 watchVisibility 一次性补齐
      const idleMs = Date.now() - lastEventAtRef.current
      if (idleMs > 3000) {
        // 仅在真正变化时 setState：`setRunPhase` 传同值虽会被 React 短路，
        // 但取决于调用时机，显式比对能让「长 wait_task 每秒一拍」不再触碰渲染路径。
        const next = runningToolsRef.current > 0 ? 'tool' : 'thinking'
        setRunPhase((prev) => (prev === next ? prev : next))
      }
      // 事件流已不可信 → 立即以后端为准重对齐（不依赖「静默多久」的启发式）
      if (streamClosedRef.current !== null) { resyncFromServer(); return }
      // 静默较久 → 用权威 status+seq 核对一次。resyncFromServer 内部按 seq 判定陈旧
      // 并重建流，等价于一次「局部 F5」。核对后把时钟推到现在，即「每
      // REVISIT_INTERVAL_MS 一次」——持续静默（长 wait_task）不会被放大成每秒一请求。
      if (idleMs > REVISIT_INTERVAL_MS) {
        lastEventAtRef.current = Date.now()
        resyncFromServer()
      }
    }
    const timer = setInterval(tick, 1000)
    return () => clearInterval(timer)
  }, [busy])

  // 页面可见性 / 窗口激活（核心修复）：浏览器只会节流**隐藏**标签页的定时器、掐断其 SSE
  // 连接与自动重连。判据因此只取 `document.hidden`（`isPageHidden`），**不取窗口焦点**：
  // 「可见但未聚焦」（同屏切到别的窗口）不会被节流，若也跳过轮询就会表现为
  // 「明明看着窗口却不同步、任务跑完了还显示执行中」——这是已实测复现的缺陷，勿回退。
  //
  // 两条**互补**的「重新对齐」触发路径（口径 A），共用同一个补齐动作，避免漂移：
  // - `watchVisibility`：页面 hidden → visible（切标签页 / 最小化恢复 / bfcache）。
  // - `watchActivation`：窗口「未激活 → 激活」，即**可见但失焦 → 重新取得焦点**的跳变
  //   （同屏切到别的应用再切回来）。这一档可见性始终 visible，只有本路径能覆盖。
  // 两者都会听 focus/visibilitychange 并被去重，因此同时到达也只补一次。
  //
  // 补齐动作分两步：① `resyncFromServer()` 以后端权威状态决定要不要重建流/收尾/重载消息
  // （「是否重刷」由后端事实决定，不无条件重载整段历史）；② 补刷侧栏与工具列表。
  // 初值在挂载时同步进 ref，不触发回调（避免页面加载时白打一轮请求）。
  useEffect(() => {
    pageHiddenRef.current = isPageHidden()
    const alignWithServer = () => {
      resyncFromServer()
      refreshSessions(); refreshPins(); refreshWsNames(); refreshTools()
    }
    const stopVisible = watchVisibility(() => {
      pageHiddenRef.current = false
      alignWithServer()
    })
    // 激活跳变（含「可见但失焦 → 得焦」）同样以后端为准对齐一次
    const stopActivation = watchActivation(alignWithServer)
    // 对称地记录「变为隐藏」：从这一刻起事件流与视图都可能变陈旧，重新可见时要重新对齐。
    // 不在此处 close 连接——由浏览器自行决定节流/掐断，我们只负责回来后能自愈。
    const onVis = () => { pageHiddenRef.current = isPageHidden() }
    document.addEventListener('visibilitychange', onVis)
    return () => {
      stopVisible()
      stopActivation()
      document.removeEventListener('visibilitychange', onVis)
    }
  }, [])

  // 侧栏会话列表刷新：运行标记（s-run）与「运行中」分组由后端 active_run 提供权威事实，
  // 但列表不会自己更新 —— 必须由「发送时立即刷 + 后台轮询」两条路径驱动，否则标记滞后。
  // 置顶乐观更新期间（pinPendingRef）跳过覆盖，避免轮询把刚翻转的 pinned 拉回旧值造成闪烁。
  const refreshSessions = () => getSessions()
    .then((ss) => {
      if (!pinPendingRef.current) setSessions(ss)
      // 会话列表拉取成功 = 后端可达；若之前处于「失联」（看门狗重启窗口），此处自动收起横幅
      if (clearOffline()) {
        ensureBaseData()
        restoreSavedSession()   // 重启窗口内加载的页面此时才能恢复上次打开的会话
      }
      // 同步会话级模型映射（session_id → model；无 model 字段的会话不写键 = 跟随全局）。
      // 模型切换请求在途时让位（保乐观更新不闪回），完成后由请求回调 + 下一次轮询对齐。
      if (!modelPendingRef.current) {
        const map = {}
        for (const s of ss) if (s.model) map[s.id] = s.model
        setSessionModels(map)
      }
      // 自动接管「排队任务被提升后新开的那条 run」。
      //
      // 为什么需要：任务结束时后端先 `finalize_run`（旧 run 标 done）再 `promote_queued_run`
      // （创建新 run），**不广播任何「新 run 已开始」事件**。此时前端 `handleRunEnd` 已把
      // busy 复位为 false → 心跳/重对齐 effect 全部早退（它们都以 busy 为前提）→
      // 当前视图不会订阅新 run，表现为「队列里的下一个任务在后台跑完了，界面却停在上一轮」。
      // 这里用**已经拿到的**会话摘要顺手补齐：当前会话出现了不同的活跃 run 而本端空闲，
      // 就把它接过来（订阅事件流），与在别处发起的任务走同一条恢复路径。
      adoptRunningRunForCurrentSession(ss)
    })
    .catch(handleErr)

  // 置顶工作区列表：与 sessions 分开拉（置顶工作区可能没有会话，sessions 里根本看不到）。
  // 置顶请求在途时让位（保乐观更新不闪回）。拉取成功同样证明后端可达，故顺带清「失联」。
  const refreshPins = () => getPins()
    .then((r) => { if (!pinPendingRef.current) setPins(r.pins || []); clearOffline() })
    .catch(() => {})

  // 工作区别名列表（侧栏显示名）：与 pins 同样单独拉取，工作区无会话时也要显示其别名。
  const refreshWsNames = () => getWorkspaceNames()
    .then((r) => setWsNames(r.names || []))
    .catch(() => {})

  // ---- 会话级草稿（输入框隔离）----
  /// 把「当前会话」的输入区草稿（文本/图片/大文本附件）存回 draftsRef。
  /// 切会话之前调用；无当前会话则空操作。
  function saveDraft(sessionId) {
    if (!sessionId) return
    draftsRef.current[sessionId] = { input, images, pastes }
  }
  /// 从 draftsRef 恢复指定会话的草稿到当前输入区（无草稿则清空）。
  function restoreDraft(sessionId) {
    const d = sessionId ? draftsRef.current[sessionId] : null
    setInput(d?.input || '')
    setImages(d?.images || [])
    setPastes(d?.pastes || [])
    setMention(null)
  }
  const refreshTools = () => getTools(currentCwdRef.current).then((r) => {
    // 内置工具 + MCP 外部工具（`mcp__<server>__<tool>`）+ 插件工具（`ex__<plugin>__<tool>`）合并展示
    setTools([...(r.tools || []), ...(r.mcp_tools || []), ...(r.plugin_tools || [])])
  }).catch(() => {})
  const refreshSkills = () => getSkills().then((r) => setSkills(r.skills || [])).catch(() => {})
  const refreshMcp = () => getMcpServers().then((r) => setMcpServers(r.servers || [])).catch(() => {})
  const refreshPlugins = () => getPlugins().then((r) => setPluginServers(r.servers || [])).catch(() => {})

  // 工具开关按**当前会话工作目录**解析（与 rules/memory 同口径）。
  // 注意：不回退到「空配置」——加载失败时保留旧值并显示错误，否则用户会误以为限制被清空了。
  const refreshToolPolicy = () => getToolPolicy(currentCwdRef.current).then((r) => {
    setToolPolicy(r)
    setToolPolicyErr(r.error || '')
  }).catch((e) => setToolPolicyErr(String(e.message || e)))

  // 勾选/取消某一个工具项。**立即 PUT**（无「保存」按钮），与 MCP 卡片的启停交互一致。
  // 之后重拉策略与工具列表：后端会把「解析失败」等真实读数带回来，前端不自行推算。
  async function patchToolPolicy(patch, failMsg) {
    setToolPolicyBusy(true)
    try {
      await putToolPolicy(currentCwdRef.current, patch)
      await refreshToolPolicy()
      await refreshTools()
    } catch (e) {
      setToolPolicyErr(`${failMsg}: ${e.message || e}`)
    } finally {
      setToolPolicyBusy(false)
    }
  }

  function toggleBuiltin(name, checked) {
    return patchToolPolicy({ builtin: { [name]: checked } }, `设置 ${name} 失败`)
  }
  function toggleMcpServer(name, checked) {
    return patchToolPolicy({ mcp_servers: { [name]: checked } }, `设置 ${name} 失败`)
  }
  function toggleMcpTool(name, checked) {
    return patchToolPolicy({ mcp_tools: { [name]: checked } }, `设置 ${name} 失败`)
  }
  function togglePluginTool(name, checked) {
    return patchToolPolicy({ plugin_tools: { [name]: checked } }, `设置 ${name} 失败`)
  }

  // 切换黑白名单模式：**破坏性语义**，必须确认。
  //
  // 两种模式下「勾选」含义相反（黑名单 = 禁用，白名单 = 放行），后端切模式时会清空全部勾选
  // （否则 A 模式的勾选带到 B 模式会立刻产生一批用户从未选择过的禁用项）。确认文案必须
  // 说明这一点，否则用户会以为「切个模式把配置弄丢了」。
  function switchToolPolicyMode(next) {
    if (!toolPolicy || toolPolicy.mode === next) return
    const msg = next === 'whitelist'
      ? '切换到「白名单」：\n\n• 只有你勾选的工具可用，其余全部立即失效（含命令行执行、子代理）\n• 两种模式的勾选含义相反，切换会**清空当前所有勾选**，需重新勾选要放行的工具\n\n确定继续？'
      : '切换到「黑名单」：\n\n• 只有你勾选的工具会被禁用，其余全部放行（含命令行执行工具）\n• 两种模式的勾选含义相反，切换会**清空当前所有勾选**，需重新勾选要禁用的工具\n\n确定继续？'
    if (!window.confirm(msg)) return
    patchToolPolicy({ mode: next }, '切换模式失败')
  }

  async function reloadToolPolicyNow() {
    setToolPolicyBusy(true)
    try {
      await reloadToolPolicy(currentCwdRef.current)
      await refreshToolPolicy()
      await refreshTools()
    } catch (e) {
      setToolPolicyErr(`重载失败: ${e.message || e}`)
    } finally {
      setToolPolicyBusy(false)
    }
  }

  // 模型切换（评分会话级隔离）：有当前会话 → 只改该会话的模型（POST /api/sessions/:id/model）；
  // 无会话 → 回退全局 llm_active（用户未进入任何会话时的默认）。
  // 落点：sessionModels[sessionId] = name（当前会话生效）；其它会话不受影响。
  async function switchModel(name) {
    if (!name) { setModelPickerOpen(false); return }
    const sid = current?.id
    if (sid) {
      const prev = sessionModels[sid]
      if (name === effectiveModelName) { setModelPickerOpen(false); return }
      modelPendingRef.current = true
      setSessionModels((m) => ({ ...m, [sid]: name })) // 乐观更新
      setModelPickerOpen(false)
      try {
        const r = await setSessionModel(sid, name)
        // 后端返回最终值（None = 已清除回退全局）
        setSessionModels((m) => {
          const next = { ...m }
          if (r && r.model) next[sid] = r.model
          else delete next[sid]
          return next
        })
        modelPendingRef.current = false
        refreshSessions()
      } catch (e) {
        modelPendingRef.current = false
        setSessionModels((m) => {
          const next = { ...m }
          if (prev) next[sid] = prev
          else delete next[sid]
          return next
        })
        handleErr(e)
      }
      return
    }
    // 无会话：改全局默认模型（持久化 llm_active）
    if (name === settings?.llm_active) { setModelPickerOpen(false); return }
    const prev = settings.llm_active
    setSettings((s) => ({ ...s, llm_active: name })) // 乐观更新
    setModelPickerOpen(false)
    try {
      await putSettings({ llm_active: name })
    } catch (e) {
      setSettings((s) => ({ ...s, llm_active: prev })) // 失败回滚
      handleErr(e)
    }
  }

  // MCP 管理操作（设置页 MCP 分区）；完成后刷新状态与工具列表
  async function mcpOp(name, op) {
    setMcpBusy(name)
    try {
      if (op === 'reconnect') await mcpAction(name, 'reconnect')
      else if (op === 'stop') await mcpAction(name, 'stop')
      await refreshMcp(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setMcpBusy('') }
  }
  async function toggleMcpEnabled(name, enabled) {
    setMcpBusy(name)
    try {
      await mcpSetEnabled(name, enabled)
      await refreshMcp(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setMcpBusy('') }
  }

  // 插件管理操作（设置页 插件 分区）；完成后刷新状态与工具列表
  async function pluginOp(name, op) {
    setPluginBusy(name)
    try {
      if (op === 'reconnect') await pluginAction(name, 'reconnect')
      else if (op === 'stop') await pluginAction(name, 'stop')
      await refreshPlugins(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  async function togglePluginEnabled(name, enabled) {
    setPluginBusy(name)
    try {
      await pluginSetEnabled(name, enabled)
      await refreshPlugins(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  // 新增/编辑插件（写回 plugins.json）：editor 为 null 时不显示表单。
  // 保存成功用后端返回的 servers 刷新列表，并重拉工具列表。
  async function savePlugin(cfg) {
    setPluginBusy(cfg.original_name || cfg.name)
    try {
      const r = await pluginUpsert(cfg)
      setPluginServers(r.servers || [])
      setPluginEditor(null)
      await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  // 删除插件（写回 plugins.json + 内存移除）：确认后调用，刷新列表与工具。
  async function deletePlugin(s) {
    if (!window.confirm(`确定删除插件「${s.name}」？（会从 plugins.json 移除）`)) return
    setPluginBusy(s.name)
    try {
      const r = await pluginDelete(s.name)
      setPluginServers(r.servers || [])
      if (pluginEditor?.originalName === s.name) setPluginEditor(null)
      await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }

  // 回合结束 / 切会话：清理全部子代理订阅与窗口
  function applyBlockEvent(ev) {
    if (!ev || !String(ev.type || '').startsWith('block_')) return
    setBlocks((prev) => {
      if (ev.type === 'block_start') {
        if (prev.some((b) => b.id === ev.block_id)) return prev
        return [...prev, { id: ev.block_id, type: ev.block_type, parentId: ev.parent_id || null, status: ev.status || 'pending', data: ev.data || {}, seq: ev.seq || ++blockSeqRef.current }]
      }
      const index = prev.findIndex((b) => b.id === ev.block_id)
      if (index < 0) return prev
      const copy = [...prev]
      const current = copy[index]
      if (ev.seq != null && current.seq != null && Number(ev.seq) <= Number(current.seq)) return prev
      if (ev.type === 'block_delta') {
        const text = ev.data?.text || ''
        copy[index] = { ...current, data: { ...current.data, content: `${current.data.content || ''}${text}` }, seq: ev.seq || current.seq }
      } else if (ev.type === 'block_update') {
        copy[index] = { ...current, ...(ev.status ? { status: ev.status } : {}), data: { ...current.data, ...(ev.data || {}) }, seq: ev.seq || current.seq }
      } else if (ev.type === 'block_done') {
        copy[index] = { ...current, status: ev.status || 'done', data: { ...current.data, ...(ev.data || {}) }, error: ev.error || null, seq: ev.seq || current.seq }
      }
      return copy
    })
  }

  function resetBlocks() {
    setBlocks([])
    blockSeqRef.current = 0
  }

  /// 是否为服务端注入的「非用户主动输入」的 user 消息（⟦ctx⟧ 工作区上下文）。
  /// 这类消息在 messages 中 role 也是 "user"，定位「本轮用户输入」时必须跳过它们。
  function isInjectedUserMessage(m) {
    if (!m || m.role !== 'user') return false
    return parseContextNotice(m.content) != null
  }

  // ---------------- 网页内置文件夹选择器（替换系统对话框） ----------------
  // 路径归一比较 samePath 与工作区显示名逻辑统一在 `wsName.js`（同一份实现，避免规则漂移）。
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

  /// 首屏基础数据（工具/技能/MCP/插件/设置/工作区名）。
  ///
  /// 抽出来是为了让「服务器重启后回来」能重新拉一次：重启前拉取失败的数据不能一直空着，
  /// 而重启后仅仅收起「失联」横幅并不等于数据已就位。
  function ensureBaseData() {
    refreshWsNames()
    refreshTools()
    refreshSkills()
    refreshMcp()
    refreshPlugins()
    getSettings().then(setSettings).catch(() => {})
  }

  /// 首屏/恢复时根据会话列表决定当前会话。
  ///
  /// 必须独立于「只跑一次的 bootstrap effect」：若页面在**服务器重启窗口**内加载，
  /// 首次 `getSessions()` 会失败（会话列表为空），`coder:session` 里记的会话就没人恢复，
  /// 界面会停在没有选中任何会话的空态——用户只能再按一次 F5。
  /// 因此后端可达后（首轮或失联恢复）都要再对一次。
  function restoreSavedSession() {
    if (currentIdRef.current) return   // 已有当前会话（用户可能已手动切走）→ 不打扰
    const saved = localStorage.getItem('coder:session')
    if (!saved) return
    getSessions()
      .then((ss) => {
        if (currentIdRef.current) return
        setSessions(ss)
        const session = ss.find((x) => x.id === saved)
        if (session) openSession(session)
      })
      .catch(() => { /* 仍不可达：下次恢复时再试 */ })
  }

  useEffect(() => {
    getSessions().then((ss) => {
      setSessions(ss)
      const saved = localStorage.getItem('coder:session')
      const session = ss.find((x) => x.id === saved)
      if (session) openSession(session)
    }).catch(handleErr)
    refreshPins()
    ensureBaseData()
    const t = setInterval(() => {
      // 页面隐藏时跳过：浏览器会把隐藏页的定时器压到约 1 次/分钟，插件的热替换状态晚一点
      // 看到没有影响；重新可见时由 watchVisibility 统一补刷（含 refreshTools）。
      // 注意判据是「隐藏」而非「未聚焦」——可见但未聚焦时照常轮询。
      if (!pageHiddenRef.current) refreshTools()
    }, 8000) // 插件热替换后自动刷新状态
    const onDocClick = (e) => {
      if (pickerRef.current && !pickerRef.current.contains(e.target)) setModelPickerOpen(false)
    }
    document.addEventListener('mousedown', onDocClick)
    return () => { clearInterval(t); document.removeEventListener('mousedown', onDocClick) }
  }, [])

  // 会话列表（侧栏「运行中」标记）轮询：会话列表不会自身推送，必须轮询才能「及时」。
  // 自适应节奏：有任一会话在跑 → 2s（尽快反映 phase 变化与结束）；全空闲 → 6s（补捉其它
  // 窗口/进程发起的任务）。自调度 setTimeout（非 setInterval）：每轮重新读取 anyRunningRef
  // 决定下一次间隔，无需因 sessions 变化重建定时器，也不会因列表引用变化而抖动。
  // 页面**隐藏**时跳过本轮：隐藏页的定时器本就被浏览器压到约 1 次/分钟，而重新可见时
  // watchVisibility 会立刻补刷，因此「跳过」不会造成标记滞后。
  // 判据只取 hidden，**不要**引入 hasFocus：可见但未聚焦（同屏切窗口）不被节流，
  // 若也跳过就会「看着窗口却不同步」。
  useEffect(() => {
    let stopped = false
    let timer = null
    const loop = () => {
      if (stopped) return
      if (!pageHiddenRef.current) { refreshSessions(); refreshPins(); refreshWsNames() }
      const delay = anyRunningRef.current ? 2000 : 6000
      timer = setTimeout(loop, delay)
    }
    timer = setTimeout(loop, 2000)   // 首轮稍等，避免与首屏 getSessions 抢；之后长期节流
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }, [])

  // 从 sessions 派生「是否有任一会话在跑」写入 ref：轮询循环每轮读取它决定间隔（快 2s / 慢 6s）。
  // 判据与 SessionRow 的标记共用 `hasAnyRunningSession`：否则「队列待执行」的会话会被
  // 降到 6s 慢节奏，标记与真实状态的收敛变慢。
  useEffect(() => {
    anyRunningRef.current = hasAnyRunningSession(sessions)
  }, [sessions])

  // 滚动到底：session 切换/历史整体替换时用**瞬时**滚动并在布局稳定前多次校正，
  // 因为历史里的 Markdown 会在挂载后（MarkdownBody 的 useEffect 包 pre/table、KaTeX、图片加载）
  // 继续撑高内容，smooth 动画会停在「旧的底部」→ 表现为「底部 + 向上一段距离」。
  // 正常的流式追加仍用 smooth，保持顺滑。
  const scrollRafRef = useRef(0)
  const jumpToBottomRef = useRef(false)   // 下一次 messages 变化是否为「整体替换」（切换会话/首屏恢复）→ 瞬时到底
  const scrollToBottom = (instant) => {
    const el = bottomRef.current
    const container = el?.closest('.messages')
    if (!el || !container) return
    cancelAnimationFrame(scrollRafRef.current)
    // 直接控制消息滚动容器。scrollIntoView 会沿祖先链滚动，在终态重渲染/输入框
    // 高度变化时可能把视口再次推回上一段；尤其 smooth 动画被新布局打断时会出现
    // 「任务结束后向上回滚一段」的现象。
    const run = () => container.scrollTo({
      top: container.scrollHeight,
      behavior: instant ? 'auto' : 'smooth',
    })
    run()
    if (instant) {
      // 布局可能仍在增长：连打两帧 + ResizeObserver 观察内容高度，稳定前持续校正到底部
      const inner = el.parentElement
      let observer = null
      const fix = () => run()
      requestAnimationFrame(() => { fix(); requestAnimationFrame(fix) })
      if (inner && typeof ResizeObserver !== 'undefined') {
        observer = new ResizeObserver(() => fix())
        observer.observe(inner)
        setTimeout(() => { observer.disconnect() }, 600)   // 图片/字体等异步撑高兜底窗口
      }
    }
  }
  useEffect(() => {
    const instant = jumpToBottomRef.current
    jumpToBottomRef.current = false
    scrollToBottom(instant)
  }, [messages])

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
      // Goal 是宿主命令，不是技能；与技能一起进入 / 补全，但执行路径独立。
      const goalItems = [
        { key: 'goal', title: '/goal ', sub: '设置或管理持久目标：/goal <目标>、status、resume、pause、clear', kind: 'Goal', score: 1000, hl: [] },
        { key: 'goal-resume', title: '/goal-resume ', sub: '恢复暂停或阻塞的 Goal', kind: 'Goal', score: 999, hl: [] },
      ].filter((x) => !mention.query || x.title.toLowerCase().includes(`/${mention.query.toLowerCase()}`))
      const items = goalItems.concat(skills
        .map((s) => {
          const m = fuzzyMatch(mention.query, s.name)
          if (m) return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: m.score, hl: m.idx.map((i) => i + 1) }
          const d = s.description ? fuzzyMatch(mention.query, s.description) : null
          if (d) return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: d.score - 5, hl: [] }
          return null
        })
        .filter(Boolean)
        .sort((a, b) => b.score - a.score)
        .slice(0, 50))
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

  function removeImage(i) {
    setImages((prev) => prev.filter((_, j) => j !== i))
  }

  function removePaste(i) {
    setPastes((prev) => prev.filter((_, j) => j !== i))
  }

  /// 剪贴板大文本落盘阈值（字符数）：超过则写入 .coder/tmp 临时文件并显示为「文本附件」，
  /// 避免长文本（日志/代码/文档）把输入框撑满。
  const PASTE_TO_FILE_CHARS = 1200

  /// 把超长粘贴文本写入工作区临时文件（后端 /api/paste），成功后作为附件显示在输入框上方。
  /// 返回是否有内容被落盘（true 时调用方应阻止默认粘贴）。
  async function maybeSaveLargePaste(text) {
    if (!current || !text || text.length <= PASTE_TO_FILE_CHARS) return false
    try {
      const r = await savePaste(current.id, text)
      setPastes((prev) => [...prev, { path: r.path, bytes: r.bytes, preview: text.slice(0, 200) }])
      return true
    } catch (e) {
      handleErr(e)
      return false   // 落盘失败 → 回退默认粘贴（内容进输入框）
    }
  }

  /// 把 File 列表（来自粘贴/拖拽）转为图片项追加到待发送列表；非图片忽略，超限报错。
  async function addImageFiles(files) {
    const list = Array.from(files || [])
    if (!list.length) return
    const results = await Promise.all(list.map(fileToImage))
    const err = results.find((r) => r && r.error)
    if (err) setError(err.error)
    const ok = results.filter((r) => r && r.data)
    if (ok.length) setImages((prev) => [...prev, ...ok])
  }

  useEffect(() => {
    const ta = taRef.current
    if (!ta) return
    ta.style.height = 'auto'
    ta.style.height = `${Math.min(ta.scrollHeight, 168)}px`
  }, [input])

  /// 统一的错误横幅入口：把「后端暂时不可达」与真实业务错误分开。
  ///
  /// 为什么必须分开：coder 服务器会被 `build.ps1` + 外部看门狗 `RoboTask.exe` 自动重启。重启窗口内
  /// 前端的轮询/心跳必然全部失败，而浏览器对 fetch 失败只给出 `TypeError: Failed to fetch`
  /// 这种原始文案。若原样弹成「请求失败」横幅，用户看到的就是一条过期且不会自愈的报错——
  /// 服务其实几秒后就回来了。传输层失败因此改走「失联」状态：文案说明会自动重连，
  /// 且在后端恢复时由 `clearOffline` 自动收起横幅。
  ///
  /// 真实业务错误（后端返回了 4xx/5xx 与 error 正文）语义不明，不自动消失，仍由用户点击关闭。
  function handleErr(e) {
    if (isTransportError(e)) {
      if (!offlineRef.current) {
        offlineRef.current = true
        setError(OFFLINE_MESSAGE)
      }
      return
    }
    setError(String(e?.message || e))
  }

  /// 后端恢复可达：收起「失联」横幅，并在下次需要时重新拉取首屏数据（不弹真实错误）。
  /// 返回本次是否从「失联」恢复（调用方可据此决定要不要重载界面数据）。
  function clearOffline() {
    everConnectedRef.current = true
    if (!offlineRef.current) return false
    offlineRef.current = false
    setError((prev) => (prev === OFFLINE_MESSAGE ? '' : prev))   // 只清失联横幅，不误清真实错误
    return true
  }

  // 关闭当前会话的 run 订阅（切换/删除/新建会话时调用；后台任务不受影响，回来重新订阅即恢复）
  function closeRunSub() {
    if (runSubRef.current) {
      const es = runSubRef.current
      runSubRef.current = null
      streamClosedRef.current = null   // 主动关闭不算「流不可信」
      es.close()
    }
  }

  /// 打开（或重建）当前回合的事件订阅。
  ///
  /// **必须从 since=0 重放**：重订阅时浏览器可能已经丢掉了 `last-event-id`（后台标签页
  /// 被浏览器回收、EventSource 被掐断后重建），从 0 重放才能让界面从事件日志完整重建；
  /// 若从「本地记的 seq」续传，服务端会补发一条终态摘要，前端会误判「任务已结束」。
  /// 详情见 docs/DESIGN-frontend-foreground.md。
  function subscribeActiveRun(runId, turnNo, turnId, sid, epoch) {
    if (resubscribingRef.current) return
    resubscribingRef.current = true
    try {
      if (runSubRef.current) runSubRef.current.close()
      lastSeqRef.current = 0
      streamClosedRef.current = null
      runSubRef.current = subscribeRun(
        runId,
        (ev) => {
          // 记录已消费游标：仅用于判断「本地视图是否落后于服务端」，不作为重放起点
          if (Number.isFinite(ev?.seq)) lastSeqRef.current = Math.max(lastSeqRef.current, ev.seq)
          return handleRunEvent(ev, turnNo, turnId, epoch)
        },
        () => handleRunEnd(turnNo, turnId, sid, epoch),
        { since: 0, onClose: (reason) => { if (reason !== 'terminal') streamClosedRef.current = reason } },
      )
    } finally {
      resubscribingRef.current = false
    }
  }

  /// 当前会话若出现了**本端尚未订阅**的活跃 run，且本端当前空闲 → 接过来订阅。
  ///
  /// 触发场景（本函数存在的唯一理由）：会话队列里的下一条任务被后端自动提升时**不广播事件**，
  /// 前端 `handleRunEnd` 已把 busy 置 false，所有以 busy 为前提的轮询/心跳都会早退，
  /// 于是新 run 在后台跑、界面纹丝不动。这里由会话列表轮询顺手补齐。
  ///
  /// 守卫（缺一不可）：
  /// - 本端**必须空闲**（`busyRef` 为假）：正在跑自己的回合时绝不抢占，否则会打断流式渲染。
  /// - `activeRunRef` 与目标 run 不同：同一 run 不重复订阅（重复订阅会双份渲染）。
  /// - 目标 run 确实处于活跃态：避免把已终态的历史 run 接管进来。
  ///
  /// 接管走 [`restoreRun`]——与「切到运行中会话」完全同一条路径，原因是它需要 run 的
  /// 完整对象（`user_content`/`images`/`phase`），而会话列表里的 `active_run` 只是摘要，
  /// 必须再拉一次 `/api/active-run` 与完整历史。复用同一条路径可避免第二套恢复逻辑漂移。
  function adoptRunningRunForCurrentSession(list) {
    if (busyRef.current) return
    const sid = currentIdRef.current
    if (!sid) return
    const row = list.find((s) => s.id === sid)
    const brief = row?.active_run
    if (!brief || (brief.status !== 'pending' && brief.status !== 'running')) return
    if (activeRunRef.current === brief.id) return
    const epoch = sessionEpochRef.current
    console.info('[session] 接管自动开始的排队任务', brief.id)
    Promise.all([
      getActiveRun(sid),
      // 只拉可见上下文：正常视图从不渲染被取代行，全量回调是 10MB 级无益负载。
      // 工具行的 `tool_args` 自带于行内，回填不依赖被取代的 assistant 行（已实测验证）。
      getMessages(sid),
    ])
      .then(([ar, raw]) => {
        // await 期间用户切走/换了回合/又忙起来了 → 本结果已过期，整体丢弃
        if (sessionEpochRef.current !== epoch || currentIdRef.current !== sid) return
        if (busyRef.current || activeRunRef.current === brief.id) return
        if (!ar?.run || (ar.run.status !== 'pending' && ar.run.status !== 'running')) return
        restoreRun(row, ar.run, backfillToolArgs(raw))
      })
      .catch(() => { /* 拉取失败：下一轮轮询会重试，不打扰用户 */ })
  }

  /// 与后端**重对齐**：回到前台 / 事件流已失效时调用。
  ///
  /// 取值来源是后端权威状态（普通 HTTP 短请求，不受后台标签页节流影响）：
  /// - 任务仍在跑且本地视图落后（streamClosed 或 seq 落后）→ 重建事件流，从事件日志补齐；
  /// - 任务已终态 → 统一收尾（复位 busy/停止按钮，刷新侧栏与 token）；
  /// - 任务已终态但本端从未建过回合（`busy=false`，例如在后台期间任务跑完了）→ 重新加载
  ///   该会话消息，把结果呈现出来。
  async function resyncFromServer() {
    if (resyncBusyRef.current) return
    const sid = currentIdRef.current
    const runId = activeRunRef.current
    if (!sid || !runId) return
    resyncBusyRef.current = true
    const epoch = sessionEpochRef.current
    const turnNo = turnNoRef.current
    const turnId = turnRef.current.assistantId
    try {
      const latest = await getRunStatus(runId)
      // 在途期间又切了会话 / 换了回合 → 本次结果已过期，丢弃
      if (sessionEpochRef.current !== epoch || sid !== currentIdRef.current) return
      if (latest?.id !== activeRunRef.current) return
      const running = isRunActive(latest.status)
      if (running) {
        if (!busyRef.current || turnSessionIdRef.current !== sid) return   // 不接管当前视图
        // 落后判定见 connectivity.js::isViewStale —— 必须比对 seq，不能只看 streamClosed
        // （移动端掐断 TCP 时浏览器可能不触发 onerror，流会静默挂起）
        const stale = isViewStale({
          streamClosed: streamClosedRef.current !== null,
          serverSeq: latest.seq,
          localSeq: lastSeqRef.current,
        })
        if (stale) {
          subscribeActiveRun(latest.id, turnNo, turnId, sid, epoch)
          refreshSessions()
        }
        return
      }
      // 任务已终态。两种成因必须分开处理（详见 connectivity.js::classifyRunStatus）：
      // - streamKnown：本端曾订阅过这条流（对话是自己发起的）→ 服务重启会把该 run 条目从
      //   进程内存里清掉，恢复时标为 interrupted，界面停在中途 → 必须提示「该重发」；
      //   若是 done/error/cancelled，则只是本端漏收了终态事件 → 静默统一收尾即可。
      // - !streamKnown：这条 run 从未被本端订阅（另一窗口/重启前的历史）→ 不该弹任何错误，
      //   直接把结果呈现出来。
      const streamKnown = busyRef.current && turnSessionIdRef.current === sid
      switch (classifyRunStatus(latest.status, streamKnown)) {
        case 'interrupted':
          // 强调：这是**业务状态**（任务真的没做完），不是失联，不自动消失
          handleRunEnd(turnNo, turnId, sid, epoch)
          setError(latest.error
            ? `上次任务已中断：${latest.error}`
            : '上次任务已中断（可能因进程重启或长时间无进展被回收）；可直接重新发送该消息继续')
          break
        case 'finished':
          // 本端曾订阅该流但漏收了终态事件（后台被节流/流被掐断）：本地视图可能停在
          // 打字机中途，且此刻已无从取回 done 的权威全文（finalTextRef 为空）。
          // 先按终态收尾清标记，再从 DB 重载消息，用持久化的完整正文覆盖本地残缺视图。
          // 这就是「F5 后完整」的原因——本地重建等价于一次 F5，但不必让用户手动按。
          handleRunEnd(turnNo, turnId, sid, epoch)
          reloadSessionMessages(sid, epoch)
          break
        default:   // 'reload'：本端从未建过回合 → 重载消息呈现结果
          reloadSessionMessages(sid, epoch)
          break
      }
      refreshSessions()
    } catch { /* 探测失败：下一轮心跳/前台恢复会重试，不打扰用户 */ } finally {
      resyncBusyRef.current = false
    }
  }

  /// 重新拉取某会话的消息列表（不切视图、不动草稿）：
  /// 用于「本端没订阅到任何事件，但后端已经有结果」的场景（后台期间任务跑完、另一窗口发起）。
  function reloadSessionMessages(sid, epoch) {
    if (sid !== currentIdRef.current || sessionEpochRef.current !== epoch) return
    getMessages(sid)
      .then((raw) => {
        if (sid !== currentIdRef.current || sessionEpochRef.current !== epoch) return
        jumpToBottomRef.current = true   // 整体替换 → 瞬时到底
        setMessages(backfillToolArgs(raw))
        getSessionTokens(sid).then((t) => {
          if (sid === currentIdRef.current) setSessionTokens(tokensFromApi(t))
        }).catch(() => {})
      })
      .catch(() => { /* 拉取失败：保留当前视图，下轮心跳重试 */ })
  }

  /// 空 token 面板（切会话/新建/删除时的复位值）。含 subagent 子段，保证结构一致。
  const emptyTokens = () => ({
    prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0,
    subagent: { prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 },
  })

  /// 把 GET /api/sessions/:id/tokens 的响应映射为面板状态。
  /// 顶层三段 = 主会话（流式期间在其上累加），subagent 段单独存放（仅 DB 权威值）。
  const tokensFromApi = (t) => ({
    prompt_tokens_billed: t?.prompt_tokens_billed || 0,
    completion_tokens: t?.completion_tokens || 0,
    current_prompt_tokens: t?.current_prompt_tokens || 0,
    cache_read_tokens: t?.cache_read_tokens || 0,
    cache_write_tokens: t?.cache_write_tokens || 0,
    subagent: t?.subagent || {
      prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0,
    },
  })

  // 恢复运行中任务：user 行 + 空 assistant，后续由事件重放（seq 0 起）逐步重建工具卡/文本/usage。
  // 重放完整覆盖 run 已产生的事件（delta 中间文本、进行中工具卡等都在事件日志里），因此视图可精确还原。
  function restoreRun(s, run, history = []) {
    closeRunSub()
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    const myEpoch = sessionEpochRef.current   // 会话代际：恢复过程中若又切走会话，过期事件不得再触碰视图
    turnSessionIdRef.current = s.id
    const initialAssistantId = `r-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    activeRunRef.current = run.id
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    finalTextRef.current = null   // 恢复运行中任务：等 done 事件重新登记权威全文
    resetTypewriter()
    resetBlocks()   // 恢复运行中任务：清掉遗留 blocks，随后由事件重放（seq 0 起）重建本轮 blocks
    replayingRunRef.current = true
    setRunPhase(run.phase === 'tool' || run.phase === 'subagent' ? run.phase : 'thinking')
    setBusy(true)
    // 先一次性显示已落库历史，再把当前运行回合的输出接在末尾。
    // 不重复插入 user：任务提交时用户消息通常已经落库。
    const hasRunUser = history.some((m) => m.role === 'user' && m.content === run.user_content)
    jumpToBottomRef.current = true   // 恢复运行中任务：整体重建视图 → 瞬时到底
    setMessages([
      ...history,
      ...(hasRunUser ? [] : [{ id: turnId, role: 'user', content: run.user_content, images: run.images }]),
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    runSubRef.current = subscribeRun(run.id,
      (ev) => {
        if (Number.isFinite(ev?.seq)) lastSeqRef.current = Math.max(lastSeqRef.current, ev.seq)
        return handleRunEvent(ev, turnNo, turnId, myEpoch)
      },
      () => handleRunEnd(turnNo, turnId, s.id, myEpoch),
      { since: 0, onClose: (reason) => { if (reason !== 'terminal') streamClosedRef.current = reason } })
  }

  async function openSession(s) {
    // 会话代际：并发切换时后到响应必须丢弃，否则旧会话内容会覆盖新会话视图
    const myEpoch = ++sessionEpochRef.current
    // 保存当前会话草稿、恢复目标会话草稿（输入框按会话隔离）
    saveDraft(current?.id)
    restoreDraft(s.id)
    setCurrent(s)
    // 工具开关按工作区解析，切会话后必须重刷：不同工作区的 `.coder/tools.json` 不同，
    // 不刷新会继续显示上一个工作区的限制状态。
    // 注意此处不能依赖 `currentCwdRef`——它要到下一帧渲染才更新，此时仍是旧值。
    getTools(s.cwd).then((r) => {
      setTools([...(r.tools || []), ...(r.mcp_tools || []), ...(r.plugin_tools || [])])
    }).catch(() => {})
    getToolPolicy(s.cwd).then((r) => {
      setToolPolicy(r)
      setToolPolicyErr(r.error || '')
    }).catch(() => {})
    allFilesRef.current = null
    closeRunSub() // 切走旧会话订阅；后台任务不受影响
    resetBlocks()
    turnRef.current = { assistantId: null }
    localStorage.setItem('coder:session', s.id) // 记住当前会话：F5 后自动回来并恢复运行中任务
    // 切会话先清 token 面板，再从后端拉历史汇总（含最近一次 prompt_tokens 作为"当前上下文占用"）
    setSessionTokens(emptyTokens())
    // 切走后旧回合不再影响新会话视图；新会话自身无在途回合 → 复位 busy/反馈
    setRunPhase(null)
    setBusy(false)
    setQueue([])   // 切会话先清空队列面板，随后按目标会话拉取
    refreshQueue()
    try {
      // 三个独立请求并行，且历史默认包含被压缩取代的消息，保证 UI 不丢旧记录。
      // 历史只取可见上下文（被压缩取代的行不渲染）：实测 4571 行 / 10MB → 568 行 / 1MB。
      const [tokens, ar, rawMessages] = await Promise.all([
        getSessionTokens(s.id),
        getActiveRun(s.id),
        getMessages(s.id),
      ])
      // 会话代际守卫：await 期间用户已切到别的会话/新建会话 → 本响应已过期，整体丢弃（不覆盖新视图）
      if (sessionEpochRef.current !== myEpoch) return
      setSessionTokens(tokensFromApi(tokens))
      const history = backfillToolArgs(rawMessages)
      if (ar?.run && (ar.run.status === 'pending' || ar.run.status === 'running')) {
        restoreRun(s, ar.run, history)
      } else {
        replayingRunRef.current = false
        jumpToBottomRef.current = true   // 切换会话加载历史：整体替换 → 瞬时到底（避免 smooth 停在旧底部）
        setMessages(history)
        // 最近一次任务被中断：历史里不会带任何提示（事件已回收），会话看上去只是
        // 「说到一半就没了」。这里显式告知，让用户知道该重发而不是以为模型就答完了。
        if (ar?.run?.status === 'interrupted') {
          setError(`上次任务已中断：${ar.run.error || '可能因进程重启或长时间无进展被回收'}；可直接重新发送该消息继续`)
        }
      }
    } catch (e) { if (sessionEpochRef.current === myEpoch) handleErr(e) }
  }

  async function startSession(cwd) {
    if (!cwd) return
    // 新建会话：先存回旧会话草稿；新会话从空白输入区开始。
    saveDraft(current?.id)
    // 新建会话：递增会话代际使在途的旧会话响应/事件全部过期；并完整复位回合状态，
    // 否则旧回合的 blocks/子代理窗口/busy/打字机队列会泄漏到新会话视图（"新会话附加在老会话上"）
    sessionEpochRef.current += 1
    try {
      const s = await createSession(cwd)
      setShowNew(false)
      closeRunSub()
      await refreshSessions()
      allFilesRef.current = null
      localStorage.setItem('coder:session', s.id)
      // 递增回合代际：旧回合的 SSE 回调（已入 promise 链）此后一律被 handleRunEvent 丢弃
      turnNoRef.current += 1
      turnSessionIdRef.current = null
      turnRef.current = { assistantId: null }
      activeRunRef.current = null
      cancelRequestedRef.current = false
      replayingRunRef.current = false
      runningToolsRef.current = 0
      resetTypewriter()
      resetBlocks()
      setCurrent(s); setMessages([])
      // 新会话：输入区清空（草稿隔离——不继承上一个会话的未发送内容）
      restoreDraft(s.id)
      setBusy(false); setRunPhase(null)
      setSessionTokens(emptyTokens())
    } catch (e) { handleErr(e) }
  }

  async function handlePickWorkspace() {
    try {
      const r = await pickWorkspace()
      if (!r.cwd) return // 用户取消
      await startSession(r.cwd)
    } catch (e) { handleErr(e) }
  }

  async function handleNewWorkspace() {
    try {
      const r = await newWorkspace()
      if (!r.cwd) return
      await startSession(r.cwd)
    } catch (e) { handleErr(e) }
  }

  async function handleDelete(s, ev) {
    ev.stopPropagation()
    try {
      const isCurrent = current?.id === s.id
      if (isCurrent) {
        sessionEpochRef.current += 1 // 删除当前会话：在途响应与旧回合事件全部作废
        closeRunSub()
      }
      await deleteSession(s.id)
      // 清理该会话的本地草稿（会话已删，草稿不再有归属）
      delete draftsRef.current[s.id]
      if (isCurrent) {
        turnNoRef.current += 1 // 回合代际递增：旧回合收尾不得再触碰视图
        turnSessionIdRef.current = null
        resetTypewriter(); resetBlocks()
        setCurrent(null); setMessages([]); setBusy(false); setRunPhase(null)
        restoreDraft(null)     // 输入区清空（当前已无会话）
        localStorage.removeItem('coder:session')
      }
      refreshSessions()
    } catch (e) { handleErr(e) }
  }

  /// 切换工作区置顶：乐观更新本地 pins 列表，请求失败则回滚并提示。
  /// 置顶是**工作区级**（按 cwd）：置顶的工作区即使没有任何会话也常驻侧栏。
  async function handleTogglePin(cwd, ev) {
    ev?.stopPropagation()
    const next = !pins.some((p) => samePath(p, cwd))
    pinPendingRef.current = true   // 在途期间让轮询让位，避免覆盖乐观值造成闪回
    setPins((prev) => (next ? [...prev, cwd] : prev.filter((p) => !samePath(p, cwd))))
    try {
      const r = await togglePin(cwd)
      if (Array.isArray(r?.pins)) setPins(r.pins)
    } catch (e) {
      setPins((prev) => (next ? prev.filter((p) => !samePath(p, cwd)) : [...prev, cwd]))
      handleErr(e)
    } finally {
      pinPendingRef.current = false
      refreshPins()   // 写完后对齐服务端权威置顶集合
    }
  }

  /// 工作区显示名：别名优先，无别名时用「目录名消歧」结果（同名目录自动补父目录）。
  /// 消歧集合与 map 由 render 作用域的 `wsLabelOf` 提供（见其定义处）。
  function wsDisplayName(cwd) {
    const hit = wsNames.find((a) => samePath(a.cwd, cwd))
    return hit?.name || wsLabelOf(cwd) || wsBasename(cwd)
  }

  /// 打开某工作区的重命名输入框（预填当前别名/目录名）。
  function beginRenameWs(cwd, ev) {
    ev?.stopPropagation()
    setEditingWs(cwd)
    setEditingName(wsNames.find((a) => samePath(a.cwd, cwd))?.name || wsBasename(cwd))
  }

  /// 提交重命名：空名字 = 清除别名（回落目录名）。乐观更新本地列表，失败回滚。
  /// `opts.cancel` 表示用户按 Esc 放弃修改（直接收起输入框，不提交）。
  async function commitRenameWs(cwd, opts) {
    setEditingWs(null)
    if (opts?.cancel) return
    const name = editingName.trim()
    const prev = wsNames
    const kept = prev.filter((a) => !samePath(a.cwd, cwd))
    setWsNames(name ? [...kept, { cwd, name }] : kept)
    try {
      const r = await renameWorkspace(cwd, name)
      if (Array.isArray(r?.names)) setWsNames(r.names)
    } catch (e) {
      setWsNames(prev)
      handleErr(e)
    }
  }

  // 事件分发（提交与恢复共用）：返回 Promise（subscribeRun 内部 promise 链保证串行处理）
  async function handleRunEvent(ev, turnNo, turnId, epoch) {
    // 会话代际守卫（第一道）：切换/新建/删除会话后，旧会话订阅的滞留在途事件一律丢弃，
    // 不得触碰 blocks / 消息列表 / token 面板 —— 这是"新开会话附加在老会话上"的直接成因之一。
    if (epoch != null && sessionEpochRef.current !== epoch) return
    // 回合代际守卫（第二道）：若期间又发起了新回合（切到别的会话发送），本回合事件不再触碰视图
    if (turnNoRef.current !== turnNo) return
    // blocks 属于当前会话视图，必须在两道守卫之后应用，否则旧会话 block 事件会污染 blocks 状态
    applyBlockEvent(ev)
    // delta 只进队列；新的工具调用必须等前置文字排空，保持事件与文字顺序。
    // done 不再等待打字机逐字排空：终态已经证明不会再有 delta，handleRunEnd
    // 会立即 flushTypewriter。若在这里 await drainText，长回复会让「完成」状态
    // 被人为延迟数秒（约 3 字符/16ms），表现为前端仍显示处理中。
    if (ev.type === 'tool_start') await drainText()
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
    // 会话标题自动生成完成：后端已写入 sessions.title → 刷新侧栏即时显示（不改消息视图）。
    if (ev.type === 'session_title') {
      refreshSessions()
      return
    }
    // 运行中插入的消息已并入上下文：把乐观气泡对齐到真实 message id（避免重放时重复渲染）。
    // 若本端没有同名乐观气泡（例如另一台设备插入的），直接追加一条。
    if (ev.type === 'input_inserted') {
      lastEventAtRef.current = Date.now()
      setMessages((prev) => {
        const optimistic = prev.findIndex(
          (m) => m.role === 'user' && m.inserted && m.content === ev.content,
        )
        if (optimistic >= 0) {
          const copy = [...prev]
          copy[optimistic] = { ...copy[optimistic], id: ev.message_id, kind: 'input', inserted: false, mid_turn: true }
          return copy
        }
        if (prev.some((m) => m.id === ev.message_id && m.kind === 'input')) return prev
        const idx = prev.findIndex((m) => m.role === 'assistant' && m.streaming)
        const item = { id: ev.message_id, role: 'user', content: ev.content, kind: 'input',
          mid_turn: true, images: ev.images || undefined }
        if (idx < 0) return [...prev, item]
        const copy = [...prev]
        copy.splice(idx, 0, item)
        return copy
      })
      return
    }
    // 队列中的下一个任务已自动开始：由 handleRunEnd 的队列刷新覆盖（无需专用事件）
    // 压缩落地：被压缩的历史行已在 DB 标记 superseded，界面必须重新拉取，
    // 否则仍显示已被折叠掉的旧消息。合并策略：保留在飞的 streaming/running 气泡
    // （它们尚未入库，refetch 拿不到），新列表打头。
    if (ev.type === 'compacted') {
      lastEventAtRef.current = Date.now()
      const sid = turnSessionIdRef.current
      if (sid) {
        // 压缩落地后重拉：同样只取可见上下文（默认 false），被取代行不进入列表。
        getMessages(sid).then((fresh) => {
          if (sessionEpochRef.current !== epoch || turnNoRef.current !== turnNo) return
          jumpToBottomRef.current = true   // 压缩落地：整体重建列表 → 瞬时到底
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
        const startedAt = toolStartedAt(ev.call_id)
        copy.splice(idx, 0, {
          id: `t-${ev.call_id || Date.now()}`, role: 'tool', call_id: ev.call_id,
          tool_name: ev.tool, tool_args: JSON.stringify(ev.args), running: true, started_at: startedAt,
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
        if (idx >= 0) copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}\n\n[${terminalNotice(ev)}]` }
      } else if (ev.type === 'cancelled') {
        const idx = copy.findIndex((m) => m.id === turnRef.current.assistantId)
        if (idx >= 0) copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}\n\n[已取消]` }
      } else if (ev.type === 'done') {
        // done 事件携带本轮**权威全文**（后端 run_exec 返回值）。这里只登记，不写消息：
        // 真正落地由 handleRunEnd 的收尾统一完成（同一处写入 + 清 streaming 标记），
        // 避免「done 命中不到指针就静默丢全文」。
        if (typeof ev.text === 'string' && ev.text.length > 0) finalTextRef.current = ev.text
      }
      return copy
    })
  }

  // 终态事件的展示文案：把「中断」与普通「错误」区分开。
  //
  // 后端在 run 终态且事件日志已被回收时，会合成一条 terminal 事件（刷新/切会话/重连后
  // 只能靠它收尾）。其中 `status === 'interrupted'` 表示任务被中断（进程重启后清理
  // 僵尸 run），与「模型报错」是两回事——若都渲染成 [错误]，用户就无法判断
  // 该重发还是该改配置。未知 status 保留旧行为（[错误]）以免改变既有语义。
  function terminalNotice(ev) {
    if (ev.status === 'interrupted') return `已中断：${ev.message || '任务已中断'}`
    return `错误：${ev.message || '任务已结束'}`
  }

  // 回合收尾（终态事件后触发）：代际守卫 + 复位视图 + 以 DB 权威汇总刷新 token 面板 + 刷新侧栏
  function handleRunEnd(turnNo, turnId, sid, epoch) {
    // 会话代际守卫：已切到别的会话/新建会话 → 本回合的收尾清理绝不可触碰共享状态。
    // （stopTypewriter 会提前抬断新会话正在进行的流式输出，setBusy(false) 会误灭新会话的"停止"按钮）
    if (epoch != null && sessionEpochRef.current !== epoch) return
    replayingRunRef.current = false
    const isLastTurn = turnNoRef.current === turnNo
    const wasCurrentSession = turnSessionIdRef.current === sid
    // done/error/cancelled 是事件流终点：先立即提交打字机剩余文本，再复位执行状态。
    // 不要调用 stopTypewriter 丢弃队列，也不要让它按逐字速度继续拖延收尾。
    flushTypewriter()
    runningToolsRef.current = 0
    if (isLastTurn) turnSessionIdRef.current = null
    if (isLastTurn && wasCurrentSession) {
      // 本回合仍是当前会话 → 复位视图并以后端 DB 权威汇总刷新 token 面板
      setRunPhase(null)
      setBusy(false)
      const assistantId = turnRef.current.assistantId
      turnRef.current = { assistantId: null }
      activeRunRef.current = null
      cancelRequestedRef.current = false
      // 终态收尾会触发一次整体消息更新；必须瞬时回到底部，不能启动 smooth 动画。
      // 否则布局在最后一次渲染后变化时，平滑动画可能被打断并停在上一段位置。
      jumpToBottomRef.current = true
      // 终态收尾：把目标 assistant 气泡收敛到权威全文并清全部运行标记。
      //
      // 为什么集中在这一处：内容写入必须**确定性**发生，不能依赖 done 分支当时
      // `findIndex` 是否命中指针（指针失效 → 静默丢弃全文 → 输出展示不全，F5 才恢复）。
      // 目标下标用 `findAssistantTargetIndex`（指针命中 → 兜底末条 assistant），
      // 内容用 `finalizeAssistantContent`（权威全文优先，缺失时回退 已渲染+队列剩余）。
      // 注意 flushTypewriter 的 setMessages 已在本函数**之前**入队，React 会先应用它，
      // 故此处 updater 里读到的 `content` 已含队尾文本，作为无权威全文时的兜底值。
      const authText = finalTextRef.current
      finalTextRef.current = null
      setMessages((prev) => {
        const idx = findAssistantTargetIndex(prev, assistantId)
        const merged = idx >= 0
          ? finalizeAssistantContent(prev[idx].content, '', authText)
          : null
        return applyFinalize(prev, idx, merged)
      })
      refreshSessions()
      // 回合结束 → 队列可能已被后端自动推进（下一个任务开始 / 剩余数变化），刷新队列面板
      refreshQueue()
      if (sid) {
        // 回合结束 → 重新拉取权威汇总（含子代理子会话消耗，流式期间不可见）
        getSessionTokens(sid).then((t) => {
          setSessionTokens(tokensFromApi(t))
        }).catch(() => {})
      }
    } else if (isLastTurn) {
      // 回合结束但用户已切到别的会话：只刷新侧栏，不触碰新会话视图
      finalTextRef.current = null
      refreshSessions()
    }
  }

  /// 组装待发送内容：正文 + 文本附件的 `@路径` 引用（发送/插入/排队三处共用）。
  /// 抽成公共 helper 而非各写一遍——三处的 @引用 拼接规则必须逐字一致
  /// （否则插入的消息与普通消息的 agent 侧 @文件 展开行为不一致）。
  function composeContent() {
    const pasteRefs = pastes.map((p) => `@${p.path}`).join(' ')
    const baseContent = input.trim()
    const content = baseContent || (pasteRefs ? '请阅读以下附件' : '')
    return {
      contentWithRefs: pasteRefs ? `${content}\n${pasteRefs}` : content,
      images: images.map(({ mime, data }) => ({ mime, data })),
    }
  }

  /// 输入区是否有内容（含图片与文本附件）——决定「发送/插入/排队」是否可用。
  const hasInput = !!input.trim() || images.length > 0 || pastes.length > 0

  async function handleSend() {
    if (!current || !hasInput || busy) return
    const command = input.trim()
    if (command === '/goal' || command.startsWith('/goal ') || command === '/goal-resume') {
      const goalText = command === '/goal-resume' ? 'resume' : command.slice('/goal'.length).trim()
      setInput(''); setMention(null); setError('')
      try {
        const result = await goalCommand(current.id, goalText)
        if (result.goal) setMessages((m) => [...m, { id: `goal-${Date.now()}`, role: 'system', content: `Goal: ${result.goal.objective} · ${result.goal.status} · ${result.goal.turns_used}/${result.goal.max_turns}` }])
        refreshSessions()
        if (result.run) {
          setBusy(true); setRunPhase('thinking'); activeRunRef.current = result.run.id
          const turnNo = ++turnNoRef.current
          subscribeActiveRun(result.run.id, turnNo, Date.now(), current.id, sessionEpochRef.current)
        }
      } catch (e) { handleErr(e) }
      return
    }
    cancelRequestedRef.current = false
    replayingRunRef.current = false
    const { contentWithRefs, images: pendingImages } = composeContent()
    setInput(''); setImages([]); setPastes([]); setBusy(true); setError(''); setMention(null)
    // 同步清空当前会话草稿（发送后输入区状态即草稿状态，避免切走再回来又冒出已发送内容）
    if (current.id) delete draftsRef.current[current.id]
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    resetBlocks()   // 新回合：清掉上一回合遗留的 UI blocks，避免旧输出被重复渲染并挤占当前视图
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    const myEpoch = sessionEpochRef.current   // 会话代际：提交期间切走会话即丢弃后续事件
    turnSessionIdRef.current = current.id
    const initialAssistantId = `a-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    finalTextRef.current = null   // 新回合：清掉上一轮遗留的权威全文，避免误用
    setRunPhase('thinking')
    resetTypewriter()
    setMessages((m) => [...m,
      { id: turnId, role: 'user', content: contentWithRefs, images: JSON.stringify(pendingImages.map(({ mime, data }) => ({ mime, data }))) },
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    // 提交任务：后端立即返回 run（后台执行，与前端连接解耦——刷新/切走均不影响）
    let run
    try {
      run = await startChat(current.id, contentWithRefs, pendingImages.map(({ mime, data }) => ({ mime, data })))
    } catch (e) {
      // 会话正忙（409）：不丢用户输入——自动改为**排队**（当前任务完成后自动执行）。
      // 这正是「依次提交多个任务」的主路径：用户在任务跑着时按 Enter，任务自然接在后面。
      const msg = String(e.message || e)
      if (msg.includes('已有任务在运行')) {
        try {
          await queueChat(current.id, contentWithRefs, pendingImages.map(({ mime, data }) => ({ mime, data })))
          setRunPhase(null); setBusy(true)   // 本会话仍在跑（当前任务），只是新增了一条排队任务
          turnRef.current = { assistantId: null }
          // 乐观气泡撤下（排队的任务尚未开始，开始时会由 SSE/恢复流程重建）；
          // 反馈由下方队列面板给出（条目立刻出现），不再另设提示条。
          setMessages((m) => m.filter((x) => x.id !== turnId && x.id !== initialAssistantId))
          refreshQueue()
          return
        } catch (e2) {
          handleErr(e2)
        }
      } else {
        // 会话正忙以外的失败：可能是后端不可达（重启窗口）也可能是真错误，交给统一入口区分。
        // 注意：失联时用户输入已从输入框清空，下面会把内容回填回去，避免白打一行字。
        handleErr(e)
      }
      setRunPhase(null); setBusy(false)
      turnRef.current = { assistantId: null }
      setMessages((m) => m.map((x) => ({ ...x, streaming: false })))
      if (!current.id) return
      // 提交未成功 → 把内容交回输入框（草稿也要回填，否则切走再回来内容就没了）
      setInput((prev) => (prev ? prev : contentWithRefs))
      setImages(pendingImages)
      draftsRef.current[current.id] = { input: contentWithRefs, images: pendingImages, pastes: [] }
      return
    }
    // 提交期间用户已切走会话/新建会话：任务仍然后台执行（与连接解耦），但不再订阅，
    // 避免旧会话事件污染新会话视图；回来时会由 openSession 的 active-run 分支恢复订阅。
    if (sessionEpochRef.current !== myEpoch) { refreshSessions(); return }
    activeRunRef.current = run.id
    const sid = current.id
    // 停止按钮可能在 POST /api/chat 返回前被点击；run id 到手后补发取消，避免竞态漏取消。
    if (cancelRequestedRef.current) {
      cancelRun(run.id).catch(() => {})
    }
    // 订阅事件流：EventSource 自动重连 + Last-Event-ID 断点续传。
    // since=0：本次订阅从事件日志起点重放，保证「本端从未消费过这条流」时视图完整。
    subscribeActiveRun(run.id, turnNo, turnId, sid, myEpoch)
    // 任务已创建（后端 run 落库为 pending）→ 立即刷新侧栏，「运行中」标记同步出现，
    // 不必等到首个 SSE 事件或回合结束（这是标记「不即时」的直接成因之一）。
    refreshSessions()
  }

  async function handleStop() {
    // 先记录意图，再发送协作式取消；覆盖 POST /api/chat 尚未返回的竞态窗口。
    cancelRequestedRef.current = true
    const sid = current.id || turnSessionIdRef.current
    let runId = activeRunRef.current
    // 兜底解析：`activeRunRef` 为空（openSession 恢复窗口 / 409 排队分支 / run 已被清理）
    // 时不能静默什么都不做——那正是「点了停止没反应」的成因之一。改向后端要权威 run id。
    if (!runId && sid) {
      try {
        const ar = await getActiveRun(sid)
        const st = ar?.run?.status
        if (ar?.run && (st === 'pending' || st === 'running')) {
          runId = ar.run.id
          activeRunRef.current = runId
        }
      } catch { /* 后端不可达：下面的分支统一提示 */ }
    }
    if (!runId) {
      // 后端确认没有活跃 run：本端 busy 是陈旧状态 → 立刻按终态收尾，并如实告知。
      handleRunEnd(turnNoRef.current, Date.now(), sid, sessionEpochRef.current)
      setError('当前没有正在运行的任务（状态已刷新）')
      return
    }
    try {
      await cancelRun(runId)
      setError('已发送停止请求，正在终止任务…')
    } catch (e) {
      // 取消请求失败：不得乐观复位（否则用户以为停了、实际还在跑）。如实报错并保留停止按钮。
      cancelRequestedRef.current = false
      setError(`停止请求发送失败：${String(e.message || e)}`)
      return
    }
    setBusy(false) // 协作式取消已送达；最终由 handleRunEnd 确认
  }

  /// 运行中插入消息（任务纠偏/补充）：把输入并入当前任务，不打断正在生成的一轮。
  /// 服务端在「一轮 LLM 请求完成后的边界」注入，因此本轮输出仍会完整呈现，
  /// 新消息从下一轮起出现在上下文里。
  ///
  /// `insertAnchor` 记录**插入那一刻已产生的 block 数**：实时渲染时这条消息被钉在
  /// 第 anchor 个 block 之后（见渲染分支），此后本轮新产生的 block 接在它**下面** ——
  /// 于是它像一条普通历史消息一样落位在对话流中，而不是随 blocks 增长一直漂在底部。
  async function handleInsert() {
    if (!current || !hasInput || !busy) return
    const runId = activeRunRef.current
    if (!runId) return
    const { contentWithRefs, images: pendingImages } = composeContent()
    const localId = `i-${Date.now()}`
    // 乐观插入：立刻在对话流里显示这条消息（marked inserted），SSE 的 input_inserted
    // 事件到达后替换为真实 message id，避免重放时重复渲染两条。
    // `mid_turn` 标记它属于本轮之后：真实历史里排在 blocks 之后，不被当成「本轮输入」。
    const anchor = blocks.length
    setMessages((m) => [...m, {
      id: localId, role: 'user', content: contentWithRefs, inserted: true, mid_turn: true,
      insertAnchor: anchor,
      images: pendingImages.length ? JSON.stringify(pendingImages) : undefined,
    }])
    setInput(''); setImages([]); setPastes([]); setMention(null); setError('')
    if (current.id) delete draftsRef.current[current.id]
    jumpToBottomRef.current = true
    try {
      const input = await insertRunInput(runId, contentWithRefs, pendingImages)
      setMessages((m) => m.map((x) => (x.id === localId ? {
        ...x, id: input.message_id || localId, kind: 'input',
      } : x)))
    } catch (e) {
      // 失败（如任务刚结束 → 409）：撤回乐观气泡并提示改用普通发送
      setMessages((m) => m.filter((x) => x.id !== localId))
      setInput(contentWithRefs)
      setError(`${String(e.message || e)}（任务可能已结束，请用发送按钮提交）`)
    }
  }

  /// 排队提交任务：当前任务完成后自动执行（FIFO）。用于「依次提交多个任务」。
  async function handleQueue() {
    if (!current || !hasInput) return
    const { contentWithRefs, images: pendingImages } = composeContent()
    setInput(''); setImages([]); setPastes([]); setMention(null); setError('')
    if (current.id) delete draftsRef.current[current.id]
    try {
      await queueChat(current.id, contentWithRefs, pendingImages)
      refreshQueue()
    } catch (e) {
      setInput(contentWithRefs)
      handleErr(e)
    }
  }

  /// 撤销一条排队中的任务。
  async function handleUnqueue(queueId) {
    if (!current) return
    try {
      await removeQueuedChat(current.id, queueId)
      refreshQueue()
    } catch (e) {
      handleErr(e)
    }
  }

  /// 拉取当前会话的排队任务列表。
  async function refreshQueue() {
    const sid = currentIdRef.current
    if (!sid) { setQueue([]); return }
    const myEpoch = sessionEpochRef.current
    try {
      const r = await getQueue(sid)
      if (sessionEpochRef.current !== myEpoch) return
      setQueue(r.queue || [])
    } catch { /* 忽略：队列面板非关键路径 */ }
  }

  async function openSettings() {
    try { setSettings(await getSettings()) } catch { /* 保留已有值 */ }
    setExpandedModels({}) // 重置模型卡展开状态（回落到默认折叠）
    // 工具开关随设置页一起加载：该分区同时依赖「策略」与「当前真实工具清单」，
    // 后者（MCP/插件的连接状态）可能在本页期间变化，所以两个都刷新。
    refreshToolPolicy()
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
    } catch (e) { handleErr(e) }
  }

  // 侧边栏数据（Qoder 式分组：置顶 / 工作区）。
  // 过滤掉子代理子会话：子代理执行子任务时会各建一个真实会话，标题前缀为「[子代理]」，
  // 它们不属于用户任务，不应混进侧栏列表（其进度走右侧「子代理执行」面板）。
  const byUpdatedDesc = (a, b) =>
    (b.updated_at || b.created_at || '').localeCompare(a.updated_at || a.created_at || '')
  const userSessions = sessions
    .filter((s) => !String(s.title || '').startsWith('[子代理]'))
    .sort(byUpdatedDesc)
  // 搜索过滤：标题 / 工作区名（含完整 cwd）子串命中（忽略大小写）。
  const q = searchQ.trim().toLowerCase()
  const visibleSessions = q
    ? userSessions.filter(
        (s) =>
          String(s.title || '').toLowerCase().includes(q) ||
          String(s.cwd || '').toLowerCase().includes(q) ||
          wsBasename(s.cwd).toLowerCase().includes(q) ||
          wsDisplayName(s.cwd).toLowerCase().includes(q),
      )
    : userSessions
  // 置顶工作区（按 cwd）：置顶项即使**无任何会话**也常驻侧栏（这是「固定工作区」的核心）。
  // 每个置顶项带上其（已过滤/搜索命中的）会话列表，无会话时 rendering 一行空占位。
  const pinnedWorkspaces = pins.map((cwd) => ({
    cwd,
    list: visibleSessions.filter((s) => samePath(s.cwd, cwd)).sort(byUpdatedDesc),
  }))
  // 工作区分组（未置顶的会话按 cwd 归类；置顶工作区的会话归入「置顶」组，避免重复）。
  const groups = {}
  for (const s of visibleSessions) {
    if (pins.some((p) => samePath(p, s.cwd))) continue
    ;(groups[s.cwd] = groups[s.cwd] || []).push(s)
  }
  const wsList = Object.entries(groups)
    .map(([cwd, list]) => ({ cwd, list: [...list].sort(byUpdatedDesc) }))
    .sort((a, b) => (b.list[0]?.updated_at || '').localeCompare(a.list[0]?.updated_at || ''))
  // 工作区显示名消歧：对「全部出现的工作区 cwd」（置顶 ∪ 会话分组）计算——同名目录自动补父目录，
  // 使 `...\rust\coder` 与 `...\go\coder` 显示为 `rust / coder` / `go / coder` 而非都叫 `coder`。
  // 已起别名的工作区从消歧集合中排除（别名优先，不占「目录名唯一性」判定，也不会被补前缀）。
  const wsNameMap = disambiguateNames(
    [...pinnedWorkspaces.map((w) => w.cwd), ...wsList.map((w) => w.cwd)]
      .filter((c) => !wsNames.some((a) => samePath(a.cwd, c))),
  )
  const wsLabelOf = (cwd) => {
    for (const [k, v] of wsNameMap) if (samePath(k, cwd)) return v
    return null
  }
  // 当前会话生效的模型名：会话级指定优先（sessionModels[sid]），否则全局 llm_active。
  const effectiveModelName = (current?.id && sessionModels[current.id]) || settings?.llm_active || ''
  const activeModel = settings?.llm_models?.find((m) => m.name === effectiveModelName) || settings?.llm_models?.[0]
  // 会话是否使用了独立于全局的模型（用于标签上给出提示）
  const sessionModelOverride = !!(current?.id && sessionModels[current.id] && sessionModels[current.id] !== settings?.llm_active)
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

  // 历史消息装饰结果缓存。
  //
  // 为什么必须缓存：`decorateMessages` 返回**新数组**（这是 memo 正确性所需），
  // 若不缓存，每次 `App` 重渲染（打字机每 16ms 一次 `setMessages`、每次键入 `setInput`、
  // 每秒的 `setRunPhase`…）都会重建整个数组 + 逐条重跑 `parseJson(tool_args/tool_result)`，
  // 对实测 4527 条消息的会话就是每帧数千次无谓解析。
  //
  // 依赖 `messages`（而非 `messages.length`）：`setMessages` 在真正变更时会换数组引用，
  // 未变更时保持原引用，因此缓存既不会漏更新，也不会在无关 state 变化时失效。
  const decorated = useMemo(() => decorateMessages(messages), [messages])

  return (
    <div className="layout">
      {/* 移动端抽屉遮罩：侧栏展开时点击关闭 */}
      {!sidebarHidden && <div className="sidebar-mask" onClick={() => setSidebarHidden(true)} />}
      <aside
        className={`sidebar ${sidebarHidden ? '' : 'open'}`}
        onClickCapture={(e) => {
          // 移动端抽屉：点击会话/动作/底部按钮即收起（输入框与滚动条区域除外）
          if (window.matchMedia('(max-width: 700px)').matches && !e.defaultPrevented) {
            setSidebarHidden(true)
          }
        }}
      >
        {/* 品牌行：折叠按钮（宽屏收起侧栏） */}
        <div className="brand">
          <span className="logo">C</span>
          <span className="brand-name">Coder</span>
          <button className="brand-collapse" title="收起侧栏" onClick={() => setSidebarHidden(true)}>
            <IcoSidebar size={15} />
          </button>
        </div>

        {/* 顶部动作区：新建任务 / 搜索（Qoder 式扁平行） */}
        <div className="side-actions">
          <button className="side-action" onClick={() => setShowNew(true)}>
            <span className="sa-ico"><IcoPlus size={15} /></span>
            <span className="sa-label">新的任务</span>
          </button>
          <button
            className={`side-action ${searchOpen ? 'on' : ''}`}
            onClick={() => { setSearchOpen((v) => !v); if (searchOpen) setSearchQ('') }}
          >
            <span className="sa-ico"><IcoSearch size={15} /></span>
            <span className="sa-label">搜索</span>
          </button>
          {searchOpen && (
            <div className="side-search">
              <IcoSearch size={13} />
              <input
                autoFocus
                value={searchQ}
                placeholder="搜索会话…"
                onChange={(e) => setSearchQ(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Escape') { setSearchQ(''); setSearchOpen(false) } }}
              />
              {searchQ && <span className="ss-clear" title="清除" onClick={() => setSearchQ('')}>×</span>}
            </div>
          )}
        </div>

        <div className="session-list">
          {/* 置顶：仅在有置顶工作区时出现；工作区级置顶，无会话也保留 */}
          {pinnedWorkspaces.length > 0 && (
            <div className="side-section">
              <div className="side-head" onClick={() => setPinnedOpen(!pinnedOpen)}>
                <span className={`chev ${pinnedOpen ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
                <span className="side-head-title">置顶</span>
                <span className="badge">{pinnedWorkspaces.length}</span>
              </div>
              {pinnedOpen && pinnedWorkspaces.map(({ cwd, list }) => {
                const open = wsOpen[cwd] !== false
                return (
                  <div key={cwd} className="ws-block">
                    <WsRow
                      cwd={cwd} name={wsDisplayName(cwd)} pinned open={open}
                      editing={samePath(editingWs, cwd)} editingName={editingName}
                      onToggle={() => setWsOpen((m) => ({ ...m, [cwd]: !open }))}
                      onStart={() => startSession(cwd)}
                      onPin={(e) => handleTogglePin(cwd, e)}
                      onBeginRename={(e) => beginRenameWs(cwd, e)}
                      onEditingName={setEditingName}
                      onCommitRename={(opts) => commitRenameWs(cwd, opts)}
                    />
                    {open && list.map((s) => (
                      <SessionRow key={s.id} s={s} current={current} onOpen={openSession}
                        onDelete={handleDelete} />
                    ))}
                    {open && list.length === 0 && <div className="ws-empty">暂无会话</div>}
                  </div>
                )
              })}
            </div>
          )}

          {/* 工作区：按 cwd 分组，展开显示各会话，右侧 + 直接开新会话、图钉固定工作区 */}
          <div className="side-section">
            <div className="side-head" onClick={() => setShowTasks(!showTasks)}>
              <span className={`chev ${showTasks ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
              <span className="side-head-title">工作区</span>
              <span className="badge">{wsList.length}</span>
            </div>
            {showTasks && wsList.map(({ cwd, list }) => {
              const open = wsOpen[cwd] !== false
              return (
                <div key={cwd} className="ws-block">
                  <WsRow
                    cwd={cwd} name={wsDisplayName(cwd)} open={open}
                    editing={samePath(editingWs, cwd)} editingName={editingName}
                    onToggle={() => setWsOpen((m) => ({ ...m, [cwd]: !open }))}
                    onStart={() => startSession(cwd)}
                    onPin={(e) => handleTogglePin(cwd, e)}
                    onBeginRename={(e) => beginRenameWs(cwd, e)}
                    onEditingName={setEditingName}
                    onCommitRename={(opts) => commitRenameWs(cwd, opts)}
                  />
                  {open && list.map((s) => (
                    <SessionRow key={s.id} s={s} current={current} onOpen={openSession}
                      onDelete={handleDelete} />
                  ))}
                </div>
              )
            })}
            {userSessions.length === 0 && pinnedWorkspaces.length === 0 && <div className="empty">暂无会话</div>}
            {userSessions.length > 0 && visibleSessions.length === 0 && <div className="empty">无匹配会话</div>}
          </div>
        </div>

        <div className="sidebar-footer">
          <button className="footer-btn" onClick={openTools}>
            <span className="fb-ico">🧰</span>
            <span className="fb-label">工具</span>
            <span className="badge">{tools.length}</span>
          </button>
          <button className="footer-btn" onClick={openSettings}>
            <span className="fb-ico">⚙</span>
            <span className="fb-label">设置</span>
          </button>
        </div>
      </aside>


      <main className="main">
        {sidebarHidden && (
          <button className="sidebar-show" title="展开侧栏" onClick={() => setSidebarHidden(false)}>
            <IcoSidebar size={16} />
          </button>
        )}
        {current ? (
          <>
            <div className="chat-head">
              <span>工作目录</span>
              <span className="chip">{current.cwd}</span>
              <span className="spacer" />
              {/* Token 面板：输入总（实收，扣除缓存读写）· 输出总 · 缓存命中率 · 当前上下文占用/context_window。
                  数据源：切会话时从 GET /api/sessions/:id/tokens 读历史汇总（含子代理子会话消耗），
                  流式期间由 SSE usage 事件（后端从 provider 响应提取）逐次累加（仅主会话）。
                  子代理消耗来自 DB，仅在加载/回合结束时刷新（其用量不经主会话 SSE 下发）。 */}
              {(() => {
                const sa = sessionTokens.subagent || {}
                const billed = (sessionTokens.prompt_tokens_billed || 0) + (sa.prompt_tokens_billed || 0)
                const completion = (sessionTokens.completion_tokens || 0) + (sa.completion_tokens || 0)
                const cacheRead = (sessionTokens.cache_read_tokens || 0) + (sa.cache_read_tokens || 0)
                const cacheWrite = (sessionTokens.cache_write_tokens || 0) + (sa.cache_write_tokens || 0)
                const hasSub = (sa.prompt_tokens_billed || 0) + (sa.completion_tokens || 0) > 0
                if (billed === 0 && completion === 0 && (sessionTokens.current_prompt_tokens || 0) === 0) return null
                const hit = cacheHitRate(cacheRead, billed, cacheWrite)
                return (
                  <span className="tokens-chip" title={[
                    `输入总（实收，已扣除缓存读写）: ${fmtToken(billed)} tokens${hasSub ? '（含子代理）' : ''}`,
                    `输出总: ${fmtToken(completion)} tokens${hasSub ? '（含子代理）' : ''}`,
                    `缓存命中率: ${hit}`,
                    `缓存: 命中 ${fmtToken(cacheRead)} · 新写 ${fmtToken(cacheWrite)}`,
                    contextWindow > 0
                      ? `当前上下文占用 / 上下文窗口: ${fmtToken(sessionTokens.current_prompt_tokens || 0)}/${fmtToken(contextWindow)}`
                      : `当前上下文占用: ${fmtToken(sessionTokens.current_prompt_tokens || 0)} tokens（未配置上下文窗口）`,
                    hasSub
                      ? `子代理消耗: 输入 ${fmtToken(sa.prompt_tokens_billed || 0)} · 输出 ${fmtToken(sa.completion_tokens || 0)}`
                      : '',
                  ].filter(Boolean).join('\n')}>
                    <span className="tk up" title="输入（实收，已扣除缓存读写，含子代理）"><b>↑ {fmtToken(billed)}</b></span>
                    <span className="tk down" title="输出（含子代理）"><b>↓ {fmtToken(completion)}</b></span>
                    <span className="tk cache" title="缓存命中率 = 缓存命中 / 全部输入"><b>⚡ {hit}</b></span>
                    {contextWindow > 0
                      ? <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b>/{fmtToken(contextWindow)}</span>
                      : <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b></span>}
                    {hasSub && <span className="tk sub" title="含子代理消耗">♙</span>}
                  </span>
                )
              })()}

            </div>
            <div className="messages">
              <div className="messages-inner">
                {busy && blocks.length > 0 ? (() => {
                  // 只保留到「本轮用户输入」为止的历史，其后由 blocks（本轮实时渲染）接续。
                  // 关键：必须跳过服务端注入的 ⟦ctx⟧ / ⟦mode:…⟧ 等 user 角色的通知消息，
                  // 否则「最后一条 user」会落在通知上，导致真正的用户输入被截断在视图之外（任务结束后才出现）。
                  // 同样跳过「本轮中途插入」的消息（mid_turn）：它属于**本轮之后**的上下文，
                  // 若被当成 lastUser，插入的气泡会出现在本轮输出之前，看起来像是它的结果。
                  let lastUser = -1
                  for (let i = messages.length - 1; i >= 0; i--) {
                    const m = messages[i]
                    if (m.role === 'user' && !isInjectedUserMessage(m) && !m.mid_turn) { lastUser = i; break }
                  }
                  let end = lastUser >= 0 ? lastUser + 1 : messages.length
                  // 顺带带上紧随本轮用户输入之后、首条 assistant/tool 之前注入的通知消息（保持卡片可见）
                  while (end < messages.length) {
                    const m = messages[end]
                    if (m.role === 'user' && isInjectedUserMessage(m)) { end++; continue }
                    break
                  }
                  // 直接用 `decorated`（= decorateMessages(messages) 的缓存结果）切片，
                  // 不再重新跑一次 decorateMessages，去掉每次重渲染的重复解析。
                  // 本轮中途插入的消息：按 insertAnchor（插入时刻已产生的 block 数）钉在对应
                  // block 之后渲染 —— 这样它像普通历史消息一样落位在对话流里，本轮其后新产生的
                  // block 接在它下面，不再一直挂在底部。anchor 缺失（旧记录/恢复重放）回退到末尾。
                  const mids = messages.filter((m) => m.mid_turn)
                  // 锚点有效区间 [0, blocks.length]：超界（恢复重放后 block 变少）或无锚点的
                  // 消息归入 tail 兜底渲染，避免因 clamp 导致重复或丢失。
                  const anchorValid = (m) => typeof m.insertAnchor === 'number'
                    && m.insertAnchor >= 0 && m.insertAnchor <= blocks.length
                  const midsAfter = (n) => mids.filter((m) => anchorValid(m) && m.insertAnchor === n)
                  const midsTail = mids.filter((m) => !anchorValid(m))
                  const renderMid = (m) => <MessageView key={m.id} msg={m} />
                  return <>
                    {decorated.slice(0, end).map((m) => <MessageView key={m.id} msg={m} />)}
                    {midsAfter(0).map(renderMid)}
                    {blocks.map((block, i) => (
                      <React.Fragment key={block.id}>
                        <BlockRenderer block={block} blocks={blocks} />
                        {midsAfter(i + 1).map(renderMid)}
                      </React.Fragment>
                    ))}
                    {/* 无法定位锚点的插入消息：兜底排在实时 blocks 之后 */}
                    {midsTail.map(renderMid)}
                  </>
                })() : decorated.map((m) => (
                  <MessageView key={m.id} msg={m} />
                ))}
                {messages.length === 0 && blocks.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
                <div ref={bottomRef} />
              </div>

            </div>
            {/* 底部固定阶段状态条：仅当活跃气泡为空时显示（有文字流出自动隐去） */}
            <WorkChip phase={phaseActive} visible={activeEmpty} />
            {/* 待执行队列：当前任务完成后自动依次执行（FIFO）。可撤销尚未开始的任务。 */}
            {queue.length > 0 && (
              <div className="queue-bar">
                <span className="qb-label">待执行 {queue.length}</span>
                <div className="qb-list">
                  {queue.map((q, i) => (
                    <div className="qb-item" key={q.id}>
                      <span className="qb-idx">{i + 1}</span>
                      <span className="qb-text" title={q.content}>{q.content}</span>
                      <button className="qb-del" title="撤销该任务" onClick={() => handleUnqueue(q.id)}>✕</button>
                    </div>
                  ))}
                </div>
              </div>
            )}
            <div className="composer-wrap">
              <div
                className={`composer ${dragOver ? 'drag-over' : ''}`}
                onDragOver={(e) => { e.preventDefault(); if (!dragOver) setDragOver(true) }}
                onDragLeave={(e) => {
                  // 仅当真正离开 composer（而非内部子元素间移动）时清除高亮
                  if (!e.currentTarget.contains(e.relatedTarget)) setDragOver(false)
                }}
                onDrop={(e) => {
                  e.preventDefault(); setDragOver(false)
                  addImageFiles(pickImageFiles(e.dataTransfer))
                }}
              >
                {images.length > 0 && (
                  <div className="composer-images">
                    {images.map((im, i) => (
                      <div key={i} className="ci-thumb" title="点击图片可放大预览">
                        <img src={im.url} alt="待发送图片" onClick={() => window.open(im.url, '_blank')} />
                        <span className="ci-del" title="移除" onClick={() => removeImage(i)}>×</span>
                      </div>
                    ))}
                  </div>
                )}
                {pastes.length > 0 && (
                  <div className="composer-pastes">
                    {pastes.map((p, i) => (
                      <div key={p.path + i} className="cp-chip" title={`${p.path}（${p.bytes} 字节）`}>
                        <span className="cp-ico">📄</span>
                        <span className="cp-name">{p.path.split('/').pop()}</span>
                        <span className="cp-size">{p.bytes > 1024 ? `${(p.bytes / 1024).toFixed(1)}KB` : `${p.bytes}B`}</span>
                        <span className="cp-del" title="移除" onClick={() => removePaste(i)}>×</span>
                      </div>
                    ))}
                  </div>
                )}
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
                  placeholder={busy
                    ? 'Agent 执行中… Enter 排队（完成后自动开始）· Ctrl+Enter 插入到当前任务（纠偏/补充）'
                    : '输入任务，例如：给我写个 README（@ 引用文件 · / 调用技能 · 可粘贴/拖拽图片 · 大段文本自动存为附件 · Enter 发送）'}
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
                    if (e.key === 'Enter' && !e.shiftKey) {
                      e.preventDefault()
                      // 运行中：Enter = 排队（当前任务完成后自动开始下一个）；
                      //         Ctrl+Enter = 插入（把内容并入当前任务，纠偏/补充）。
                      // 空闲：Enter = 发送。
                      if (busy) {
                        if (e.ctrlKey || e.metaKey) handleInsert()
                        else handleQueue()
                      } else {
                        handleSend()
                      }
                    }
                  }}
                  onBlur={() => setTimeout(() => setMention(null), 150)}
                  onPaste={(e) => {
                    // 粘贴图片：剪贴板中截取的图/复制来的图片文件（PNG 等）。
                    // 用 pickImageFiles 兼容 File.type 为空（截图工具/Office 等来源）的形态。
                    const files = pickImageFiles(e.clipboardData)
                    if (files.length) {
                      e.preventDefault()   // 仅拦截图片粘贴；纯文本粘贴仍走默认行为
                      addImageFiles(files)
                      return
                    }
                    // 大文本粘贴：超过阈值 → 落盘为 .coder/tmp 临时文件并显示为文本附件，
                    // 不让长文本塞满输入框。落盘成功则阻止默认粘贴；失败回退默认行为。
                    const text = e.clipboardData?.getData('text/plain') || ''
                    if (text.length > PASTE_TO_FILE_CHARS) {
                      e.preventDefault()
                      maybeSaveLargePaste(text)
                    }
                  }}
                />
                <div className="composer-bar">
                  <span className="bar-hint">
                    <span className="hint-key" title="引用工作目录中的文件" onClick={() => insertTrigger('@')}>@ 引用文件</span>
                    {' · '}
                    <span className="hint-key" title="调用技能" onClick={() => insertTrigger('/')}>/ 调用技能</span>
                  </span>
                  <span className="spacer" />
                  {/* 模型切换：独立下拉，直接切换并持久化，不打开设置页 */}
                  <div className="picker" ref={pickerRef}>
                    <button
                      type="button"
                      className={`picker-btn model ${modelPickerOpen ? 'open' : ''}`}
                      title={activeModel?.base_url || '切换模型'}
                      onClick={() => setModelPickerOpen((v) => !v)}
                    >
                      <span className="pk-ico">✦</span>
                      <span className="pk-text">{modelLabel}{sessionModelOverride ? ' *' : ''}</span>
                      <IcoChevron size={11} />
                    </button>
                    {modelPickerOpen && (
                      <div className="picker-pop model-pop">
                        <div className="pk-head">
                          <span className="pk-head-title">切换模型</span>
                          <span className="pk-count">{(settings?.llm_models || []).length}</span>
                        </div>
                        <div className="pk-sub" title="模型选择按会话隔离：此处只影响当前会话">
                          {current ? `仅作用于当前会话（${sessionModelOverride ? '已独立指定' : '跟随全局'}）` : '未进入会话：设置为全局默认'}
                        </div>
                        <div className="pk-list">
                          {(settings?.llm_models || []).map((m) => {
                            const enabled = !!m.base_url?.trim()
                            return (
                              <button
                                type="button"
                                key={m.name || m.model || m.base_url}
                                className={`pk-item ${effectiveModelName === m.name ? 'active' : ''}`}
                                title={m.base_url || ''}
                                onClick={() => switchModel(m.name)}
                              >
                                <span className={`pk-dot ${enabled ? 'ok' : ''}`}
                                  title={enabled ? '已启用' : '未启用（Base URL 为空）'} />
                                <span className="pk-item-main">
                                  <span className="pk-item-name">{m.name || '未命名模型'}</span>
                                  <span className="pk-item-desc">{m.model || m.base_url || '未配置模型 ID'}</span>
                                </span>
                                {effectiveModelName === m.name && <span className="active-tag">当前</span>}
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
                  {busy ? (
                    <>
                      <button className="send insert" title="插入到当前任务（Ctrl+Enter，下一轮生效）"
                        disabled={!hasInput} onClick={handleInsert}>
                        <span className="insert-ico">↩</span>
                      </button>
                      <button className="send queue" title="排队执行（Enter）：当前任务完成后自动开始"
                        disabled={!hasInput} onClick={handleQueue}>
                        <span className="queue-ico">≡</span>
                      </button>
                      <button className="send stop" title="停止" onClick={handleStop}><span className="stop-sq" /></button>
                    </>
                  ) : (
                    <>
                      <button className="send queue" title="排队执行：当前任务完成后自动开始"
                        disabled={!hasInput} onClick={handleQueue}>
                        <span className="queue-ico">≡</span>
                      </button>
                      <button className="send" title="发送" disabled={!hasInput} onClick={handleSend}><IcoUp /></button>
                    </>
                  )}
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
                <div className="sub">~/.coder/workspace/{fmtLocalDate(new Date())}/{fmtLocalTime(new Date())}</div>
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
          <div className="modal settings" onClick={(e) => e.stopPropagation()}>
            {/* 顶部标题栏：图标 + 标题 + 关闭 */}
            <div className="settings-top">
              <span className="settings-logo">⚙</span>
              <div className="settings-top-text">
                <h3>设置</h3>
                <span className="settings-sub">模型 · MCP 服务器 · 插件 · 通用</span>
              </div>
              <button className="settings-x" title="关闭" onClick={() => setShowSettings(false)}>✕</button>
            </div>

            {/* 双栏：左侧分区导航 + 右侧内容面板 */}
            <div className="settings-body">
              <nav className="settings-nav">
                <button className={`settings-nav-item ${settingsTab === 'model' ? 'active' : ''}`}
                  onClick={() => setSettingsTab('model')}>
                  <span className="sni-ico">✦</span>
                  <span className="sni-label">模型</span>
                  <span className="badge">{settings.llm_models?.length || 0}</span>
                </button>
                <button className={`settings-nav-item ${settingsTab === 'mcp' ? 'active' : ''}`}
                  onClick={() => setSettingsTab('mcp')}>
                  <span className="sni-ico">🔌</span>
                  <span className="sni-label">MCP 服务器</span>
                  <span className="badge">{mcpServers.length}</span>
                </button>
                <button className={`settings-nav-item ${settingsTab === 'plugin' ? 'active' : ''}`}
                  onClick={() => setSettingsTab('plugin')}>
                  <span className="sni-ico">🧩</span>
                  <span className="sni-label">插件</span>
                  <span className="badge">{pluginServers.length}</span>
                </button>
                <button className={`settings-nav-item ${settingsTab === 'tools' ? 'active' : ''}`}
                  onClick={() => { setSettingsTab('tools'); refreshToolPolicy() }}>
                  <span className="sni-ico">🛠</span>
                  <span className="sni-label">工具</span>
                  <span className="badge">{toolPolicy?.disabled_builtin?.length || 0}</span>
                </button>
                <button className={`settings-nav-item ${settingsTab === 'general' ? 'active' : ''}`}
                  onClick={() => setSettingsTab('general')}>
                  <span className="sni-ico">⚙</span>
                  <span className="sni-label">通用</span>
                </button>
              </nav>

              <div className="settings-panel">
            {/* ---- 模型分区：模型卡可折叠（收起显示摘要行） ---- */}
            {settingsTab === 'model' && <>
            <div className="settings-panel-head">
              <span>模型</span>
              <span className="spacer" />
              <button className="btn small" onClick={addModel}>＋ 添加模型</button>
            </div>
            {(settings.llm_models || []).map((m, i) => {
              // 默认全部折叠（即使当前模型也不展开）：展开状态由用户点击决定，避免设置页一进来就是一屏表单
              const open = expandedModels[i] ?? false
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
            <p className="hint">上下文窗口用于自动压缩/裁剪历史（0 = 不限制）；最大输出为 0 时使用上游默认；Base URL 为空的模型不参与调用。</p>
            </>}

            {/* ---- MCP 分区：server 连接状态 + 重连/断开/启用开关 ---- */}
            {settingsTab === 'mcp' && <>
            <div className="settings-panel-head">
              <span>MCP 服务器</span>
              <span className="spacer" />
              <button className="btn small" onClick={refreshMcp} title="重新读取连接状态">刷新</button>
            </div>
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
            </>}

            {/* ---- 插件分区：HTTP 工具插件连接状态 + 重连/断开/启用开关 ---- */}
            {settingsTab === 'plugin' && <>
            <div className="settings-panel-head">
              <span>工具插件</span>
              <span className="spacer" />
              <button className="btn small"
                onClick={() => setPluginEditor({ name: '', url: '', enabled: true, varsKeys: [], vars: [] })}>＋ 添加插件</button>
              <button className="btn small" onClick={refreshPlugins} title="重新读取连接状态">刷新</button>
            </div>
            <div className="mcp-list">
              <p className="hint" style={{ marginTop: 0 }}>
                外部 HTTP 插件工具以 <code>&lt;plugin&gt;__&lt;tool&gt;</code> 注入 agent 循环；插件需实现三端点 REST 契约
                （<code>GET /manifest</code> + <code>POST /tools/&lt;tool&gt;/invoke</code>），配置写回 <code>%APPDATA%\coder\plugins.json</code>。
              </p>
              {pluginEditor && (
                <PluginEditor init={pluginEditor} busy={!!pluginBusy}
                  onSave={savePlugin} onCancel={() => setPluginEditor(null)} />
              )}
              {pluginServers.length === 0 && !pluginEditor && (
                <p className="hint">未配置插件（点「＋ 添加插件」新建，或编辑 <code>%APPDATA%\coder\plugins.json</code>）</p>
              )}
              {pluginServers.map((s) => (
                <PluginCard key={s.name} s={s} busy={!!pluginBusy}
                  onReconnect={() => pluginOp(s.name, 'reconnect')}
                  onStop={() => pluginOp(s.name, 'stop')}
                  onToggle={(en) => togglePluginEnabled(s.name, en)}
                  onEdit={() => setPluginEditor({ originalName: s.name, name: s.name, url: s.url, enabled: s.enabled !== false, varsKeys: s.vars_keys || [], vars: s.vars || [] })}
                  onDelete={() => deletePlugin(s)} />
              ))}
            </div>
            </>}

            {/* ---- 工具分区：项目级工具开关（.coder/tools.json） ---- */}
            {settingsTab === 'tools' && (
              <div className="settings-form">
                <div className="settings-panel-head">
                  <span>项目级工具开关</span>
                  <span className="spacer" />
                  <button className="btn small" disabled={toolPolicyBusy}
                    onClick={reloadToolPolicyNow} title="重新读取配置文件（手改后不必等 5 秒）">重载</button>
                </div>

                {toolPolicyErr && (
                  <p className="hint tool-policy-err">⚠ {toolPolicyErr}</p>
                )}

                {!toolPolicy ? (
                  <p className="hint">加载中…</p>
                ) : (<>
                  <p className="hint">
                    配置位于 <code>{toolPolicy.path}</code>
                    {toolPolicy.exists ? '' : '（文件尚不存在 = 不做任何限制，改动后自动创建）'}。
                    本配置<strong>只作用于当前工作区</strong>，改动立即生效、无需重启。
                  </p>

                  <div className="tool-policy-head">
                    <label className="chk" title="关闭后本次配置整体失效，等同于不做任何限制">
                      <input type="checkbox" checked={!!toolPolicy.enabled} disabled={toolPolicyBusy}
                        onChange={(e) => patchToolPolicy({ enabled: e.target.checked }, '切换总开关失败')} />
                      启用工具开关
                    </label>
                    <label className="tool-policy-mode">
                      模式
                      <select value={toolPolicy.mode} disabled={toolPolicyBusy}
                        onChange={(e) => switchToolPolicyMode(e.target.value)}>
                        <option value="blacklist">黑名单（勾选的被禁用）</option>
                        <option value="whitelist">白名单（只有勾选的可用）</option>
                      </select>
                    </label>
                  </div>

                  {!toolPolicy.enabled && (
                    <p className="hint">总开关已关闭：当前所有工具均可用，下面的勾选不生效。</p>
                  )}

                  <CollapsibleSection title="内置工具" count={toolPolicy.builtin.length} defaultOpen>
                    <div className="tool-policy-list">
                      {toolPolicy.builtin.map((t) => (
                        <label key={t.name} className={`tool-policy-row ${t.allowed ? '' : 'off'}`}>
                          <input type="checkbox" checked={!!t.checked} disabled={toolPolicyBusy || !toolPolicy.enabled}
                            onChange={(e) => toggleBuiltin(t.name, e.target.checked)} />
                          <code>{t.name}</code>
                          <span className={`tool-policy-flag ${t.allowed ? 'ok' : 'bad'}`}>
                            {t.allowed ? '可用' : '已禁用'}
                          </span>
                        </label>
                      ))}
                    </div>
                  </CollapsibleSection>

                  <CollapsibleSection title="MCP 工具" count={toolPolicy.mcp_servers.length}>
                    {toolPolicy.mcp_servers.length === 0 && (
                      <p className="hint">未配置 MCP server。</p>
                    )}
                    {toolPolicy.mcp_servers.map((s) => (
                      <div key={s.name} className="tool-policy-group">
                        <label className={`tool-policy-row ${s.allowed ? '' : 'off'}`}>
                          <input type="checkbox" checked={!!s.checked} disabled={toolPolicyBusy || !toolPolicy.enabled}
                            onChange={(e) => toggleMcpServer(s.name, e.target.checked)} />
                          <code>{s.name}</code>
                          <span className="tool-policy-flag">{s.status || '未连接'}</span>
                          <span className={`tool-policy-flag ${s.allowed ? 'ok' : 'bad'}`}>
                            {s.allowed ? '可用' : '已禁用'}
                          </span>
                        </label>
                        {toolPolicy.mcp_tools.filter((t) => t.name.startsWith(`mcp__${s.name}__`)).map((t) => (
                          <label key={t.name} className={`tool-policy-row nested ${t.allowed ? '' : 'off'}`}>
                            <input type="checkbox" checked={!!(s.checked && t.allowed)} disabled
                              title="由上层 server 开关与工具级开关取与决定" readOnly />
                            <code>{t.name}</code>
                          </label>
                        ))}
                      </div>
                    ))}
                    <p className="hint">server 级与工具级开关<strong>取与</strong>：任一层被禁用，该工具即不可用。禁用 server 不会断开连接，需彻底停掉请到「MCP 服务器」分区操作。</p>
                  </CollapsibleSection>

                  <CollapsibleSection title="插件工具" count={toolPolicy.plugin_tools.length}>
                    {toolPolicy.plugin_tools.length === 0 ? (
                      <p className="hint">未配置插件工具。</p>
                    ) : (
                      <div className="tool-policy-list">
                        {toolPolicy.plugin_tools.map((t) => (
                          <label key={t.name} className={`tool-policy-row ${t.allowed ? '' : 'off'}`}>
                            <input type="checkbox" checked={!!t.allowed} disabled={toolPolicyBusy || !toolPolicy.enabled}
                              onChange={(e) => togglePluginTool(t.name, e.target.checked)} />
                            <code>{t.name}</code>
                            <span className={`tool-policy-flag ${t.allowed ? 'ok' : 'bad'}`}>
                              {t.allowed ? '可用' : '已禁用'}
                            </span>
                          </label>
                        ))}
                      </div>
                    )}
                  </CollapsibleSection>

                  <p className="hint tool-policy-note">
                    这是<strong>行为护栏，不是权限沙箱</strong>：它只阻止模型按名调用被禁工具。
                    命令行工具未禁用时仍可执行任意命令；插件与 MCP server 自身的能力也不受本配置约束。
                  </p>

                  {toolPolicy.mode === 'blacklist' && (
                    <p className="hint tool-policy-warn">
                      ⚠ 黑名单模式<strong>无法阻止能力替代</strong>：命令执行是五件套
                      （<code>run_command</code> / <code>run_background</code> / <code>wait_task</code> /
                      <code>get_task_output</code> / <code>kill_task</code>），只禁其中一个，
                      模型会改用其余几个达成同样效果（已实测：禁用 <code>run_command</code> 后模型改用
                      <code>run_background</code> 执行了同一条命令）。若要真正关掉命令执行，
                      请切到<strong>白名单</strong>模式并只勾选文件类工具。
                    </p>
                  )}
                  {toolPolicy.mode === 'whitelist' && (
                    <p className="hint tool-policy-warn">
                      ✓ 白名单模式已实测可有效阻止能力替代：模型找不到任何可执行路径，
                      会如实报告能力缺失（但<strong>不能阻止它读取被禁工具之外的文件</strong>
                      ——文件工具本身仍在授权范围内）。
                    </p>
                  )}
                </>)}
              </div>
            )}

            {/* ---- 通用分区 ---- */}
            {settingsTab === 'general' && (
              <div className="settings-form">
                <div className="settings-panel-head"><span>通用</span></div>
                <label>Agent 最大迭代次数（一轮 LLM 调用 + 工具执行计一次）</label>
                <input type="number" min="0" step="1" value={settings.max_iterations ?? ''}
                  placeholder="默认 200"
                  onChange={(e) => {
                    // 空串必须与 0 区分：空 = 未设置（回落默认 200），0 = 不限制。
                    // `Number('') || 0` 会把「清空输入框」变成「不限制」，与文案相反。
                    const v = e.target.value.trim()
                    setSettings({ ...settings, max_iterations: v === '' ? null : Math.max(0, Math.floor(Number(v) || 0)) })
                  }} />
                <p className="hint">
                  留空 = 默认 200；填 <code>0</code> = <b>不限制</b>（由模型自行结束）；
                  填 N = 最多 N 轮。达到上限时会给出明确的终止原因与建议。
                </p>

                <label>技能目录（Skills）</label>
                <input value={settings.skills_dir || ''} placeholder="%APPDATA%\coder\skills"
                  onChange={(e) => setSettings({ ...settings, skills_dir: e.target.value })} />

                {/* 局域网访问：绑定 0.0.0.0 供同网段手机/平板访问，保存后立即生效 */}
                <div className="lan-card">
                  <label className="chk lan-toggle">
                    <input type="checkbox" checked={!!settings.lan_enabled}
                      onChange={(e) => setSettings({ ...settings, lan_enabled: e.target.checked })} />
                    <span>
                      <b>启用局域网访问</b>
                      <small>监听 0.0.0.0，同局域网内的手机 / 平板等设备可通过本机 IP 访问</small>
                    </span>
                  </label>
                  {Array.isArray(settings.lan_urls) && settings.lan_urls.length > 0 ? (
                    <p className="hint lan-url">设备访问地址：{settings.lan_urls.map((u) => <code key={u}>{u}</code>)}</p>
                  ) : (
                    <p className="hint lan-url">开启并重启后，这里会列出设备可访问的地址（如 <code>http://192.168.1.5:7610</code>）</p>
                  )}
                  <p className="hint lan-warn">保存后<strong>立即生效</strong>（无需重启，最迟 2 秒内完成切换）。开启时会自动放行防火墙入站（需管理员权限运行 coder，否则请在系统防火墙手动放行该端口）；手机需与电脑在同一局域网。</p>
                </div>
              </div>
            )}
              </div>
            </div>

            <div className="settings-foot">
              <button className="btn" onClick={() => setShowSettings(false)}>取消</button>
              <button className="btn primary" onClick={saveSettings}>保存</button>
            </div>
          </div>
        </div>
      )}

      {showTools && (
        <div className="modal-mask" onClick={() => setShowTools(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <ToolsModalBody
              tools={tools}
              skills={skills}
              wsAgents={wsAgents}
              wsRules={wsRules}
              current={current}
            />
            <div className="modal-actions"><button className="btn" onClick={() => setShowTools(false)}>关闭</button></div>
          </div>
        </div>
      )}
    </div>
  )
}
