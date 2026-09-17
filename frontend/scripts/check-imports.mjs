// 静态检查：前端各模块是否存在「使用了但未导入」的标识符。
//
// 为什么需要：vite/esbuild **不报** 这类错误（JS 里未定义标识符只是运行时 ReferenceError），
// 而本项目把模块拆得很细，一次误删 import 就可能在某个交互路径上炸掉整个 React 树。
// 本次重构中就踩到三次（IcoSearch / IcoChevron / useRef / fmtDuration）。
//
// 用法：node scripts/check-imports.mjs
import fs from 'node:fs'
import path from 'node:path'

const dir = process.argv[2] || 'src'

/** 去掉注释与字符串字面量，避免把注释/文案里的词当成标识符。 */
function stripNoise(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:])\/\/.*$/gm, '$1 ')
    .replace(/`(?:[^`\\]|\\.)*`/g, '``')
    .replace(/'(?:[^'\\]|\\.)*'/g, "''")
    .replace(/"(?:[^"\\]|\\.)*"/g, '""')
}

const files = fs.readdirSync(dir).filter((f) => /\.(js|jsx|mjs)$/.test(f))
const exportsBy = new Map()
for (const f of files) {
  const t = fs.readFileSync(path.join(dir, f), 'utf8')
  const names = new Set()
  for (const m of t.matchAll(/^export\s+(?:async\s+)?(?:function|const|let|class)\s+([A-Za-z_$][\w$]*)/gm)) names.add(m[1])
  for (const m of t.matchAll(/^export\s*\{([^}]*)\}/gm)) {
    for (const part of m[1].split(',')) {
      const n = part.split(/\s+as\s+/).pop().trim()
      if (n) names.add(n)
    }
  }
  exportsBy.set(f, names)
}

let problems = 0
for (const f of files) {
  const raw = fs.readFileSync(path.join(dir, f), 'utf8')
  const code = stripNoise(raw)
  const imported = new Set()
  for (const m of code.matchAll(/import\s+([A-Za-z_$][\w$]*)\s*(?:,|from)/g)) imported.add(m[1])
  for (const m of code.matchAll(/import\s*\{([^}]*)\}\s*from/g)) {
    for (const part of m[1].split(',')) {
      const n = part.split(/\s+as\s+/).pop().trim()
      if (n) imported.add(n)
    }
  }
  // 扫描主体时必须去掉 import 语句本身：`import { basename as wsBasename }` 里
  // 的原始名 `basename` 会被当成「使用」，造成假阳性。
  const body = code.replace(/^\s*import[\s\S]*?from\s*['"][^'"]*['"];?\s*$/gm, ' ')
  const local = new Set()
  for (const m of body.matchAll(/^\s*(?:export\s+)?(?:async\s+)?(?:function|const|let|class)\s+([A-Za-z_$][\w$]*)/gm)) local.add(m[1])
  // 解构绑定：const { a, b: c } = ...
  for (const m of body.matchAll(/\{([^{}]*)\}\s*=/g)) {
    for (const part of m[1].split(',')) {
      const n = part.split(':').pop().trim()
      if (/^[A-Za-z_$][\w$]*$/.test(n)) local.add(n)
    }
  }

  for (const [other, syms] of exportsBy) {
    if (other === f) continue
    for (const sym of syms) {
      if (imported.has(sym) || local.has(sym)) continue
      if (new RegExp(`(?<![\\w$.])${sym.replace(/\$/g, '\\$')}(?![\\w$])`).test(body)) {
        console.error(`MISSING  ${f}  ->  ${sym}   (应来自 ${other})`)
        problems++
      }
    }
  }
}
console.log(`---- 缺失导入数: ${problems} ----`)
process.exit(problems > 0 ? 1 : 0)
