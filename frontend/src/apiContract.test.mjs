// 前端 ⇄ 后端的**接口契约**门禁（无框架，node 直接跑）：
//   node frontend/src/apiContract.test.mjs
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
//   前 = `frontend/src/**/*.{js,jsx}` 里的 `/api/...` 字面量（注释已剥）+ 本次调用自己的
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
/// 而 2026-10-21 的探针第一版**没剥注释**，把 `App.jsx` 注释里的 `/api/active-run`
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
const seg = (p) => p.split('?')[0].split('#')[0].split('/').filter(Boolean)
  .map((s) => (s.startsWith(':') || s === '*path' || s === ':p' ? ':p' : s.toLowerCase()))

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
/// 三种形态都要认（`api.js` 里全都存在）：
///   ① `/api/files?session_id=<插值>&q=<插值>` —— 键静态、值动态
///   ② `/api/agents/<插值>/effective<插值>` —— 路径参数 + 三元拼接的尾部
///      （内层反引号会把字面量截断，必须要么折成 `:p`、要么就此收尾）
///   ③ `/api/settings<插值>` —— 整段查询是动态的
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
for (const rel of walk('frontend/src', ['.js', '.jsx'])) {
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
    FRONTEND.push({
      lit, pathPart: call.pathPart, file: rel,
      seg: seg(call.pathPart), names: call.names,
      method: (mm ? mm[1] : 'GET').toLowerCase(),
    })
  }
}

const pairKey = (x) => x.method.toUpperCase() + ' ' + x.lit
const uniquePairs = [...new Set(FRONTEND.map(pairKey))]

const sameShape = (routeSegs, segs) => routeSegs.length === segs.length &&
  routeSegs.every((s, k) => s === ':p' || segs[k] === ':p' || s === segs[k])

/// 前端调用是否有后端路由承接（参数段视为通配）
const routeCovers = (method, segs) => BACKEND.some((r) =>
  sameShape(r.seg, segs) && r.methods.some((x) => x.verb === method))

// ---------------------------------------------------------------------------

t('自检：后端路由解析得到足量结果（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(BACKEND.length >= 70, '只解析到 ' + BACKEND.length + ' 条路由（<70）—— .route( 的写法变了，先修解析器')
  const totalMethods = BACKEND.reduce((n, r) => n + r.methods.length, 0)
  assert.ok(totalMethods >= 85, '只解析到 ' + totalMethods + ' 个方法（<85）—— 方法助手解析失配')
  const verbs = new Set(BACKEND.flatMap((r) => r.methods.map((x) => x.verb)))
  for (const v of ['get', 'post', 'put', 'delete', 'patch']) {
    assert.ok(verbs.has(v), '后端一种 ' + v + ' 都没解析到 —— 解析器漏了整类方法')
  }
  assert.ok(STRUCTS.size >= 100, '只解析到 ' + STRUCTS.size + ' 个结构体（<100）')
})

t('自检：前端调用解析得到足量结果', () => {
  assert.ok(uniquePairs.length >= 60, '只解析到 ' + uniquePairs.length + ' 个调用（<60）—— 字面量/方法解析失配')
  const withNamedQuery = FRONTEND.filter((x) => x.names.length > 0)
  assert.ok(withNamedQuery.length >= 8, '只解析到 ' + withNamedQuery.length + ' 个带具名查询参数的调用（<8）')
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
  assert.ok(checked.length >= 8,
    '只校验到 ' + checked.length + ' 条带参数的调用（<8）—— Query 类型解析失配，这条断言已失效')
  assert.deepEqual(bad, [], '后端不认识的查询参数会被静默忽略：\n' + bad.join('\n'))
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

await runCases(cases)
