// 门禁：**门禁收据的指纹必须覆盖门禁真正读的输入**。
//
// 为什么需要（2026-11-15 实测出的假绿）：
// `check.ps1` 全绿后落一张收据，`build.ps1` 据指纹一致就跳过门禁。指纹原先只覆盖
// `crates/` / `tools/` / `docs/` / `frontend/{src,gates}`，**不含 `.coder/rules` /
// `.coder/memory` / `AGENTS.md`**。而 `refIntegrity` / `instructionDedup` / `contextBudget`
// 读的正是那些文件。实测：给 `.coder/rules/长期维护规程.md` 追加一行，指纹**完全不变**
// （`f96d0902046cdabd` 前后相同）→ 改完规则直接 `build.ps1` 会复用旧收据、
// 跳过那几个门禁，而它们看的正是刚改过的文件。
//
// 判据：凡是 `frontend/gates/*.test.mjs` 里以字面量路径读取的**仓库内目录**，
// 都必须出现在 `gates.ps1` 的 `$GateInputDirs` 里（或作为 `$GateInputFiles` 的父目录）。
// 判据按「门禁真的读了什么」反推，而不是手写一份「应该覆盖什么」的清单——后者必然漂移。
// 反向对照（2026-11-15 实测）：从 `gates.ps1` 的 `$GateInputDirs` 里拿掉 `.coder/rules`
// 与 `.coder/memory` → 门禁点名这两个目录。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const GATES_DIR = fileURLToPath(new URL('.', import.meta.url))
const REPO = join(GATES_DIR, '..', '..')

/** 读 `gates.ps1` 的 `$GateInputDirs` / `$GateInputFiles` 声明。 */
function gateInputs() {
  const src = readFileSync(join(REPO, 'gates.ps1'), 'utf8')
  const dirs = []
  const dirBlock = /\$GateInputDirs\s*=\s*@\(([\s\S]*?)\n\)/.exec(src)
  assert.ok(dirBlock, '解析不到 $GateInputDirs（写法变了要同步改这里）')
  for (const m of dirBlock[1].matchAll(/'([^']+)'/g)) dirs.push(m[1])
  const files = []
  const fileBlock = /\$GateInputFiles\s*=\s*@\(([\s\S]*?)\n\)/.exec(src)
  assert.ok(fileBlock, '解析不到 $GateInputFiles')
  for (const m of fileBlock[1].matchAll(/'([^']+)'/g)) files.push(m[1])
  return { dirs, files }
}

/** 门禁源码里以字面量路径读取的仓库内目录（`../../.coder/rules` 这类形态）。 */
function dirsReadByGates() {
  const found = new Map() // 目录 → 首个读它的文件
  for (const f of readdirSync(GATES_DIR).filter((n) => n.endsWith('.mjs'))) {
    const src = readFileSync(join(GATES_DIR, f), 'utf8')
    // 形如 `new URL('../../.coder/rules', import.meta.url)` 与
    // `path.join(ROOT, '.coder/memory')` 两种写法都要认。
    for (const m of src.matchAll(/new URL\(\s*'((?:\.\.\/)+)([^']+)'/g)) {
      const rel = m[2].replace(/\/$/, '')
      if (!rel || rel.startsWith('node_modules')) continue
      if (!found.has(rel)) found.set(rel, f)
    }
    for (const m of src.matchAll(/(?:path\.join|join)\(\s*(?:ROOT|REPO|SRC_DIR|GATES_DIR)\s*,\s*'([^']+)'/g)) {
      const rel = m[1].replace(/\/$/, '')
      if (!rel || rel.includes('..')) continue
      if (!found.has(rel)) found.set(rel, f)
    }
  }
  return found
}

const { dirs, files } = gateInputs()
const read = dirsReadByGates()

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：解析到了指纹清单与门禁读取目录（解析失配必须 FAIL）', () => {
  assert.ok(dirs.length >= 5, `只解析到 ${dirs.length} 个 $GateInputDirs`)
  assert.ok(files.length >= 8, `只解析到 ${files.length} 个 $GateInputFiles`)
  assert.ok(read.size >= 5, `只从门禁里解析到 ${read.size} 个读取目录——正则可能失配`)
})

t('门禁读取的每个仓库目录都进指纹（否则改它不会让收据失效 = 假绿）', () => {
  /** 某路径是否已被指纹覆盖：等于某个 dir，或是某个 dir 的后代。 */
  const covered = (rel) =>
    dirs.some((d) => rel === d || rel.startsWith(d + '/')) ||
    files.some((f) => f === rel || f.startsWith(rel + '/'))

  // 只判**仓库顶层目录**（首段不含 `/` 且不是文件）。
  //
  // 为什么收窄：门禁里的 `new URL('../../src/x.ts', ...)` 是**相对 gates/ 目录**，
  // 不是相对仓库根；`path.join(ROOT, 'src/...')` 里的 `ROOT` 在部分门禁里指的是
  // `frontend/`。把那些当仓库根路径会报出一串误报（实测 9 条），而误报会让人直接
  // 关掉门禁。真正要抓的形态是「门禁读了仓库里某个顶层目录、而指纹没覆盖它」。
  const TOP_DIRS = new Set(
    readdirSync(REPO, { withFileTypes: true })
      .filter((e) => e.isDirectory() && !['.git', 'node_modules', 'target', 'dist', '.tmp'].includes(e.name))
      .map((e) => e.name),
  )
  TOP_DIRS.add('.coder') // 点开头的目录仍是仓库内容，只是不在上面的过滤里
  const missing = []
  for (const [rel, by] of read) {
    const head = rel.split('/')[0]
    if (!TOP_DIRS.has(head)) continue // 相对子目录（`src/x.ts`、`gates/…`）不参与判
    // 单文件形态（`AGENTS.md`）由 $GateInputFiles / 其父目录覆盖即可。
    if (covered(rel) || files.includes(rel)) continue
    missing.push(`${rel}（被 frontend/gates/${by} 读取）`)
  }
  assert.deepEqual(
    missing,
    [],
    '这些目录被门禁读取，却没进 gates.ps1 的指纹清单：\n  ' +
      missing.join('\n  ') +
      '\n后果：改它们不会让收据失效 → build.ps1 复用旧收据跳过门禁（标准的假绿）。\n' +
      '修法：加进 $GateInputDirs（目录）或 $GateInputFiles（单文件）。',
  )
})

await runCases(cases)
