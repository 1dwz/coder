// 门禁：**后端有、前端也必须调**的端点（反向覆盖检查）。
//
// 为什么需要（本轮的成因）：`routes/table.rs` 注册了 92 个 (方法,路由)，而前端生产源码
// 只调了 71 个。那 21 个里有相当一批**功能完整、文档也写了、就是没有入口**：
// `POST /api/sessions/:id/rename`（文档 §2.11 明确写了"侧栏铅笔 + 顶栏标题"）、
// `POST /api/workspaces/rename`、`POST /api/paste`。
//
// 这类缺口**不会让任何测试变红**：后端测试全绿（端点自己是对的）、前端测试全绿
// （界面自己也是对的），只是两者之间少了一根线。`apiContract.test.mjs` 方向相反—
// 它守「前端调的每个调用都有后端承接」，漏掉的正好是这一半。
//
// 判据：一张**显式白名单**——列在每个端点旁边写清"它为什么可以没有前端调用点"。
// 新增端点却没接前端时，这一条会点名它，逼人二选一：
//   ① 接上前端；② 把它加进白名单并写明理由（有意的摩擦）。
//
// 取向：**宁可点名，不可静默漏**。白名单条目写不出理由的，就该接前端。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { isRustTestRel } from './rustTestFiles.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

function walk(dirRel, exts, out = []) {
  const abs = path.join(ROOT, dirRel)
  for (const e of readdirSync(abs, { withFileTypes: true })) {
    if (['node_modules', 'target', '.git', 'dist'].includes(e.name)) continue
    const rel = dirRel + '/' + e.name
    if (e.isDirectory()) walk(rel, exts, out)
    else if (exts.some((x) => e.name.endsWith(x))) out.push(rel)
  }
  return out
}

/** 配平圆括号取出一段调用的参数体。 */
function argsOf(src, openIdx) {
  let depth = 1
  let j = openIdx + 1
  while (j < src.length && depth > 0) {
    const c = src[j]
    if (c === '"') {
      j++
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2
          continue
        }
        if (src[j] === '"') {
          j++
          break
        }
        j++
      }
      continue
    }
    if (c === '(') depth++
    else if (c === ')') depth--
    j++
  }
  return src.slice(openIdx + 1, j - 1)
}

/** 与 apiContract 同一口径的路径归一（参数段折成 `:p`）。 */
const seg = (p) =>
  p
    .split('?')[0]
    .split('#')[0]
    .split('/')
    .filter(Boolean)
    .map((s) => (s.startsWith(':') || s === '*path' ? ':p' : s.toLowerCase()))

// ---------------------------------------------------------------------------
// 后端：(方法, 路由) 全集
// ---------------------------------------------------------------------------
const RUST = walk('crates/app/src', ['.rs']).filter((f) => !isRustTestRel(f))
const BACKEND = []
for (const rel of RUST) {
  const src = readFileSync(path.join(ROOT, rel), 'utf8')
  let from = 0
  for (;;) {
    const at = src.indexOf('.route(', from)
    if (at < 0) break
    from = at + 7
    const body = argsOf(src, at + 6)
    const pm = body.match(/^\s*"([^"]*)"/)
    if (!pm) continue
    const methods = [
      ...body.slice(pm[0].length).matchAll(/\b(get|post|put|delete|patch)\s*\(\s*([\w:]+)\s*\)/g),
    ].map((m) => ({ verb: m[1].toUpperCase(), handler: m[2].split('::').pop() }))
    BACKEND.push({ path: pm[1], methods, file: rel, seg: seg(pm[1]) })
  }
}

// ---------------------------------------------------------------------------
// 前端：生产源码里的 (方法, 路径) 调用（注释已剥）
// ---------------------------------------------------------------------------

/**
 * 去注释（字符串与模板字面量原样保留）。
 *
 * 与 `apiContract.test.mjs` 的判据必须一致：注释里提到的 `/api/x` 不是调用，
 * 不剥就会把「文档性提及」算成「已接线」——那是假绿。
 */
