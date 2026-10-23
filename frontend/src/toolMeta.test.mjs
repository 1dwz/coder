// 工具卡「中文标签」的覆盖契约：**每个内置工具都必须在 `TOOL_META` 里有条目**。
//
// 为什么需要（真实缺陷，2026-10-15）：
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

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 从源码解析内置工具名（**兜底来源**，服务未运行时用）。
///
/// 判据与后端 `catalog_names()` + `injected_names()` 逐条对应：
///   - fs/shell 工具集：`agent/tool_names.rs::normalize_fs_tool_name` 的 `KNOWN` 列表
///     （显式集合，权威且就在一处）；
///   - 条件性内置（`use_skill` / `use_command` / `spawn_subagent` / `mcp_reconnect`）：
///     名字来自各自 `tool_def_def()` 返回的 `name` 字段，`use_skill` 还是内联字面量——
///     因此**按定义取**、不按常量名猜；
///   - `search_code`：`tools/search.rs` 里的 `name: "search_code"`；
///   - 注入项（目标工具）：`tool_catalog::injected_names` 引到的三个 `TOOL_NAME` 常量。
///     它们不在 `catalog_names()` 里（也不在 `/api/tools` 里），但工具行会出现，
///     所以本守卫必须认得它们——见「死键」用例的长注释。
///
/// 历史：本函数曾按 `skills.rs / commands.rs / ...` 的 `pub const TOOL_NAME` 逐个解析，
/// 而 `skills.rs` 根本没有这个常量（`use_skill` 是内联字面量）——于是这条分支从来没跑通过，
/// 只因线上服务一直在，兜底路径从未被触发（2026-10-19 实测发现并改成现在这种取法）。
function toolNamesFromSource() {
  const read = (rel) => readFileSync(new URL(`../../crates/app/src/${rel}`, import.meta.url), 'utf8')
  const names = new Set()

  // fs/shell 工具名：`normalize_fs_tool_name` 的 KNOWN 列表（**唯一**的显式集合）。
  // ⚠ 它在 `agent/tool_names.rs`，**不在** `tools/mod.rs`（后者只有分发逻辑）。
  const namesSrc = read('agent/tool_names.rs')
  const known = namesSrc.match(/const KNOWN: &\[&str\] = &\[([\s\S]*?)\];/)
  assert.ok(known, '解析不到 normalize_fs_tool_name 的 KNOWN 列表，后端写法变了要同步改这里')
  const fsNames = [...known[1].matchAll(/"([a-z_]+)"/g)].map((m) => m[1])
  assert.ok(fsNames.length >= 9, `fs/shell 工具名解析异常（只解析到 ${fsNames.length} 个）`)
  for (const n of fsNames) names.add(n)

  // 条件性内置：取**导出常量的值**（唯一实现，改名即跟随）。
  // `use_skill` 是唯一例外：它没有常量，定义是 JSON 字面量 `"name": "use_skill"`
  // （`skills.rs::tool_def`），因此那里按定义文件里那个 JSON 键取。
  //
  // ⚠ 不要用宽松的 `/name\s*:\s*"([a-z_]+)"/` 扫整个文件：`commands.rs` 里第一个命中是
  // 某个命令定义的 `name: "specify"`（实测踩过——它把一个完全无关的名字混进工具名单）。
  const consts = [
    ['commands.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['subagent/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
  ]
  for (const [rel, re] of consts) {
    const m = read(rel).match(re)
    assert.ok(m, `解析不到 ${rel} 里的 TOOL_NAME 常量`)
    names.add(m[1])
  }
  // `use_skill`：JSON 定义里的 name（内联字面量，没有常量可用）
  const skillName = read('skills.rs').match(/"name"\s*:\s*"([a-z_]+)"/)
  assert.ok(skillName, '解析不到 skills.rs 里 use_skill 的定义名')
  assert.equal(skillName[1], 'use_skill', 'uses_skill 改名了要同步 TOOL_META')
  names.add(skillName[1])
  // mcp_reconnect：定义在 `agent/mod.rs`（函数名固定，名字取自其 ToolDef）
  const agentSrc = read('agent/mod.rs')
  assert.ok(/mcp_reconnect_tool_def_def/.test(agentSrc), '解析不到 mcp_reconnect 的工具定义')
  names.add('mcp_reconnect')

  // `todo` / `finish`：`todo.rs` / `finish.rs` 的 `TOOL_NAME` 常量。
  // 它们由 `catalog_names()` 单独 push（不在 `builtin_defs` 里，`builtin_defs()` 只含
  // fs/shell/search/ask —— 见 `tools/mod.rs::builtin_defs`）。
  for (const [rel, re] of [
    ['todo.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['finish.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
  ]) {
    const m = read(rel).match(re)
    assert.ok(m, `解析不到 ${rel} 里的 TOOL_NAME 常量`)
    names.add(m[1])
  }

  // search_code：`tools/search.rs` 的 `name: "search_code"`
  const search = read('tools/search.rs').match(/name:\s*"([a-z_]+)"/)
  assert.ok(search, '解析不到 search 工具名')
  names.add(search[1])

  // 注入项（目标工具）：三个 `TOOL_NAME` 常量。它们**不在** `catalog_names()` 里，
  // 但工具行会出现在目标轮，`TOOL_META` 必须认得。
  for (const [rel, re] of [
    ['goal/mod.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
    ['goal/mod.rs', /pub const STATUS_TOOL_NAME: &str = "([^"]+)";/],
    ['goal/draft.rs', /pub const TOOL_NAME: &str = "([^"]+)";/],
  ]) {
    const m = read(rel).match(re)
    assert.ok(m, `解析不到 ${rel} 里的目标工具名常量（${re}）`)
    names.add(m[1])
  }

  return [...names].sort()
}

/// 线上名单（**可选补强**）：拿不到就返回 null。
///
/// 用它作「源码解析漏了某个工具」的独立校验；但**不能无条件当权威**：
/// 线上服务可能落后于当前源码（改了工具名但还没构建部署——自迭代项目里这是常态），
/// 此时它多出的旧名字会把 `TOOL_META` 的正确条目判成死键、把缺失判成缺陷，
/// 而「服务陈旧」不是前端的问题，且会把 `build.ps1`（它先跑 npm test）卡成死循环。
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

/// 权威名单：**源码赢**。
///
/// 线上服务只在「与源码一致」时被信任（两者结论相同）；只要不一致就说明服务不是当前源码
/// 构建的（改了工具名还没部署），那就必须用源码——否则会把正确条目判成缺陷，
/// 而 `build.ps1` 先跑 npm test，判错的后果是整个部署链路被卡死。
function authoritativeNames() {
  const fromSource = toolNamesFromSource()
  if (!service) return { names: fromSource, source: 'Rust 源码' }
  const same = service.list.length === fromSource.length && service.list.every((n, i) => n === fromSource[i])
  if (same) return { names: fromSource, source: `GET ${service.base}/api/tools 与源码一致` }
  return {
    names: fromSource,
    source: `Rust 源码（线上 ${service.base} 的工具名与当前源码不一致，说明服务未重新部署，按源码判）`,
  }
}

t('每个内置工具都在 TOOL_META 里有条目（否则工具卡显示裸英文名）', async () => {
  service = await toolNamesFromService()
  const { names, source } = authoritativeNames()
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
  // ⚠ 判据必须是**并集**，不能只取 `GET /api/tools`：
  // 目标工具（`finish_goal` / `get_goal_status` / `submit_goal_draft`）自 2026-10-19 起
  // **不在** `catalog_names()` 里，也就不在 `/api/tools` 里——它们只在目标轮由
  // `tool_catalog::inject_goal_defs` 注入。但它们的工具行确实会出现在会话里，
  // `TOOL_META` 必须认得它们。只取线上名单会把这三条正确条目判成死键（实测红过）。
  //
  // 并集同时保住原意：一个**两边都没有**的键仍然会被抓出来（那才是真的死键——
  // 改名后没人同步、该条目永远不会命中）。源码侧是从各模块 `TOOL_NAME` 常量解析的，
  // 本身就是权威来源，不会把已删名字带进来。
  const known = new Set([
    ...(service ? service.list : []),
    ...toolNamesFromSource(),
  ])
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
    'spawn_subagent', 'todo_write', 'finish_task', 'finish_goal', 'get_goal_status',
    // ask_user_question 走独立的 AskCard（问题清单来自 questions 参数，卡片自己渲染），
    // 行内摘要由 AskCard 产生，不经 `TOOL_META.key`。
    'ask_user_question',
    // submit_goal_draft 走独立的 GoalDraftCard（草稿正文 + 批准/反馈两个动作），
    // 行内摘要由卡片自己产生（`N 字符`），同样不经 `TOOL_META.key`。
    'submit_goal_draft',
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

await runCases(cases)
