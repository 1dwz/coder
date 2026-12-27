/**
 * 轻量语法高亮：只覆盖本仓最高频的脚本类（shell / PowerShell），纯函数、零依赖。
 *
 * 为什么自己写而不引高亮库：需要上色的只有「对话里的围栏代码块 + 命令卡命令行 + 结论卡的 code 块」
 * 这几处，且本仓所有颜色必须走 `tokens.css`（`gates/tokens.test.mjs`）——高亮库的配色表是
 * 字面量，引进来要么改门禁要么绕门禁。这里只做词法切分（注释 / 字符串 / 变量 / 单词 / 数字 / 运算符），
 * 颜色由 `chat.css` 的 `.hl-*` 类配 `--syn-*` 令牌决定，三套主题对 `--code-bg` 都达 WCAG AA
 * （`gates/contrast.test.mjs` ④）。
 *
 * 两条不变量（`gates/highlight.test.mjs` 钉住）：
 * 1. **不丢字符**：把 token 文本按顺序拼回去必须逐字等于输入——高亮只加 class，不改内容；
 * 2. **没声明脚本语言就不猜**：`isScriptLang` 为假时调用方按纯文本渲染。
 */
export type HlKind = 'kw' | 'str' | 'com' | 'var' | 'num' | 'op'
export type HlToken = { k: HlKind | 'txt'; t: string }

/** 脚本类语言标签（marked 的 fence info 可能带附加参数，调用方先取首段）。 */
const SCRIPT_LANG = /^(?:sh|bash|zsh|shell|console|powershell|pwsh|ps1)$/i

export function isScriptLang(lang: string | undefined): boolean {
  if (!lang) return false
  return SCRIPT_LANG.test(lang.trim().split(/\s+/)[0] ?? '')
}

/** shell 与 PowerShell 的公共关键字并集（ PowerShell 关键字大小写不敏感，统一小写比对）。 */
const KEYWORDS = new Set([
  'if',
  'then',
  'else',
  'elif',
  'elseif',
  'fi',
  'for',
  'foreach',
  'while',
  'until',
  'do',
  'done',
  'case',
  'esac',
  'in',
  'function',
  'filter',
  'param',
  'begin',
  'process',
  'end',
  'switch',
  'try',
  'catch',
  'finally',
  'throw',
  'return',
  'exit',
  'break',
  'continue',
  'export',
  'local',
  'readonly',
  'set',
  'unset',
  'source',
  'eval',
  'exec',
  'trap',
  'test',
  'class',
  'using',
  // shell 常用内建命令（模型贴的命令行里高频出现，上色后管道另一侧的参数更好认）
  'echo',
  'printf',
  'read',
  'cd',
])

const isWordStart = (c: string): boolean => /[A-Za-z_]/.test(c)
const isWordChar = (c: string): boolean => /[A-Za-z0-9_-]/.test(c)

/** 词法切分：返回 token 序列；相邻同类 token 合并。 */
export function tokenize(code: string): HlToken[] {
  const out: HlToken[] = []
  const push = (k: HlToken['k'], t: string) => {
    if (!t) return
    const last = out[out.length - 1]
    if (last && last.k === k) last.t += t
    else out.push({ k, t })
  }
  const n = code.length
  let i = 0
  while (i < n) {
    const c = code[i] ?? ''
    const prev = i === 0 ? '\n' : (code[i - 1] ?? '\n')

    // 行注释：`#` 只在词首（行首 / 空白后 / `;` 后）才是注释；`$#`、`a#b` 不算。
    if (c === '#' && /[\s;]/.test(prev)) {
      let j = i
      while (j < n && code[j] !== '\n') j++
      push('com', code.slice(i, j))
      i = j
      continue
    }
    // PowerShell 块注释 `<# … #>`。
    if (c === '<' && code[i + 1] === '#') {
      const end = code.indexOf('#>', i + 2)
      const j = end < 0 ? n : end + 2
      push('com', code.slice(i, j))
      i = j
      continue
    }
    // 字符串：单引号 / 双引号（`\` 与 PowerShell 反引号都算转义；单引号里 `''` 视作转义引号）。
    if (c === "'" || c === '"') {
      const quote = c
      let j = i + 1
      while (j < n) {
        const ch = code[j]
        if (ch === '\\' && j + 1 < n && quote === '"') {
          j += 2
          continue
        }
        if (ch === '`' && j + 1 < n) {
          j += 2
          continue
        }
        if (ch === quote) {
          if (quote === "'" && code[j + 1] === "'") {
            j += 2
            continue
          }
          j++
          break
        }
        if (ch === '\n') {
          // 一行里未闭合的引号（日志截断 / 引号在别处）**不吞掉后面所有行**：
          // 高亮是一行一行看的，跨行吞字符串会让后面的关键字全变成字符串色。
          break
        }
        j++
      }
      push('str', code.slice(i, j))
      i = j
      continue
    }
    // 变量：`$name` / `${…}` / `$env:FOO` / `$_`。
    if (c === '$') {
      let j = i + 1
      const next = code[j] ?? ''
      if (next === '{') {
        j++
        while (j < n && code[j] !== '}' && code[j] !== '\n') j++
        if (code[j] === '}') j++
      } else if (next === '_') {
        j++
      } else {
        while (j < n && /[A-Za-z0-9_:]/.test(code[j] ?? '')) j++
      }
      if (j > i + 1) {
        push('var', code.slice(i, j))
        i = j
        continue
      }
    }
    // 数字：只在词首判（`foo2`、`3x` 里的数字不算）。
    if (/[0-9]/.test(c) && !isWordChar(prev)) {
      let j = i
      if (c === '0' && /[xX]/.test(code[i + 1] ?? '')) {
        j += 2
        while (j < n && /[0-9a-fA-F]/.test(code[j] ?? '')) j++
      } else {
        while (j < n && /[0-9._]/.test(code[j] ?? '')) j++
      }
      push('num', code.slice(i, j))
      i = j
      continue
    }
    // 单词：关键字上色，其余原样。
    if (isWordStart(c) && !isWordChar(prev)) {
      let j = i + 1
      while (j < n && isWordChar(code[j] ?? '')) j++
      const word = code.slice(i, j)
      push(KEYWORDS.has(word.toLowerCase()) ? 'kw' : 'txt', word)
      i = j
      continue
    }
    // 运算符 / 管道 / 重定向（`&&`、`||` 合并）。
    if ('|&;<>='.includes(c)) {
      let j = i + 1
      if ((c === '|' || c === '&') && code[j] === c) j++
      push('op', code.slice(i, j))
      i = j
      continue
    }
    push('txt', c)
    i++
  }
  return out
}

const escapeHtml = (s: string): string =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')

/**
 * Markdown 围栏代码块走这条：脚本语言输出带 `.hl-*` span 的 HTML，其余原样转义。
 * 调用方负责再经 DOMPurify（`md.ts`），这里只保证自身不产出未转义文本。
 */
export function highlightHtml(code: string, lang?: string): string {
  if (!isScriptLang(lang)) return escapeHtml(code)
  return tokenize(code)
    .map((t) => (t.k === 'txt' ? escapeHtml(t.t) : `<span class="hl-${t.k}">${escapeHtml(t.t)}</span>`))
    .join('')
}
