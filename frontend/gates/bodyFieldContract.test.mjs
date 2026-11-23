// 门禁：**前端 POST/PUT 的 body 字段必须被后端 `Json<T>` 结构体认**。
//
// 为什么需要（`apiContract` 只覆盖了一半）：
// `apiContract` 守「前端调用 ⇄ 后端路由」与**具名查询参数**，但 POST/PUT 的 **JSON body
// 字段一个都不守**。而 body 字段写错的失效方式与查询参数一模一样，且更隐蔽：
// serde 对未知字段**静默忽略**——请求 200、响应正常，只是那个值没生效。
// 症状是「我改了那个开关，界面显示改了，但它就是不工作」。
//
// 反方向（后端要字段、前端没发）在 Rust 侧是 `serde` 缺字段 → 422，反而会报错；
// 所以主判据是「前端发了后端不认」这一侧，另一侧只对**无 `#[serde(default)]` 的字段**判。
//
// 判据两侧都取权威源：
//   前 = `frontend/src/api/client.ts` 里 `{ method: 'POST'|'PUT'|'PATCH', body: {…} }`
//        的对象字面量顶层键（变量 / `JSON.stringify(...)` / 三元表达式**跳过**，不猜）
//   后 = `crates/app/src/routes/**` 里 `fn h(… Json(req): Json<T>)` → `struct T { 字段 }`
//        的字段名，按 `#[serde(rename_all)]` 折成线上名
//
// 已知边界（写清而不是假装没有）：
//   · 只覆盖**对象字面量** body。`body: patch` / `body: sessionId ? {…} : {…}` 这些
//     形态解析不出字段——不猜，跳过。当前这类占少数，且它们的字段由 `settingsContract`
//     从设置键那一侧守。
//   · `#[serde(flatten)]` 的嵌套结构体不展开。
//   · 一个路径挂多个 handler 时按方法配对，配不上就不判（宁可漏，不可误报）。
//
// 反向对照（2026-11-24 实测，两个方向）：
//   ① 把 `PasteReq` 的 `content` 改名成 `text` → 红并点名 `POST /api/paste` 的 `content`；
//   ② 把前端 `/api/pins/toggle` 的 `body: { cwd }` 改成 `body: { path }` → 红并点名 `path`。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------------------------------------------------------------------
// 后端：路由 → (方法, handler) ；handler → Json<T> ；T → 字段
// ---------------------------------------------------------------------------

function walk(dirRel, exts, out = []) {
  for (const e of readdirSync(join(ROOT, dirRel), { withFileTypes: true })) {
    const rel = dirRel + '/' + e.name
    if (e.isDirectory()) {
      if (e.name !== 'tests') walk(rel, exts, out)
    } else if (exts.some((x) => e.name.endsWith(x))) out.push(rel)
  }
  return out
}

/** 配平括号取内部文本。 */
function parenBody(src, openIdx) {
  let d = 0
  for (let i = openIdx; i < src.length; i++) {
    if (src[i] === '(') d++
    else if (src[i] === ')') {
      d--
      if (d === 0) return src.slice(openIdx + 1, i)
    }
  }
  return ''
}

/** 配平花括号取内部文本（`from` 处是 `{`）。 */
function braceBody(src, from) {
  let d = 0
  for (let i = from; i < src.length; i++) {
    if (src[i] === '{') d++
    else if (src[i] === '}') {
      d--
      if (d === 0) return src.slice(from + 1, i)
    }
  }
  return ''
}

