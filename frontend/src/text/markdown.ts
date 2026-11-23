import DOMPurify from 'dompurify'
import { marked } from 'marked'

/**
 * Markdown 渲染（ADR-09）：`marked` → `DOMPurify` → 写进 DOM。
 *
 * 为什么缓存：流式期每帧都重解析一段 10 KB 的 Markdown 会把主线程吃满。
 * 缓存键是 `hash(text) + option`，命中率在「只在变化时解析」的前提下极高。
 *
 * 为什么**不**把 KaTeX 放进来：数学渲染是可选能力，进首屏会把首屏 JS 预算（220 KB）
 * 顶穿；需要时按块 `import()`，由调用方决定（M7 之后再评估）。
 */
const cache = new Map<string, string>()
const MAX_CACHE = 200

function hash(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0
  return h
}

marked.setOptions({ gfm: true, breaks: true })

/** Markdown → 安全 HTML。任何模型输出都必须过这里（绝不直接 dangerouslySetInnerHTML）。 */
export function renderMarkdown(text: string): string {
  const key = `${hash(text)}:${text.length}`
  const hit = cache.get(key)
  if (hit !== undefined) return hit
  const raw = marked.parse(text, { async: false }) as string
  const safe = DOMPurify.sanitize(raw, {
    // 结论/正文都是模型输出：只允许排版标签与链接，禁表单、媒体嵌入与脚本。
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['style', 'script', 'iframe', 'form', 'input', 'object', 'embed'],
    FORBID_ATTR: ['onerror', 'onload', 'onclick', 'style'],
  })
  if (cache.size >= MAX_CACHE) cache.clear()
  cache.set(key, safe)
  return safe
}
