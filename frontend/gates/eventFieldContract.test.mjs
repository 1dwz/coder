// 门禁：**`ChatEvent` 的两份手写镜像必须字段一致**（Rust `event.rs` ⇄ TS `api/types.ts`）。
//
// 为什么需要（`chatEventCoverage` 只守了「每个类型都有 case」，不守字段）：
// 事件类型在两侧各手写一遍——Rust 侧是 `#[derive(Serialize)]` 的枚举，TS 侧是一个
// 可辨识联合。`serde` 只序列化，没有对方的结构可校验；TS 的联合也只是**声明**，
// 不会去核对后端真的发了什么。
//
// 于是字段名漂移是两侧都能编译通过的：
//   · `event.rs` 把 `dropped_count` 改名 `dropped` → Rust 编译通过、后端照发新名字，
//     而前端 `compactModel.ts` 读 `r.dropped_count` 恒为 `undefined`；
//   · 反方向：TS 声明了后端根本没发的字段，读它同样是恒 `undefined`。
// 两种的症状一样——**那个值永远不显示，且没有任何报错**。
//
// 判据：两侧的 `ChatEvent` 字段名集合**双向差集**必须为空。`type` 是
// `#[serde(tag)]` 注入的判别字段，两边都有，一起比。
//
// 为什么不用「前端所有 `e.<field>` 读取」当判据（第一个版本的错误）：
// 事件字段不只在 `reduce.ts` 里读——`compacted` 的 `dropped_count` 由
// `composer/compactModel.ts` 从 HTTP 响应读，而 `reduce.ts` 只做 `refreshMessages++`。
// 按「谁读了这个标识符」判，会把「改错了 `event.rs`」判成绿（实测踩到：把
// `Compacted.dropped_count` 改名后门禁仍然全绿）。**判据要对着镜像本身，不是对着消费者。**
//
// 反向对照（2026-11-24 实测，两个方向）：
//   ① `event.rs` 的 `Compacted.dropped_count` → `dropped` → 红并点名 dropped_count；
//   ② `types.ts` 的 `retry.delay_ms` → `delayMs` → 红并点名
//      「Rust 发了但 TS 没声明：delay_ms」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

const cases = []
const t = (name, fn) => cases.push([name, fn])

const EVENT_RS = readFileSync(join(ROOT, 'crates/app/src/event.rs'), 'utf8')
const TYPES_TS = readFileSync(join(ROOT, 'frontend/src/api/types.ts'), 'utf8')

/** 配平 `{` 后的内容（`from` 处是 `{`）。 */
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