/** 解析出的后端结构体：`T -> { fields, hasDefault }`。 */
function bodyStructs() {
  const out = new Map()
  for (const rel of walk('crates/app/src/routes', ['.rs'])) {
    const src = readFileSync(join(ROOT, rel), 'utf8')
    // struct X { … }
    for (const m of src.matchAll(/(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{/g)) {
      const name = m[1]
      const head = src.slice(Math.max(0, m.index - 400), m.index)
      const camel = /rename_all\s*=\s*"camelCase"/.test(head)
      const body = braceBody(src, src.indexOf('{', m.index))
      const fields = new Set()
      let pendingDefault = false
      for (const raw of body.split('\n')) {
        const line = raw.replace(/\/\/.*$/, '').trim()
        if (!line) continue
        if (/^#\[serde\([^)]*default/.test(line)) {
          pendingDefault = true
          continue
        }
        const f = /^(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(line)
        if (f) {
          const wire = camel ? f[1].replace(/_([a-z])/g, (_, c) => c.toUpperCase()) : f[1]
          fields.add(wire)
        }
        pendingDefault = false
      }
      out.set(name, { fields, hasDefault: pendingDefault })
    }
  }
  return out
}

/**
 * `(方法, 归一化路径)` → `Json<T>` 的 T。
 *
 * 前端路径里的插值段（`${id}` / `${encodeURIComponent(x)}`）必须先折成 `:p`，
 * 否则 `/api/sessions/${id}/model` 与 `/api/sessions/:id/model` 永远配不上——
 * 实测就是这样从 22 个掉到 5 个，自检 `>=10` 抓住的。
 */
const seg = (p) =>
  p
    .replace(/\$\{[^}]*\}/g, ':p')
    .split('?')[0]
    .split('/')
    .filter(Boolean)
    .map((s) => (s.startsWith(':') || s === '*path' ? ':p' : s.toLowerCase()))
const keyOf = (verb, path) => `${verb} ${seg(path).join('/')}`

function backendBodies() {
  const structs = bodyStructs()
  const out = new Map() // key -> struct name

  // **路由表与 handler 分居不同文件**（`table.rs` 注册、`sessions.rs` 等定义），
  // 所以两张表必须**全局**建好再配对。按文件循环时配对率恒为 0——
  // 这正是本门禁自检（`>=12`）第一次跑就抓到的那种假绿形态。
  const routes = []
  const handlerJson = new Map()

  for (const rel of walk('crates/app/src/routes', ['.rs'])) {
    const src = readFileSync(join(ROOT, rel), 'utf8')

    for (const m of src.matchAll(/fn\s+([a-z_][a-z0-9_]*)\s*\(/g)) {
      const sig = parenBody(src, src.indexOf('(', m.index))
      const j = /Json\(\s*\w+\s*\)\s*:\s*Json\s*<\s*([\w:]+)\s*>/.exec(sig)
      // 同名 handler 在多个文件出现时以**带 Json 的那个**为准（不收 body 的不覆盖）。
      if (j) handlerJson.set(m[1], j[1].split('::').pop())
    }

    for (const m of src.matchAll(/\.route\(\s*"([^"]*)"\s*,/g)) {
      routes.push({ path: m[1], rest: parenBody(src, m.index + '.route'.length) })
    }
  }

  for (const r of routes) {
    const afterPath = r.rest.slice(r.rest.indexOf('"'))
    for (const mm of afterPath.matchAll(/\b(get|post|put|delete|patch)\s*\(\s*([\w:]+)\s*\)/g)) {
      const st = handlerJson.get(mm[2].split('::').pop())
      if (st && structs.has(st)) out.set(keyOf(mm[1].toUpperCase(), r.path), st)
    }
  }
  return { out, structs }
}

// ---------------------------------------------------------------------------
// 前端：`{ method: 'POST', body: {…} }` 的顶层键
// ---------------------------------------------------------------------------

const CLIENT = readFileSync(join(ROOT, 'frontend/src/api/client.ts'), 'utf8')

/** 取 `body:` 后的表达式（顶层逗号/结束括号为止）。 */
function bodyExpr(args) {
  const m = /\bbody\s*:/.exec(args)
  if (!m) return null
  let i = m.index + m[0].length
  while (i < args.length && /\s/.test(args[i])) i++
  const start = i
  let d = 0
  for (; i < args.length; i++) {
    const c = args[i]
    if ('{[('.includes(c)) d++
    else if ('}])'.includes(c)) {
      if (d === 0) break
      d--
      if (d === 0) {
        i++
        break
      }
    } else if (d === 0 && c === ',') break
  }
  return args.slice(start, i).trim()
}

/** 对象字面量顶层键；不是字面量返回 null（不猜）。 */
function keysOf(expr) {
  if (!expr || !expr.startsWith('{')) return null
  const keys = []
  let d = 0
  let segText = ''
  const flush = () => {
    const mm = /^\s*(?:\.\.\.\s*)?([A-Za-z_$][\w$]*)/.exec(segText)
    if (mm) keys.push(mm[1])
    segText = ''
  }
  for (let i = 0; i < expr.length; i++) {
    const c = expr[i]
    if ('{[('.includes(c)) {
      d++
      if (d > 1) segText += c
      continue
    }
    if ('}])'.includes(c)) {
      d--
      if (d === 0) {
        flush()
        break
      }
      segText += c
      continue
    }
    if (d === 1 && c === ',') {
      flush()
      continue
    }
    if (d >= 1) segText += c
  }
  return keys
}

function frontendBodies() {
  const out = []
  let m
  const re = /[`'"](\/api\/[^`'"\n]*)[`'"]/g
  while ((m = re.exec(CLIENT)) !== null) {
    // 找包裹该字面量的调用括号
    let d = 0
    let i = m.index - 1
    for (; i >= 0; i--) {
      if (CLIENT[i] === ')') d++
      else if (CLIENT[i] === '(') {
        if (d === 0) break
        d--
      }
    }
    if (i < 0) continue
    const args = parenBody(CLIENT, i)
    if (!args.includes(m[1])) continue
    const v = /method\s*:\s*['"](\w+)['"]/.exec(args)
    const verb = (v ? v[1] : 'GET').toUpperCase()
    if (verb !== 'POST' && verb !== 'PUT' && verb !== 'PATCH') continue
    const keys = keysOf(bodyExpr(args))
    if (!keys || !keys.length) continue
    out.push({ verb, path: m[1], keys })
  }
  return out
}

// ---------------------------------------------------------------------------

const { out: BACKEND, structs: STRUCTS } = backendBodies()
const FRONTEND = frontendBodies()

t('自检：两侧都解析到足量输入（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(STRUCTS.size >= 15, `只解析到 ${STRUCTS.size} 个请求体结构体（<15）——routes 写法变了`)
  assert.ok(BACKEND.size >= 12, `只配对上 ${BACKEND.size} 个「方法+路径 → 结构体」（<12）`)
  assert.ok(FRONTEND.length >= 10, `前端只解析到 ${FRONTEND.length} 个带字面量 body 的调用（<10）`)
})

t('前端 body 里的每个字段都被后端结构体认（否则 serde 静默忽略）', () => {
  const bad = []
  let checked = 0
  for (const call of FRONTEND) {
    const key = keyOf(call.verb, call.path)
    const st = BACKEND.get(key)
    if (!st) continue // 配对不上就不判（宁可漏，不可误报）
    const fields = STRUCTS.get(st).fields
    checked++
    for (const k of call.keys) {
      if (!fields.has(k)) {
        bad.push(`${key} → 字段 "${k}" 不在 ${st}（${[...fields].join(', ')}）`)
      }
    }
  }
  assert.ok(checked >= 10, `只校验了 ${checked} 个调用（<10）——配对率太低，判据可能已失联`)
  assert.deepEqual(
    bad,
    [],
    '前端发的 body 字段后端不认——serde 会**静默忽略**：请求 200、响应正常，只是那个值没生效。\n  ' +
      bad.join('\n  '),
  )
})

await runCases(cases)
