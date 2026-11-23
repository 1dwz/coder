// 前端 ⇄ 后端的**接口契约**门禁（无框架，node 直接跑）：
//   node frontend/gates/apiContract.test.mjs
//
// 守的是什么：前端调用的每一个 `(方法, 路径)` 都必须在后端真的注册过，且它带的每一个
// **具名查询参数**都得被后端那个 handler 的 `Query` 结构体接受。
//
// 为什么值得成一道门禁（而不是「看着代码没问题」）：
//   · 路径/方法对不上 → 运行时 404/405，界面表现是「点了没反应」或「列表永远是空的」，
//     而 `npm test` / `vite build` 都拦不住（JS 没有编译期端点检查）。
//   · 参数名对不上 → **后端静默忽略、走默认值**，200 但数据是错的。这不是假想：
//     2026-10-21 实测过同形缺陷——`refreshCommands()` 只调 `/api/commands`（不带 cwd），
//     于是工作区自己的命令永远不进候选，且没有任何提示（见 `前端静默失败与缓存毒化.md`）。
//     这类缺陷的唯一可靠防线是拿**两侧权威源**逐项比对。
//
// 判据两侧都取权威源，不抄实现：
//   前 = `frontend/src/**/*.{ts,tsx}` 里的 `/api/...` 字面量（注释已剥）+ 本次调用自己的
//        `{ method: 'X' }`（**不取固定字符窗口**：那会把下一个函数的方法算到本条头上）
//   后 = `crates/app/src/**/*.rs`（**排除 `tests.rs`**：那里的路由是测试夹具）的
//        `.route("path", get(h1).post(h2))` → `fn h(… AxumQuery<T>)` → `struct T { 字段 }`
//
// 解析器自己也要能被证伪：前两条是「自检」，第四条另有「至少校验到 N 条」的自检——
// 解析失配（改名/换写法）必须 FAIL，而不是「零次迭代 → 全部通过」。
// 这是本仓铁律：解析失配的全绿是最坏的一种绿。
//
// 排查用：`API_CONTRACT_DEBUG=mcp/servers node src/apiContract.test.mjs` 会把两侧解析结果
// 直接打出来（调解析器时先看它，别凭猜）。
import assert from 'node:assert'
import { readFileSync, readdirSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

/** 读仓库内一个文件的全文（本文件其它地方都直接用 `readFileSync(join(ROOT, …))`）。 */
function read(rel) {
  return readFileSync(path.join(ROOT, rel), 'utf8')
}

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

/// 去注释（字符串原样保留）。为什么要自己写：注释里提到的 `/api/x` 不是调用，
/// 而 2026-10-21 的探针第一版**没剥注释**，把组件注释里的 `/api/active-run`
/// 报成「后端没有这个端点」——一次纯属虚构的缺陷。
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
        if (src[j] === '\\') { j += 2; continue }
        if (src[j] === ch || src[j] === '\n') { j++; break }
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

/// 配平括号取出一段调用的参数体（多行 `.route(` 声明也必须覆盖）
function argsOf(src, openIdx) {
  let depth = 1
  let j = openIdx + 1
  while (j < src.length && depth > 0) {
    const c = src[j]
    if (c === '"') {
      j++
      while (j < src.length) {
        if (src[j] === '\\') { j += 2; continue }
        if (src[j] === '"') { j++; break }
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

/// 配平大括号取出一段 `struct X { … }` 的字段体。
/// **不能复用 `argsOf`**（那是配平圆括号的）：拿它扫 `{ … }` 会一路扫到下游某个
/// 不配对的 `)`，把后面几十行的 `use std::path::PathBuf` 之类当成字段名 —— 实测
/// allowed 集合里混进了 `PathBuf` / `StatusCode` / `crate`，断言照样"通过"，
/// 等于自己给自己发了一张通行证。
function bracesOf(src, openIdx) {
  let depth = 1
  let j = openIdx + 1
  while (j < src.length && depth > 0) {
    const c = src[j]
    if (c === '"') {
      j++
      while (j < src.length) {
        if (src[j] === '\\') { j += 2; continue }
        if (src[j] === '"') { j++; break }
        j++
      }
      continue
    }
    if (c === '{') depth++
    else if (c === '}') depth--
    j++
  }
  return src.slice(openIdx + 1, j - 1)
}
/**
 * 路径 → 段数组。`:x` 是单段参数，`*x` 是**尾段通配**（axum 语法，吸收零到多段）。
 *
 * 通配保留成独立的 `'*'` 标记，不在 `seg()` 里就拍平成 `:p`：两者的匹配语义不同
 * （`:p` 恰好一段、`'*'` 零到多段），压成同一个符号会让下面两种真实路径都被判成
 * 「不匹配」或「匹配」。
 */
const seg = (p) => p.split('?')[0].split('#')[0].split('/').filter(Boolean)
  .map((s) => (s.startsWith(':') ? ':p' : s.startsWith('*') ? '*' : s.toLowerCase()))

/**
 * 路由段与调用段是否吻合。
 *
 * # 为什么通配段必须单独判（2026-11 修掉的门禁盲区）
 *
 * axum 的通配语法是 `/*name`：`/api/runs/*rest` 同时匹配
 * `/api/runs/a/b`（两段）与 `/api/runs/a/b/c`（三段）。
 * 原判据把它当成「恰好一个参数段」，于是那条路由对任何真实路径都不命中——
 * 门禁报「后端没有承接」，而运行时 404 根本不会发生。
 *
 * 这种**误报**比漏报更危险：它会让人把自己的调用从白名单里删掉，或者干脆不接线。
 * 本轮实测就是它把一条 `GET /api/runs/:id/report`（明明有路由）报成「没有命中」。
 *
 * # 但通配**不得**承接 `/api/` 调用（否则整道门禁失去意义）
 *
 * 后端还有一条 `/*path → assets`：那是**前端静态资源的兜底**，语义上匹配一切，
 * 但它由 `RustEmbed` 应答、只吐打包进去的文件，永远不会替 `/api/...` 服务。
 * 若让它算作「有路由承接」，那 100% 的前端调用都会「通过」——门禁等于被删掉。
 *
 * 因此判据是：**前缀为 `api` 的通配 route 不作为 API 调用的承接者**。
 * 这条排除只针对通配（`/api/*` 这种写法在本仓不存在）；显式 `/api/...` 路由
 * 照常参与匹配。
 */
const segMatches = (routeSegs, segs) => {
  const head = routeSegs.length > 0 && routeSegs[routeSegs.length - 1] === '*'
    ? routeSegs.slice(0, -1)
    : routeSegs
  const wild = head.length !== routeSegs.length
  if (wild) {
    // `/*path` 是静态资源兜底：不承接任何 `/api/` 调用（见函数注释）。
    if (segs.length > 0 && segs[0] === 'api' && head.length === 0) return false
    // 通配必须**至少吃掉一段**：`/api/runs` 本身由显式路由管，
    // 让 `/*rest` 也「承接」它只会把漏报面放大（宁可严格，不可放宽）。
    if (segs.length <= head.length) return false
    return head.every((s, k) => s === ':p' || segs[k] === ':p' || s === segs[k])
  }
  if (routeSegs.length !== segs.length) return false
  return routeSegs.every((s, k) => s === ':p' || segs[k] === ':p' || s === segs[k])
}

// ---------------------------------------------------------------------------
// 后端：路由 + 每个 handler 自己的 Query 结构体字段
// ---------------------------------------------------------------------------
const RUST_FILES = walk('crates/app/src', ['.rs']).filter((f) => !/(^|\/)tests?\.rs$/.test(f))
const RUST = RUST_FILES.map((rel) => ({ rel, src: readFileSync(path.join(ROOT, rel), 'utf8') }))
const ALL_RUST = RUST.map((r) => r.src).join('\n')

/// `struct X { … }` → 字段名集合（含 serde `rename` / `alias` 的字面量）
const STRUCTS = new Map()
for (const { src } of RUST) {
  const re = /struct\s+(\w+)\s*\{/g
  let m
  while ((m = re.exec(src)) !== null) {
    const body = bracesOf(src, src.indexOf('{', m.index))
    const fields = new Set()
    for (const line of body.split('\n')) {
      const f = line.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:/)
      if (f) fields.add(f[1])
      for (const r of line.matchAll(/rename\s*=\s*"([^"]+)"/g)) fields.add(r[1])
      for (const r of line.matchAll(/alias\s*=\s*"([^"]+)"/g)) fields.add(r[1])
    }
    STRUCTS.set(m[1], fields)
  }
}

/// handler 名 → 参数表里 `AxumQuery<T>` 的 T（取最后一段）
///
/// 三个都要照顾到：
///   · 参数表要**配平括号**（`State(state)` 里就有 `)`）；
///   · 泛型实参可以是**限定路径** `AxumQuery<files::RulesQuery>`（实测 `list_tools`
///     就是这么写的，只认裸标识符会让 `/api/tools` 的参数检查整条被跳过——假护栏）；
///   · 取 `::` 最后一段才是结构体名。
function queryTypeOf(handler) {
  const at = ALL_RUST.search(new RegExp('fn\\s+' + handler + '\\s*(?:<[^>]*>)?\\s*\\('))
  if (at < 0) return null
  const open = ALL_RUST.indexOf('(', at)
  const args = argsOf(ALL_RUST, open)
  const q = args.match(/AxumQuery\s*<\s*([\w:]+)\s*>/)
  return q ? q[1].split('::').pop() : null
}

const BACKEND = []
for (const { rel, src } of RUST) {
  let from = 0
  for (;;) {
    const at = src.indexOf('.route(', from)
    if (at < 0) break
    from = at + 7
    const body = argsOf(src, at + 6)
    const pm = body.match(/^\s*"([^"]*)"/)
    if (!pm) continue
    const handlerPart = body.slice(pm[0].length)
    const methods = []
    for (const mm of handlerPart.matchAll(/\b(get|post|put|delete|patch)\s*\(\s*([\w:]+)\s*\)/g)) {
      const handler = mm[2].split('::').pop()
      const qt = queryTypeOf(handler)
      // queryNames=null ⇒ 该 handler 的 Query 类型解析不出来（不收参数、或用了内联类型）
      methods.push({ verb: mm[1], handler, queryNames: qt && STRUCTS.has(qt) ? STRUCTS.get(qt) : null })
    }
    BACKEND.push({ path: pm[1], methods, file: rel, seg: seg(pm[1]) })
  }
}

// ---------------------------------------------------------------------------
// 前端：调用 + 每个调用自己的方法/查询参数
// ---------------------------------------------------------------------------

/// 找与 `i`（`{`）配对的 `}`；被内层反引号截断时返回 -1
function braceEnd(src, i) {
  let depth = 0
  for (let j = i; j < src.length; j++) {
    if (src[j] === '{') depth++
    else if (src[j] === '}') {
      depth--
      if (depth === 0) return j
    }
  }
  return -1
}

/// 把模板字面量拆成「路径模板 + 查询参数名」。
///
/// 两种形态都要认（`api/client.ts` 里都存在）：
///   ① `/api/files?session_id=<插值>&q=<插值>` —— 键静态、值动态
///   ② `/api/sessions/<插值>/tokens` —— 路径参数 + 静态尾部
/// 判据：`${…}` 里的表达式含 `?`（三元）或括号不闭合 ⇒ 调用尾部到此为止；
/// 否则它是**路径参数**，折成 `:p`。
///
/// 三个踩过的坑（都在这里一次性踩完了，改之前先看）：
///   · 不折叠成 `:p` 时，`${encodeURIComponent(name)}` 被当成路径段 → 那 2 条 mcp/插件
///     调用被误报成「后端没有该路由」；
///   · 折叠完却仍返回原始字面量（`dynamicTail ? buf : lit`）——`buf` 才是折过的，
///     三元分支只表示「到这里为止」。写错的那一版只在**带路径参数**的调用上暴露；
///   · 内层模板带查询串时（`${cwd ? ?cwd=… : 空}`），查询名只在内层模板里，
///     必须从匹配之后紧跟的那一段取，否则那 6 条带 cwd 的调用全被跳过。
function splitCall(lit, tail) {
  let buf = ''
  let i = 0
  let dynamicTail = false
  while (i < lit.length) {
    if (lit[i] === '$' && lit[i + 1] === '{') {
      const close = braceEnd(lit, i + 1)
      const expr = close < 0 ? lit.slice(i + 2) : lit.slice(i + 2, close)
      if (close < 0 || expr.includes('?')) {
        dynamicTail = true
        break
      }
      buf += ':p'
      i = close + 1
      continue
    }
    buf += lit[i]
    i++
  }
  const raw = buf
  const qIdx = raw.indexOf('?')
  const pathPart = qIdx >= 0 ? raw.slice(0, qIdx) : raw
  const queryPart = qIdx >= 0 ? raw.slice(qIdx + 1) : ''
  const names = queryPart.split('&').map((p) => p.split('=')[0]).filter((k) => /^\w+$/.test(k))
  if (dynamicTail && tail.startsWith('?')) {
    const t2 = tail.slice(1).split('`')[0]
    for (const p of t2.split('&')) {
      const k = p.split('=')[0]
      if (/^\w+$/.test(k)) names.push(k)
    }
  }
  return { pathPart, names }
}

const FRONTEND = []
const API_LITERAL = /[`'"]([^`'"\n]*\/api\/[^`'"\n]*)[`'"]/g
// 只扫**生产**源码：测试文件里成把的 `/api/x` 字面量不是真调用（它们会让
// 「后端没有这个路由」那一条报一批假红，而那些假红会训练人忽略这条门禁）。
const PROD_FILES = walk('frontend/src', ['.ts', '.tsx']).filter(
  (p) => !/\.test\.(ts|tsx)$/.test(p) && !p.endsWith('.d.ts'),
)
for (const rel of PROD_FILES) {
  const src = stripComments(readFileSync(path.join(ROOT, rel), 'utf8'))
  let m
  while ((m = API_LITERAL.exec(src)) !== null) {
    const lit = m[1]
    if (!lit.startsWith('/api/')) continue        // 只要绝对路径（相对串不是端点）
    // method 与尾部只在本条调用自己的参数表里找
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
    const call = splitCall(lit, tail)
    //
    // 新增手段（新树）：查询参数**不再拼在路径里**，而是走 `query: { a, b: x }` 对象。
    // 旧解析器只认模板串里的 `?a=b`，于是它在新树上一条都取不到——而报错形态是
    // 「只校验到 0 条（<7）」，只有自检门槛能拦住它变假绿（这里就是被拦住的）。
    // 两种写法都要认，否则「路径写法变了 → 参数检查静默失效」。
    const names = [...call.names]
    for (const q of tail.matchAll(/query:\s*([^,}]*\{[^}]*\})/g)) {
      for (const k of q[1].matchAll(/(?:^|[{,\s])([A-Za-z_]\w*)\s*[:,]/g)) {
        // `undefined` / `null` 不是参数名（`{ cwd: opts.cwd ?? undefined, scope }` 里的那个
        // 三元子句会被上面的正则当成「键」抓进来，而它根本不会进查询串）
        if (k[1] === 'undefined' || k[1] === 'null' || k[1] === 'true' || k[1] === 'false') continue
        names.push(k[1])
      }
    }
    FRONTEND.push({
      lit, pathPart: call.pathPart, file: rel,
      seg: seg(call.pathPart), names: [...new Set(names)],
      method: (mm ? mm[1] : 'GET').toLowerCase(),
    })
  }
}

const pairKey = (x) => x.method.toUpperCase() + ' ' + x.lit
const uniquePairs = [...new Set(FRONTEND.map(pairKey))]

/// 路径段是否**同形**（用于按路径找 handler 的 Query 类型）。
///
/// 与 `segMatches` 分开：这里要的是「这两个路径是否指同一形状的路由」，
/// 问的是**参数检查该落在谁身上**。通配承接（一个路由吃多个长度）在这里没有意义
/// ——SPA 兜底 `/*path` 的 handler 不收 `Query<T>`，把它算进来只会让
/// 其它路由的参数检查错位。
const sameShape = (routeSegs, segs) =>
  routeSegs.length === segs.length &&
  routeSegs.every((s, k) => s === ':p' || segs[k] === ':p' || s === segs[k])

/// 前端调用是否有后端路由承接（`*` 尾段吸收零到多段，但见 `segMatches` 的排除）
const routeCovers = (method, segs) => BACKEND.some((r) =>
  segMatches(r.seg, segs) && r.methods.some((x) => x.verb === method))

// ---------------------------------------------------------------------------

t('自检：后端路由解析得到足量结果（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(BACKEND.length >= 60, '只解析到 ' + BACKEND.length + ' 条路由（<60）—— .route( 的写法变了，先修解析器')
  const totalMethods = BACKEND.reduce((n, r) => n + r.methods.length, 0)
  assert.ok(totalMethods >= 70, '只解析到 ' + totalMethods + ' 个方法（<70）—— 方法助手解析失配')
  const verbs = new Set(BACKEND.flatMap((r) => r.methods.map((x) => x.verb)))
  for (const v of ['get', 'post', 'put', 'delete', 'patch']) {
    assert.ok(verbs.has(v), '后端一种 ' + v + ' 都没解析到 —— 解析器漏了整类方法')
  }
  assert.ok(STRUCTS.size >= 100, '只解析到 ' + STRUCTS.size + ' 个结构体（<100）')
})

t('自检：前端调用解析得到足量结果', () => {
  assert.ok(uniquePairs.length >= 60, '只解析到 ' + uniquePairs.length + ' 个调用（<60）—— 字面量/方法解析失配')
  const withNamedQuery = FRONTEND.filter((x) => x.names.length > 0)
  assert.ok(withNamedQuery.length >= 7, '只解析到 ' + withNamedQuery.length + ' 个带具名查询参数的调用（<7）')
})

/**
 * 自检：尾段通配（`*rest`）必须能承接多段路径，且**不得**承接不相关的路径。
 *
 * 为什么要这一条：`segMatches` 是本门禁里唯一「一条后端路由对应多个前端路径长度」
 * 的判据，它的失效方向是**误报**（把有路由说成没路由）——而误报会让人去删掉
 * 自己的调用或往白名单里加条目，比漏报更难发现。
 *
 * 两个方向都钉：正例（该通的通）+ 反例（不该通的不通）。只钉正例时，
 * 把 `return true` 直接写进 `segMatches` 也能全绿。
 */
t('自检：尾段通配承接多段路径，且不放行不相关路径', () => {
  // 正例：`/api/runs/*rest` 必须承接一到多段（含带 `/report` 后缀的深路径）
  for (const p of ['runs/r1', 'runs/r1/report', 'runs/a/b/c/report']) {
    assert.ok(segMatches(['api', 'runs', '*'], seg('api/' + p)), `尾段通配必须承接 api/${p}`)
  }
  // 反例：前缀不同不得被承接
  assert.ok(!segMatches(['api', 'runs', '*'], seg('api/sessions/x')), '前缀不同不得承接')
  // 反例：`*` 至少要吃掉前缀之后的段（`/api/runs` 本身由别的路由管）
  assert.ok(!segMatches(['api', 'runs', '*'], seg('api/runs')), '通配不得承接空前缀')
  // 反例：`/*path`（静态资源兜底）**不得**承接 `/api/` 调用——否则整道门禁失去意义
  assert.ok(!segMatches(['*'], seg('api/agents')), '/*path 不得承接 /api 调用')
  assert.ok(!segMatches(['*'], seg('api/runs/a/b/report')), '/*path 不得承接深 api 路径')
  // 但它仍应承接非 api 的静态资源路径（否则是把它整个废掉，而不是排除 api）
  assert.ok(segMatches(['*'], seg('assets/index.js')), '/*path 仍须承接静态资源')
  // `:p` 是**恰好一段**，与通配的零到多段语义不同——两者不得混为一谈
  assert.ok(segMatches(['api', ':p'], seg('api/x')), ':p 应承接一段')
  assert.ok(!segMatches(['api', ':p'], seg('api/x/y')), ':p 不得承接两段')
})

t('前端调用的每个 (方法, 路径) 都有后端路由承接（否则运行时 404/405，界面「点了没反应」）', () => {
  const missing = uniquePairs.filter((k) => {
    const x = FRONTEND.find((y) => pairKey(y) === k)
    return !routeCovers(x.method, x.seg)
  })
  assert.deepEqual(missing, [], '这些调用在后端没有命中任何路由：\n' + missing.join('\n'))
})

t('前端带的每个具名查询参数都被后端 Query 结构体接受（否则后端静默忽略、走默认值）', () => {
  const checked = []
  const bad = []
  for (const x of FRONTEND) {
    if (!x.names.length) continue
    // 只认**同一方法**的 handler：同一路径的 GET 与 POST 各有自己的 Query 类型，
    // 取并集会让「A 方法的参数」给「B 方法」背书（实测把 /api/tools 的 GET 误判过一次）
    const handlers = BACKEND
      .filter((r) => sameShape(r.seg, x.seg))
      .flatMap((r) => r.methods.filter((mth) => mth.verb === x.method))
      .filter((mth) => mth.queryNames !== null)
    if (!handlers.length) continue        // 解析不出该方法的 Query 类型 → 不猜（下面自检要求别全跳）
    const allowed = new Set(handlers.flatMap((mth) => [...mth.queryNames]))
    checked.push(pairKey(x))
    const extra = x.names.filter((n) => !allowed.has(n))
    if (extra.length) {
      bad.push(pairKey(x) + '  多传 ' + extra.join('/')
        + '；后端接受 ' + ([...allowed].sort().join(',') || '（无）') + '  ← ' + x.file)
    }
  }
  // 「一条都没校验」与「全部通过」必须能区分开：解析器一旦退化成认不出 Query 类型，
  // 这条断言就会静默变成什么都不查的假护栏（本仓已多次踩到这种绿）。
  // 下限 6：能解析出参数的调用点少于此数，说明 Query 结构体解析已失联（改了写法要同步这里）。
  assert.ok(checked.length >= 6,
    '只校验到 ' + checked.length + ' 条带参数的调用（<6）—— Query 类型解析失配，这条断言已失效')
  assert.deepEqual(bad, [], '后端不认识的查询参数会被静默忽略：\n' + bad.join('\n'))
})

/*
 * 响应字段必须有人消费。
 *
 * 为什么需要这一条（2026-11-05 实测缺陷）：`api.polish` 的返回类型声明了
 * `has_context: boolean`，后端也一直诚实填它，但**没有任何组件读过**。于是
 * 「这个会话没有规则/记忆/历史，改写只基于你这句话」这个事实永远到不了用户眼前
 * ——字段在、读数对、人看不见，与「后端根本没报」对用户是一回事。
 * 上面那两条判据盖住的是「请求能不能到」，盖不住「回来的东西有没有人看」。
 *
 * 判据：对**每个**在 `client.ts` 里声明了对象返回类型的具名端点，取其中的字段名，
 * 要求它在 `frontend/src/**` 里被读过（`x.field` 或 `['field']` 形态）。
 *
 * 白名单只放**确实不需要**的字段，且每条都要写理由——扩白名单等于取消这条判据。
 */
t('client.ts 声明的响应字段必须在前端被读取（否则后端报了也白报）', () => {
  const CLIENT = read('frontend/src/api/client.ts')
  // 收集 `request<{ a: string; b: boolean }>(` 这种内联对象返回类型。
  // 只认内联形状：具名类型（`SessionRow` 等）由各自的门禁覆盖，混进来会让解析口径分叉。
  const typed = []
  const re = /request<\{([^}]*)\}>\(/g
  let m
  while ((m = re.exec(CLIENT))) {
    const fields = m[1]
      .split(/[;,]/)
      .map((s) => s.trim())
      .filter(Boolean)
      .map((s) => (s.match(/^([A-Za-z_$][\w$]*)\??/) || [])[1])
      .filter(Boolean)
    if (fields.length) typed.push(fields)
  }
  assert.ok(typed.length >= 1, '在 client.ts 里没解析到任何内联对象返回类型——正则失配')

  // 允许「报了但不必读」的字段：键是字段名，值是理由（**必须**是具体理由）。
  // 扩这个表 = 取消这条判据，所以每条都要指向具体代码或注释，不能写「暂时没用」。
  const ALLOWED = new Map([
    // `ok` 是回执通用约定项，`request()` 已在 `biz.ok === false` 里统一判过，
    // 调用方不需要再读一次。
    ['ok', 'request() 已统一处理 {ok:false}'],
    // `savePaste`：调用方用 `path` 拼插入文本、`bytes` 提示体积，`abs_path` 是同一路径的
    // 绝对形态，当前没有消费者——`pasteModel.ts` 的插入语法只认工作区相对路径。
    ['abs_path', '绝对路径形态，插入语法只用相对 path'],
    // `dirs`：`client.ts` 自己的注释写着「当前 UI 只用系统对话框」，这条端点为将来保留。
    ['parent', '目录树端点当前未被 UI 使用（client.ts 注释已说明）'],
    ['dirs', '目录树端点当前未被 UI 使用（client.ts 注释已说明）'],
    // `compactPreview`：整个函数没有生产调用方（UI 的「压缩上下文」只走 POST）。
    // 预览是后端已实现的能力，端点保留；它报的四个读数因此也无人读——已登记为死代码，
    // 真要接 UI 时把这四项从白名单删掉，门禁会提醒接线。
    ['est_tokens', 'compactPreview 无生产调用方（已登记）'],
    ['context_window', 'compactPreview 无生产调用方（已登记）'],
    ['auto_threshold_reached', 'compactPreview 无生产调用方（已登记）'],
    ['message_count', 'compactPreview 无生产调用方（已登记）'],
    // `modelCatalogReload`：调用方只关心成功/失败与缓存失效，模型**数量**是诊断信息。
    ['models', '模型数量仅作诊断，UI 用缓存条数'],
    // `rewind` 的 `deleted`：回退后界面靠重取 messages 反映结果（少了几条一目了然），
    // 条数只会多一行提示，不承载新的操作。
    ['deleted', '回退条数仅作诊断，界面用重取后的 messages 呈现'],
  ])

  const SRC = walk('frontend/src', ['.ts', '.tsx'])
    .filter((f) => !f.endsWith('.test.ts') && !f.endsWith('.test.tsx'))
    // 也排除 `api/**` 自身：字段名在**声明处**（返回类型、注释、mock 类型）总会再出现一次，
    // 不排除的话这条判据永远绿——实测反向对照（把消费分支删掉）时它就是这样假绿的。
    .filter((f) => !f.startsWith('frontend/src/api/'))
    .map((f) => read(f))
    .join('\n')

  const unread = []
  let checked = 0
  for (const fields of typed) {
    for (const f of new Set(fields)) {
      if (ALLOWED.has(f)) continue
      checked++
      // 三种读取形态：`.field`、`['field']`、解构 `{ field }`（`const { a, b } = ...`）。
      // 最后一种是常见写法，不认它会产生大量假红——而假红会让人把这条判据删掉。
      const dot = new RegExp('\\.' + f + '\\b')
      const idx = new RegExp("\\[\\s*['\"]" + f + "['\"]\\s*\\]")
      const destructure = new RegExp('[{,]\\s*' + f + '\\s*[,}]')
      if (!dot.test(SRC) && !idx.test(SRC) && !destructure.test(SRC)) unread.push(f)
    }
  }
  assert.ok(checked >= 1, '一条响应字段都没校验到——解析或作用域失配，这条判据已失效')
  assert.deepEqual(
    unread,
    [],
    '这些字段由后端返回、前端从未读取（用户界面上永远看不到那个事实；' +
      '确认确实不需要就读掉它或加进 ALLOWED 并写明理由）：' + unread.join(', '),
  )
})

if (process.env.API_CONTRACT_DEBUG) {
  const needle = process.env.API_CONTRACT_DEBUG
  console.log('\n--- 后端路由含 ' + needle + ' ---')
  for (const r of BACKEND) {
    if (!r.path.includes(needle)) continue
    console.log('  ' + r.path + '  [' + r.methods
      .map((x) => x.verb + '→' + x.handler + '(' + (x.queryNames ? [...x.queryNames].join('|') : 'null') + ')')
      .join(', ') + ']')
  }
  console.log('--- 前端调用含 ' + needle + ' ---')
  for (const x of FRONTEND) {
    if (!x.lit.includes(needle)) continue
    console.log('  ' + x.method.toUpperCase() + ' ' + x.lit
      + '  pathPart=' + x.pathPart + '  seg=' + x.seg.join('/') + '  names=' + x.names.join('/'))
  }
}


/**
 * 手写的响应类型字段，必须与后端**同一处** `json!({...})` 的键一致。
 *
 * 为什么需要（2026-11 的真实缺陷，见 `types.ts` 顶部注释）：旧 `BackgroundTask` 把四个
 * 字段名写错了（`elapsed_ms`←`duration_ms`、`log_bytes`←`stdout_bytes`、
 * `finished_at`←`ended_at`、`cwd`←后端从不发）。后果是设置页「运行」分区的耗时与输出
 * 体积**永远是空的**——而那两个读数正是判断「在干活还是卡住了」的唯一依据。
 * TypeScript 拦不住：类型是手写的，它只保证前端自己前后一致。
 *
 * 判据：对下面登记的每一对（Rust 文件里的 `json!` 体 ↔ 前端 `export type`），
 * 取「顶层键」与「顶层字段」做双向差集，任一方向有差即红。
 *
 * **边界（如实写明，不假装全覆盖）**：只覆盖后端用 `serde_json::json!({...})` 手写键的
 * 响应。用 `#[derive(Serialize)]` 结构体返回的响应不在此列——那需要读 serde 的
 * rename_all / skip_serializing_if 语义，静态判据会变成易失配的正则。这类继续靠
 * 逐个 handler 的注释指回代码。
 *
 * 反向对照（2026-11-24 实测）：把前端 `BackgroundTask` 的 `duration_ms` 改回旧的
 * `elapsed_ms` → 红并点名两个方向的具体键；还原即绿。
 */
t('手写响应类型的字段与后端 json! 键一致（字段名写错时界面静默空读数）', () => {
  /** @type {Array<[string, string, string]>} Rust 文件、锚点、前端类型名 */
  const PAIRS = [
    ['crates/app/src/tools/tasks/mod.rs', '"id": t.id,', 'BackgroundTask'],
    // `/api/sessions/:id/todos` 的响应体（`routes/runs.rs::session_todos`）。
    // 锚点用 `"run_id": row.run_id,`：同一函数上方还有一个只有 2 个键的早退分支
    // （`{"ok": true, "todos": null}`），它不是完整形状，不能拿来比对。
    ['crates/app/src/routes/runs.rs', '"run_id": row.run_id,', 'SessionTodosResponse'],
  ]

  const keysOfJsonBody = (src, anchorAt) => {
    // 从锚点回退到最近的 json!({，再括号配平地取整个对象体
    const at = src.lastIndexOf('json!({', anchorAt)
    assert.ok(at >= 0, '锚点前找不到 `json!({`，锚点写法变了')
    const open = src.indexOf('{', at)
    let depth = 0
    let j = open
    while (j < src.length) {
      const c = src[j]
      if (c === '"') {
        j++
        while (j < src.length) {
          if (src[j] === '\\') {
            j += 2
            continue
          }
          if (src[j] === '"') break
          j++
        }
      } else if (c === '{') depth++
      else if (c === '}') {
        depth--
        if (depth === 0) break
      }
      j++
    }
    const body = src.slice(open, j + 1)
    return new Set([...body.matchAll(/"([a-z_0-9]+)"\s*:/g)].map((m) => m[1]))
  }

  const bad = []
  for (const [rustRel, anchor, typeName] of PAIRS) {
    const src = readFileSync(path.join(ROOT, rustRel), 'utf8')
    const at = src.indexOf(anchor)
    assert.ok(at >= 0, `${rustRel} 里找不到锚点 ${anchor}——后端改了写法，判据已失联`)
    const beKeys = keysOfJsonBody(src, at)
    assert.ok(beKeys.size >= 5, `${rustRel} 的 json! 体只解析出 ${beKeys.size} 个键`)

    const fe = readFileSync(path.join(ROOT, 'frontend/src/api/types.ts'), 'utf8')
    const k = fe.indexOf(`export type ${typeName} = {`)
    assert.ok(k >= 0, `types.ts 里找不到 export type ${typeName}`)
    const feKeys = new Set(
      [...fe.slice(k, fe.indexOf('\n}', k)).matchAll(/^\s{2}([a-z_0-9]+)\??\s*:/gm)].map((m) => m[1]),
    )

    const onlyBe = [...beKeys].filter((x) => !feKeys.has(x))
    const onlyFe = [...feKeys].filter((x) => !beKeys.has(x))
    if (onlyBe.length || onlyFe.length) {
      bad.push(
        `${typeName}：后端有而前端没声明 → [${onlyBe.join(', ')}]；` +
          `前端声明了但后端不发 → [${onlyFe.join(', ')}]`,
      )
    }
  }
  assert.deepEqual(bad, [], '响应字段名两侧不一致（界面会静默显示空读数）：\n  ' + bad.join('\n  '))
})

await runCases(cases)