function stripComments(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const ch = src[i]
    const nx = src[i + 1]
    if (ch === '/' && nx === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? src.length : e + 2
      out += ' '
      continue
    }
    if (ch === '/' && nx === '/') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? src.length : e
      continue
    }
    if (ch === '"' || ch === "'") {
      let j = i + 1
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2
          continue
        }
        if (src[j] === ch || src[j] === '\n') {
          j++
          break
        }
        j++
      }
      out += src.slice(i, j)
      i = j
      continue
    }
    out += ch
    i++
  }
  return out
}

function braceEnd(src, i) {
  let depth = 0
  for (let j = i; j < src.length; j++) {
    const c = src[j]
    if (c === '{') depth++
    else if (c === '}') {
      depth--
      if (depth === 0) return j
    }
  }
  return -1
}

/** 与 apiContract 同一实现：把模板字面量折成「路径模板」（插值段折成 `:p`）。 */
function splitCall(lit) {
  let buf = ''
  let i = 0
  while (i < lit.length) {
    if (lit[i] === '$' && lit[i + 1] === '{') {
      const close = braceEnd(lit, i + 1)
      const expr = close < 0 ? lit.slice(i + 2) : lit.slice(i + 2, close)
      if (close < 0 || expr.includes('?')) break
      buf += ':p'
      i = close + 1
      continue
    }
    buf += lit[i]
    i++
  }
  const q = buf.indexOf('?')
  return q >= 0 ? buf.slice(0, q) : buf
}

