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

// 顺带守住另一类**静默失效**：`src/*.test.mjs` 必须登记进 `scripts.test`，
// `src/*.e2e.mjs` 必须登记进 `scripts["test:e2e"]`。
// 放在这里而不是单独写一个脚本，是因为单独的脚本同样需要被登记进 test 链 —— 那正是它要防的
// 那个遗漏（2026-09-25：sessionGone.test.mjs 已提交，注册漏在下一条提交）。
// 漏登记的后果是：本地跑得到（文件在磁盘上），新克隆的仓库永远不跑，护栏看起来存在。
let unregistered = 0
if (dir === 'src') {
  // 按**脚本自身位置**解析（scripts/ 的上一级就是 frontend/），不依赖 cwd：
  // 这个检查可能被 `npm test`（cwd=frontend）也可能被手工从仓库根调用。
  const pkg = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
  // 两条链分别管一类文件：单测进 `test`，端到端进 `test:e2e`。只查一条会漏掉另一条
  // 同样静默的失效（e2e 需要绑定端口，本来就更容易被忘掉）。
  for (const { suffix, script } of [
    { suffix: '.test.mjs', script: 'test' },
    { suffix: '.e2e.mjs', script: 'test:e2e' },
  ]) {
    const chain = pkg?.scripts?.[script] || ''
    for (const f of files.filter((x) => x.endsWith(suffix))) {
      if (!chain.includes(`src/${f}`)) {
        console.error(`UNREGISTERED  ${f}  未出现在 package.json 的 scripts.${script} 链里`)
        unregistered++
      }
    }
  }
}

if (problems + unregistered > 0) process.exit(1)
process.exit(0)
