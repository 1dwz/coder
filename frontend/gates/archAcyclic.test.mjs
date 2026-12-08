// 门禁：**顶层模块不得成环**（强连通分量 = 0）。
//
// 为什么这条比 archEdges 更硬：archEdges 守的是「特定几组方向」，而环是结构性的——
// 一个环里所有模块的改动成本绑在一起，任何一处重构都可能同时波及另一处。2026-11-14
// 的两次重构把顶层循环从 17 个模块降到 0（见 `.coder/memory/代码质量基线.md`）。
// 这道门禁守住那个结果，防止下一个改动悄悄把环接回去。
//
// 判据：剥注释 / 字符串 / `#[cfg(test)]` 之后的生产代码，按顶层模块聚合出依赖图，
// 跑 Tarjan SCC，要求**所有分量大小都为 1 且无自环**。
//
// 两个必须如实处理的方向（否则门禁会变成噪声或假绿）：
// - 剥注释与字符串是**必需**的：不剥时注释里的 `crate::x` 会造出几十条假边
//   （实测 220 条 vs 剥完 186 条）。
// - 扫描面必须排除测试文件：测试大量跨模块调用，它们不构成生产依赖。
//
// 反向对照（2026-11-15 实测）：给 `event.rs` 加 `use crate::db;` → 契约层出现业务依赖，
// 同时 `archEdges` 与 `archAcyclic` 都红；把 `db` 指回 `routes` → 本门禁报「顶层模块成环」。
// `ALLOWED_EDGES` 现在是**空表**：任何边都不放行。
// 2026-11-26：会话小槽从 `goal::state` 下沉到仓库根 `session_slot`（进程装配层持有它，
// `goal` 侧只留类型表 `goal::state`），`state` 与 `goal` 之间只剩 `goal -> state` 一条方向。
// 保留登记机制是为了以后确有装配层必需边时**只有一处放行口**；放行必须带理由并做反向对照。
// 反向对照（2026-11-26 实测）：让 `goal` 再长一条回 `state` 的未登记反向边 → 本门禁点名
// `[goal, state]` 并红；删掉 `ALLOWED_EDGES` 的登记项（若将来有）同样红。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'
import { isTestFile } from './testFiles.mjs'

const SRC_DIR = path.join(
  new URL('../../crates/app/src/', import.meta.url).pathname.replace(/^\//, ''),
  '',
)

/** 剥掉注释、字符串、字符字面量（含原始字符串），保留标识符与语法。 */
function stripRust(src) {
  let out = ''
  let i = 0
  const n = src.length
  while (i < n) {
    const c = src[i]
    if (
      (c === 'r' || (c === 'b' && src[i + 1] === 'r')) &&
      (src[i + 1] === '"' || src[i + 1] === '#')
    ) {
      let j = c === 'b' ? i + 2 : i + 1
      if (src[j] === '#') {
        let hashes = 0
        while (src[j] === '#') {
          hashes++
          j++
        }
        if (src[j] === '"') {
          const close = '"' + '#'.repeat(hashes)
          const end = src.indexOf(close, j + 1)
          i = end < 0 ? n : end + close.length
          out += ' '
          continue
        }
      }
      if (src[j] === '"') {
        let k = j + 1
        while (k < n && src[k] !== '"') k += src[k] === '\\' ? 2 : 1
        i = k + 1
        out += ' '
        continue
      }
    }
    if (c === '/' && src[i + 1] === '/') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? n : e
      out += '\n'
      continue
    }
    if (c === '/' && src[i + 1] === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? n : e + 2
      out += ' '
      continue
    }
    if (c === '"') {
      let k = i + 1
      while (k < n && src[k] !== '"') k += src[k] === '\\' ? 2 : 1
      i = k + 1
      out += ' '
      continue
    }
    if (c === "'") {
      const m = /^'(?:\\.|[^\\'])'/.exec(src.slice(i, i + 6))
      if (m) {
        i += m[0].length
        out += ' '
        continue
      }
    }
    out += c
    i++
  }
  return out
}

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (e.name.endsWith('.rs')) out.push(p)
  }
  return out
}

/**
 * 判据**只许有一份**：与 `dbWriteDiscipline` 共用 [`isTestFile`]。
 *
 * 2026-12 实测的漂移形态：本文件曾自己写一份正则，只列 `routes/tests/`；于是
 * `subagent/tests/`（从单文件按关心点分片出来的目录）被当成生产代码扫进来，测试里
 * 那句 `crate::tool_assembly::drop_ask_def_for_subagent(..)` 造出一条假边
 * `subagent -> tool_assembly`，与既有边一起把 `[tool_assembly, subagent, agent]`
 * 连成环——而生产代码一行都没动过。共用一份实现之后，新增测试目录只改那一处。
 */
const IS_TEST_FILE = isTestFile

