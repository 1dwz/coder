// 静态检查：前端各模块是否存在「使用了但未导入」的标识符。
//
// 为什么需要：vite/esbuild **不报** 这类错误（JS 里未定义标识符只是运行时 ReferenceError），
// 而本项目把模块拆得很细，一次误删 import 就可能在某个交互路径上炸掉整个 React 树。
// 本次重构中就踩到三次（IcoSearch / IcoChevron / useRef / fmtDuration）。
//
// 用法：node scripts/check-imports.mjs
import fs from 'node:fs'
import path from 'node:path'

import { stripNoise } from './stripNoise.mjs'

const dir = process.argv[2] || 'src'

/** 去掉注释与字符串字面量，避免把注释/文案里的词当成标识符。 */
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

// 第三类**静默失效**：用例注册写在了执行器 `process.exit` 之后 —— 它只入数组、永不执行，
// 而输出照旧打印「全部 N 个用例通过」（N 里还把它算进去了）。
//
// 实测（2026-10-15）：`modeEditor.test.mjs` 的执行器在文件中间，其后写着两条
// `modesPayloadRows` 用例，**长期为空**；把执行器搬到末尾后用例数 42 → 45。
// 这类失效没有任何运行时症状，只能靠静态检查发现。
//
// 判据分两代（2026-10-15 起两代并存，因为迁移是逐文件的）：
//  ① **未迁移**的文件：本地执行器 `for (const [name, fn] of cases) {` 之后不得再有 `t(` 注册；
//  ② **已迁移**（import `testRunner.mjs` 的 runCases）：`await runCases(cases)` 之后
//     不得再有 `t(` 注册——`runCases` 末尾就是 `process.exit`，它后面注册的用例永不执行。
//     少了这一条，33 个文件会**集体**回到「跑过了 vs 看起来在跑」的盲区：
//     迁移把每处 12 行的执行器折成一行之后，旧判据一个字都匹配不到，于是**静默失效**。
const RUNNER_PATTERNS = [
  /for \(const \[name, fn\] of cases\)/,   // 本地执行器（未迁移）
  /^\s*(?:await\s+)?runCases\(cases\)/,    // 共享执行器（已迁移）
]
let orphanCases = 0
if (dir === 'src') {
  for (const f of files.filter((x) => /\.(test|e2e)\.mjs$/.test(x))) {
    const lines = fs.readFileSync(path.join(dir, f), 'utf8').split(/\r?\n/)
    let runnerAt = -1
    for (const re of RUNNER_PATTERNS) {
      const at = lines.findIndex((l) => re.test(l))
      if (at >= 0) {
        runnerAt = at
        break
      }
    }
    if (runnerAt < 0) continue
    const after = lines.slice(runnerAt).filter((l) => /^\s*t\(/.test(l))
    if (after.length) {
      console.error(
        `ORPHAN  ${f}  执行器在第 ${runnerAt + 1} 行，其后还有 ${after.length} 条用例注册` +
        `（永不执行，但会被算进「全部 N 个用例」）：${after.map((l) => l.trim().slice(0, 40)).join(' / ')}`,
      )
      orphanCases++
    }
  }
}
if (orphanCases > 0) process.exit(1)

// 迁移完成度：用 `cases` 循环风格的文件必须已经 import 共享执行器，
// 否则「两份执行器并存」会一直留在仓里（而那正是本次要消除的重复）。
// 判据：凡是引用 `cases` 的文件，要么用 runCases，要么连一份本地执行器都没有
//       （后者是「自带 ok() 助手」的另一种形态，语义不同、不属本批）。
let halfMigrated = 0
if (dir === 'src') {
  for (const f of files.filter((x) => /\.(test|e2e)\.mjs$/.test(x))) {
    const t = fs.readFileSync(path.join(dir, f), 'utf8')
    if (!/for \(const \[name, fn\] of cases\)/.test(t)) continue
    console.error(`LEGACY-RUNNER  ${f}  仍是一份本地 cases 执行器 —— 请改调 testRunner.mjs 的 runCases`)
    halfMigrated++
  }
}
if (halfMigrated > 0) process.exit(1)

// 铁律 4 的门禁：测试文件**不得抄一份被测实现**。
// 判据（两条，都按函数名比对）：
//   1) 测试里 `function X` 且 X 是某个 src 模块的导出 → 测的很可能是副本而不是产品逻辑；
//   2) 测试里 `function X` 且 X 是 `App.jsx` 的内部函数 → 抄界面实现的形态
//      （2026-09-25 的 `banner.e2e.mjs` 就是把 `handleErr`/`clearOffline` 逐行抄了一遍，
//       那次是靠人工扫出来的，扫的时候只看了 `*.test.mjs`，漏了 `*.e2e.mjs` 这类文件）。
// 抄出来的副本改了产品代码也不会红，属于**比没有测试更糟的假绿灯**。
// 修法是把规则抽成模块导出，让测试 `import`（`connectivity.js::createBannerMachine` 是样板）。
let shadowed = 0
if (dir === 'src') {
  const allExports = new Set()
  for (const names of exportsBy.values()) for (const n of names) allExports.add(n)
  const appInternals = new Set()
  const appPath = path.join(dir, 'App.jsx')
  if (fs.existsSync(appPath)) {
    const app = stripNoise(fs.readFileSync(appPath, 'utf8'))
    for (const m of app.matchAll(/^\s*(?:async\s+)?function\s+([A-Za-z_$][\w$]*)/gm)) {
      appInternals.add(m[1])
    }
  }
  for (const f of files.filter((x) => /\.(test|e2e)\.mjs$/.test(x))) {
    const code = stripNoise(fs.readFileSync(path.join(dir, f), 'utf8'))
    const local = new Set()
    for (const m of code.matchAll(/^(?:async\s+)?function\s+([A-Za-z_$][\w$]*)/gm)) local.add(m[1])
    for (const n of local) {
      if (allExports.has(n) || appInternals.has(n)) {
        console.error(`SHADOWED  ${f}  自己定义了 ${n}()，而产品代码里已有同名实现 —— 测试应 import 那一份`)
        shadowed++
      }
    }
  }
}

if (problems + unregistered + shadowed > 0) process.exit(1)
process.exit(0)
