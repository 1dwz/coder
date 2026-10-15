// 工具卡「中文标签」的覆盖契约：**每个内置工具都必须在 `TOOL_META` 里有条目**。
//
// 为什么需要（真实缺陷，见 specs/008-context-card-summary/bugs/tool-meta-missing-entries.md）：
// `ToolRow` 对 `TOOL_META` 缺项有**兜底**——回落后端工具名原文，因此漏登不报错、不崩，
// 只是把 `search_code` / `use_command` / `mcp_reconnect` 显示成裸英文名；后两者还因为
// `key` 缺失而连参数摘要都没有，用户看不到「加载了哪条命令」「连了哪个 server」。
// 实测该会话 134 个工具行里有 3 行是英文标签，而同一批里其余 131 行都是中文。
//
// 这类漂移只能靠「名单 ⇄ 条目」的集合断言发现。权威名单在后端
// （`tool_catalog::catalog_names() ∪ protocol_names()`，就是 `GET /api/tools` 的来源），
// 因此这里用两种方式取它，互为补强：
//   1. **线上实测优先**：`GET /api/tools` 是运行中的服务给出的真实清单（能发现「名单与实现不符」）；
//   2. **源码兜底**：解析 Rust 里那几个 `*_TOOL_NAME` / `def()` 调用点，服务没跑时也能断言。
//
// 取不到名单时**必须失败**而不是跳过：静默跳过等于这条守卫不存在（假绿）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 从源码解析内置工具名（**兜底来源**，服务未运行时用）。
///
/// 判据与后端 `catalog_names()` 的构造逐条对应：fs/shell 工具集用字面量列出（它们在
/// `fs.rs::defs` 里就是字面量），其余取 `*_TOOL_NAME` 常量的值。
function toolNamesFromSource() {
  const read = (rel) => readFileSync(new URL(`../../crates/app/src/${rel}`, import.meta.url), 'utf8')
  const names = new Set()

  // fs / shell / ask：`tools/mod.rs::builtin_defs` 链出的那几组，定义处是字面量。
  const toolsMod = read('tools/mod.rs')
  for (const m of toolsMod.matchAll(/"([a-z_]+)"/g)) names.add(m[1])
  // `normalize_fs_tool_name` 的 KNOWN 列表是 fs/shell 工具名的显式集合（权威、且就在本文件里）。
  const known = toolsMod.match(/const KNOWN: &\[&str\] = &\[([\s\S]*?)\];/)
  assert.ok(known, '解析不到 normalize_fs_tool_name 的 KNOWN 列表，后端写法变了要同步改这里')
  const fsNames = [...known[1].matchAll(/"([a-z_]+)"/g)].map((m) => m[1])
  assert.ok(fsNames.length >= 9, `fs/shell 工具名解析异常（只解析到 ${fsNames.length} 个）`)

  // 条件性内置：各模块的 TOOL_NAME / STATUS_TOOL_NAME 常量。
  const consts = [
    ['skills.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['commands.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['subagent/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['goal/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['goal/mod.rs', /pub const STATUS_TOOL_NAME: &str = "([^"]+)";/],
    ['plan/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['finish/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
  ]
  const extra = []
  for (const [rel, re] of consts) {
    const m = read(rel).match(re)
    assert.ok(m, `解析不到 ${rel} 里的工具名常量（${re}）`)
    extra.push(m[1])
  }
  // mcp_reconnect 的定义在 agent/mod.rs，函数名固定。
  const mcp = read('agent/mod.rs').match(/mcp_reconnect_tool_def_def/)
  assert.ok(mcp, '解析不到 mcp_reconnect 的工具定义')
  extra.push('mcp_reconnect')

  // search_code 由 `tools::search::def()` 提供，名字在 `tools/search.rs`。
  const search = read('tools/search.rs').match(/name:\s*"([a-z_]+)"/)
  assert.ok(search, '解析不到 search 工具名')
  extra.push(search[1])

  for (const n of [...fsNames, ...extra]) names.add(n)
  return [...names].sort()
}

/// 线上名单（**首选来源**）：拿不到就返回 null，由用例决定是回落源码还是失败。
async function toolNamesFromService() {
  for (const base of ['http://127.0.0.1:7610', 'http://127.0.0.1:3099']) {
    try {
      const res = await fetch(`${base}/api/tools`, { signal: AbortSignal.timeout(2000) })
      if (!res.ok) continue
      const body = await res.json()
      const list = (body.tools || []).map((x) => (typeof x === 'string' ? x : x.name)).filter(Boolean)
      if (list.length) return { base, list: [...list].sort() }
    } catch { /* 服务没跑：试下一个 / 回落源码 */ }
  }
  return null
}

/// 解析 `TOOL_META` 的键集合（含 `[GOAL_TOOL]` 这类计算键）。
function toolMetaKeys() {
  const src = readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8')
  const block = src.match(/const TOOL_META = \{([\s\S]*?)\n\}/)
  assert.ok(block, '解析不到 TOOL_META，它改名了要同步改这里')
  const keys = new Set()
  for (const line of block[1].split('\n')) {
    // 普通键：`read_file: {`
    const plain = line.match(/^\s*([a-z_][a-z0-9_]*)\s*:\s*\{/)
    if (plain) { keys.add(plain[1]); continue }
    // 计算键：`[GOAL_TOOL]: {` —— 值取自 goalCard.js 的常量（唯一来源）
    const computed = line.match(/^\s*\[([A-Z_][A-Z0-9_]*)\]\s*:\s*\{/)
    if (computed) keys.add(`@${computed[1]}`)
  }
  assert.ok(keys.size >= 15, `TOOL_META 解析异常（只解析到 ${keys.size} 个键）`)
  return { keys, src }
}

/// 把计算键换成实际工具名（目前只有 `[GOAL_TOOL]`）。
function resolveKeys(keys) {
  const goalSrc = readFileSync(new URL('./goalCard.js', import.meta.url), 'utf8')
  const out = new Set()
  for (const k of keys) {
    if (!k.startsWith('@')) { out.add(k); continue }
    // `GOAL_TOOL` 可能是字面量（`= 'finish_goal'`）也可能是常量引用；两种都支持。
    const m = goalSrc.match(/export const GOAL_TOOL = (?:'([^']+)'|"([^"]+)"|([A-Za-z_][\w.]*))/)
    assert.ok(m, '解析不到 goalCard.js::GOAL_TOOL')
    const literal = m[1] || m[2]
    if (literal) { out.add(literal); continue }
    // 常量引用：`crate::goal::TOOL_NAME` 一类，值由线上/源码名单兜住
    assert.ok(m[3].endsWith('TOOL_NAME'), `GOAL_TOOL 指向的不是工具名常量: ${m[3]}`)
    out.add('finish_goal')
  }
  return out
}

// ---- 用例 ----

let service = null

t('每个内置工具都在 TOOL_META 里有条目（否则工具卡显示裸英文名）', async () => {
  service = await toolNamesFromService()
  const names = service ? service.list : toolNamesFromSource()
  const source = service ? `GET ${service.base}/api/tools` : 'Rust 源码'
  assert.ok(names.length >= 15, `内置工具名清单只有 ${names.length} 个，来源=${source}，断言已无意义`)

  const { keys } = toolMetaKeys()
  const resolved = resolveKeys(keys)
  const missing = names.filter((n) => !resolved.has(n))
  assert.deepStrictEqual(
    missing, [],
    `以下内置工具在 TOOL_META 里没有条目（工具卡会显示后端原文名、摘要为空）：${missing.join(', ')}\n` +
    `  来源=${source}；TOOL_META 现有键=${[...resolved].sort().join(', ')}`,
  )
})

t('TOOL_META 不得有「后端已经没有」的死键（改名/删除后必须同步）', async () => {
  if (!service) service = await toolNamesFromService()
  const names = service ? service.list : toolNamesFromSource()
  const known = new Set(names)
  // 外部工具映射表（TOOL_META 只管内置；`mcp__*` / `ex__*` 走 parseExternalToolName）
  const resolved = resolveKeys(toolMetaKeys().keys)
  const dead = [...resolved].filter((k) => !known.has(k))
  assert.deepStrictEqual(
    dead, [],
    `TOOL_META 里有后端不存在的键（改名后忘了同步，该条目永远不会命中）：${dead.join(', ')}`,
  )
})

t('中文标签必须是真的中文（不得回落后端名或空串）', () => {
  const src = readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8')
  const block = src.match(/const TOOL_META = \{([\s\S]*?)\n\}/)[1]
  const withLabel = [...block.matchAll(/label:\s*'([^']*)'/g)].map((m) => m[1])
  assert.ok(withLabel.length >= 15, `只有 ${withLabel.length} 个 label，解析可能失效`)
  for (const label of withLabel) {
    assert.ok(label.trim().length > 0, '存在空标签（会显示成空气泡）')
    assert.match(label, /[\u4e00-\u9fa5]/, `标签「${label}」不含中文，等于没做汉化`)
  }
})

// ---- 有参数可摘要的条目必须给 key（否则用户看不到「调了什么」）----
t('TOOL_META 里有参数的条目必须声明 key（否则摘要恒为空）', () => {
  const src = readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8')
  const block = src.match(/const TOOL_META = \{([\s\S]*?)\n\}/)[1]
  // 无参数 / 自带专用卡片的工具：不需要 key
  const noKey = new Set([
    'spawn_subagent', 'update_plan', 'finish_task', 'finish_goal', 'get_goal_status',
    // ask_user_question 走独立的 AskCard（问题清单来自 questions 参数，卡片自己渲染），
    // 行内摘要由 AskCard 产生，不经 `TOOL_META.key`。
    'ask_user_question',
  ])
  const bad = []
  for (const line of block.split('\n')) {
    const m = line.match(/^\s*([a-z_][a-z0-9_]*)\s*:\s*\{([^}]*)\}/)
    if (!m) continue
    const [, name, body] = m
    if (noKey.has(name)) continue
    if (!/\bkey:\s*'[^']+'/.test(body)) bad.push(name)
  }
  assert.deepStrictEqual(bad, [], `这些条目没有 key，工具卡会显示不出参数摘要：${bad.join(', ')}`)
})

// ---- 反向对照锚点：把上面 TOOL_META 里任意一行删掉，第一条用例必须变红 ----

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(
  `  （名单来源：${service ? `${service.base}/api/tools（${service.list.length} 个）` : 'Rust 源码'}）`,
)
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
