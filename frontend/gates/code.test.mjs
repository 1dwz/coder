/**
 * 门禁：代码卫生。判据都是"改了会留下长期成本"的形态，不查风格。
 *
 * ① 单文件 ≤ 700 行：超过就该按关心点拆（本仓曾出现过 1400 行的单文件，改一处要读全文）；
 * ② 依赖方向：`api/**` / `text/**` 是纯层（不出网到 react，不认识组件），
 *    `state/**` 不认识组件，`components/**` 只吃 props；
 *    `features/**` 可以向下用这些层，反向依赖由本条拦住；
 * ③ 不留 `console.log`：调试输出会进生产包，且会与真正的错误日志混在一起；
 * ④ 不使用 `any`：`strict` 打开后 `any` 是唯一的逃生口，一处出现整条链路失去类型保护；
 * ⑤ 状态提示必须走 UI（`alert` 只在两处明确的人机确认里允许）。
 */
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')
const MAX_LINES = 700

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) walk(p, out)
    else if (/\.(tsx?|css)$/.test(name)) out.push(p)
  }
  return out
}

const files = walk(SRC)
const rel = (f) => relative(join(ROOT, 'src'), f).replace(/\\/g, '/')
const read = (f) => readFileSync(f, 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫描面足够大', () => {
  assert.ok(files.length >= 12, `只扫到 ${files.length} 个文件`)
})

t(`① 单文件 ≤ ${MAX_LINES} 行`, () => {
  const bad = files
    .map((f) => ({ f: rel(f), n: read(f).split('\n').length }))
    .filter((x) => x.n > MAX_LINES)
    .map((x) => `${x.f}: ${x.n} 行`)
  assert.deepEqual(bad, [], `这些文件太长，按关心点拆开：\n  ${bad.join('\n  ')}`)
})

t('② 依赖方向：api/text 纯、state 不认识组件、components 只吃 props', () => {
  const bad = []
  const hits = (i, dirs) => new RegExp(`(^|/)(${dirs.join('|')})/`).test(i)
  for (const f of files.filter((x) => x.endsWith('.ts') || x.endsWith('.tsx'))) {
    const name = rel(f)
    const imports = [...read(f).matchAll(/from\s+'([^']+)'/g)].map((m) => m[1])
    const reject = (why, pred) => {
      for (const i of imports) if (pred(i)) bad.push(`${name} → ${i}（${why}）`)
    }
    if (name.startsWith('api/') || name.startsWith('text/')) {
      reject('出网 / 纯文本层不 import react', (i) => i === 'react' || i.startsWith('react-dom'))
      reject('数据层不认识组件', (i) => hits(i, ['state', 'features', 'components', 'app']))
    }
    if (name.startsWith('state/')) {
      reject('状态层不认识组件', (i) => hits(i, ['features', 'components', 'app']))
    }
    if (name.startsWith('components/')) {
      reject('纯控件只吃 props', (i) => hits(i, ['api', 'state', 'features', 'app']))
    }
  }
  assert.deepEqual(bad, [], `依赖方向被打破：\n  ${bad.join('\n  ')}`)
})

t('③ 生产代码里没有 console.log', () => {
  const bad = files
    .filter((f) => !f.includes('gates'))
    .filter((f) => /\bconsole\.log\(/.test(read(f)))
    .map(rel)
  assert.deepEqual(bad, [], `这些文件里有调试输出：\n  ${bad.join('\n  ')}`)
})

t('④ 没有 any', () => {
  const bad = []
  for (const f of files.filter((x) => x.endsWith('.ts') || x.endsWith('.tsx'))) {
    const text = read(f)
    for (const m of text.matchAll(/:\s*any\b|<any>|as any\b/g)) {
      bad.push(`${rel(f)}: ${m[0]}`)
    }
  }
  assert.deepEqual(bad, [], `出现了 any：\n  ${bad.join('\n  ')}`)
})

t('⑤ window.alert 只允许出现在明确的两处交互（编辑消息 / 提交回答失败）', () => {
  const uses = []
  for (const f of files) {
    const text = read(f)
    const n = (text.match(/\bwindow\.alert\(/g) ?? []).length
    if (n > 0) uses.push(`${rel(f)}: ${n}`)
  }
  assert.ok(uses.length <= 2, `window.alert 用得太多了（应改成行内提示）：\n  ${uses.join('\n  ')}`)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`code: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`code: 全部 ${cases.length} 个用例通过（${files.length} 个文件）`)
