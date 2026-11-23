// 文档契约：`docs/DESIGN-architecture.md` 引用的骨架符号必须真实存在于源码。
//
// 为什么需要（这条是文档类缺陷的唯一防线）：
//   架构文档的价值全在「名字对得上」——文档里写 `RunManager::ensure_active`，
//   而代码里这个函数已被重命名/删除时，读者会照着一份**看起来还很权威**的说明去改代码，
//   表现为「按文档改了，编译不过 / 行为不对」。Rust 编译器不检查注释与 markdown，
//   所以这类漂移只能靠测试钉住。
//
// 与既有的两道文档契约同源：`uiCopy.test.mjs`（CONFIGURATION §1.5 措辞）、
// 已删除的 `runChanges.test.mjs` 曾守「snapshots kind 必须出现在 CONFIGURATION」，随任务级撤销一并移除。
//
// 取向：**宁可漏报，不可误报**。只钉文档中明确作为「符号」写出的锚点，
// 且断言的是「在源码里找得到」，不做行号/顺序断言（那些必然随重构漂移）。
import fs from 'node:fs'
import path from 'node:path'
import assert from 'node:assert'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const rel = (p) => new URL(p, ROOT)
const read = (p) => fs.readFileSync(rel(p), 'utf8')

const DOC = 'docs/DESIGN-architecture.md'

// 统一的用例执行器：`gates/run-all.mjs` 靠「末行打印『全部 N 个用例通过』」证明门禁
// 真的跑过用例（退出码 0 ≠ 检查过东西）。四段断言各登记为一个用例。
const cases = []
const t = (name, fn) => cases.push([name, fn])
const doc = read(DOC)

// 锚点匹配必须带**标识符边界**，不能用 `includes`。
//
// 为什么（这条是实测摔出来的，勿改回 includes）：
//   反向对照把源码里的 `pub fn check` 改成 `pub fn check_renamed_zz` 后，测试竟然**仍然放行**
//   ——`includes('pub fn check')` 命中的是 `check_renamed_zz` 的前缀。这正是本文档最容易
//   发生的漂移（函数被改名、名字里多带一个后缀），用子串匹配等于对这类漂移完全不设防，
//   而它会以「测试全绿」的形式给出虚假的安全感。
//   边界只在锚点首/尾是标识符字符时加（`tag = "type"` 这类以引号结尾的不加）。
const isWordChar = (c) => /[A-Za-z0-9_]/.test(c)
function needleRegex(needle) {
  const esc = needle.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const head = isWordChar(needle[0]) ? '\\b' : ''
  const tail = isWordChar(needle[needle.length - 1]) ? '\\b' : ''
  return new RegExp(head + esc + tail)
}

