// 门禁：**`ChatEvent` 的每个变体都必须在前端归约器里被显式处理**。
//
// 为什么需要（`live/reduce.ts` 的 `default: return state` 是一处静默失效源）：
// 后端加一个 `ChatEvent` 变体时，编译不会红（`serde` 序列化是单侧的），
// 前端 `switch (e.type)` 的 `default` 分支**原样返回 state**——于是那个事件被静默丢弃，
// 没有任何报错、没有任何日志。若它本该改变界面（新增状态、触发重拉、更新读数），
// 症状就是「后端明明发了，界面就是不动」，而两侧测试各自都绿。
//
// 本仓已经踩过同族形态：`context_injected` 之前只能靠 F5 才看到（见 CONFIGURATION.md §
// 「事件驱动的三处缺口」）。那道缺口修好之后，**这一类**仍没有门禁守着。
//
// 判据：`crates/app/src/event.rs` 里 `pub enum ChatEvent` 的变体（按
// `#[serde(rename_all = "snake_case")]` 折成线上名）必须出现在 `live/reduce.ts` 的
// `switch (e.type)` 里，或登记在下面的 `IGNORED` 里并写明理由。
//
// 反向对照（2026-11-24 实测）：往 `ChatEvent` 加一个 `FooBar` 变体（不改前端）→ 红并点名
// `foo_bar`；还原即绿。另一个方向：把 `reduce.ts` 里的 `case 'usage':` 改成 `case 'usage_x':`
// → 红并点名 `usage`。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

const cases = []
const t = (name, fn) => cases.push([name, fn])

const EVENT_RS = readFileSync(join(ROOT, 'crates/app/src/event.rs'), 'utf8')
const REDUCE = readFileSync(join(ROOT, 'frontend/src/live/reduce.ts'), 'utf8')

/**
 * **有意不处理**的变体：当前没有任何一个。
 *
 * 留空而不是留示例——每加一条都得写清「为什么后端发了它可以不看」，
 * 这是有意的摩擦（与 `routeCoverage` 的 EXEMPT 同思路）。空 Map 本身也是一条断言：
 * 现在的状态是「全部变体都有处理」。
 */
const IGNORED = new Map([])

/** `CamelCase` → `snake_case`（与 serde 的 rename_all 同规则）。 */
const snake = (s) =>
  s
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z])([A-Z][a-z])/g, '$1_$2')
    .toLowerCase()

/** 从 event.rs 取 `pub enum ChatEvent { … }` 的变体名。 */
function enumVariants() {
  const at = EVENT_RS.indexOf('pub enum ChatEvent')
  assert.ok(at > 0, 'event.rs 里找不到 `pub enum ChatEvent`——改名后判据已失联')
  // rename_all 必须还是 snake_case，否则换算口径失效（判据会全绿或全红）
  const head = EVENT_RS.slice(Math.max(0, at - 300), at)
  assert.ok(
    /rename_all\s*=\s*"snake_case"/.test(head),
    '`ChatEvent` 的 rename_all 不是 snake_case——线上名换算口径变了，先更新本判据',
  )

  const open = EVENT_RS.indexOf('{', at)
  let depth = 0
  let close = -1
  for (let i = open; i < EVENT_RS.length; i++) {
    if (EVENT_RS[i] === '{') depth++
    else if (EVENT_RS[i] === '}') {
      depth--
      if (depth === 0) {
        close = i
        break
      }
    }
  }
  assert.ok(close > open, '`ChatEvent` 枚举体没有闭合')

  const body = EVENT_RS.slice(open + 1, close)
  // 只取花括号深度为 0、且形如 `Name` / `Name {` 的行首标识符（排除变体内部的字段名）。
  const names = []
  let d = 0
  for (const raw of body.split('\n')) {
    const line = raw.replace(/\/\/.*$/, '').trim()
    if (d === 0) {
      const m = /^([A-Z][A-Za-z0-9]*)\s*(?:\{|,|$)/.exec(line)
      if (m) names.push(m[1])
    }
    for (const ch of line) {
      if (ch === '{') d++
      else if (ch === '}') d--
    }
  }
  assert.ok(names.length >= 10, `只解析到 ${names.length} 个变体（<10）——枚举写法变了`)
  return names
}

/** reduce.ts 里 `case '<type>':` 的集合（只扫 `reduceCore` 那一段）。 */
function handledTypes() {
  const at = REDUCE.indexOf('function reduceCore')
  assert.ok(at > 0, 'reduce.ts 里找不到 `function reduceCore`——改名后判据已失联')
  const end = REDUCE.indexOf('\nfunction ', at + 10)
  const body = REDUCE.slice(at, end > 0 ? end : undefined)
  const out = new Set([...body.matchAll(/case\s+'([a-z_]+)'\s*:/g)].map((m) => m[1]))
  assert.ok(out.size >= 10, `只解析到 ${out.size} 个 case（<10）—— switch 写法变了`)
  return out
}

t('自检：两侧都解析到足量变体（解析失配必须 FAIL，不许空集互比全绿）', () => {
  assert.ok(enumVariants().length >= 10)
  assert.ok(handledTypes().size >= 10)
})

t('ChatEvent 的每个变体都在 reduceCore 里有 case，或登记在 IGNORED', () => {
  const handled = handledTypes()
  const missing = enumVariants()
    .map(snake)
    .filter((k) => !handled.has(k) && !IGNORED.has(k))

  assert.deepEqual(
    missing,
    [],
    '这些 ChatEvent 变体前端没有处理——`switch (e.type)` 会落进 `default: return state`，\n' +
      '事件被静默丢弃：不报错、不打日志，症状是「后端发了，界面不动」。\n' +
      '二选一：① 在 `live/reduce.ts` 的 `reduceCore` 里加 case；\n' +
      '② 若确实无需处理，加进本文件 IGNORED 并写清理由。\n  ' +
      missing.join('\n  '),
  )
})

t('IGNORED 里没有幽灵条目（变体删了/改名了要回来删）', () => {
  const present = new Set(enumVariants().map(snake))
  const ghosts = [...IGNORED.keys()].filter((k) => !present.has(k))
  assert.deepEqual(ghosts, [], `ChatEvent 里已没有这些变体，从 IGNORED 删掉：\n  ${ghosts.join('\n  ')}`)
})

await runCases(cases)
