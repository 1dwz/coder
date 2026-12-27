/** Markdown 渲染：marked 解析 + DOMPurify 净化（模型输出是不可信输入）。 */
import DOMPurify from 'dompurify'
import { marked } from 'marked'

import { highlightHtml, isScriptLang } from './highlight'

marked.setOptions({ gfm: true, breaks: true })

/**
 * 围栏代码块里的 shell / PowerShell 上语法高亮（`text/highlight.ts`）。
 * 返回 `false` = 交给 marked 默认渲染器：没有声明脚本语言的块保持原样，不猜语言。
 */
marked.use({
  renderer: {
    code({ text, lang }) {
      const l = (lang ?? '').trim().split(/\s+/)[0] ?? ''
      if (!isScriptLang(l)) return false
      return `<pre class="hl-pre"><code class="hl-code language-${l.toLowerCase()}">${highlightHtml(text, l)}</code></pre>`
    },
  },
})

const TASK_ITEM = /^(\s*(?:[-*+]|\d+[.)])\s+)\[([ xX])\]\s+/

/**
 * GFM 任务列表的 `- [ ]` / `- [x]` 换成 ☐ / ☑。
 *
 * 理由：渲染管线把 `<input>` 列进 FORBID_TAGS（模型输出不可信，不能放表单控件），
 * 而 marked 的任务列表正好用 `<input disabled type=checkbox>` 画勾选框——直接净化后
 * “未完成 / 已完成” 就变成两个长得一样的圆点。换成纯文本符号，语义保留、不引入控件。
 * 围栏代码块里的 `- [ ]` 是示例文本，不动（按行判定，不进 fence 就不替换）。
 */
function taskMarkers(src: string): string {
  let fenced = false
  return src
    .split('\n')
    .map((line) => {
      if (/^\s*(```|~~~)/.test(line)) {
        fenced = !fenced
        return line
      }
      if (fenced) return line
      return line.replace(TASK_ITEM, (_m, lead: string, mark: string) =>
        `${lead}${mark.trim() === '' ? '☐' : '☑'} `,
      )
    })
    .join('\n')
}

const cache = new Map<string, string>()
const CACHE_MAX = 200

export function renderMarkdown(src: string): string {
  const hit = cache.get(src)
  if (hit !== undefined) return hit
  const raw = marked.parse(taskMarkers(src), { async: false }) as string
  const safe = DOMPurify.sanitize(raw, {
    ADD_ATTR: ['target', 'rel'],
    FORBID_TAGS: ['style', 'form', 'input', 'button'],
  })
  if (cache.size >= CACHE_MAX) cache.clear()
  cache.set(src, safe)
  return safe
}