/** 顶层模块依赖图：`Map<模块, Set<模块>>`。 */
function buildGraph() {
  const adj = new Map()
  const nodes = new Set()
  for (const abs of walk(SRC_DIR)) {
    const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
    if (IS_TEST_FILE(rel)) continue
    const top = rel.split('/')[0].replace(/\.rs$/, '')
    nodes.add(top)
    let src = stripRust(readFileSync(abs, 'utf8'))
    const cut = src.indexOf('#[cfg(test)]')
    if (cut >= 0) src = src.slice(0, cut)
    if (!adj.has(top)) adj.set(top, new Set())
    for (const m of src.matchAll(/crate::([a-z_][a-z0-9_]*)/g)) {
      if (m[1] !== top) adj.get(top).add(m[1])
    }
  }
  return { adj, nodes }
}

/** Tarjan 强连通分量。 */
function sccs(adj, nodes) {
  let idx = 0
  const index = new Map()
  const low = new Map()
  const onStack = new Set()
  const stack = []
  const out = []
  function strong(v) {
    index.set(v, idx)
    low.set(v, idx)
    idx++
    stack.push(v)
    onStack.add(v)
    for (const w of adj.get(v) ?? []) {
      if (!index.has(w)) {
        strong(w)
        low.set(v, Math.min(low.get(v), low.get(w)))
      } else if (onStack.has(w)) {
        low.set(v, Math.min(low.get(v), index.get(w)))
      }
    }
    if (low.get(v) === index.get(v)) {
      const comp = []
      let w
      do {
        w = stack.pop()
        onStack.delete(w)
        comp.push(w)
      } while (w !== v)
      out.push(comp)
    }
  }
  for (const v of nodes) if (!index.has(v)) strong(v)
  return out
}

const { adj, nodes } = buildGraph()
const cycles = sccs(adj, nodes).filter((c) => c.length > 1)

/**
 * 已登记的环内边：允许成环的**唯一**依据（当前为空——没有任何环被放行）。
 *
 * 2026-11-26 之前这里登记过 `state -> goal`：`AppState` 持有 `goal::state::GoalSlot`，而 `goal`
 * 又处处吃 `SharedState`。当时靠登记放行，代价是 `goal` 与小槽绑在一起。现在小槽下沉成
 * `crate::session_slot`（两个方向都不依赖），环消失了，登记随之清空。
 *
 * 2026-12 也**不走登记**：「优化指令的会话上下文」曾短时间让 `db -> polish` 长出来（
 * 查询定义在 `db`、行形状定义在 `polish`），环是 `[polish, db]`。修法用的是**下沉**：
 * 把 `ContextRow` 搬进 `db::types`，查询搬进 `db/messages.rs`，业务判断（哪些工具算
 * 上下文）留在 `polish`。于是 `db -> polish` 消失，环也没了。
 *
 * 若将来确有装配层必需边：登记要写明理由，并做反向对照（删掉登记 → 本门禁必须红）。
 */
const ALLOWED_EDGES = new Set()


const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫到足量模块与依赖边（剥注释/切分逻辑失配会让判据空转）', () => {
  assert.ok(nodes.size >= 50, `只扫到 ${nodes.size} 个顶层模块——路径可能不对`)
  let edges = 0
  for (const deps of adj.values()) edges += deps.size
  assert.ok(edges >= 100, `只扫到 ${edges} 条依赖边——剥注释或切分逻辑可能失配`)
})

t('自检：测试目录不得被当成生产代码扫进来（判据与 testFiles.mjs 同一份）', () => {
  // 反向对照：把 `IS_TEST_FILE` 换回本文件原来那份只列 `routes/tests/` 的正则，
  // 下面第三条必须红——而当时它在源码里对应的假边真的把三个模块连成了环。
  for (const rel of ['subagent/tests/gates.rs', 'db/tests/mod.rs', 'routes/tests/bgtask.rs']) {
    assert.equal(IS_TEST_FILE(rel), true, `${rel} 必须被认成测试（否则测试里的跨模块调用会造出假边）`)
  }
  assert.equal(IS_TEST_FILE('subagent.rs'), false, '生产文件不得被排除（否则判据对着空集通过）')
})

t('顶层模块图无环（强连通分量必须全部是最小单位）', () => {
  const unregistered = []
  for (const c of cycles) {
    for (const a of c) {
      for (const b of adj.get(a) ?? []) {
        if (c.includes(b) && !ALLOWED_EDGES.has(a + ' -> ' + b)) unregistered.push(c.join(','))
      }
    }
  }
  const detail = cycles.map((c) => {
    const inner = []
    for (const a of c) {
      for (const b of adj.get(a) ?? []) {
        if (c.includes(b)) inner.push('      ' + a + ' -> ' + b)
      }
    }
    return '  [' + c.join(', ') + ']\n' + inner.join('\n')
  })
  assert.deepEqual(
    [...new Set(unregistered)],
    [],
    '顶层模块成环了——环内所有模块的改动成本绑在一起，且不会让任何测试变红。\n' +
      '（环内边若确属装配层必需，登记到 ALLOWED_EDGES 并写明理由；未登记的照样红。）\n' +
      '修法（按代价从低到高）：① 把被依赖的那一小块下沉到更低的层；② 用回调/钩子做依赖倒置；\n' +
      '③ 把「返回数据、调用方执行副作用」拆开。判据与历史案例见 .coder/memory/代码质量基线.md。\n' +
      detail.join('\n'),
  )
})

await runCases(cases)
