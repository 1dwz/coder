// 门禁：**记忆里写死的常量数值，必须等于代码里的常量值**。
//
// 为什么需要（2026-11-24 手工核对了 24 条之后发现的真空档）：
// `.coder/memory/` 是本仓「结论去哪查」的第二索引，正文里大量写明具体数值——
// `SSE_IDLE_TIMEOUT_SECS`（180s）、`MAX_FILES_SCANNED=4000`、`TERMINAL_KEEP_MS`（1 小时）……
// 这些数值最常被当作**判断依据**用（「180 秒没数据就重连」「扫满 4000 个文件就截断」）。
//
// 已有的 `refIntegrity` ② 只守「记忆里提到的符号在源码里找得到」——它认名字，**不看数值**。
// 于是 `SSE_IDLE_TIMEOUT_SECS` 从 180 改成 181，全套门禁照样全绿，而记忆里那句「180s 是
// 两次 chunk 之间的最大间隔」就变成了错的说法。这类漂移**不会让任何东西失败**：代码按新值
// 运行、记忆按旧值解释，两边都「自洽」，只有照着记忆去推理的人（或模型）会得出错误结论。
//
// 判据：从记忆里**只取能严格解析的断言**——
//   ① `` `NAME=VALUE` ``（等号形式）
//   ② 同一个 `（）`/`()` 括号组里，`` `NAME` `` 与「数值 + 单位」在**最近距离**上配对
//      （同时覆盖 `（180s）` 与 `（每 5 分钟 \`X\`，保留 24h \`Y\`）` 两种语序）
// 解析不出来的一律**不猜**，进 `SKIP` 白名单并写明理由；白名单是有意摩擦——
// 出现新的解析不了的断言时会点名，逼人二选一：换写法，或登记理由。
//
// 单位换算按常量名后缀定维：`_MS`→毫秒、`_SECS`→秒、`_BYTES`→字节；
// **无后缀时按断言自己带的单位解释常量**（`LINE_WINDOW`（64KB）这类名字不带维度）。
//
// 已知边界（写清而不是假装没有）：
//   · 同名常量在多处定义时（`MAX_BYTES` 在 `exec/mod.rs` 与 `spill.rs` 各一份），
//     判据只要求**至少一处**匹配。若两份本来语义不同，这个宽松是对的；若本想守其中
//     特定一份，得在断言里写出模块名——当前没有这样的断言。
//   · 只认 `const`，不认运行期读配置得到的值（`ask_timeout_secs` 之类）。
//
// 反向对照（2026-11-24 实测）：把 `crates/app/src/ask.rs` 的
// `ANSWER_TIMEOUT_SECS: u64 = 1800` 改成 `1801` → 红并点名
// 「ANSWER_TIMEOUT_SECS：记忆 1800 ≠ 代码 1801」；还原即绿。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const MEM_DIR = join(ROOT, '.coder/memory')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------------------------------------------------------------------
// 代码侧：收集 `const NAME: ty = EXPR;` 的值
// ---------------------------------------------------------------------------

function walk(dirRel, exts, out = []) {
  for (const e of readdirSync(join(ROOT, dirRel), { withFileTypes: true })) {
    if (['node_modules', 'target', '.git', 'dist'].includes(e.name)) continue
    const rel = dirRel + '/' + e.name
    if (e.isDirectory()) walk(rel, exts, out)
    else if (exts.some((x) => e.name.endsWith(x))) out.push(rel)
  }
  return out
}

/** 求值一个 Rust 常量表达式。只接受数字与四则运算，别的一律放弃。 */
function evalConstExpr(expr) {
  const cleaned = expr.replace(/\s+/g, ' ').trim()
  if (!/^[0-9_+\-*/(). ]+$/.test(cleaned)) return null
  try {
    // eslint-disable-next-line no-new-func
    const v = new Function('return (' + cleaned + ')')()
    return Number.isFinite(v) ? v : null
  } catch {
    return null
  }
}