// ---------------------------------------------------------------------------
// 1) 文档锚点 ↔ 源码符号（每条：文档里的说法 → 必须在哪个文件里找到什么）
// ---------------------------------------------------------------------------
const ANCHORS = [
  // 事件契约单一来源
  ['event.rs::ChatEvent', 'crates/app/src/event.rs', 'pub enum ChatEvent'],
  ['ChatEvent 带 type tag', 'crates/app/src/event.rs', 'tag = "type"'],
  // 任务生命周期
  ['runs::ensure_active', 'crates/app/src/runs/mod.rs', 'fn ensure_active'],
  ['runs::sink_for_session', 'crates/app/src/runs/mod.rs', 'fn sink_for_session'],
  ['runs::sink_for_run', 'crates/app/src/runs/mod.rs', 'fn sink_for_run'],
  ['runs::create_with_images', 'crates/app/src/runs/mod.rs', 'fn create_with_images'],
  ['agent::spawn_run', 'crates/app/src/agent', 'fn spawn_run'],
  ['agent::run_dispatch', 'crates/app/src/agent', 'fn run_dispatch'],
  ['agent::run_exec', 'crates/app/src/agent', 'fn run_exec'],
  ['agent::finalize_run', 'crates/app/src/agent', 'fn finalize_run'],
  ['agent::promote_queued_run', 'crates/app/src/agent', 'fn promote_queued_run'],
  ['agent::execute_tool_round', 'crates/app/src/agent', 'fn execute_tool_round'],
  ['agent::persist_tool_results', 'crates/app/src/agent', 'fn persist_tool_results'],
  ['agent::CapabilitySnapshot', 'crates/app/src/agent', 'struct CapabilitySnapshot'],
  // 门禁单一判据
  ['pipeline::Pipeline::check', 'crates/app/src/pipeline.rs', 'pub fn check'],
  ['pipeline::MUTATING_TOOLS（工作区不存在⇒只读）', 'crates/app/src/pipeline.rs', 'pub const MUTATING_TOOLS'],
  ['identity::load（.coder/system.md + append_system.md）', 'crates/app/src/identity.rs', 'pub fn load'],
  // 持久化（P4 起 `db/` 也是目录：types/sessions/runs/inputs/messages/stats/storage/schema）
  ['db::create_run_if_idle', 'crates/app/src/db', 'fn create_run_if_idle'],
  ['db::finish_run_or_log', 'crates/app/src/db', 'fn finish_run_or_log'],
  ['单一活跃 run 的唯一索引', 'crates/app/src/db', 'idx_runs_one_active'],
  // 进程装配（P5 起 `crates/app` 也是目录式拆分：子模块是 crate 根的**兄弟**，
  // 锚点因此按符号实际所在的文件写；`lib.rs` 只留模块声明与入口，`main.rs` 是薄壳）
  ['main::bootstrap', 'crates/app/src/boot.rs', 'async fn bootstrap'],
  ['main::serve_swappable', 'crates/app/src/app.rs', 'async fn serve_swappable'],
  ['main::recover_runs', 'crates/app/src/runner.rs', 'fn recover_runs'],
  ['main::spawn_maintenance', 'crates/app/src/boot.rs', 'fn spawn_maintenance'],
  ['accept 非阻塞取连接', 'crates/app/src/app.rs', 'now_or_never'],
  ['运行期可换的监听器句柄', 'crates/app/src/watch.rs', 'fn lan_listener'],
  ['attach ConnectInfo（漏注入会让本机也 401）', 'crates/app/src/app.rs', 'ConnectInfo'],
  // 常驻自愈
  ['resident::drive', 'crates/app/src/resident.rs', 'pub async fn drive'],
  // 鉴权
  ['auth::gate', 'crates/app/src/auth.rs', 'pub async fn gate'],
  ['回环判定', 'crates/app/src/auth.rs', 'fn requires_token'],
  ['放行路径判定', 'crates/app/src/auth.rs', 'fn exempt'],
  // SPA/API 分流（P5 起 `routes/` 也是目录：table/health/sessions/chat/settings/catalog/webassets）
  ['routes::is_api_path', 'crates/app/src/routes', 'fn is_api_path'],
  // 前端
  ['前端终态判据', 'frontend/src/live/finalize.ts', 'terminal'],
]

const misses = []
for (const [label, file, needle] of ANCHORS) {
  // `file` 可以是**文件**也可以是**目录**（P2 起 `agent/` 下的符号会继续被切成子模块，
  // 写死某个文件名会让「再拆一次」就必须改这张表）。目录形态下把该目录的
  // 全部 `.rs` 拼接后判——判据仍是「这个符号在它声明的模块里真实存在」，只是不再钉死文件名。
  let src
  const abs = rel(file)
  // `rel()` 返回 `URL` 对象；`readdirSync` / `path.join` 要**字符串路径**，
  // 直接传 URL 会报 `ERR_INVALID_ARG_TYPE`。统一用 `fileURLToPath` 转成路径再拼。
  src = fs.statSync(abs).isDirectory()
    ? (() => {
        const dir = fileURLToPath(abs)
        return fs
          .readdirSync(dir)
          .filter((f) => f.endsWith('.rs'))
          .map((f) => fs.readFileSync(path.join(dir, f), 'utf8'))
          .join('\n')
      })()
    : read(file)
  if (!needleRegex(needle).test(src)) misses.push(`${label}  →  ${file} 里找不到 \`${needle}\``)
}
t('① 文档锚点 ↔ 源码符号', () => {
assert.deepStrictEqual(
  misses,
  [],
  `${DOC} 引用了源码里已不存在的符号（改完代码请同步文档，或改掉文档里的说法）：\n  - ` +
    misses.join('\n  - '),
)
})

