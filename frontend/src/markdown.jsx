// Markdown 渲染管线：marked 配置（GFM + 标题锚点 + KaTeX 数学扩展）、
// DOMPurify 净化 hook、渲染体组件、以及带缓存的入口。
//
// 从 App.jsx 抽出：这是**一套自成体系的渲染配置**——`marked.use(...)` 与
// `DOMPurify.addHook(...)` 是模块级副作用，`MARKDOWN_CONFIG_VERSION` 的递增约定
// 只对这套配置有意义。放在主文件里时，「改了配置要递增版本号」这条约束与
// 2000 行的界面逻辑混在一起，极易漏改。
//
// ⚠️ 修改本文件中的 marked/DOMPurify 配置后，**必须递增 `MARKDOWN_CONFIG_VERSION`**，
// 否则缓存会继续返回按旧配置渲染的结果。

import React, { useEffect, useRef, useState } from 'react'
import { marked } from 'marked'
import katex from 'katex'
import DOMPurify from 'dompurify'
import { renderMarkdownCached } from './markdownCache.js'
import { sanitizeConclusionRoot } from './finishCard.js'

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

export const MarkdownBody = React.memo(function MarkdownBody({ html, styleGuard }) {
  const ref = useRef(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    // 结论卡：模型直接产出的 HTML 先过一遍本地样式收口（剥掉会脱离卡片布局的声明）。
    // 必须在包 pre/table 之前做——那两个包装步骤会新建元素，对它们再过滤毫无意义。
    // 只读+改写属性，不增删节点，因此不会破坏 React 对容器的 DOM 复用。
    if (styleGuard) sanitizeConclusionRoot(el)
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

export function CodeBlock({ lang, code }) {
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
/// 若改动上方 `marked.use(...)` / `DOMPurify.addHook(...)` 的配置，必须递增此值，
/// 否则缓存会继续返回按旧配置渲染的结果（`renderMarkdownCached` 的键含此版本）。
export const MARKDOWN_CONFIG_VERSION = 'v1'

/// Markdown 渲染入口。经 `renderMarkdownCached` 按内容缓存 `marked.parse` +
/// `DOMPurify.sanitize` 的结果——**这是消除长会话卡顿的关键**：
/// `App` 有 50+ 个 state，流式期间打字机每 16ms 触发一次整树重渲染，
/// 而全树无 memo，故每次都会重跑每个已定稿历史块的解析（实测单会话 1760 个块，
/// 即每秒约 6 万次重复解析，WebView2 内存涨到 1.6GB）。
///
/// @param {string} text Markdown 原文
/// @param {boolean} [styleGuard] 是否启用「结论卡」样式收口（见 finishCard.js）。
///   只有 finish_task 的结论正文需要——那是**唯一**由模型直接产出 HTML 的地方。
export function Markdown({ text, styleGuard }) {
  if (!text) return null
  const key = `${MARKDOWN_CONFIG_VERSION}\u0000${text}`
  const html = renderMarkdownCached(key, (k) =>
    DOMPurify.sanitize(marked.parse(k.slice(MARKDOWN_CONFIG_VERSION.length + 1))))
  return <MarkdownBody html={html} styleGuard={styleGuard} />
}
