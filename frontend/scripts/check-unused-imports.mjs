// 静态检查：前端各模块是否存在「导入了但未使用」的符号（死代码）。
//
// 与 check-imports.mjs 互补：那个查「用了没导入」（会炸），这个查「导了没用」（冗余）。
// 用法：node scripts/check-unused-imports.mjs [dir]
//
// ⚠️ 只检查**会被打包进 bundle 的**模块：`*.test.mjs` 不参与构建，且其断言大量写在
// `try {} catch {}` 里、用法形态与该检查的行级启发式不兼容（会误报），故跳过。
// 这与 `.coder/rules/build-test.md` 的告诫一致：**判「import 没人用」禁止用
// 「全文出现次数 ≤1」**这类启发式，测试文件尤其容易误伤。
import fs from 'node:fs'
import path from 'node:path'

const dir = process.argv[2] || 'src'

function stripNoise(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:])\/\/.*$/gm, '$1 ')
    .replace(/`(?:[^`\\]|\\.)*`/g, '``')
    .replace(/'(?:[^'\\]|\\.)*'/g, "''")
    .replace(/"(?:[^"\\]|\\.)*"/g, '""')
}

const files = fs.readdirSync(dir)
  .filter((f) => /\.(js|jsx|mjs)$/.test(f) && !/\.test\.(js|jsx|mjs)$/.test(f))
let problems = 0

for (const f of files) {
  const raw = fs.readFileSync(path.join(dir, f), 'utf8')
  const code = stripNoise(raw)
  const importLines = [...raw.matchAll(/^\s*import\s+([\s\S]*?)\s+from\s*['"][^'"]*['"];?$/gm)]
  const body = code.replace(/^\s*import[\s\S]*?from\s*['"][^'"]*['"];?\s*$/gm, ' ')
  const names = []
  for (const m of importLines) {
    const clause = m[1]
    // default import
    const def = clause.match(/^([A-Za-z_$][\w$]*)\s*(?:,|$)/)
    if (def && !clause.startsWith('{')) names.push(def[1])
    // named imports
    const named = clause.match(/\{([\s\S]*?)\}/)
    if (named) {
      for (const part of named[1].split(',')) {
        const n = part.split(/\s+as\s+/).pop().trim()
        if (n && /^[A-Za-z_$][\w$]*$/.test(n)) names.push(n)
      }
    }
    // namespace
    const ns = clause.match(/\*\s+as\s+([A-Za-z_$][\w$]*)/)
    if (ns) names.push(ns[1])
  }
  for (const n of names) {
    if (n === 'React') continue // JSX 运行时，可能不显式出现
    if (!new RegExp(`(?<![\\w$.])${n.replace(/\$/g, '\\$')}(?![\\w$])`).test(body)) {
      console.error(`UNUSED  ${f}  ->  ${n}`)
      problems++
    }
  }
}
console.log(`---- 未使用导入数: ${problems} ----`)
process.exit(problems > 0 ? 1 : 0)