// ---------------------------------------------------------------------------
// 2) 文档里出现的「裸名字」至少要真的在源码里找得到（防止整体性笔误）
// ---------------------------------------------------------------------------
const ticked = [...doc.matchAll(/`([^`\n]+)`/g)].map((m) => m[1])
const looksLikeRustSymbol = (s) =>
  /^(?:[A-Z][A-Za-z0-9]*|[a-z][a-z0-9_]*|[A-Za-z][A-Za-z0-9]*::[a-z_]+|[a-z][a-z0-9_]*\(\))$/.test(s) &&
  s.length > 2

const RUST_SRC = (function collect(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) collect(p, out)
    else if (e.name.endsWith('.rs')) out.push(fs.readFileSync(p, 'utf8'))
  }
  return out.join('\n')
})(rel('crates/app/src').pathname.replace(/^\//, ''))

const orphan = []
for (const raw of new Set(ticked)) {
  const s = raw.replace(/\(\)$/, '')
  if (!looksLikeRustSymbol(s)) continue
  const last = s.split('::').pop()
  if (last.length < 3) continue
  // 同样用边界匹配：`check` 不该被 `check_renamed_zz` 满足
  if (!needleRegex(last).test(RUST_SRC)) orphan.push(raw)
}
t('② 文档里的裸名字在源码里找得到', () => {
// **自检**：若 `looksLikeRustSymbol` 或反引号提取失配，下面这条会对着空集恒绿。
// 2026-11-24 实测本仓是 153 条；门槛定 100 留余量，跌破说明判据退化了。
const checked = [...new Set(ticked)].filter((r) => {
  const s = r.replace(/\(\)$/, '')
  return looksLikeRustSymbol(s) && s.split('::').pop().length >= 3
}).length
assert.ok(checked >= 100, `只判定了 ${checked} 个名字（实测应约 153）——提取正则失配，本条会假绿`)
assert.deepStrictEqual(
  orphan,
  [],
  `${DOC} 里这些名字在 crates/app/src 下找不到（疑似笔误或已重命名）：\n  - ` + orphan.join('\n  - '),
)
})

// ---------------------------------------------------------------------------
// 3) 登记一致性：docs/ 下每个 DESIGN-*.md 都必须在 docs/README.md 的表里出现
//    （否则「按命名约定新写的 DESIGN 文档必须登记」只是口头纪律）
// ---------------------------------------------------------------------------
const docsDir = rel('docs').pathname.replace(/^\//, '')
const designFiles = fs.readdirSync(docsDir).filter((f) => /^DESIGN-.*\.md$/.test(f))
const index = read('docs/README.md')
const unregistered = designFiles.filter((f) => !index.includes(f))
t('③ DESIGN 文档必须登记进 docs/README.md（且表里无死链）', () => {
assert.deepStrictEqual(
  unregistered,
  [],
  `docs/ 下的设计文档未登记到 docs/README.md 的定位表（新写的 DESIGN 文档必须登记并写明时效）：\n  - ` +
    unregistered.join('\n  - '),
)

// 反向：表里提到的 DESIGN 文件必须真实存在（防止改名后表里留死链）。
// 只看**表格行**（以 `|` 开头）：正文与命名约定里另有通配形式（`DESIGN-*.md`、
// `DESIGN-<主题>.md`），它们不是文件引用，一并收进来会变成误报。
const tableRows = index.split(/\r?\n/).filter((l) => l.trimStart().startsWith('|'))
const linked = tableRows.flatMap((l) => [...l.matchAll(/`(DESIGN-[^`]+?\.md)`/g)].map((m) => m[1]))
const dangling = [...new Set(linked)].filter((f) => !fs.existsSync(path.join(docsDir, f)))
assert.deepStrictEqual(
  dangling,
  [],
  `docs/README.md 的表里指向了不存在的文件：\n  - ` + dangling.join('\n  - '),
)
})