/** `NAME -> [{ value, file }]`（同名可多处定义）。 */
function collectConsts() {
  const files = [
    ...walk('crates/app/src', ['.rs']),
    ...walk('frontend/src', ['.ts', '.tsx']),
  ].filter((p) => !/\.test\.(ts|tsx)$/.test(p) && !/_tests?\.rs$|(^|\/)tests?\.rs$/.test(p))

  const re = /^\s*(?:export\s+)?(?:pub(?:\([^)]*\))?\s+)?const\s+([A-Z][A-Z0-9_]*)\s*:\s*[A-Za-z0-9_:<>]*\s*=\s*([^;]+);/gm
  const out = new Map()
  for (const rel of files) {
    const src = readFileSync(join(ROOT, rel), 'utf8')
    for (const m of src.matchAll(re)) {
      const v = evalConstExpr(m[2])
      if (v === null) continue
      if (!out.has(m[1])) out.set(m[1], [])
      out.get(m[1]).push({ value: v, file: rel })
    }
  }
  return out
}

// ---------------------------------------------------------------------------
// 记忆侧：抽取「常量 + 数值」断言
// ---------------------------------------------------------------------------

/**
 * 单位表：`[维度, 换算到该维度基准的倍数]`。
 * 维度只有三种：`ms`（时间）、`b`（字节）、`n`（纯计数/无量纲）。
 * 时间统一折成毫秒做比较，避免 秒/毫秒 两边各写一套。
 */
const UNITS = {
  ms: ['ms', 1],
  毫秒: ['ms', 1],
  s: ['ms', 1000],
  秒: ['ms', 1000],
  分钟: ['ms', 60 * 1000],
  min: ['ms', 60 * 1000],
  h: ['ms', 3600 * 1000],
  小时: ['ms', 3600 * 1000],
  d: ['ms', 86400 * 1000],
  天: ['ms', 86400 * 1000],
  B: ['b', 1],
  KB: ['b', 1024],
  KiB: ['b', 1024],
  MB: ['b', 1024 * 1024],
  MiB: ['b', 1024 * 1024],
}

/**
 * 常量名后缀 → `{ dim, scale }`：代码里的原始值 × scale = 该维度的基准值。
 *
 * 无后缀返回 `null`（`LINE_WINDOW` 这类名字不带维度，直接拿原始值比）。
 */
function dimOfName(name) {
  if (/_MS$/.test(name)) return { dim: 'ms', scale: 1 }
  if (/_SECS$/.test(name)) return { dim: 'ms', scale: 1000 }
  if (/_BYTES$/.test(name)) return { dim: 'b', scale: 1 }
  return null
}

/**
 * 断言的可跳过清单：解析不出来的写法，逐条写明理由。
 *
 * 只认**确实无法从文本读出数值**的那些；能读却故意不读的写清原因。
 */
const SKIP = new Map([
  ['模型配置与用途绑定.md:REFRESH_SECS', '写作「每天一次」，是周期描述不是数值'],
  ['配置与装配.md:MAX_MEMORY_ITEMS', '三个常量共在一个括号组、各自无数值（只说明超限行为）'],
  ['配置与装配.md:MAX_MEMORY_NAME_CHARS', '同上'],
  ['配置与装配.md:MAX_MEMORY_DESC_CHARS', '同上'],
  ['工具层与输出上限.md:MAX_BYTES', '只写「唯一来源」，不给数值'],
  ['命令与提问.md:ANSWER_TIMEOUT_SECS', '只列举常量名，不给数值'],
  ['后台任务计时契约.md:ASYNC_HARD_LIMIT', '只列举常量名，不给数值'],
  ['后台任务计时契约.md:SSE_IDLE_TIMEOUT_SECS', '只列举常量名，不给数值'],
  ['7x24有界性.md:MAX_TASKS', '只写「总量上限」，数值在下一行叙述里'],
])

