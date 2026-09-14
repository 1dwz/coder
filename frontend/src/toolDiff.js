// write_file / edit_file 的展示派生：把工具参数转成「改了什么」的可读结构。
//
// 为什么单独成模块：工具卡此前只显示路径 + 后端结果文案（`已写入 N 字节` / `✓ 已应用 N 个编辑`），
// 用户看不到真正写入或替换的内容，改动不透明。这里只做**纯数据转换**（无 DOM、无 React），
// 便于单测（见同目录 toolDiff.test.mjs），App.jsx 只负责把结构渲染成 UI。
//
// 数据来源是工具**参数**（args），不是后端结果：后端结果只报告成败，不含 diff；
// 而 edit_file 的 oldText/newText、write_file 的 content 都在参数里，天然完整。

/** 一个文件的改动集合：{ path, kind: 'write'|'edit', lang, changes:[{old,new}], content } */
export function parseChangeSets(toolName, args) {
  const a = args || {}
  if (toolName === 'write_file') {
    const path = String(a.path || '')
    if (!path) return []
    return [{ path, kind: 'write', lang: langOf(path), content: String(a.content ?? ''), changes: [] }]
  }
  if (toolName !== 'edit_file') return []
  // 多文件形式 files[{path,edits}] 优先；否则单文件 path + edits[] / old_string+new_string
  if (Array.isArray(a.files) && a.files.length) {
    const out = []
    for (const f of a.files) {
      const path = String(f?.path || '')
      if (!path) continue
      out.push({ path, kind: 'edit', lang: langOf(path), changes: editsOf(f), content: null })
    }
    return out
  }
  const path = String(a.path || '')
  if (!path) return []
  return [{ path, kind: 'edit', lang: langOf(path), changes: editsOf(a), content: null }]
}

/** 从容器中提取 edits[{old,new}]；无 edits 时回落旧式 old_string/new_string。 */
function editsOf(container) {
  const c = container || {}
  const arr = Array.isArray(c.edits) ? c.edits : []
  const out = []
  for (const e of arr) {
    out.push({
      old: String(pick(e, ['oldText', 'old_string', 'search', 'find']) ?? ''),
      new: String(pick(e, ['newText', 'new_string', 'replacement', 'replace']) ?? ''),
    })
  }
  if (out.length === 0) {
    const old = pick(c, ['oldText', 'old_string', 'search', 'find'])
    if (old != null) {
      out.push({
        old: String(old),
        new: String(pick(c, ['newText', 'new_string', 'replacement', 'replace']) ?? ''),
      })
    }
  }
  return out
}

/** 按键名列表取第一个存在的值（与后端 edit.rs 的别名列表保持一致）。 */
function pick(obj, keys) {
  for (const k of keys) if (obj && obj[k] != null) return obj[k]
  return undefined
}

/** 汇总整个改动集合的行数增减，用于折叠行摘要（`+A −R`）。 */
export function summarize(sets) {
  let added = 0
  let removed = 0
  let files = 0
  for (const s of sets || []) {
    files++
    if (s.kind === 'write') {
      const lines = splitLines(s.content || '')
      added += lines.length
      continue
    }
    for (const ch of s.changes || []) {
      const d = diffLines(ch.old, ch.new)
      for (const l of d) {
        if (l.type === 'add') added++
        else if (l.type === 'del') removed++
      }
    }
  }
  return { added, removed, files }
}

/** 按行切分：`\r\n` / `\r` / `\n` 统一；空串→[]。 */
export function splitLines(text) {
  const s = String(text ?? '')
  if (s === '') return []
  return s.replace(/\r\n?/g, '\n').split('\n')
}

/** diff 行上限：超过即截断并标记，避免超大编辑把 DOM 撑爆。 */
const MAX_DIFF_LINES = 800

/**
 * 行级 diff（LCS 动态规划）。返回 [{ type:'ctx'|'del'|'add', text }]。
 *
 * 为什么不用现成库：需求是最小可用（KISS），且要保持零依赖、可离线单测。
 * 复杂度 O(n·m)：仅用于单个 old/new 片段（通常几十行），并对输入行数设上限防退化。
 * 超过上限时退化为「整体删除 + 整体新增」（仍是正确的可见差异，只是不精细）。
 */
export function diffLines(oldText, newText) {
  const a = splitLines(oldText)
  const b = splitLines(newText)
  // 退化保护：行数过多时不做 O(n·m) 匹配
  if (a.length > MAX_DIFF_LINES || b.length > MAX_DIFF_LINES) {
    return [
      ...a.map((t) => ({ type: 'del', text: t })),
      ...b.map((t) => ({ type: 'add', text: t })),
    ]
  }
  const n = a.length
  const m = b.length
  // dp[i][j] = a[i..] 与 b[j..] 的最长公共子序列长度
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1))
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1])
    }
  }
  const out = []
  let i = 0
  let j = 0
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ type: 'ctx', text: a[i] })
      i++
      j++
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ type: 'del', text: a[i] })
      i++
    } else {
      out.push({ type: 'add', text: b[j] })
      j++
    }
  }
  while (i < n) out.push({ type: 'del', text: a[i++] })
  while (j < m) out.push({ type: 'add', text: b[j++] })
  return out
}

/**
 * 折叠上下文：只保留变化行及其上下各 `pad` 行，中间用 { type:'gap', count } 表示省略。
 * 这样 `edit_file` 在几十行 old_string 中只改一行时，展示紧凑且重点突出。
 */
export function compactDiff(lines, pad = 2) {
  const arr = lines || []
  const keep = new Array(arr.length).fill(false)
  for (let i = 0; i < arr.length; i++) {
    if (arr[i].type === 'ctx') continue
    for (let k = Math.max(0, i - pad); k <= Math.min(arr.length - 1, i + pad); k++) keep[k] = true
  }
  const out = []
  let gap = 0
  for (let i = 0; i < arr.length; i++) {
    if (keep[i]) {
      if (gap > 0) {
        out.push({ type: 'gap', count: gap })
        gap = 0
      }
      out.push(arr[i])
    } else {
      gap++
    }
  }
  if (gap > 0) out.push({ type: 'gap', count: gap })
  return out
}

/** 扩展名 → 代码语言标签（用于代码块标题）；未知返回 ''（上层回落 'text'）。 */
const EXT_LANG = {
  js: 'js', jsx: 'jsx', mjs: 'js', cjs: 'js', ts: 'ts', tsx: 'tsx',
  rs: 'rust', py: 'python', go: 'go', java: 'java', rb: 'ruby', php: 'php',
  c: 'c', h: 'c', cpp: 'cpp', cc: 'cpp', hpp: 'cpp', cs: 'csharp',
  html: 'html', htm: 'html', css: 'css', scss: 'scss', less: 'less',
  json: 'json', yml: 'yaml', yaml: 'yaml', toml: 'toml', ini: 'ini',
  md: 'markdown', markdown: 'markdown', xml: 'xml', svg: 'xml',
  sh: 'bash', bash: 'bash', ps1: 'powershell', bat: 'bat', cmd: 'bat',
  sql: 'sql', kt: 'kotlin', swift: 'swift', lua: 'lua', vue: 'vue',
  txt: 'text', log: 'text', lock: 'text',
}

/** 由文件路径推断语言标签（取最后一段扩展名，大小写不敏感）。 */
export function langOf(path) {
  const s = String(path || '')
  const base = s.slice(s.lastIndexOf('/') + 1).slice(s.lastIndexOf('\\') + 1)
  const dot = base.lastIndexOf('.')
  if (dot <= 0) return ''
  return EXT_LANG[base.slice(dot + 1).toLowerCase()] || ''
}