// ---------------------------------------------------------------------------
// 4) 架构文档必须声明自己的时效定位（约定：现状描述 or 历史记录）
// ---------------------------------------------------------------------------
t('④ 架构文档必须声明时效定位', () => {
assert.ok(
  /时效定位/.test(doc) && /现状描述/.test(doc),
  `${DOC} 必须在开头写明时效定位（「现状描述」或「历史记录」）——docs/README.md 的命名约定要求`,
)
// 规模读数：单独打成一行，失败时也能看出扫了多少（不影响用例计数）
console.log(
  `  规模：${ANCHORS.length} 个锚点 + ${new Set(ticked).size} 个反引号符号 + ${designFiles.length} 篇 DESIGN 登记`,
)
})

/**
 * 架构文档 §2 的 `routes/` 关心点清单必须与实际文件一一对应。
 *
 * 为什么需要（2026-11-24 实测）：那一行原先只列了 7 个（`runs` / `files` / `mcp_plugins` /
 * `prompt` / `tool_registry` / `tasks` / `respond`），而 `routes/` 下实际有 16 个关心点文件。
 * 漏掉的 9 个让读者以为 HTTP 面只有那 7 块——而「改代码时先定位层次」正是这张表的用途，
 * 按它去找会找不到入口。
 *
 * 判据两侧取实况：目录里的 `routes/*.rs`（排除装配点 `mod` / `table` 与测试）⇄
 * 文档 §2 那行反引号里列出的名字。双向差集。
 *
 * 反向对照（2026-11-24 实测）：从文档那行删掉 `sessions` → 红并点名 `sessions`。
 */
t('⑤ 架构文档的 routes 关心点清单与实际文件一致', () => {
  // `ROOT` 是 `URL` 对象——`readdirSync` 要字符串路径（同文件 §① 的 `fileURLToPath` 用法）。
  const dir = fileURLToPath(new URL('crates/app/src/routes', ROOT))
  const actual = fs.readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && e.name.endsWith('.rs'))
    .map((e) => e.name.slice(0, -3))
    .filter((n) => n !== 'mod' && n !== 'table' && !n.includes('test'))
  assert.ok(actual.length >= 10, `routes/ 下只找到 ${actual.length} 个关心点文件（<10）`)

  const line = doc.split(/\r?\n/).find((l) => l.includes('| HTTP 面 |'))
  assert.ok(line, '架构文档里找不到「| HTTP 面 |」那一行——表格改名后判据已失联')
  const declared = new Set([...line.matchAll(/`([a-z_]+)`/g)].map((m) => m[1]))
  // 那行还写了目录名与两个装配点——它们不是「关心点」，不参与对账。
  declared.delete('routes')
  declared.delete('mod')
  declared.delete('table')
  assert.ok(declared.size >= 10, `文档只列出 ${declared.size} 个关心点（<10）`)

  const onlyFs = actual.filter((n) => !declared.has(n)).sort()
  const onlyDoc = [...declared].filter((n) => !actual.includes(n)).sort()
  const msgs = []
  if (onlyFs.length) msgs.push('目录里有、文档没列（按表找不到入口）：' + onlyFs.join(', '))
  if (onlyDoc.length) msgs.push('文档列了、目录里没有（死名字）：' + onlyDoc.join(', '))
  assert.deepEqual(msgs, [], msgs.join('\n  '))
})


/**
 * 架构文档 §2 的层表必须覆盖 `crates/app/src` 下的**每一个顶层模块**。
 *
 * 为什么需要（2026-11-24 实测）：上一轮发现 `routes/` 那行列了 7 个实际有 16 个，
 * 修完后顺手扫整张表——另有 32 个顶层模块一次都没出现，包括 `llm/`（上游调用）、
 * `context/`（压缩）、`memory.rs`（记忆）、`git/`（仓库读数）这些**整层能力**。
 * 新人在「先在表里定位层次」这一步就会走空，而表本身看起来是完整的。
 *
 * 判据：`crates/app/src` 的顶层目录 + 顶层 `.rs` ⇄ 层表所有行的反引号名字。
 * 允许豁免的只有两类，都必须写在下面的 `EXEMPT` 里并给理由：
 *   ① 模块根与测试辅助（`lib` / `main` / `test_support`）；
 *   ② 不构成「一层」的小工具（各 1-2 个调用点、无独立职责）。
 *
 * 反向对照（2026-11-24 实测）：把层表里 `llm/` 那一格删掉 → 红并点名 `llm`。
 */