/** 从全部记忆里抽断言。返回 `{ claims, mentions }`。 */
function claimsFromMemory() {
  const claims = []
  const mentions = new Set()
  const seen = new Set()

  const push = (file, name, num, unit) => {
    const key = `${file}:${name}`
    if (seen.has(key)) return
    seen.add(key)
    claims.push({ file, name, num, unit, key })
  }

  for (const f of readdirSync(MEM_DIR).filter((x) => x.endsWith('.md'))) {
    const src = readFileSync(join(MEM_DIR, f), 'utf8')
    // 出现过的大写常量名（不只带数值的）——SKIP 白名单靠它判断条目是否还是活的。
    for (const m of src.matchAll(/`([A-Z][A-Z0-9_]{3,})`/g)) mentions.add(`${f}:${m[1]}`)

    // ① 等号形式：`NAME=4000` / `NAME=48KB`
    for (const m of src.matchAll(/`([A-Z][A-Z0-9_]{3,})=(\d+(?:\.\d+)?)\s*([A-Za-z]*?)`/g)) {
      const unit = m[3] || ''
      if (unit && !UNITS[unit]) continue
      push(f, m[1], Number(m[2]), unit)
    }

    // ②③ 括号形式：
    //   ② `` `NAME` `` 在括号**内**——如「（每 5 分钟 `X`，保留 24h `Y`）」，按最近距离配对；
    //   ③ `` `NAME` `` 紧贴括号**外**——如 `` `SSE_IDLE_TIMEOUT_SECS`（180s） ``，
    //      取括号内第一个数量。③ 才是本仓记忆的主流写法，只做 ② 会漏掉大多数断言。
    const QUANT = /(\d+(?:\.\d+)?)\s*(毫秒|分钟|小时|天|KiB|MiB|KB|MB|min|ms|s|h|d|B)?/g
    for (const g of src.matchAll(/[（(]([^（()）]{0,120})[）)]/g)) {
      const body = g[1]
      const quants = []
      for (const m of body.matchAll(QUANT)) {
        quants.push({ at: m.index, num: Number(m[1]), unit: m[2] || '' })
      }
      if (!quants.length) continue

      // ③ 名称紧贴在括号前面（中间可以隔着空白与加粗标记）
      const before = src.slice(Math.max(0, g.index - 48), g.index)
      const adjacent = /`([A-Z][A-Z0-9_]{3,})`\s*\**\s*$/.exec(before)
      if (adjacent) {
        const q = quants[0]
        push(f, adjacent[1], q.num, q.unit)
        continue
      }

      // ② 名称在括号内
      const names = [...body.matchAll(/`([A-Z][A-Z0-9_]{3,})`/g)].map((m) => ({
        name: m[1],
        at: m.index,
      }))
      for (const n of names) {
        let best = null
        for (const q of quants) {
          const d = Math.abs(q.at - n.at)
          if (!best || d < best.d) best = { q, d }
        }
        // 离得太远就不是同一个断言（防止把括号里别处的数字硬安到这个常量上）
        if (!best || best.d > 24) continue
        push(f, n.name, best.q.num, best.q.unit)
      }
    }
  }
  return { claims, mentions }
}

// ---------------------------------------------------------------------------
// 比对
// ---------------------------------------------------------------------------

/**
 * 把断言换算到**代码常量的原始单位**，与 `defs[].value` 直接比。
 *
 * 口径：先求出断言在该维度基准上的值（时间→毫秒、字节→字节），再除回常量的
 * `scale`。这样 `_SECS` 常量与记忆里的「5 分钟」能对上，也不必让代码侧参与换算。
 *
 * 返回 `{ ok: true, expected }` 或 `{ ok: false, reason }`。
 */
