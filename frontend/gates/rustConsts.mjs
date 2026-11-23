// 从 Rust 源码里抽常量正文的共享实现。
//
// 为什么单独成文件：`instructionDedup`（跨载体去重）与 `contextBudget`（体积预算）都要读
// `prompt_builtin.rs` 的常量。各写一份抽取器就又多了一处「同一事实两个实现」——抽取口径
// 一旦不同，两条门禁会各自绿着，而对同一段正文给出不同读数。
//
// `run-all.mjs` 只收集 `*.test.mjs`，本文件不会被当成用例执行。

/** 抽出 Rust 常量正文：`const NAME: &str = r#"..."#;` 或 `"..."` 两种形态。
 *
 * 手写扫描而非正则：普通字符串形态里带 `\` + 换行的行连接，用 `[^"\\]|\\.` 这类正则
 * 会把 `.` 卡在换行上而**静默返回空串**——那会让载体清单检查通过、逐对比较失去一侧，
 * 门禁变成假绿。
 */
export function rustConst(src, name) {
  const decl = `const ${name}: &str`
  const i = src.indexOf(decl)
  if (i < 0) return ''
  const eq = src.indexOf('=', i + decl.length)
  if (eq < 0) return ''
  let p = eq + 1
  while (p < src.length && /\s/.test(src[p])) p++
  if (src.startsWith('r#"', p)) {
    const end = src.indexOf('"#', p + 3)
    return end < 0 ? '' : src.slice(p + 3, end)
  }
  if (src[p] !== '"') return ''
  let out = ''
  for (p++; p < src.length; p++) {
    const c = src[p]
    if (c === '"') return out
    if (c === '\\') {
      const n = src[++p]
      if (n === 'n') out += '\n'
      else if (n === 'r') out += '\r'
      else if (n === 't') out += '\t'
      else if (n === '\n') out += '' // 行连接：反斜杠 + 换行 = 消除换行与缩进
      else out += n // \" \\ 等
      continue
    }
    out += c
  }
  return ''
}

/** 抽出 Rust 源码里某个 `"description": "..."` 的值（needle 用于定位所属工具定义）。 */
export function rustDescription(src, needle) {
  const i = src.indexOf(needle)
  if (i < 0) return ''
  const m = src.slice(i).match(/"description": "((?:[^"\\]|\\.)*)"/)
  return m ? m[1].replace(/\\"/g, '"').replace(/\\n/g, '\n') : ''
}
