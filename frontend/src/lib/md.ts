/** Markdown 渲染：marked 解析 + DOMPurify 净化（模型输出是不可信输入）。 */
import DOMPurify from 'dompurify'
import { marked } from 'marked'

marked.setOptions({ gfm: true, breaks: true })

const cache = new Map<string, string>()
const CACHE_MAX = 200

export function renderMarkdown(src: string): string {
  const hit = cache.get(src)
  if (hit !== undefined) return hit
  const raw = marked.parse(src, { async: false }) as string
  const safe = DOMPurify.sanitize(raw, {
    ADD_ATTR: ['target', 'rel'],
    FORBID_TAGS: ['style', 'form', 'input', 'button'],
  })
  if (cache.size >= CACHE_MAX) cache.clear()
  cache.set(src, safe)
  return safe
}