/** Rust 侧：`ChatEvent` 的字段全集（含 `type`）。 */
function rustFields() {
  const at = EVENT_RS.indexOf('pub enum ChatEvent')
  assert.ok(at > 0, 'event.rs 里找不到 `pub enum ChatEvent`——改名后判据已失联')
  const body = braceBody(EVENT_RS, EVENT_RS.indexOf('{', at))
  const fields = new Set(['type'])
  let depth = 0
  for (const raw of body.split('\n')) {
    const l = raw.replace(/\/\/.*$/, '').trim()
    if (depth === 1) {
      const f = /^(?:pub\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(l)
      if (f) fields.add(f[1])
    }
    for (const c of l) {
      if (c === '{') depth++
      else if (c === '}') depth--
    }
  }
  assert.ok(fields.size >= 15, `Rust 侧只解析到 ${fields.size} 个字段（<15）——枚举写法变了`)
  return fields
}

/** TS 侧：`types.ts` 里 `ChatEvent` 联合体各成员的字段全集（含 `type`）。 */
function tsFields() {
  const at = TYPES_TS.search(/(?:export\s+)?type\s+ChatEvent\s*=/)
  assert.ok(at > 0, 'types.ts 里找不到 `type ChatEvent =`——改名后判据已失联')
  // 联合体的范围：从 `export type ChatEvent =` 起，逐行走到**第一个顶格且不以 `|` 开头**
  // 的非空行（那才是下一个顶层声明）。
  //
  // 不能按 `\n/**` 截：本文件的联合体成员之间就夹着 `/** … */` 文档注释，
  // 那样会在第一个成员前就截断，解析出的字段集少一大半（实测：8 个字段被判成「TS 没声明」）。
  const lines = TYPES_TS.slice(at).split('\n')
  let endLine = lines.length
  for (let i = 1; i < lines.length; i++) {
    const l = lines[i]
    if (!l.trim()) continue
    if (/^\|/.test(l)) continue
    if (/^\s/.test(l)) continue // 成员体内的缩进行
    endLine = i
    break
  }
  const region = lines.slice(0, endLine).join('\n')

  const fields = new Set()
  // 形态一：`{ type: 'x'; a: number; b?: string }` / `{ type: 'x'; ... }` —— 单行或跨行
  // 形态二：`| { type: 'retry' … }` 的跨行成员
  // 统一做法：把 region 里**每个** `{ … }` 块配平后取顶层字段。
  for (let i = 0; i < region.length; i++) {
    if (region[i] !== '{') continue
    const body = braceBody(region, i)

    // 单行成员写作 `{ type: 'compacted'; dropped_count: number; … }`——
    // **必须按 `;` 也切**。只按换行切时每行只取第一个字段，那一整行里的
    // `dropped_count` / `tokens_before` / `tokens_after` / `summary_id` 全被漏掉
    // （实测：8 个字段被误报成「TS 没声明」）。
    // 同时要把嵌套的 `{ … }` / 泛型尖括号里的内容排除掉，否则内层字段会漏到顶层。
    let depth = 0
    let seg = ''
    const flush = () => {
      const l = seg.trim()
      if (depth === 0) {
        const m = /^([a-z_][a-z0-9_]*)\??\s*:/.exec(l)
        if (m) fields.add(m[1])
      }
      seg = ''
    }
    for (const c of body) {
      if (c === '{' || c === '[' || c === '(' || c === '<') depth++
      else if (c === '}' || c === ']' || c === ')' || c === '>') depth--
      if (depth === 0 && (c === ';' || c === '\n')) {
        flush()
        continue
      }
      seg += c
    }
    flush()
    i += body.length + 1
  }
  assert.ok(fields.size >= 15, `TS 侧只解析到 ${fields.size} 个字段（<15）——联合体写法变了`)
  return fields
}

t('自检：两侧都解析到足量字段（解析失配必须 FAIL，不许空集互比全绿）', () => {
  assert.ok(rustFields().size >= 15)
  assert.ok(tsFields().size >= 15)
})

/**
 * Rust 侧带 `#[serde(skip_serializing_if = "Option::is_none")]` 的字段名集合。
 *
 * 这些字段在值为 `None` 时**整个键不出现在 JSON 里**，前端拿到的就是 `undefined`。
 * 所以 TS 侧必须写成可选（`field?:`）——写成必填，类型系统会告诉调用方「一定有」，
 * 而运行时不一定有。
 */
function rustSkippableFields() {
  const at = EVENT_RS.indexOf('pub enum ChatEvent')
  assert.ok(at > 0, 'event.rs 里找不到 `pub enum ChatEvent`')
  const body = braceBody(EVENT_RS, EVENT_RS.indexOf('{', at))

  const out = new Set()
  let pendingSkip = false
  let depth = 0
  for (const raw of body.split('\n')) {
    const l = raw.replace(/\/\/.*$/, '').trim()
    if (depth === 1) {
      if (/^#\[serde\([^)]*skip_serializing_if/.test(l)) {
        pendingSkip = true
        continue
      }
      const f = /^(?:pub\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(l)
      if (f) {
        if (pendingSkip) out.add(f[1])
        pendingSkip = false
      } else if (l && !l.startsWith('#[')) {
        pendingSkip = false
      }
    }
    for (const c of l) {
      if (c === '{') depth++
      else if (c === '}') depth--
    }
  }
  return out
}

/** TS 侧：字段名 → 是否可选（`?`）。 */
function tsOptionality() {
  const at = TYPES_TS.search(/(?:export\s+)?type\s+ChatEvent\s*=/)
  assert.ok(at > 0, 'types.ts 里找不到 `type ChatEvent =`')
  const lines = TYPES_TS.slice(at).split('\n')
  let endLine = lines.length
  for (let i = 1; i < lines.length; i++) {
    const l = lines[i]
    if (!l.trim() || /^\|/.test(l) || /^\s/.test(l)) continue
    endLine = i
    break
  }
  const region = lines.slice(0, endLine).join('\n')

  const out = new Map()
  for (let i = 0; i < region.length; i++) {
    if (region[i] !== '{') continue
    const body = braceBody(region, i)
    let depth = 0
    let seg = ''
    const flush = () => {
      if (depth === 0) {
        const m = /^([a-z_][a-z0-9_]*)(\??)\s*:/.exec(seg.trim())
        if (m) out.set(m[1], m[2] === '?')
      }
      seg = ''
    }
    for (const c of body) {
      if (c === '{' || c === '[' || c === '(' || c === '<') depth++
      else if (c === '}' || c === ']' || c === ')' || c === '>') depth--
      if (depth === 0 && (c === ';' || c === '\n')) {
        flush()
        continue
      }
      seg += c
    }
    flush()
    i += body.length + 1
  }
  return out
}

t('Rust 侧可省略的字段（skip_serializing_if）在 TS 侧必须写成可选', () => {
  const skippable = rustSkippableFields()
  // 空集时下面那条断言恒真——那就是假绿。当前实测是 2 个（`images` / `reasoning_tokens`），
  // 门槛定在 1：将来某个字段去掉 skip 后降到 0 也会红，逼人确认「确实一个都没有了」。
  assert.ok(
    skippable.size >= 1,
    `Rust 侧只解析到 ${skippable.size} 个 skip_serializing_if 字段——解析器失联或全被删了`,
  )
  const opt = tsOptionality()
  const bad = []
  for (const f of skippable) {
    if (!opt.has(f)) continue // 名字缺失由上一条判（双向差集）
    if (opt.get(f) !== true) {
      bad.push(`"${f}"：Rust 侧 None 时整个键不发，TS 却声明为必填`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '这些字段 Rust 会在 `None` 时**整个略去**（`skip_serializing_if`），而 TS 声明成必填——\n' +
      '类型系统会告诉调用方「一定有」，运行时却是 `undefined`。TS 侧改成 `field?:`。\n  ' +
      bad.join('\n  '),
  )
})

t('Rust 与 TS 的 ChatEvent 字段集双向一致', () => {
  const rs = rustFields()
  const ts = tsFields()
  const onlyRs = [...rs].filter((f) => !ts.has(f)).sort()
  const onlyTs = [...ts].filter((f) => !rs.has(f)).sort()

  const msgs = []
  if (onlyRs.length) {
    msgs.push(
      'Rust 发了但 TS 没声明（前端读不到，读它恒为 undefined）：' + onlyRs.join(', '),
    )
  }
  if (onlyTs.length) {
    msgs.push(
      'TS 声明了但 Rust 不发（前端以为能读到，实际恒为 undefined）：' + onlyTs.join(', '),
    )
  }
  assert.deepEqual(msgs, [], msgs.join('\n  '))
})

await runCases(cases)
