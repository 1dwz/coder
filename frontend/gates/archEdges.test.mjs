// 门禁：**顶层模块的依赖方向**（无人评审时，架构靠这道静态判据守）。
//
// 为什么需要它：`archBoundary.test.mjs` 只管前端四层；后端一直没有任何依赖方向门禁。
// 后果实测：`runs → agent`、`db → routes`、`db → snapshots`、`llm → context`、
// `thinking → settings`、`auth → routes` 六组反向依赖各自真实存在过（2026-11 才逐组打断），
// 而它们**不会让任何测试变红**——只会让下一次改动越来越难。
//
// 判据：解析 `crates/app/src` 生产代码里的 `crate::<模块>` 真实引用
// （剥注释/字符串/`#[cfg(test)]` 之后的代码，测试模块不计），按层检查单向性。
//
// 两个必须如实处理的方向：
// - **已知架构债**：`tool_catalog` 反向依赖 `agent` / `skills` / `commands` / `finish` / `todo`
//   （它是「内置工具目录」，天然要认识每个工具）。这是登记在案的例外，
//   不是漏网；新增**别的**反向边必须红。
// - **契约层零出边**：`event`、`http_respond` 与 `contracts` 是跨层契约，只能依赖外部 crate
//   （`serde` / `axum`）。它们一长出业务依赖，就会把本来解开的环重新接上。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'
import { isTestFile } from './testFiles.mjs'

const ROOT = new URL('../../', import.meta.url)
const SRC = new URL('../../crates/app/src/', ROOT)

// ---------------------------------------------------------------------------
// 源码语料：剥注释 / 字符串 / 字符字面量 / `#[cfg(test)]` 之后的生产代码
// ---------------------------------------------------------------------------