t('⑥ 架构文档的层表覆盖每个顶层模块', () => {
  const EXEMPT = new Map([
    ['lib', '模块根：只放 mod 声明与重导出'],
    ['main', '二进制入口：一行'],
    ['test_support', '测试辅助，不是生产层'],
    // 下面是「够不上单独一层」的小工具：职责单一、无跨模块编排。
    ['text', '截断与原子落盘的纯函数（被多处引用，但本身不构成一层）'],
    ['clock', '时间格式化纯函数'],
    ['http_respond', 'HTTP 错误出口（§2 的 HTTP 面一行已描述）'],
    ['win_dialog', 'Win32 窗口操作（对话框置前 / 进程枚举），平台绑定'],
    ['folders', '用户目录与盘符探测，平台绑定'],
    ['panic_guard', 'panic 钩子安装'],
    ['tempfiles', '临时文件清理纯函数'],
    ['logging', '日志双写与轮转（§7 的「可观测性」已描述）'],
    ['encoding', '编码探测与解码纯函数'],
    ['frontmatter', 'Markdown frontmatter 解析纯函数'],
    ['glob', '通配符匹配纯函数'],
    ['workspaces', '工作区路径归一与存在性判定'],
    ['pins', '置顶工作区读写'],
    ['toast', '原生通知发送'],
    ['title', '会话标题生成'],
    ['internal_docs', '内置文档落盘'],
    ['tool_schema', 'JSON Schema 构造辅助'],
    ['tool_catalog', '工具分组与 schema 缓存'],
    ['tool_assembly', '工具集合装配'],
    ['session_models', '会话级模型绑定'],
    ['session_presets', '会话级预设绑定'],
    ['ask', '用户提问工具（§2「领域能力」一行已覆盖工具层）'],
    ['commands', '自定义命令（同上）'],
    ['finish', '交付契约（同上）'],
    ['todo', '待办工具（同上）'],
    ['protocol_tools', '协议工具（同上）'],
    ['models', '模型配置读写'],
    ['settings', '设置键读写（§2「外部配置」一行已描述）'],
    // `event.rs` 在表**外**紧跟着的那段专门讲（「唯一的事件契约来源」），
    // 单列一行会与那段重复。
    ['event', '事件契约：§2 表后那段专门描述，不重复列进层表'],
  ])

  const srcDir = fileURLToPath(new URL('crates/app/src', ROOT))
  const actual = fs
    .readdirSync(srcDir, { withFileTypes: true })
    .map((e) => (e.isDirectory() ? e.name : e.name.endsWith('.rs') ? e.name.slice(0, -3) : null))
    .filter(Boolean)
  assert.ok(actual.length >= 50, `顶层模块只有 ${actual.length} 个（<50）——路径或读法变了`)

  const start = doc.indexOf('| 层 | 目录/文件 |')
  assert.ok(start > 0, '架构文档里找不到层表表头——表格改名后判据已失联')
  const end = doc.indexOf('\n\n', start)
  const table = doc.slice(start, end > 0 ? end : undefined)

  const mentioned = new Set()
  for (const m of table.matchAll(/`([^`]+)`/g)) {
    let v = m[1].trim()
    if (v.endsWith('.rs')) v = v.slice(0, -3)
    if (v.includes('::')) v = v.split('::')[0]
    if (v.includes('/')) v = v.split('/')[0]
    if (v) mentioned.add(v)
  }
  assert.ok(mentioned.size >= 20, `层表只解析到 ${mentioned.size} 个模块名（<20）`)

  const missing = actual.filter((n) => !mentioned.has(n) && !EXEMPT.has(n))
  assert.deepEqual(
    missing,
    [],
    '这些顶层模块不在架构文档的层表里（读数：实际 ' +
      actual.length +
      ' 个，表里 ' +
      mentioned.size +
      ' 个）。\n' +
      '新增一层就加一行；只是小工具就加进本用例的 EXEMPT 并写清理由。\n  ' +
      missing.join('\n  '),
  )
})

await runCases(cases)
