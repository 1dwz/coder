// 从 Rust 源码里抽常量正文的共享实现。
//
// 为什么单独成文件：`instructionDedup`（跨载体去重）与 `contextBudget`（体积预算）都要读
// `prompt_builtin.rs` 的常量。各写一份抽取器就又多了一处「同一事实两个实现」——抽取口径
// 一旦不同，两条门禁会各自绿着，而对同一段正文给出不同读数。
//
// `run-all.mjs` 只收集 `*.test.mjs`，本文件不会被当成用例执行。
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

/** 抽出 Rust 常量正文：`const NAME: &str = r#"..."#;` 或 `"..."` 两种形态。
 *
 * **链式拼接**（`concat!("…", include_str!("…"), …)`）按段递归展开，规则与普通字符串两种
 * 常量形态都走同一套扫描。2026-11 起内置身份正文住 `prompt_builtin/Default.md`，由
 * `include_str!` 拼进 `DEFAULT_ROLE`——只看源码里的字面量会抽到**只有短开篇**的残段，
 * 而残段照样非空、照样过得了「载体非空」，去重与体积统计却对正文零覆盖（实测过的假绿）。
 *
 * 手写扫描而非正则：普通字符串形态里带 `\` + 换行的行连接，用 `[^"\\]|\\.` 这类正则
 * 会把 `.` 卡在换行上而**静默返回空串**——那会让载体清单检查通过、逐对比较失去一侧，
 * 门禁变成假绿。
 */
export function rustConst(src, name, baseDir = defaultBaseDir()) {
  return rustConstChain(src, name, baseDir).join('')
}

/**
 * 与 [`rustConst`] 同源，但**逐段**返回正文：规则文件、字符串字面量、`include_str!` 各占一项。
 *
 * 为什么需要：体积门禁要按「一份规则 / 一次注入」记账，而不是按常量。把 `include_str!`
 * 展开后拍平成一段，规则文件名就丢了——统计只能数到「DEFAULT_ROLE」一个桶。
 */
export function rustConstChain(src, name, baseDir = defaultBaseDir()) {
  const decl = `const ${name}: &str`
  const i = src.indexOf(decl)
  if (i < 0) return []
  const eq = src.indexOf('=', i + decl.length)
  if (eq < 0) return []
  let p = eq + 1
  while (p < src.length && /\s/.test(src[p])) p++
  if (src.startsWith('concat!(', p)) {
    return concatPieces(src, p + 'concat!('.length, baseDir)
  }
  const one = readExpr(src, p, baseDir)
  return one ? [one] : []
}

/** 读一个表达式（字面量或 `include_str!`），返回正文；不认识的形态返回空串。 */
function readExpr(src, p, baseDir) {
  if (src.startsWith('r#"', p)) {
    const end = src.indexOf('"#', p + 3)
    return end < 0 ? '' : src.slice(p + 3, end)
  }
  if (src.startsWith('include_str!(', p)) {
    return readInclude(src, p, baseDir).value
  }
  if (src[p] !== '"') return ''
  return readString(src, p).value
}

/** `concat!` 的默认基准目录：`crates/app/src`（`DEFAULT_ROLE` 的 `include_str!` 相对它）。 */
function defaultBaseDir() {
  return fileURLToPath(new URL('../../crates/app/src', import.meta.url))
}

/** 读 `include_str!("相对路径")`，返回正文与结束位置。 */
function readInclude(src, p, baseDir) {
  const argStart = p + 'include_str!('.length
  const end = src.indexOf(')', argStart)
  if (end < 0) return { value: '', next: -1 }
  const rel = src.slice(argStart, end).trim().replace(/^"|"$/g, '')
  return { value: readFileSync(join(baseDir, rel), 'utf8'), next: end + 1 }
}

/**
 * 展开 `concat!(` 的实参（`p` 指向左括号之后），返回逐段正文。
 *
 * 每段只认两种形态：字符串字面量、`include_str!("相对路径")`。遇到别的实参返回空串，
 * 让上层的「载体非空」自检报出来，而不是悄悄少一段。
 */
function concatPieces(src, p, baseDir) {
  const out = []
  let depth = 1
  while (p < src.length && depth > 0) {
    const c = src[p]
    if (c === '(') {
      depth++
      p++
      continue
    }
    if (c === ')') {
      depth--
      p++
      continue
    }
    if (c === ',') {
      p++
      continue
    }
    if (/\s/.test(c)) {
      p++
      continue
    }
    if (src.startsWith('include_str!(', p)) {
      const { value, next } = readInclude(src, p, baseDir)
      if (next < 0) return []
      out.push(value)
      p = next
      continue
    }
    if (c === '"') {
      const { value, next } = readString(src, p)
      if (next < 0) return []
      if (value) out.push(value)
      p = next
      continue
    }
    return []
  }
  return depth === 0 ? out : []
}

/** 读一个普通 Rust 字符串字面量：返回解码后的正文与结束引号之后的位置。 */
function readString(src, p) {
  let out = ''
  for (p++; p < src.length; p++) {
    const c = src[p]
    if (c === '"') return { value: out, next: p + 1 }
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
  return { value: '', next: -1 }
}

/** 抽出 Rust 源码里某个 `"description": "..."` 的值（needle 用于定位所属工具定义）。 */
export function rustDescription(src, needle) {
  const i = src.indexOf(needle)
  if (i < 0) return ''
  const m = src.slice(i).match(/"description": "((?:[^"\\]|\\.)*)"/)
  return m ? m[1].replace(/\\"/g, '"').replace(/\\n/g, '\n') : ''
}