/** 剥掉注释与字面量，保留标识符与语法（手写扫描器：正则处理不了原始字符串与生命周期）。 */
function stripRust(src) {
  let out = ''
  let i = 0
  const n = src.length
  while (i < n) {
    const c = src[i]
    // 原始字符串 r"..." / r#"..."# / br#"..."#
    if ((c === 'r' || (c === 'b' && src[i + 1] === 'r')) && (src[i + 1] === '"' || src[i + 1] === '#')) {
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
      // 字符字面量 vs 生命周期：`'a'` 是字面量，`'a` 后跟标识符是生命周期。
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

/** 目录下的全部 `.rs`（递归）。 */
function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (e.name.endsWith('.rs')) out.push(p)
  }
  return out
}

const SRC_DIR = path.join(new URL('../../crates/app/src/', import.meta.url).pathname.replace(/^\//, ''), '')

/** `模块 -> Set(依赖模块)`：只算生产代码里的真实 `crate::X` 引用。 */
function buildGraph() {
  const graph = new Map()
  for (const abs of walk(SRC_DIR)) {
    const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
    if (isTestFile(rel)) continue
    const top = rel.split('/')[0].replace(/\.rs$/, '')
    let src = stripRust(readFileSync(abs, 'utf8'))
    const cut = src.indexOf('#[cfg(test)]')
    if (cut >= 0) src = src.slice(0, cut)
    if (!graph.has(top)) graph.set(top, new Set())
    for (const m of src.matchAll(/crate::([a-z_][a-z0-9_]*)/g)) {
      if (m[1] !== top) graph.get(top).add(m[1])
    }
  }
  return graph
}

// ---------------------------------------------------------------------------
// 分层约定
// ---------------------------------------------------------------------------
// 反向对照（2026-11-15 实测，三处）：① 给 `db/sessions.rs` 加 `use crate::routes;` →
// 「基础层不得依赖领域/编排/接口层」报 `db -> routes`；② 给 `event.rs` 加 `use crate::db;` →
// 「契约层不得依赖任何业务模块」报 `event -> db`；③ 给 `tool_catalog.rs` 加 `use crate::autopilot;`
// → 「反向边只允许登记在案」报 `tool_catalog -> autopilot`。三处都点名且只红对应那条。
//
// 反向对照（2026-12，`contracts` 加入契约层那次，两处）：④ 给 `contracts.rs` 追加
// `let _ = crate::db::paths_probe_marker();` → 「契约层」报 `contracts -> db`（还原转绿）；
// ⑤ 把下面 `contractTargets` 那一条过滤去掉 → `tools -> contracts` 与
// `tool_catalog -> contracts` 被当成未登记的反向债报红（还原转绿）。

/** 契约层：不得依赖任何业务模块（`event` 只依赖 serde，`http_respond` 只依赖 axum，
 *  `contracts` 只依赖 serde）。
 *
 *  `contracts` 2026-12 从已删除的 `crates/common` 并进来（ToolDef / ExecuteResponse / ImagePart），
 *  从第一天起就是零业务依赖：它被工具层、目录层、插件、MCP 从四面八方引用，
 *  一旦它自己反向依赖其中任何一个，那一圈就成了环。 */
const CONTRACT_MODULES = ['event', 'http_respond', 'contracts']

/**
 * 基础层：可以互相依赖，但**不得**依赖领域/编排/接口层。
 *
 * 逐条理由（都是真实发生过或明确不成立的方向）：
 * - `db` 持久层：不得调磁盘层（`snapshots`）、接口层（`routes`）、执行器（`agent`）——
 *   `db → routes` 与 `db → snapshots` 都真实存在过，2026-11 打断。
 * - `llm`：不得依赖 `context`（压缩策略）；估算迁到 `llm/tokens` 前是真的反向边。
 * - `thinking`：不得依赖 `settings`（规则与类型只能 settings → thinking）。
 * - `text` / `clock` / `paths`：纯工具，不应知道任何业务概念。
 */
const BASE_MODULES = ['db', 'llm', 'thinking', 'text', 'clock', 'paths', 'encoding', 'glob', 'tool_schema', 'protocol_tools',
  // `tokens`：本地认证 token 的虚拟标识与遮蔽判据。它是**基础能力**（工具层、agent 层与 llm 层
  // 都要调它），自己只依赖 `paths` / `encoding` / `contracts`；一旦它反向依赖工具或编排层，
  // 「真实 token 只出现在配置与执行里」这条判据就会开始跟着业务漂移。
  'tokens']
const BASE_FORBIDDEN = new Set([
  'agent', 'routes', 'runs', 'tools', 'tool_catalog', 'state', 'mcp', 'plugins',
  'skills',
  'commands', 'finish', 'todo', 'ask', 'system_prompt', 'prompt_render',
  'prompt_builtin', 'memory', 'rules', 'identity', 'security_placeholder_unused',
])

/** 登记在案的架构债：每条都必须写明为什么现在不打断。 */
const KNOWN_REVERSE_EDGES = new Map([
  [
    'tool_catalog -> agent',
    '内置工具目录要给出 mcp_reconnect 的定义；该定义暂住 agent（真正的家应是工具层）',
  ],
  ['tool_catalog -> skills', '同上：条件性工具 use_skill 的定义来自 skills'],
  ['tool_catalog -> commands', '同上：条件性工具 use_command 的定义来自 commands'],
  ['tool_catalog -> finish', '同上：协议工具 finish_task 的定义来自 finish'],
  ['tool_catalog -> todo', '同上：协议工具 todo_write 的定义来自 todo'],
  ['tool_catalog -> tools', '装配要问 tools::pipeline 的门禁，这是同一判据的共用点'],
  ['tool_catalog -> llm', '工具 schema 的类型就是 llm::ToolSchema（目录直接产出可下发形状）'],
  ['tool_catalog -> workspaces', '只读回退判据 dir_exists 的唯一实现在 workspaces'],
  ['tools -> workspaces', '只读回退判据 dir_exists 的唯一实现'],
  ['tool_catalog -> pipeline', '下发闸门与执行期判据必须同一实现'],
  ['tools -> protocol_tools', '动态注册不得顶掉协议工具'],
  ['tools -> llm', 'mcp_reconnect 的工具定义产出 llm::ToolSchema'],
  ['tools -> encoding', '文件类工具要读任意编码的文本'],
  ['tools -> glob', 'search_code 的 include 过滤用 glob 通配判据（纯字符串匹配，无文件系统访问）'],
  [
    'tools -> win_dialog',
    '桌面壳的探测/聚焦是 Win32 调用（窗口枚举、前台抢占），实现必须落在 win_dialog（对话框前台化与它同一套 API）；工具层只持判据',
  ],
  ['tools -> tool_catalog', '外部工具全名的拼/拆唯一实现住 tool_catalog，mcp/插件反引用它'],
  ['tools -> ask', '内置工具集持有提问注册表（ask 是它的一个工具）'],
  ['tools -> tool_catalog', '动态注册不得顶掉协议工具，判据在 tool_catalog'],
  ['tools -> workspaces', '工作区存在性判据'],
  ['tools -> tempfiles', '命令执行的临时落盘要按时间窗回收'],
  ['tools -> text', '工具实现的截断/安全落盘'],
  ['tools -> tokens', '统一漏斗要在入参还原与结果遮蔽处调 token 判据；判据唯一实现住 tokens（基础层），工具层只调它'],
  ['tools -> paths', 'AHK 语言服务的解包目标住在数据目录下（唯一实现 `paths::data_dir`），工具要把它落盘'],
  ['rules -> tools', '规则正文要过工具下发同一判据（见 `.coder/rules/系统指令构建.md`）'],
  ['memory -> tools', '同上：记忆索引的注入判据与工具下发同源'],
  ['finish -> tools', '协议工具的参数 schema 用 tools::schema DSL'],
  ['todo -> tools', '同上'],
  ['commands -> tools', '同上，且读取走 tools::encoding 的解码'],
  ['skills -> tools', '同上'],
  ['plugins -> tool_catalog', '外部工具全名的拼装/拆分唯一实现'],
  ['mcp -> tool_catalog', '同上'],
  ['mcp -> tools', 'MCP 工具定义要并入内置工具集'],
  ['mcp -> pins', '项目级配置按会话 cwd 解析时要读工作区'],
  ['mcp -> db', '项目级配置读取走 Db'],
  ['state -> mcp', 'AppState 持有 MCP 管理器（进程装配层）'],
  ['state -> plugins', '同上'],
  ['state -> tools', '同上'],
  ['state -> tool_catalog', '同上（schema 缓存）'],
  ['state -> runs', '同上'],
  ['state -> resident', '同上'],
  ['state -> model_catalog', '同上'],
  ['state -> db', '同上'],
])

const cases = []
const t = (name, fn) => cases.push([name, fn])

const graph = buildGraph()

t('自检：扫到了足量模块与依赖边（路径写错会让所有规则对着空集通过）', () => {
  assert.ok(graph.size >= 40, `只扫到 ${graph.size} 个顶层模块——路径可能不对`)
  let edges = 0
  for (const deps of graph.values()) edges += deps.size
  assert.ok(edges >= 100, `只扫到 ${edges} 条依赖边——剥注释/切分逻辑可能失配`)
})

t('契约层（event / http_respond / contracts）不得依赖任何业务模块', () => {
  const bad = []
  for (const m of CONTRACT_MODULES) {
    const deps = graph.get(m)
    assert.ok(deps, `找不到模块 ${m}——它被改名或删除了，本判据已失联`)
    for (const d of deps) bad.push(`${m} -> ${d}`)
  }
  assert.deepEqual(
    bad,
    [],
    '契约模块必须零业务依赖（它们同时被多层引用，长出依赖就会把解开的环重新接上）：\n  ' +
      bad.join('\n  '),
  )
})

t('基础层不得依赖领域 / 编排 / 接口层', () => {
  // `protocol_tools` 的职责就是「说出两个协议工具叫什么」，因此它必须读那两个
  // 定义模块——这是它存在的意义，不是反向依赖。其余基础模块仍然受限。
  const EXEMPT = new Map([['protocol_tools', new Set(['todo', 'finish'])]])
  const bad = []
  for (const m of BASE_MODULES) {
    const deps = graph.get(m)
    if (!deps) continue
    for (const d of deps) {
      if (EXEMPT.get(m)?.has(d)) continue
      if (BASE_FORBIDDEN.has(d)) bad.push(`${m} -> ${d}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '这些依赖方向会让基础层反向依赖调用者（历史上 db→routes、db→snapshots、llm→context、\n' +
      'thinking→settings 都真实存在过，且不会让任何测试变红）。\n' +
      '修法：把被依赖的那一小块下沉到基础层，或改成「返回数据、调用方执行副作用」。\n  ' +
      bad.join('\n  '),
  )
})

t('反向边只允许登记在案的那几条（新增反向边必须红）', () => {
  // 「反向」的判据：领域/编排模块被基础层或契约层依赖的具体清单在上两条；
  // 这里守的是**工具目录一族**：除登记过的边之外，不得再长出跨层回指。
  const registered = new Set(KNOWN_REVERSE_EDGES.keys())
  const actual = []
  for (const [from, deps] of graph) {
    for (const to of deps) {
      if (from === to) continue
      // 只关心「工具目录一族」与「被它反向指到的模块」之间的边
      if (from === 'tool_catalog' || from === 'tools' || from === 'tools/pipeline') {
        actual.push(`${from} -> ${to}`)
      }
    }
  }
  // `tools/pipeline` 在 ts 侧按顶层目录名聚合，这里统一成 `tools`
  const normalized = actual.map((e) => e.replace('tools/pipeline ->', 'tools ->'))
  const known = new Set([...KNOWN_REVERSE_EDGES.keys()].filter((e) => e.startsWith('tools')))
  const unregistered = [...new Set(normalized)].filter((e) => !known.has(e))
  // 只报「指向业务模块」的新边；指向 text/tempfiles 这类工具族内部的边已在登记表里。
  //
  // **契约层不是反向边**（2026-12）：任何层都可以用 `ToolDef` / `ExecuteResponse` /
  // 事件类型 / 响应助手，那是自上而下的合法方向。把它们登进 KNOWN_REVERSE_EDGES
  // 会把「合法方向」写成「待还的债」，后人会当真去还。
  const contractTargets = new Set(CONTRACT_MODULES)
  const suspicious = unregistered.filter(
    (e) =>
      !KNOWN_REVERSE_EDGES.has(e) &&
      !e.startsWith('tools -> text') &&
      !e.startsWith('tools -> tempfiles') &&
      !contractTargets.has(e.split(' -> ')[1]),
  )
  assert.ok(
    registered.size >= 20,
    `登记表只有 ${registered.size} 条——表被删空了，本判据会变成摆设`,
  )
  assert.deepEqual(
    suspicious,
    [],
    '工具目录一族长出了新的跨层依赖，且没有登记进 KNOWN_REVERSE_EDGES。\n' +
      '如果它确实必要，在登记表里加一行并写明理由；否则把定义搬到工具层。\n  ' +
      suspicious.join('\n  '),
  )
})

await runCases(cases)