function expectedValue(name, num, unit) {
  const d = dimOfName(name)
  const u = unit ? UNITS[unit] : null

  if (!d) {
    // 名字不带维度（`LINE_WINDOW` / `MAX_RESULTS`）：常量与断言同单位，
    // 断言带了单位就按该单位换算（`（64KB）` → 65536）。
    return { ok: true, expected: u ? num * u[1] : num }
  }

  // 没写单位：**不能**假定是基准单位——`_SECS` 常量后面跟个裸数字（`（180）`）
  // 几乎必然是指秒。按「名字的字面单位」解释。
  const literal = d.dim === 'ms' ? (/_MS$/.test(name) ? 'ms' : 's') : 'B'
  const eff = u || UNITS[literal]
  if (!eff) return { ok: false, reason: `无法确定断言单位（${unit || '空'}）` }
  if (eff[0] !== d.dim) {
    // 维度对不上：`_BYTES` 上写「5 分钟」这种，就是断言写错了。
    return { ok: false, reason: `单位「${unit}」与常量名后缀的维度（${d.dim}）不一致` }
  }
  return { ok: true, expected: (num * eff[1]) / d.scale }
}

const CONSTS = collectConsts()
const { claims: CLAIMS, mentions: MENTIONS } = claimsFromMemory()

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

t('自检：两侧都抽到了足量输入（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(CONSTS.size >= 100, `只收集到 ${CONSTS.size} 个常量（<100）—— const 写法变了`)
  assert.ok(CLAIMS.length >= 8, `只从记忆里抽到 ${CLAIMS.length} 条数值断言（<8）—— 记忆写法变了`)
})

t('今天手工核对过的那几条仍在射程内（判据失联前先自己发现）', () => {
  // 这几条是写下判据时逐条查过代码、并确认记忆里**真的写了数值**的锚点。
  // 它们掉出射程 = 解析器坏了而门禁还在报绿。
  const must = [
    'SSE_IDLE_TIMEOUT_SECS',
    'TERMINAL_KEEP_MS',
    'MAX_FILES_SCANNED',
    'MAINTENANCE_INTERVAL_SECS',
    'LINE_WINDOW',
  ]
  const got = new Set(CLAIMS.map((c) => c.name))
  const lost = must.filter((x) => !got.has(x))
  assert.deepEqual(lost, [], `这些断言没被解析到（记忆或正则变了）：${lost.join(', ')}`)
})

t('可跳过清单不腐烂（两个方向都要对）', () => {
  // ① 幽灵：能被正常解析的留在 SKIP 里 → SKIP 会掩盖「其实能解析但没解析」的退化。
  const ghosts = [...SKIP.keys()].filter((k) =>
    CLAIMS.some((c) => `${c.file}:${c.name}` === k),
  )
  assert.deepEqual(ghosts, [], `这些条目已能被解析，从 SKIP 里删掉：\n  ${ghosts.join('\n  ')}`)

  // ② 失效：记忆里那句话被删了/改了名，条目还留着 → 下次同名断言出现时会被**静默**跳过。
  const stale = [...SKIP.keys()].filter((k) => !MENTIONS.has(k))
  assert.deepEqual(
    stale,
    [],
    `这些条目在记忆里已经找不到对应写法了，删掉或更新：\n  ${stale.join('\n  ')}`,
  )
})

t('记忆里写死的常量数值与代码一致', () => {
  const bad = []
  for (const c of CLAIMS) {
    const defs = CONSTS.get(c.name)
    if (!defs) continue // 名字存在性由 refIntegrity ② 守，这里只管数值

    const e = expectedValue(c.name, c.num, c.unit)
    if (!e.ok) {
      bad.push(`${c.file}: ${c.name} —— ${e.reason}`)
      continue
    }
    // 同名多处定义时只要求**至少一处**匹配（两张表语义不同是允许的，见文件头边界说明）。
    if (!defs.some((d) => d.value === e.expected)) {
      const shown = defs.map((d) => `${d.value}（${d.file}）`).join(' / ')
      bad.push(`${c.file}: ${c.name} —— 记忆 ${e.expected} ≠ 代码 ${shown}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '记忆里的常量数值与代码对不上（改代码时忘了同步记忆，或记忆抄错了）：\n  ' +
      bad.join('\n  ') +
      '\n修法：以代码为准改记忆；若代码这次改动的确是错的，先修代码。',
  )
})

await runCases(cases)