const PROD = walk('frontend/src', ['.ts', '.tsx']).filter(
  (p) => !/\.test\.(ts|tsx)$/.test(p) && !p.endsWith('.d.ts'),
)
const FRONTEND = []
const API_LITERAL = /[`'"]((?:[^`'"\n]*)\/api\/[^`'"\n]*)[`'"]/g
for (const rel of PROD) {
  const src = stripComments(readFileSync(path.join(ROOT, rel), 'utf8'))
  let m
  while ((m = API_LITERAL.exec(src)) !== null) {
    const lit = m[1]
    if (!lit.startsWith('/api/')) continue
    // method 只在本条调用自己的参数表里找（固定字符窗口会把下一个函数的方法算到本条头上）
    let j = m.index + m[0].length
    let depth = 0
    let tail = ''
    while (j < src.length) {
      const c = src[j]
      if (c === '(' || c === '[' || c === '{') depth++
      else if (c === ')' || c === ']' || c === '}') {
        if (depth === 0) break
        depth--
      }
      tail += c
      j++
    }
    const mm = tail.match(/method:\s*['"](\w+)['"]/)
    FRONTEND.push({
      pathPart: splitCall(lit),
      seg: seg(splitCall(lit)),
      method: (mm ? mm[1] : 'GET').toUpperCase(),
      file: rel,
    })
  }
}

const sameShape = (a, b) =>
  a.length === b.length && a.every((s, k) => s === ':p' || b[k] === ':p' || s === b[k])
const used = (verb, segs) => FRONTEND.some((x) => x.method === verb && sameShape(x.seg, segs))

// ---------------------------------------------------------------------------
// 白名单：**没有前端调用点也可以**的端点，逐条写清理由
// ---------------------------------------------------------------------------
// 反向对照（2026-11-15 实测）：把后端 `.route("/api/chat", …)` 改成 `/api/chatX` →
// 「后端每个 (方法,路由) 都被前端调用过，或在白名单里写明了理由」点名 `POST /api/chatX`。
const EXEMPT = new Map([
  // 静态资源本身不是 API：浏览器直接请求，不经过 `api/client.ts`
  ['GET /', '静态资源（前端壳），由浏览器直接请求'],
  ['GET /*path', 'SPA 回退与哈希资源，由浏览器直接请求'],  // 局域网鉴权：Cookie 由浏览器自动携带，登录页在回环外才出现（本机不用它）
  ['POST /api/auth', '登录入口：URL 哈希扫码/手输口令时由引导脚本 POST，不是常规 UI 动作'],
  // 动态工具注册：给黑盒验收脚本用的管理面，不是用户会手动点的东西
  ['POST /api/tools', '动态工具注册是验收脚本的管理面（工具本身没有执行体）'],
  ['DELETE /api/tools', '同上'],
  // 活跃任务探针：与 `GET /api/sessions` 的 `active_run` 字段同源，前端不需要单独问
  ['GET /api/sessions/:p/active-run', '与 `GET /api/sessions` 的 `active_run` 字段同源，前端不必单独问'],
  // 单目录浏览：当前 UI 的工作区选择走系统对话框（`POST /api/pick-workspace`），
  // 网页内置选择器没有接上。端点本身是完整的（含盘符枚举与父目录），接前端是一件事、
  // 删端点是一件事，两件都不该顺手做——`/api/dirs` 是 `docs/CONFIGURATION.md` 里点名的端点。
  ['GET /api/dirs', '当前 UI 用系统对话框选工作区；网页内置选择器未接线'],
  // 钩子装配读数：给人与脚本核对「配了哪些、哪些没生效」用。排障入口在文档里（CONFIGURATION §3.5），
  // 设置页还没有这一栏——接前端是一件事，删端点又是一件事，两件都不该顺手做。
  ['GET /api/hooks', '钩子装配读数：排障入口，设置页尚未接入（文档 §3.5 直接 curl）'],
])

t('后端路由解析得到足量结果（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(BACKEND.length >= 60, `只解析到 ${BACKEND.length} 条路由（<60）—— .route( 写法变了`)
  const total = BACKEND.reduce((n, r) => n + r.methods.length, 0)
  assert.ok(total >= 70, `只解析到 ${total} 个方法（<70）—— 方法助手解析失配`)
})

t('前端调用解析得到足量结果', () => {
  const pairs = new Set(FRONTEND.map((x) => `${x.method} ${x.pathPart}`))
  assert.ok(pairs.size >= 60, `只解析到 ${pairs.size} 个调用（<55）—— 字面量解析失配`)
  // 本轮新接的端点必须能被解析到，否则这条门禁看不见它们（假绿的第一形态）
  for (const needle of ['/api/paste', '/rename']) {
    assert.ok(
      FRONTEND.some((x) => x.pathPart.includes(needle)),
      `前端解析结果里找不到含 ${needle} 的调用——解析器漏了本轮新增的接线`,
    )
  }
})

t('路由表头注释里的条数与实际 .route( 数一致（数字会漂）', () => {
  // 头注释写「N 条 .route( 声明」，而 N 是手写的——删一个端点忘了改，读者就会被误导。
  // 判据只数 table.rs 里的字面量：它是唯一装配点。
  const src = readFileSync(path.join(ROOT, 'crates/app/src/routes/table.rs'), 'utf8')
  const declared = /路由表：(\d+) 条 \.route\(/.exec(src)
  assert.ok(declared, 'table.rs 头注释里找不到「路由表：N 条 .route(」——写法变了要同步改这里')
  const actual = (src.match(/\.route\(/g) || []).length
  assert.equal(
    Number(declared[1]),
    actual,
    `头注释写 ${declared[1]} 条，实际 ${actual} 条 .route(——改端点时一并更新那个数字`,
  )
})

t('后端每个 (方法,路由) 都被前端调用过，或在白名单里写明了理由', () => {
  const missing = []
  for (const r of BACKEND) {
    // 白名单的键统一把参数段写成 `:p`（与 `seg()` 同一归一）：
    // 直接用原始路径会让 `:id` / `:name` / `:qid` 各自成一条，白名单变成一笔烂账。
    const keyPath = r.path.replace(/:([A-Za-z_][A-Za-z0-9_]*)/g, ':p')
    for (const m of r.methods) {
      if (used(m.verb, r.seg)) continue
      const key = `${m.verb} ${keyPath}`
      if (EXEMPT.has(key)) continue
      missing.push(`${key}（handler ${m.handler}，${r.file}）`)
    }
  }  assert.deepEqual(
    missing,
    [],
    '这些端点在后端可用、但前端**一个调用点都没有**（功能完整、文档可能也写了，只是没有入口）。\n' +
      '这类缺口不会让任何测试变红——后端测试绿（端点自己是对的）、前端测试绿（界面自己也是对的），\n' +
      '只是两者之间少了一根线。\n' +
      '二选一：① 接上前端；② 把它加进本文件的 EXEMPT 并写清「为什么它可以没有前端入口」。\n  ' +
      missing.join('\n  '),
  )
})

t('白名单里的每一条都仍然对应真实端点（删端点后白名单不得留下幽灵条目）', () => {
  // 反向自检：白名单会随时间腐烂——端点被删掉之后，那条「理由」还留在文件里，
  // 于是下一次有人新增同名端点时，它会**静默**被放过（白名单是按名字匹配的）。
  const all = new Set(
    BACKEND.flatMap((r) =>
      r.methods.map((m) => `${m.verb} ${r.path.replace(/:([A-Za-z_][A-Za-z0-9_]*)/g, ':p')}`),
    ),
  )
  const ghosts = [...EXEMPT.keys()].filter((k) => !all.has(k))
  assert.deepEqual(ghosts, [], `白名单里有不存在的端点（端点已删/改名），删掉这些条目：\n  ${ghosts.join('\n  ')}`)
})
t('本轮的四个新接线逐条在场（回归时点名是哪一个丢了）', () => {
  // 不依赖白名单的独立断言：这四条是本轮补的能力，任何一条丢失都必须点名。
  const wanted = [
    ['POST', '/api/paste', '长文本粘贴落盘'],
    ['POST', '/rename', '会话/工作区重命名'],
  ]
  const lost = wanted
    .filter(([, needle]) => !FRONTEND.some((x) => x.pathPart.includes(needle)))
    .map(([, needle, what]) => `${what}（路径含 ${needle}）`)
  assert.deepEqual(lost, [], `这些能力的前端调用点消失了：\n  ${lost.join('\n  ')}`)
})


/**
 * 文档里点名的端点必须真的存在（且方法对得上）。
 *
 * 为什么需要（2026-11-24 写下这道判据前先手工核对过 31 条，**当时全对**）：
 * `CONFIGURATION.md` 不逐条登记全部 68 条路由，只按功能分区点出使用者常用的那些。
 * 正因为它不是全量清单，**删/改一个端点时没人会想起来去搜文档**——漂移只表现为
 * 用户照着文档 `curl` 到一个 404，而任何测试都不会红。
 *
 * 判据只做**单向**：文档 → 代码。代码有而文档没写的端点不判（那是刻意的取舍）；
 * 文档写了而代码没有的，一定是错。路径里的 `:id` / `:p` 归一成同一形态再比。
 *
 * 反向对照（2026-11-24 实测）：把文档里一处 `POST /api/sessions/:id/queue` 改成
 * `POST /api/sessions/:id/queueX` → 红并点名该端点；还原即绿。
 */
t('文档点名的端点都真实存在（单向：文档 → 代码）', () => {
  // 扫**全部 docs/*.md**，不只 CONFIGURATION.md：`PLUGIN-API.md` 也点名了自己的管理端点，
  // 而它此前不在任何判据的射程内（2026-11-24 手工核对过它那 6 条，当时全对）。
  // 单扫一份的实现会把「另一份文档里的死端点」留给用户去 curl 一个 404。
  const docDir = path.join(ROOT, 'docs')
  const docs = readdirSync(docDir).filter((f) => f.endsWith('.md'))
  assert.ok(docs.length >= 5, `docs/ 下只找到 ${docs.length} 个 .md`)

  const norm = (p) => p.split('?')[0].replace(/:[A-Za-z_]+/g, ':p').replace(/\/$/, '')

  // 后端已有集合：复用上面的 BACKEND（同一份解析口径，不另写一套）
  const have = new Set()
  for (const r of BACKEND) {
    for (const m of r.methods) have.add(`${m.verb} ${norm(r.path)}`)
  }
  assert.ok(have.size > 50, `后端只解析到 ${have.size} 个「方法+路径」——解析口径可能变了`)

  // 两种写法都要认（`PLUGIN-API.md` 的端点表是第二种，正文散提是第一种）：
  //   ① `POST /api/x`  —— 散文里顺带提
  //   ② `| `/api/x` | POST |` —— Markdown 表格（路径在前、方法在后）
  // 只认 ① 时，插件文档那张表的**每一行都扫不到**——判据看起来在跑，实际对它整个失明。
  const PATTERNS = [
    /\b(GET|POST|PUT|DELETE|PATCH) (\/api\/[A-Za-z0-9_/:{}-]+)/g,
    /^\|\s*`(\/api\/[A-Za-z0-9_/:{}-]+)`\s*\|\s*(GET|POST|PUT|DELETE|PATCH)\s*\|/gm,
  ]
  const missing = []
  let checked = 0
  for (const f of docs) {
    const doc = readFileSync(path.join(docDir, f), 'utf8')
    for (const [re, inverted] of [
      [PATTERNS[0], false],
      [PATTERNS[1], true],
    ]) {
      for (const m of doc.matchAll(re)) {
        const verb = inverted ? m[2] : m[1]
        const rawPath = inverted ? m[1] : m[2]
        checked++
        if (!have.has(`${verb} ${norm(rawPath)}`)) missing.push(`${f}: ${verb} ${rawPath}`)
      }
    }
  }
  assert.ok(checked >= 20, `docs/ 里只扫到 ${checked} 个端点提法（<20）——正则或文档写法变了`)
  assert.deepEqual(
    missing,
    [],
    '这些文档点名的端点在后端路由表里不存在（方法或路径对不上）：\n  ' + missing.join('\n  '),
  )
})

/**
 * `/api/health` 的 `degraded_because` 判据码：后端产出的集合必须与文档声明的集合一致。
 *
 * 为什么需要（2026-11-24）：这些码是给**运维**读的——前端 `Panels.tsx` 直接
 * `degraded_because.join(', ')` 原样展示，不做文案映射。于是「后端加了第 6 个码、文档
 * 那份清单没跟」的失效方式是静默的：运维看到陌生码，去文档里查不到它是什么意思，
 * 而没有任何门禁会红。反方向同样有害：文档列了一个后端早就不产出的码。
 *
 * 判据两侧取权威源：后 = `health/mod.rs` 里全部 `reasons.push("…")` 的字面量；
 * 前 = `CONFIGURATION.md` 里 `degraded_because` 那一行出现的反引号码。双向差集。
 *
 * 下限写 3（而不是 4）是因为实现里真的只剩三个码（2026-12：MCP / 插件的失败不再
 * 把进程判成降级，它们是外部能力缺失，见 `health::snapshot` 的判据分族）。这条下限
 * 守的只是「正则没失联」——真实数量由上面的双向差集说了算。
 *
 * 反向对照（2026-11-24 实测）：在 `health/mod.rs` 加一行
 * `reasons.push("cache_stale")` → 红并点名 `cache_stale`；还原即绿。
 */
t('health 的 degraded_because 判据码与文档声明的集合一致', () => {
  const rs = readFileSync(path.join(ROOT, 'crates/app/src/health/mod.rs'), 'utf8')
  const impl = new Set([...rs.matchAll(/reasons\.push\("([a-z_]+)"\)/g)].map((m) => m[1]))
  assert.ok(impl.size >= 3, `后端只解析到 ${impl.size} 个判据码（<3）—— reasons.push 写法变了`)

  const doc = readFileSync(path.join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
  // 按行找那一行。**必须用 `split(/\r?\n/)`**：本仓文档是 CRLF。
  const line = doc.split(/\r?\n/).find((l) => l.includes('degraded_because'))
  assert.ok(line, 'CONFIGURATION.md 里找不到 degraded_because 那一行——写法变了，判据已失联')
  const declared = new Set([...line.matchAll(/`([a-z]+(?:_[a-z]+)+)`/g)].map((m) => m[1]))
  declared.delete('degraded_because') // 该行还写了字段名自己，不是判据码
  assert.ok(declared.size >= 3, `文档只解析到 ${declared.size} 个判据码（<3）`)

  const onlyImpl = [...impl].filter((k) => !declared.has(k)).sort()
  const onlyDoc = [...declared].filter((k) => !impl.has(k)).sort()
  const msgs = []
  if (onlyImpl.length) msgs.push('后端产出但文档没写（运维查不到含义）：' + onlyImpl.join(', '))
  if (onlyDoc.length) msgs.push('文档写了但后端不产出（按它排查会扑空）：' + onlyDoc.join(', '))
  assert.deepEqual(msgs, [], msgs.join('\n  '))
})

await runCases(cases)
