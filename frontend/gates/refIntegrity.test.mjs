// 跨载体门禁：`.coder/memory/`、`.coder/rules/`、`docs/`、前端源码注释、**Rust 注释**里的
// **引用**必须指得到真东西。
//
// 为什么需要它（三类都是静默失效，编译/测试都不报）：
//   ① **记忆双链**：`[[某条目]]` 指向一个已经改名/删除的记忆文件——读者点不到，而这是
//      2026-10-18 删 specs 后真实发生过的形态（本仓的规则与记忆互为索引）。
//   ② **代码符号**：记忆/规则里写 `foo.rs::bar` 或裸 `SOME_CONST`，而那个函数/常量已被
//      重构掉——读者按名字搜源码只会扑空（本轮实测抓到 `modeSuffix` 从未存在过、
//      `EXPECTED_BYTES` 已随重构消失）。
//   ③ **文件路径**：反引号里写 `crates/app/src/x.rs` 而文件已删、或 markdown 相对链接
//      指向 `./gone.md`——`architectureDoc.test.mjs` 只管 `docs/README.md` 的 DESIGN 表，
//      其余位置无人把守。
//
// 判据（每一条都做过反向对照，见文件末「实测记录」）：
//   · 双链：目标名必须等于某个记忆文件（顶层）去掉扩展名的名字；
//     Cargo 清单键（`[[bin]]` 等）与示例占位不算双链。
//   · 代码符号：名字必须出现在 `crates/app/src` + `frontend/src` + `frontend/gates` 的
//     源码语料里。**排除「历史声明」**——句子里带「已不存在/已删除/已移除/旧称/不再」的
//     是有意保留旧名（本仓规则明确要求保留它们，否则读者会到处找）。
//   · 文件路径：按仓库根解析（前端文件额外试 `frontend/` 前缀），markdown 相对链接按
//     所在目录解析。**排除「运行期用户可能创建的位置」**（`.coder/system*.md`、`.coder/mcp.json`、
//     `.coder/tools.json`、`.coder/modes/`、`.coder/agents/`、`.coder/tmp/`、`specs/`）
//     ——它们「现在不存在」是正常状态，不是断链。
//     注意 `.pi/` 已从白名单删除：兼容层整份移除后，仍写 `.pi/...` 就是指向一个
//     本仓**不支持**的路径，应当判红（否则旧说明会永久残留而无人发现）。
//   · Rust 注释路径（§⑥″）：整行注释（行首 `//`）里以 `crates/` 开头的反引号路径必须落地，
//     含 `*` 的形态按 glob 问「crates 下有没有文件匹配」。**这是 D1–D3 那类缺陷的守卫**：
//     ③⑤⑥ 三种扫描面都不含 `crates/**`，于是模块文档里写着一个已删除的目录，
//     读者照做而零反馈。刻意不设白名单（理由与反向对照写在用例上方）。
//   · Rust 注释里的**跨载体引用**（§⑥‴）：同一批注释里的 `.coder/memory/x.md`、
//     `.coder/rules/x.md`、`docs/x.md`、`frontend/src/x.tsx` 也必须落地。⑥″ 只认 `crates/`
//     前缀，于是「判读方法见 `.coder/memory/某记忆.md`」这类引用在记忆改名后断得干干净净，
//     而代码、测试、门禁全绿（2026-12 实测 20 处，全是旧记忆名与已重构的前端文件）。
//
// 取向：**宁可漏报，不可误报**（误报会让人直接把这条门禁关掉，等于没有）。
// 因此对所有可疑形态（通配 `*`、花括号展开、省略号、占位符 `<..>`）一律跳过。
import assert from 'node:assert/strict'
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const rel = (p) => path.relative(ROOT, p).replace(/\\/g, '/')

// ---------------------------------------------------------------------------
// 语料收集
// ---------------------------------------------------------------------------

/** 递归收集某目录下的指定扩展名文件（相对仓库根）。 */
function walk(dirRel, exts, out = []) {
  const abs = path.join(ROOT, dirRel)
  if (!existsSync(abs)) return out
  for (const e of readdirSync(abs, { withFileTypes: true })) {
    const childRel = path.posix.join(dirRel, e.name)
    if (e.isDirectory()) {
      if (['node_modules', 'target', '.git', 'dist'].includes(e.name)) continue
      walk(childRel, exts, out)
    } else if (exts.some((x) => e.name.endsWith(x))) {
      out.push(childRel)
    }
  }
  return out
}

/** 记忆/规则文件（顶层，不含子目录的正文扫描；含规则）。 */
const MEM_FILES = [
  ...readdirSync(path.join(ROOT, '.coder/memory'), { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/.test(e.name))
    .map((e) => `.coder/memory/${e.name}`),
  ...readdirSync(path.join(ROOT, '.coder/rules'), { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/.test(e.name))
    .map((e) => `.coder/rules/${e.name}`),
]

/**
 * 双链的合法目标集：记忆文件名（顶层；子目录不入索引，也不该被双链指着）。
 * 从 `MEM_FILES` 派生而不是再 `readdirSync` 一遍：同文件里三份「什么算顶层记忆文件」
 * 曾各写一遍，其中这一份漏了 `/\.(md|txt)$/` 过滤，于是任何非 md/txt 文件成了
 * 合法双链目标却是扫不到的文件（2026-11-21 实测出的漂移）。
 */
const MEM_NAMES = new Set(
  MEM_FILES.filter((f) => f.startsWith('.coder/memory/')).map((f) =>
    path.basename(f, path.extname(f)),
  ),
)

/** docs 文件（含 research/ 子目录）。 */
const DOC_FILES = walk('docs', ['.md'])

/**
 * 用例 ⑩（路径前缀体检）的扫描面：人会去照抄路径的**散文文本**。
 *
 * 含 `AGENTS.md` 与根 `README.md`：它们是每轮全量注入 / 首屏可见的载体，
 * 里面的路径写错比记忆里写错更严重（`AGENTS.md:44` 曾指向不存在的
 * `frontend/src/architectureDoc.test.mjs`，而当时没有任何门禁看得见）。
 */
const SCAN_FILES_FOR_PREFIX = [
  ...MEM_FILES,
  'AGENTS.md',
  'README.md',
  ...DOC_FILES.filter((f) => !f.startsWith('docs/research/')),
]

/**
 * 代码符号判据（用例 ②）要扫的文件集 = 记忆 + 规则 + **本仓 docs**。
 *
 * 为什么带上 docs：docs 里同样大量引用本仓符号（`foo.rs::bar`、裸常量），删函数/改常量名后
 * 它们会静默变成断链。`architectureDoc.test.mjs` 只管 docs/README.md 的 DESIGN 登记表与
 * 架构文档的锚点，**正文里的符号无人把守**。
 *
 * 为什么排除 `docs/research/`：那是**外部项目调研存档**（pi / codex / claude-code / gemini-cli），
 * 里面写的是**上游仓库**的函数与常量名（如 `layers_high_to_low()`、`GEMINI_SYSTEM_MD`），
 * 拿本仓语料去校验必然全红。存档的定位就是「不要当本仓现状读」（见 docs/README.md）。
 */
const SYMBOL_FILES = [
  ...MEM_FILES,
  // `AGENTS.md` 是每轮全量注入的载体，里面的 `main.rs::x` 漂移与记忆里的同等有害。
  // 它此前**不在**扫描面里（只扫记忆/规则/docs），是覆盖面缺口。
  'AGENTS.md',
  ...DOC_FILES.filter((f) => !f.startsWith('docs/research/')),
]

/** 前端源码与脚本（引号里的仓库相对路径要能落地）。
 *
 * `frontend-term` 自 2026-10-27（M0）起也住源码：`contextBudget` / `docLinks` /
 * `instructionDedup` / `stripNoise` 四条仓库门禁已从旧前端树搬到
 * `frontend-term/gates/`（它们本来就不读旧 UI，搬走是为了 M8 删旧树时不丢断言）。
 * 不把新树算进语料，`LATIN_ONLY` 这类只住在新树里的符号会被判成「源码里找不到」——
 * 那不是判据收紧，是扫描面落后于目录搬迁。
 */
const FRONT_FILES = [
  ...walk('frontend/src', ['.ts', '.tsx']),
  ...walk('frontend/gates', ['.mjs']),
  // 仓库脚本：`docs/` 会按名字引用它们定义的环境变量与函数（如 CODER_E2E_MOCK），
  // 不把它们算进语料，那些引用会被判成「源码里找不到」。
  ...walk('tools', ['.mjs', '.ps1']),
]

/** Rust 源码（含兄弟 crate）：注释行里的 `crates/…` 路径由用例 ⑥″ 体检。 */
const CRATE_RS_FILES = walk('crates', ['.rs'])

/**
 * `crates/` 下的**全部文件**（不限扩展名），只给 ⑥″ 的通配符形态用：
 * 注释里常写 `x/yyyy-*.md` 这类模式，判据要问「有没有文件匹配它」。
 */
function walkAll(dirRel, out = []) {
  const abs = path.join(ROOT, dirRel)
  if (!existsSync(abs)) return out
  for (const e of readdirSync(abs, { withFileTypes: true })) {
    const childRel = path.posix.join(dirRel, e.name)
    if (e.isDirectory()) {
      if (['node_modules', 'target', '.git', 'dist', '.venv', '__pycache__'].includes(e.name)) continue
      walkAll(childRel, out)
    } else out.push(childRel)
  }
  return out
}
const CRATE_FILES = walkAll('crates')

/**
 * 工作区里的**兄弟 crate**：一级模块名 → 它的 `src` 目录。
 *
 * 为什么需要（2026-11-19 实测）：`EmbeddedDocs` 当年住在已删的 `crates/common`，而扫描面只有
 * `crates/app/src`，于是在记忆里写 `common::EmbeddedDocs` 会被判成「模块不存在」——
 * 这与 2026-10-27 那次「新树没算进语料」是**同一种失效**：不是判据收紧，是扫描面
 * 落后于目录布局。
 *
 * 2026-12 起已删的 `crates/common` 已并入 `crates/app/src/contracts.rs`（那个 crate 只剩三个类型、
 * 唯一消费者是 app），所以这里只剩 `mdtable`。**不等于机制作废**：`mdtable` 仍是真 crate，
 * 文档里写 `mdtable::…` 必须能找到。新增一个 crate 就要往这里加一行。
 */
const SIBLING_CRATES = { mdtable: 'crates/mdtable/src' }

/** 源码语料：代码符号必须在这几处之一找得到。 */
const CODE_SRC = [
  ...walk('crates/app/src', ['.rs']),
  ...Object.values(SIBLING_CRATES).flatMap((d) => walk(d, ['.rs'])),
  ...FRONT_FILES,
]
  .map((f) => readFileSync(path.join(ROOT, f), 'utf8'))
  .join('\n')

// ---------------------------------------------------------------------------
// 判据用的小工具
// ---------------------------------------------------------------------------



/** 运行期用户可能创建的位置——「现在不存在」是正常状态。 */
const RUNTIME_PATHS = [
  // `.coder/system` / `.coder/append_system` 里只剩**追加段**（`.coder/append_system.md`）：
  // 身份覆盖 `.coder/system.md` 已删除，如实写它的旧说明应当被判成断链，
  // 所以那条前缀不再豁免。
  '.coder/append_system', '.coder/mcp.json', '.coder/tools.json',
  // 工作区级钩子配置：与 `.coder/mcp.json` 同性质——用户在某工作区里建它才存在。
  '.coder/hooks.json',
  '.coder/modes/', '.coder/agents/',
  // `.coder/tmp` 不带尾斜杠：记忆里既有 `<cwd>/.coder/tmp/paste*.txt`，也有裸写成
  // `.coder/tmp` 的（「其 `.coder/tmp` 下的过期文件」）。写成带尾斜杠时后者匹配不上，
  // 于是运行期路径被判成死链——这是本条白名单自身的漏洞，不是引用写错。
  '.coder/tmp',
  // 工作区级技能目录：用户在**某个工作区里**建它才存在（仓里没有是正常状态）。
  // 与 `.coder/agents/` 同性质：**每个工作区各自一份**，不能（也不应）在本仓里存一份。
  '.coder/skills',
  // 目标规格书（`/goal` 留空时读它）：与上面同一性质——它是**用户在某工作区里手写**的
  // 长程任务规格书，本仓自己不产生也不需要存一份。
  '.coder/goal',
  'specs/',
]

const isPlaceholder = (s) => /[*{}<>…[\]]/.test(s)

const escRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
const hasSymbol = (name) => new RegExp(`\\b${escRe(name)}\\b`).test(CODE_SRC)

// ---------------------------------------------------------------------------
// 模块级符号解析（用例 ② 的加严部分，2026-10-25 新增）
// ---------------------------------------------------------------------------
//
// 为什么必须加严：原来的判据只取 `::` 之后的**最后一段**名字，再问「它出现在
// crates/app/src 任意处吗」。于是 `main.rs::spawn_maintenance` 一路绿灯——那个函数
// 确实存在，只是**搬到了 boot.rs**（实测 14 处这种漂移，另有多处指向已删除的
// `modes::*` / `paths::modes_dir`）。读者按记忆去 main.rs 里找，扑空；而门禁说没事。
//
// 新判据：`模块::符号` 里的模块要能解析成 crates/app/src 下的真实文件或目录，
// 且符号必须出现在**那个模块的文件里**。
//
// 覆盖面有意限定在 `模块::符号` 形态（`main.rs::x`、`paths::modes_dir`、
// `mcp/mod.rs::split_full_name`）。`crate::a::b` 这类跨层路径与 `Vec::new` 这类
// 标准库关联函数不在其中——前者要完整类型解析，后者根本不是本仓符号。

/** 不是本仓模块：外部 crate / 标准库 / 语言关键字。 */
//
// **外部 crate 的内部路径靠「首段是 crate 名」表达**（2026-11-16 实测）：`rig_core/error/retry.rs::OVERFLOW`
// 首段 `rig_core` 在这里 → 整条放行。这是**唯一**能精确引用上游源码位置的写法：
// 写 `error/retry.rs::OVERFLOW`（去掉 crate 前缀）会被当成「本仓模块不存在」判红。
// 起因：我在记忆里写「词表取自 rig-core 的 `error/retry.rs::OVERFLOW`」，门禁红；
// 当时只能把整句改写得模糊（「溢出判定表」）——精度丢了，后来人查不到原文。
// 这不是门禁的错（它无法区分「本仓模块忘了前缀」与「上游路径」），而是**约定没写下来**。
const EXTERNAL_MODULES = new Set([
  'serde_json', 'tracing', 'reqwest', 'tauri_build', 'process', 'usize', 'u32', 'u64',
  'i32', 'i64', 'f64', 'f32', 'bool', 'std', 'core', 'tokio', 'str', 'String', 'Option',
  'Result', 'Vec', 'Self', 'fs', 'io', 'env', 'path', 'crate', 'super', 'self', 's',
  'fmt', 'collections', 'sync', 'time', 'cmp', 'HashMap', 'HashSet', 'BTreeMap',
  // 第三方 crate：文档在讲「这一层用的是 axum / serde」，不是本仓断链
  'axum', 'hyper', 'minijinja', 'rusqlite', 'sqlx', 'anyhow', 'thiserror', 'uuid',
  'chrono', 'regex', 'clap', 'rust_embed', 'log', 'tower', 'http_body_util',
  // 拿来做「上游怎么写」参照的 crate（`rig_core/error/retry.rs::X` 这类精确引用）
  'rig_core', 'rig_http', 'rig_reqwest',
])

/** crates 下的全部源文件（仓库相对路径，正斜杠）——含兄弟 crate。 */
const SRC_FILES = [
  ...walk('crates/app/src', ['.rs']),
  ...Object.values(SIBLING_CRATES).flatMap((d) => walk(d, ['.rs'])),
]

/** 文件内容缓存：同一文件常被多条引用解析到。 */
const srcCache = new Map()
function srcText(rel) {
  if (!srcCache.has(rel)) srcCache.set(rel, readFileSync(path.join(ROOT, rel), 'utf8'))
  return srcCache.get(rel)
}

/**
 * 把模块名解析成它包含的源文件集合（模块语义，2026-10-25 实测校准）。
 *
 * 四种形态，按顺序判定：
 *   ① **以 `.rs` 结尾** → 就是这个文件（`mcp/mod.rs` 只指 `mcp/mod.rs` 本身，
 *      不指整个 `mcp/` 目录）。为什么：记忆里写 `mcp/mod.rs::build_servers` 时，
 *      读者会打开 `mcp/mod.rs` 去找——符号搬去 `mcp/building.rs` 了就是漂移，
 *      必须改成现位置，而不是让判据把它算过。
 *   ② **一级名，能解析成目录模块**（`X/mod.rs` 存在，如 `db` / `mcp`）→ 整个子树。
 *   ③ **一级名，能解析成顶层单文件**（`X.rs` 存在，如 `paths`）→ 就那个文件。
 *   ④ **嵌套模块名**（`encoding` 实为 `tools/encoding.rs`、`edit` 实为
 *      `tools/edit/mod.rs`）→ 所有同名 `.rs` 与同名 `…/X/mod.rs` 及其子树的并集。
 *      为什么收：源码里 `encoding::read_text_file_lines` 这种写法在模块内部是**对的**，
 *      报红就是误报，而误报会让人把门禁关掉。
 */
function moduleFiles(modRaw) {
  const mod = modRaw.replace(/^\.\//, '')

  // ⓪ 工作区兄弟 crate 的一级名（`common` / `mdtable`）→ 那个 crate 的 `src` 全部文件
  if (!mod.includes('/') && SIBLING_CRATES[mod]) {
    return SRC_FILES.filter((p) => p.startsWith(`${SIBLING_CRATES[mod]}/`))
  }

  // ① 显式文件
  if (mod.endsWith('.rs')) {
    const rel = mod.startsWith('crates/') ? mod : `crates/app/src/${mod}`
    return SRC_FILES.filter((p) => p === rel)
  }

  const base = mod.startsWith('crates/') ? mod : `crates/app/src/${mod}`

  // ② 目录模块（`X/mod.rs` 存在）
  if (SRC_FILES.includes(`${base}/mod.rs`)) {
    return SRC_FILES.filter((p) => p === `${base}/mod.rs` || p.startsWith(`${base}/`))
  }
  // ③ 顶层单文件
  if (SRC_FILES.includes(`${base}.rs`)) return [`${base}.rs`]

  // ④ 嵌套同名模块：`*/X.rs` 与 `*/X/mod.rs`（含子树）
  const tailFile = `/${mod.split('/').pop()}.rs`
  const tailDir = `/${mod.split('/').pop()}/mod.rs`
  return SRC_FILES.filter(
    (p) =>
      p.endsWith(tailFile) ||
      p.endsWith(tailDir) ||
      p.includes(`${tailDir.replace(/\/mod\.rs$/, '')}/`),
  )
}

/** 定义形态：`fn` / `const` / `static` / `struct` / `enum` / `trait` / `type` / `union` / `mod` / `macro_rules!`。 */
const definitionRe = (sym) =>
  new RegExp(
    `\\b(?:pub(?:\\([^)]*\\))?\\s+)?(?:async\\s+)?(?:unsafe\\s+)?(?:const\\s+)?` +
      `(?:fn|const|static|struct|enum|trait|type|union|mod)\\s+${escRe(sym)}\\b` +
      `|macro_rules!\\s*${escRe(sym)}\\b`,
  )

/**
 * 转出形态：`pub use a::b as sym;`。
 *
 * 为什么要认它：`logging::strip_ansi` 就是 `pub use crate::text::strip_ansi_bytes as strip_ansi`
 * （实测存在）。读者打开 `logging.rs` 能看见这句转发、能顺着找到真实实现，不是断链。
 * 不认转出会把「有意的门面」判死，而误报会让人直接把门禁关掉。
 */
const reexportRe = (sym) =>
  new RegExp(`\\bpub(?:\\([^)]*\\))?\\s+use\\s+[^;\\n]*\\bas\\s+${escRe(sym)}\\s*;`)

/**
 * 该模块里是否有这个符号的**定义**（不是「出现过」）。
 *
 * 判据从「出现过」收紧到「定义/转出在这里」的原因（2026-10-26 实测）：
 * `main.rs::spawn_lan_supervisor` / `sqlite` 那一批全是**调用点**。旧判据问「这个名字
 * 在本文件里出现吗」，于是 `main.rs:189` 的一行调用就让 `main.rs::spawn_lan_supervisor`
 * 一路绿灯——真实定义在 `watch.rs`，读者按引用去 `main.rs` 找实现只会看到一行调用。
 * 42 处这种「只在调用点命中」的引用就是这么漏过去的。
 */
function symbolInModule(mod, sym) {
  const files = moduleFiles(mod)
  if (!files.length) return { found: false, reason: '模块不存在' }
  const mention = new RegExp(`\\b${escRe(sym)}\\b`)
  const def = definitionRe(sym)
  const re = reexportRe(sym)
  const hit = files.some((f) => {
    const src = srcText(f)
    return mention.test(src) && (def.test(src) || re.test(src))
  })
  return { found: hit, reason: hit ? '' : '定义不在该模块内（只命中调用/导入）' }
}

/**
 * 反引号里的仓库相对路径。
 *
 * ⚠️ 这份前缀白名单是**静默失效源**：目录一改名，整族引用就掉出射程之外，
 * 而门禁仍全绿。实测（2026-10-28）：`frontend-term/` 并入 `frontend/` 之后，
 * 规则 / 记忆 / docs 里 12 处 `frontend-term/gates/*.test.mjs` 全部变成死路径，
 * 本文件（路径体检唯一实现）**一处都没报**——因为 `frontend-term` 不在白名单里，
 * 那些反引号片段根本没被当成路径解析。
 *
 * 光把 `frontend-term` 加进来是错的（那只修了这一次）：白名单仍然只能覆盖
 * 「写它的人记得加」的那些目录。真正的守卫是下面的用例 ⑩——它按**顶层目录实况**
 * 反查「被当成路径用、却根本不存在」的前缀，白名单漏了谁就点名谁。
 */
const BACKTICK_PATH = /`((?:docs|crates|frontend|assets|scripts|\.coder)\/[^`\s)\]]+)`/g
const QUALIFIED_SYMBOL = /`((?:[A-Za-z0-9_./-]+\.(?:rs|js|jsx|mjs)|crate)(?:::[A-Za-z0-9_]+)+)`/g
const BARE_SYMBOL = /`([A-Z][A-Z0-9_]{3,}|[a-z][a-z0-9_]{3,}\(\))`/g

/**
 * `模块::符号` 形态（模块级判据的输入）：模块名是「一层或两层的蛇形标识」或「…x.rs」，
 * 符号是任意标识符。不带 `.rs`、不带目录也照样认——记忆里常用的写法就是
 * `` `paths::modes_dir` `` 与 `` `main.rs::spawn_maintenance` ``。
 */
const MODULE_SYMBOL =
  /`((?:[a-z_][a-z0-9_]*(?:\/[a-z_][a-z0-9_]*)?)|(?:[A-Za-z0-9_./-]+\.rs))::([A-Za-z_][A-Za-z0-9_]*)`/g

/** 「历史声明」标记：句子里出现这些词 = 有意保留旧名，不是失效引用。 */
const HISTORICAL = /已不存在|已删除|已移除|已删|旧称|不再|已废弃|曾(?:经)?|原名|旧名|找它们|已一并|旧实现/

/**
 * 设计稿里的**待实现符号**：文档描述「将来会有这个常量 / 表 / 列」，源码里当然找不到。
 *
 * 为什么需要这条白名单（2026-11-26 实测）：`docs/DESIGN-db-upgrade.md` 与
 * `.coder/rules/数据库升级.md` 里的 `MIN_MIGRATABLE_VERSION` / `MAX_MIGRATION_STEPS`
 * 是**尚未落地的契约**，门禁判红。可选修法只有三条：
 *   ① 把它们写成「已删除」式的历史声明 —— **语义是错的**（它们不是历史，是待建）；
 *   ② 删掉符号只留描述 —— 精度丢失，契约就没法被逐字实现；
 *   ③ 白名单 —— 只有这一条不骗人。
 *
 * 维护约定：**迁移链落地时把这两行删掉**（那时它们真在源码里，白名单只会掩盖漂移）。
 * 不许把关禁判据放宽成「`from` 前缀的常量一律放行」：那会让 `MAX_MIGRATION_STEPS`
 * 改名后仍然全绿，而白名单是一次性、可追责的。
 */
const NOT_YET_IMPLEMENTED = new Set([
  'MIN_MIGRATABLE_VERSION',
  'MAX_MIGRATION_STEPS',
])

/**
 * 环境变量名与**非代码符号**的白名单。
 *
 * 为什么需要：`TAVILY_API_KEYS` / `GIT_INDEX_FILE` / `FIXME` / `MISSING` 这类全大写串
 * 在记忆里是「环境变量」或「脚本文案/错误码」，不是本仓的 Rust 常量——按「代码符号」
 * 去校验必然报假红。判据只能是**显式列举**（新增一条就往这里加一行，这是有意的摩擦：
 * 它逼人区分「这是我仓的符号」还是「外部名字」）。
 */
const NON_CODE_UPPER = new Set([
  // 环境变量
  'TAVILY_API_KEYS', 'GIT_INDEX_FILE', 'CODER_DATA_DIR', 'CODER_PORT', 'CODER_PROJECT_DIR',
  'RUST_LOG', 'RUSTUP_TOOLCHAIN', 'PAKE_USE_CN_MIRROR', 'APPDATA', 'TEMP', 'TMP',
  // 外部工具（browser MCP server，独立仓库）的环境变量：不是本仓符号
  'BROWSER_HEADLESS',
  // 脚本文案的 → 包管理器错误码：文档在讲「那种写法会报这个错」，不是本仓符号
  'ERR_PNPM_WORKSPACE_PKG_NOT_FOUND', 'ERR_PNPM_IGNORED_BUILDS', 'MODULE_NOT_FOUND',
  'ERR_PNPM_LINKED_PKG_DIR_NOT_FOUND', 'ERR_PNPM_NO_MATCHING_VERSION_INSIDE_WORKSPACE',
  'EUNSUPPORTEDPROTOCOL',
  // 脚本文案 / 错误码 / 代码里的字面量（不是符号）
  'FIXME', 'TODO', 'NOISE', 'MISSING', 'ORPHAN', 'UNDEFINED', 'UNUSED', 'UNREGISTERED',
  'GLOBALS', 'LEGACY', 'EXPECTED', 'KIND',
  // 上游（外部仓库）脚本/工具里的名字：文档在讲「上游有这个东西」，不是本仓断链
  'FEATURE_SPEC',
])

/** Cargo 清单键，不是双链。 */
const CARGO_KEYS = new Set(['bin', 'test', 'example', 'bench'])



/** 路径是否真的存在（按仓库根，前端文件额外按 frontend/ 试一次）。 */
function pathExists(p) {
  // 前端源码里的仓库相对路径可能省略 rontend/ 前缀（文件自己就在那下面）。
  return (
    existsSync(path.join(ROOT, p)) ||
    existsSync(path.join(ROOT, 'frontend', p))
  )
}

/**
 * 记忆/文档里可合法引用、但**不属于本仓**的路径。
 *
 * · `docs/<子目录>/yyy.md`：本仓 docs 只有平铺的 `*.md` 与 `research/`，三层以上一律是
 *   上游/第三方仓库的文档（调研存档按别人的目录结构引用文件是常态）。
 * · `research/` 里引用上游的顶层文档名（`docs/security.md` 等）：本仓没有同名文件，
 *   但也不是断链——它们描述的是「上游有这份文档」。
 */
function isForeignDocPath(p, fromRel) {
  // 调研存档（docs/research/）是**外部项目的记录**，它引用的路径有两类都不是本仓断链：
  //   ① 上游仓库的目录结构（`docs/core/architecture.md` 这类三层以上）；
  //   ② 本仓「当时写过、后来删掉」的记忆文件（`已随…一并删除` 常写在同一长行的括注里）。
  if (fromRel.startsWith('docs/research/')) return true
  if (!p.startsWith('docs/')) return false
  const seg = p.split('/')
  return seg.length >= 3
}

/**
 * 该行是否属于**历史声明**（有意保留旧名）。
 *
 * 为什么看「段落」而不只看本行（2026-10-18 实测）：两处真实的历史声明把「已删除」
 * 写在了**下一行**（「正确值：不存在 `x.rs`、不存在 `y.rs」+ 上一行才是「整份删除」），
 * 或写在同一行的括注里（「…（调研当时引用的 `z.md` 已于某日删除。）」）。
 * 只看本行会把它们判成断链——而误报会让人直接把这条门禁关掉。
 * 窗口取 ±2 行：足以覆盖这种「标题行 + 续行」的写法，又不会把整节都放过。
 */
function inHistoricalContext(lines, idx) {
  const win = lines.slice(Math.max(0, idx - 2), Math.min(lines.length, idx + 3)).join('\n')
  return HISTORICAL.test(win)
}

/** 对一行文本做路径体检，返回失效项（`fromRel` 用于判断「是不是调研存档」）。 */
function deadPathsIn(line, fromRel) {
  const bad = []
  for (const m of line.matchAll(BACKTICK_PATH)) {
    const p = m[1].split('::')[0].replace(/[.,;:]+$/, '')
    if (!p || isPlaceholder(p)) continue
    if (RUNTIME_PATHS.some((s) => p.startsWith(s))) continue
    if (isForeignDocPath(p, fromRel)) continue
    if (!pathExists(p)) bad.push(p)
  }
  return bad.map((p) => `${fromRel}  →  ${p}`)
}




// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

const cases = []
const register = (name, fn) => cases.push([name, fn])

/**
 * ⓪′：根 `README.md`「目录结构」块里点名的**路径**必须真实存在。
 *
 * 为什么需要（2026-11-24 实测）：右侧那一列是路径（`llm/`、`health/`、`todo.rs`…），
 * 而它从不被任何门禁核对——`architectureDoc` 只管 `docs/DESIGN-architecture.md` 的符号，
 * `refIntegrity` 的其它条只管**反引号**与 markdown 链接两种形态。于是新模块拆出来之后
 * README 里不写，或模块改名后 README 不跟，都没有任何提示：读者按「目录结构」去找一个
 * 不存在的目录，或以为某个能力没有落点。
 *
 * 判据只覆盖**目录结构代码块**（`## 目录结构` 后第一个 ```text 块），且只取
 * 「行首的路径词」——块里还有大量说明文字，全扫会误报。
 *
 * 反向对照（2026-11-24 实测）：把 `health/` 改成 `healthX/` → 红并点名；还原即绿。
 */
register('⓪′ README 目录结构里的路径都真实存在', () => {
  const readme = readFileSync(path.join(ROOT, 'README.md'), 'utf8')
  const start = readme.indexOf('## 目录结构')
  assert.ok(start > 0, 'README 里找不到「## 目录结构」——标题改名后判据已失联')
  const fenceStart = readme.indexOf('```', start)
  const fenceEnd = readme.indexOf('```', fenceStart + 3)
  assert.ok(fenceStart > 0 && fenceEnd > fenceStart, '目录结构块不是围栏代码块')
  const block = readme.slice(fenceStart + 3, fenceEnd)

  const bad = []
  let checked = 0
  // 块内有一行**零缩进**的基准目录（`crates/app/src/`），其后的缩进行都相对它。
  // 不跟踪基准会把 `lib.rs` 当成仓库根下的文件，一口气误报几十条。
  let base = ''
  const lines = block.split('\n')
  const nextStartsIndented = (i) => {
    const nx = lines[i + 1]
    return !!nx && /^[ \t]+\S/.test(nx)
  }
  for (let idx = 0; idx < lines.length; idx++) {
    const line = lines[idx]
    // 段标题行 = 零缩进、**且紧跟下一行是缩进成员**。
    // 这条比「有无说明文字」稳：`crates/common/  跨 crate 共享类型…` 下面**没有**
    // 缩进成员，所以它不开启新段（否则它会把基准带成 `crates/common/`，后面 `lib.rs`
    // 就全错位）；而 `crates/app/src/` 与 `frontend/` 下面都有，正是要的两个基准。
    if (line && !line.startsWith(' ') && !line.startsWith('\t')) {
      // 必须取**整行开头到第一个空白**的完整词（`\S+\/`，贪婪），不能用惰性
      // `\S+?\/`——后者会把 `crates/app/src/` 截成 `crates/`（第一个 `/` 就停），
      // 于是后面所有成员都相对错了基准，一口气误报几十条。
      const head = /^(\S+\/)(?:\s|$)/.exec(line)
      if (head && nextStartsIndented(idx)) base = head[1]
      continue
    }
    // 行首（缩进）的「路径词」：以 / 结尾的目录、或带 .rs 的文件
    const m = /^\s{2,}(\S+(?:\/|\.rs))\s{2,}/.exec(line)
    if (!m) continue
    const token = m[1]
    // 只认仓库内路径：跳过 Windows 盘符 / 外部项目名
    if (/^[A-Z]:/i.test(token) || token.includes('://')) continue
    const full = path.join(ROOT, base, token)
    checked++
    if (!existsSync(full)) bad.push(`${base}${token}（该路径不存在）`)
  }
  assert.ok(checked >= 25, `只解析到 ${checked} 条路径（<25）——目录结构块写法变了`)
  assert.deepEqual(bad, [], 'README 目录结构点名的路径不存在（模块改了名/搬了家）：\n  ' + bad.join('\n  '))
})

register('① 记忆双链都指向真实存在的记忆文件', () => {
  assert.ok(MEM_NAMES.size > 20, `记忆文件太少（${MEM_NAMES.size}）——路径可能不对，判据已失联`)
  assert.ok(MEM_FILES.length > 20, `扫描到的记忆/规则文件太少（${MEM_FILES.length}）`)

  const bad = []
  for (const f of MEM_FILES) {
    const src = readFileSync(path.join(ROOT, f), 'utf8')
    for (const m of src.matchAll(/\[\[([^[\]]+)\]\]/g)) {
      const target = m[1].trim()
      if (CARGO_KEYS.has(target)) continue
      if (!MEM_NAMES.has(target)) bad.push(`${path.basename(f)}  →  [[${target}]]`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '记忆双链指向了不存在的条目——读者点不到，索引是假的。\n' +
      '修法：改成现名（看 .coder/memory/ 下真实文件名），或连同废弃条目一起删掉这句。\n  ' +
      bad.join('\n  '),
  )
})

register('② 记忆/规则/docs 里的代码符号在源码里找得到（历史声明除外）', () => {
  assert.ok(CODE_SRC.length > 100000, `源码语料太小（${CODE_SRC.length} 字符）——路径可能不对`)
  assert.ok(SYMBOL_FILES.length > MEM_FILES.length, `符号扫描面没有覆盖到 docs（${SYMBOL_FILES.length}）`)

  const bad = []
  for (const f of SYMBOL_FILES) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (inHistoricalContext(lines, idx)) return // 有意保留旧名的历史声明（看段落，不只看本行）
      for (const m of line.matchAll(QUALIFIED_SYMBOL)) {
        const tok = m[1]
        if (isPlaceholder(tok)) continue
        const last = tok.split('::').pop()
        if (last.length < 3 || last === 'tests') continue
        if (/[\u4e00-\u9fff]/.test(last)) continue // 中文用例名会改名，不作判据
        if (!hasSymbol(last)) bad.push(`${path.basename(f)}:${idx + 1}  →  ${tok}`)
      }

      // 裸常量 / 裸函数调用（`SOME_CONST` / `fn_name()`）：这两类在记忆里最常被写成
      // 「某常量在某处」，漂移后读者按名字搜源码会扑空。
      for (const m of line.matchAll(BARE_SYMBOL)) {
        const name = m[1].replace(/\(\)$/, '')
        if (name.length < 5) continue
        if (NON_CODE_UPPER.has(name)) continue // 环境变量 / 脚本文案，不是本仓符号
        if (NOT_YET_IMPLEMENTED.has(name)) continue // 设计稿里的待实现符号（见下）
        if (!hasSymbol(name)) bad.push(`${path.basename(f)}:${idx + 1}  →  ${m[1]}`)
      }

      // `模块::符号`：模块要能解析成 crates/app/src 下的真实文件/目录，且符号必须
      // 出现在**那个模块的文件里**（不是全仓任意处）。这条与上面的 hasSymbol 并存：
      // 上面管「符号是否还存在」，这条管「它是否还住在这个模块里」。
      for (const m of line.matchAll(MODULE_SYMBOL)) {
        const mod = m[1]
        const sym = m[2]
        if (sym === 'tests') continue // 测试模块名，不是符号
        const head = mod.split('/')[0].replace(/\.rs$/, '')
        if (EXTERNAL_MODULES.has(head)) continue
        if (isPlaceholder(mod) || isPlaceholder(sym)) continue
        const r = symbolInModule(mod, sym)
        if (!r.found) {
          bad.push(`${path.basename(f)}:${idx + 1}  →  ${mod}::${sym}（${r.reason}）`)
        }
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    '记忆/规则/docs 里引用的代码符号在 crates/app/src、frontend/src、frontend/gates 里都找不到。\n' +
      '（扫描面 = 记忆 + 规则 + docs，但排除 docs/research/——那是外部调研存档）\n' +
      '两种语义完全不同的情况。**先判断你要的是哪一种，再看对应的修法**：\n' +
      '\n' +
      '【A】符号/模块本属本仓，只是漂移了（含「模块不存在」）\n' +
      '     → 改成现名。查现位置用 `search_code`，不要猜。\n' +
      '     特别注意：写 `x.rs::y` 时 `x.rs` 必须相对 `crates/app/src` 真实存在；\n' +
      '     按鼠标称要带目录（`llm/http.rs::post_raw`，不是 `http.rs::post_raw`）。\n' +
      '\n' +
      '【B】它在讲**外部库**（上游源码位置 / 标准库 / 第三方 crate）\n' +
      '     → 写成 `crate/路径.rs::符号`，**首段是 crate 名**：`rig_core/error/retry.rs::OVERFLOW`。\n' +
      '     首段在 EXTERNAL_MODULES 里就整条放行。\n' +
      '     ✗ 反例：只写 `error/retry.rs::OVERFLOW`（丢了 crate 前缀）→ 被当成本仓模块，报「模块不存在」。\n' +
      '     新 crate 不在白名单里 → 往 EXTERNAL_MODULES 加一行（有意的摩擦：逼人区分两边）。\n' +
      '\n' +
      '【C】它本就在讲「这东西已删」\n' +
      '     → 把句子写成明确的历史声明（含「已删除 / 已不存在 / 旧称」等词），\n' +
      '     那是本仓有意保留旧名的唯一形态。但**不要把无关的长句塞进这些词**去蒙过关，\n' +
      '     那会让真正的漂移也一起放行。\n  ' +
      bad.join('\n  '),
  )
})

register('③ 记忆/规则/README/AGENTS 里的仓库相对路径真实存在', () => {
  // 根 `README.md` 与 `AGENTS.md` 也扫：它们是首屏可见 / 每轮全量注入的载体，
  // 死路径比记忆里写错更严重（2026-11-21 实测：`archive/` 删除后 README 两处死引用
  // 没有任何门禁看得见——⑩ 只查路径首段，而当时没有任何用例把 README 放进全路径扫描面）。
  const bad = []
  for (const f of [...MEM_FILES, 'README.md', 'AGENTS.md']) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      // 历史声明里的路径同样跳过（它们常用来指「这个文件已删」）
      if (inHistoricalContext(lines, idx)) return
      bad.push(...deadPathsIn(line, path.basename(f)))
    })
  }
  assert.deepEqual(
    bad,
    [],
    '记忆/规则/README/AGENTS 里写的仓库相对路径不存在（文件可能已改名/删除）。\n' +
      '修法：改成现路径；若它本就指「运行期用户可创建的位置」，把该前缀加进 RUNTIME_PATHS。\n  ' +
      bad.join('\n  '),
  )
})

register('④ docs 里的 markdown 相对链接不指向已删文件', () => {
  assert.ok(DOC_FILES.length > 10, `docs 文件太少（${DOC_FILES.length}）`)

  const bad = []
  for (const f of DOC_FILES) {
    const src = readFileSync(path.join(ROOT, f), 'utf8')
    for (const m of src.matchAll(/\[[^\]]*\]\(([^)\s]+)\)/g)) {
      const href = m[1]
      if (/^(https?:|mailto:|#)/.test(href)) continue
      const clean = href.split('#')[0]
      if (!clean) continue
      const abs = path.resolve(ROOT, path.dirname(f), clean)
      if (!existsSync(abs)) bad.push(`${f}  →  ${href}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    'docs 里的相对链接指向不存在的文件。\n  ' + bad.join('\n  '),
  )
})

register('⑤ docs 里的仓库相对路径真实存在', () => {
  const bad = []
  for (const f of DOC_FILES) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (inHistoricalContext(lines, idx)) return
      bad.push(...deadPathsIn(line, f))
    })
  }
  assert.deepEqual(
    bad,
    [],
    'docs 里写的仓库相对路径不存在。\n  ' + bad.join('\n  '),
  )
})

register('⑥ 前端源码注释里的仓库相对路径真实存在', () => {
  assert.ok(FRONT_FILES.length > 100, `前端文件太少（${FRONT_FILES.length}）`)

  const bad = []
  for (const f of FRONT_FILES) {
    if (f === 'frontend/gates/refIntegrity.test.mjs') continue // 本文件含判据示例路径，自指必误报
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (inHistoricalContext(lines, idx)) return
      bad.push(...deadPathsIn(line, f))
    })
  }
  assert.deepEqual(
    bad,
    [],
    '前端源码/测试里引用的仓库相对路径不存在（文件可能已改名/删除）。\n  ' + bad.join('\n  '),
  )
})

/**
 * ⑥″：**Rust 源码注释**里以 `crates/` 开头的仓库相对路径必须真实存在。
 *
 * 为什么需要（2026-12 实测的三处活证据）：D1–D3 那类漂移能长期存活，就是因为
 * ③ 只扫记忆 / 规则 / README / `AGENTS.md`、⑤ 只扫 `docs/`、⑥ 只扫 `frontend/src`，
 * **`crates/**` 的注释行一个人都没看**。于是 `rules/mod.rs` 的模块文档写着「要加一份宿主说明
 * = 往 `build-in-rules/` 放一个 `.md`」（那个目录 2026-12 已整层删除），
 * `prompt_builtin.rs` 与 `prompt_builtin/tests.rs` 同样指着 `crates/common/build-in-rules/`
 * 与 `crates/common/build-in-docs/`——后来者照做，文件既不会被编译也不会被注入，**且零反馈**。
 *
 * 判据（三档，与 ③⑤⑥ 同一套判定顺序：历史窗口 → 占位符 → 存在性）：
 *   · 只认**整行注释**（行首 `//`）：代码里的字符串字面量不是文档，把它算进来会让
 *     「测试里 create_dir 一个临时工作区」被判成断链；
 *   · 只认**以 `crates/` 开头**的反引号路径：其余前缀（上游示例、外部项目目录、运行期位置）
 *     一律不判——本判据的价值在于「本仓路径写着写着就删了」，扩大前缀只会把误报引进门；
 *   · **含 `*` 的形态照样判**：`crates/x/build-in-rules/coder-*.md` 这种「模式」恰是本次
 *     三处缺陷的写法，`isPlaceholder` 会把它整条跳过，所以这里单独走 glob：crates 下
 *     没有**任何文件**匹配这个模式就算断链。目录还在、文件全没了同样要红。
 *
 * **刻意没有白名单**：扫全仓 `crates` 下所有 `.rs` 的命中只有个位数，而实测的三条断链
 * 全部靠「把注释改成历史声明」或「改成现行落点」解决——加豁免反而会把这次要修的东西
 * 放回射程之外。真出现无法落地的形态，先确认是不是注释本身在描述一个不存在的位置。
 *
 * 反向对照（2026-12 实测）：往 `crates/app/src/rules/mod.rs` 的模块文档注入一句
 * 「宿主说明放 `crates/common/build-in-rules/coder-*.md`」（不带历史措辞）→ 红并点名该行；
 * 还原即绿。
 */
const DOC_CRATE_PATH = /`(crates\/[^`\s)\]]+)`/g

/** 含 `*` 的路径按 glob 展开后，crates 下有没有文件匹配它。 */
function globHitsCrates(g) {
  const re = new RegExp(
    '^' +
      g
        .split('/')
        .map((seg) => (seg === '**' ? '.*' : escRe(seg).replace(/\\\*/g, '[^/]*')))
        .join('/') +
      '$',
  )
  return CRATE_FILES.some((f) => re.test(f))
}

register('⑥″ Rust 注释里以 crates/ 开头的路径真实存在（含通配符形态）', () => {
  assert.ok(CRATE_RS_FILES.length > 200, `只扫到 ${CRATE_RS_FILES.length} 个 .rs——扫描面可能不对`)
  assert.ok(
    CRATE_FILES.length >= CRATE_RS_FILES.length && CRATE_FILES.length > 200,
    `crates 下只收集到 ${CRATE_FILES.length} 个文件（.rs 有 ${CRATE_RS_FILES.length} 个）——通配符判据会失联`,
  )

  const bad = []
  for (const f of CRATE_RS_FILES) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (!line.trimStart().startsWith('//')) return // 整行注释才算文档
      if (inHistoricalContext(lines, idx)) return // 「曾经/已删除」式的历史声明放行
      for (const m of line.matchAll(DOC_CRATE_PATH)) {
        const p = m[1].split('::')[0].replace(/[.,;:]+$/, '')
        if (!p) continue
        if (isPlaceholder(p) && !p.includes('*')) continue // `<…>` / `{…}` / `[…]` 是占位符
        if (p.includes('*')) {
          if (!globHitsCrates(p)) bad.push(`${f}:${idx + 1}  →  ${p}（crates 下没有任何文件匹配）`)
          continue
        }
        if (!existsSync(path.join(ROOT, p))) bad.push(`${f}:${idx + 1}  →  ${p}（不存在）`)
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    'Rust 注释里写的 crates/ 路径不存在（目录或文件已删/改名）。\n' +
      '这类注释读者会照着做，而照做的结果既不会被编译也不会被注入、且没有任何反馈。\n' +
      '修法二选一：① 改成现行落点（查现位置用 `search_code`，不要猜）；\n' +
      '           ② 若它本就指「这里曾经有过东西」，把句子写成明确的历史声明（含「曾经/已删除」等词）。\n  ' +
      bad.join('\n  '),
  )
})

/**
 * ⑥‴：Rust 注释里的**跨载体引用**（`.coder/` / `docs/` / `frontend/` 前缀）必须落地。
 *
 * 为什么需要（2026-12 实测 20 处）：⑥″ 只认 `crates/` 前缀。于是模块文档里最常见的
 * 那种写法——「判读方法见 `.coder/memory/某记忆.md`」「分发形态见 `frontend/src/x.tsx`」
 * ——完全在射程之外。记忆合并 / 改名（`数据库丢失取证.md` → `数据与回收.md`、
 * `文件读取与编码探测.md` → `读工具与编码探测.md`）与前端重构（`api.js` → `api/sse.ts`、
 * `toolCards.jsx` → `features/thread/toolview/ToolCard.tsx`）之后，这些引用全部指向
 * 不存在的文件，而**编译、测试、门禁全绿**：注释不参与编译，读者按它去找只会扑空。
 *
 * 判据与 ⑥″ 完全同一套顺序（整行注释 → 历史窗口 → 占位符 → 存在性），只多两处：
 *   · `RUNTIME_PATHS` 豁免：`.coder/mcp.json` / `.coder/tmp/…` 这类「用户建了才有」的位置
 *     「现在不存在」是正常状态，把它们判红等于逼人往白名单里塞运行期路径；
 *   · `frontend/` 前缀按仓库根判一次（`pathExists` 会再试 `frontend/` 前缀，对已有形态无害）。
 *
 * 刻意仍然只看**整行注释**：字符串字面量里出现 `.coder/…` 多半是测试在造临时工作区，
 * 把它算进来会让「用例自己 mkdir 一个路径」被判成断链。
 *
 * 反向对照（2026-12 实测）：把 `crates/app/src/db/mod.rs` 注释里的
 * `.coder/memory/数据与回收.md` 改回旧名 `.coder/memory/database-schema.md` → 红并点名该行；
 * 还原即绿。历史声明分支也验过：`identity.rs` 里「`.coder/system.md` 已删除、不再读取」
 * 不报（那是本仓有意保留旧名的形态）。
 */
const DOC_OTHER_PATH = /`((?:\.coder|docs|frontend)\/[^`\s)\]]+)`/g

register('⑥‴ Rust 注释里的 .coder/ docs/ frontend/ 路径真实存在', () => {
  assert.ok(CRATE_RS_FILES.length > 200, `只扫到 ${CRATE_RS_FILES.length} 个 .rs——扫描面可能不对`)
  assert.ok(RUNTIME_PATHS.length > 5, `运行期路径白名单只剩 ${RUNTIME_PATHS.length} 条——判据可能被改空`)

  const bad = []
  let checked = 0
  for (const f of CRATE_RS_FILES) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (!line.trimStart().startsWith('//')) return // 整行注释才算文档
      if (inHistoricalContext(lines, idx)) return // 「曾经/已删除」式的历史声明放行
      for (const m of line.matchAll(DOC_OTHER_PATH)) {
        const p = m[1].split('::')[0].replace(/[.,;:]+$/, '')
        if (!p) continue
        if (isPlaceholder(p)) continue // `<名>` / `*` / `…` 是占位与模式，不是具体路径
        if (RUNTIME_PATHS.some((s) => p.startsWith(s))) continue
        checked += 1
        if (!pathExists(p)) bad.push(`${f}:${idx + 1}  →  ${p}（不存在）`)
      }
    })
  }
  // 扫描面自检：本仓注释里这类引用有上百处，掉到个位数说明判据已失联（例如前缀改了名）。
  assert.ok(checked >= 40, `只核对到 ${checked} 条跨载体引用（<40）——判据的扫描面可能已失联`)
  assert.deepEqual(
    bad,
    [],
    'Rust 注释里写的 .coder/ docs/ frontend/ 路径不存在（记忆改名 / 文件已重构）。\n' +
      '这类注释读者会照着去读，而注释不参与编译：全绿的构建不代表引用是对的。\n' +
      '修法三选一：① 改成现路径（查现名字用 `search_code`，不要猜）；\n' +
      '           ② 若它本就指「这里曾经有过东西」，把句子写成明确的历史声明（含「已删除/曾」等词）；\n' +
      '           ③ 若它是运行期位置（用户建了才有），把该前缀加进 RUNTIME_PATHS。\n  ' +
      bad.join('\n  '),
  )
})

/**
 * ⑥′：生产代码读取的 `CODER_*` 环境变量必须登记在 `CONFIGURATION.md` §8。
 *
 * 为什么需要（2026-11-24 手工核对时发现一处漏登记）：环境变量是**最容易被忘的对外契约**——
 * 它不在任何类型签名里，加了没人知道，删了也没人知道。漏登记的后果是运维照着文档配不出现场
 * 那个行为（或反过来，以为某个变量是必需的而实际已废弃）。
 *
 * 判据只扫 `CODER_` 前缀：平台约定变量（`APPDATA` / `HOME` / `PATH` 等）不属本仓配置，
 * 判据不碰。测试专用变量也必须在文档里出现（并在说明里标明「仅供测试」）——
 * 它们同样会被人在排查时搜到。
 *
 * 反向对照（2026-11-24 实测）：把文档里 `CODER_TOOL_OUTPUT_DIR` 那一行删掉 → 红并点名；
 * 还原即绿。
 */
register('⑥′ 生产代码读的 CODER_* 环境变量都登记在 CONFIGURATION.md §8', () => {
  const used = new Set()
  for (const rel of walk('crates/app/src', ['.rs'])) {
    const src = readFileSync(path.join(ROOT, rel), 'utf8')
    for (const m of src.matchAll(/env::var\("(CODER_[A-Z_]+)"\)/g)) used.add(m[1])
  }
  assert.ok(used.size >= 2, `只扫到 ${used.size} 个 CODER_* 环境变量——扫描面可能不对`)

  const conf = readFileSync(path.join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
  const missing = [...used].filter((v) => !conf.includes('`' + v + '`'))
  assert.deepEqual(
    missing,
    [],
    '这些环境变量在代码里被读取，但文档 §8 没有登记：\n  ' +
      missing.join('\n  ') +
      '\n修法：在 §8 的表里加一行（默认值 + 说明；测试专用的要写明「仅供测试」）。',
  )
})

register('⑦ CONFIGURATION.md 的空号声明与实际占用一致（手写清单不漂移）', () => {
  const conf = readFileSync(path.join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
  const rulePath = path.join(ROOT, '.coder/rules/规则与记忆时效性.md')
  const rule = readFileSync(rulePath, 'utf8')

  // 从两处声明里抽「被声明为空号」的编号。
  //  · CONFIGURATION.md 开头：`编号有缺口（§a、§b 没有对应小节）`
  //  · 规则：`§a/§b空号保留`
  const declared = new Set()
  const confDecl = conf.match(/编号有缺口（([^）]+)没有对应小节/)
  if (confDecl) for (const m of confDecl[1].matchAll(/§(\d+(?:\.\d+)*)/g)) declared.add(m[1])
  const ruleDecl = rule.match(/((?:§\d+(?:\.\d+)*\/?)+)空号保留/)
  if (ruleDecl) for (const m of ruleDecl[1].matchAll(/§(\d+(?:\.\d+)*)/g)) declared.add(m[1])

  assert.ok(declared.size >= 1, `没能从两处声明里解析出空号（实得 ${declared.size} 个）——声明写法变了，判据已失联`)

  // ① 声明为空号的编号，在文档里不得有对应小节
  const offenders = []
  for (const n of declared) {
    const heading = new RegExp(`^#{2,5}\\s+${n.replace(/\./g, '\\.')}[.\\s]`, 'm')
    if (heading.test(conf)) offenders.push(`§${n} 被声明为空号，但文档里有对应小节`)
  }
  assert.deepEqual(
    offenders,
    [],
    '空号声明与实际占用不一致——有人新增了该小节却没改声明，读者会据此以为那功能不存在。\n' +
      '修法：把该号从声明里删掉（并把新增小节登记进文档开头的导航表）。\n  ' + offenders.join('\n  '),
  )

  // ② 两处声明都要在场（任一被整段删掉即判失败，防「删声明绕过 ①」）
  assert.match(conf, /编号有缺口（[^）]+没有对应小节/, 'CONFIGURATION.md 的空号声明段不见了')
  assert.match(rule, /空号保留/, '规则里的「空号保留」句不见了——§号重编号的风险提示随之消失')
})

/**
 * 判据 ⑧ 的文件集：模型会读的**散文文本**（记忆 / 规则 / 本仓 docs）。
 *
 * 内置提示词与内置规则不在内：它们已是 `crates/app/src/prompt_builtin.rs` 的常量，
 * 不是文件（那道目录已整份删除）。常量的行重复由 `instructionDedup.test.mjs` 管。
 */
const DUP_SCAN_FILES = [...MEM_FILES, ...DOC_FILES.filter((f) => !f.startsWith('docs/research/'))]

register('⑧ 同一文件里没有整行重复（编辑事故的残留）', () => {
  // 为什么需要（2026-10-18 实测）：两处**整行重复**已潜伏多日且无任何报错，
  // 都是各自提交「一次就带进来」的（`git blame` 可查），说明这是**改文件时的常见事故**：
  // 编辑工具把整段写了两遍，而 md 不报错、去重门禁只管**跨载体**（同文件内部不在它的射程内）。
  const MIN = 12
  const TRIVIAL = /^[-=_*|+`~#.\s]+$/
  const bad = []
  for (const f of DUP_SCAN_FILES) {
    const abs = path.join(ROOT, f)
    if (!existsSync(abs)) continue
    const lines = readFileSync(abs, 'utf8').split(/\r?\n/).map((l) => l.trim())
    for (let i = 1; i < lines.length; i++) {
      const a = lines[i - 1]
      if (!a || a !== lines[i]) continue
      if (a.length < MIN || TRIVIAL.test(a)) continue
      bad.push(`${f}:${i + 1}  重复上一行  ${a.slice(0, 56)}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '同一文件里出现整行重复——多半是编辑事故（整段被写了两遍），删掉多余的一份。\n' +
      '它不报错，还会随提示词/文档一路带下去（两条一致的旧文比一条更难发现）。\n  ' + bad.join('\n  '),
  )
})

/**
 * ⑧′：`docs/CONFIGURATION.md` 的小节编号必须**升序出现**。
 *
 * 为什么需要（2026-11-24 实测两处）：`### 1.1.3` 排在 `### 1.1.2` 之前、
 * `## 5.5` 排在 `### 5.4` 之前。读者按编号顺序跳转时会以为「1.1.2 不存在 / 漏了一节」，
 * 而文档本身没报错。仓库规则要求「删小节留空号、不要重编号」——**留空号是有意的缺口，
 * 顺序错乱不是**，两者必须分开判：允许跳号（`2.8` 不存在是声明过的空号），
 * 只要出现过的编号按数值严格递增。
 *
 * 比较口径按**层级**：同级（`##` 对 `##`、`###` 对 `###`）只比最后一个数字；
 * 换父节时重置（`### 1.1.3` 之后允许 `### 1.2`，因为 `1.2 > 1.1`）。
 *
 * 反向对照（2026-11-24 实测）：把 `### 1.1.2` 与 `### 1.1.3` 两节换回原顺序 →
 * 本用例红并点名 `1.1.2` 出现在 `1.1.3` 之后。
 */
register('⑧′ CONFIGURATION.md 的小节编号按升序出现（留空号可以，倒序不行）', () => {
  const conf = readFileSync(path.join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
  const heads = []
  for (const [i, line] of conf.split(/\r?\n/).entries()) {
    const m = /^(#{2,4})\s+(\d+(?:\.\d+)*)[.、\s]/.exec(line)
    if (m) heads.push({ line: i + 1, level: m[1].length, num: m[2] })
  }
  assert.ok(heads.length >= 40, `只解析到 ${heads.length} 个带编号的小节标题——判据可能失联`)

  const bad = []
  // 逐级维护「上一次见到的同级编号」
  const lastByLevel = new Map()
  for (const h of heads) {
    const parts = h.num.split('.').map(Number)
    const prev = lastByLevel.get(h.level)
    // 同层比较：父前缀相同才比最后一个数字（`1.1.2` → `1.1.3` 升序；`1.1.3` → `1.2` 换父节，放行）
    if (prev && prev.parent === parts.slice(0, -1).join('.')) {
      if (parts[parts.length - 1] < prev.last) {
        bad.push(
          `第 ${h.line} 行 §${h.num} 出现在 §${prev.num}（第 ${prev.line} 行）之后——编号倒序`,
        )
      }
    }
    lastByLevel.set(h.level, {
      parent: parts.slice(0, -1).join('.'),
      last: parts[parts.length - 1],
      num: h.num,
      line: h.line,
    })
  }
  assert.deepEqual(
    bad,
    [],
    'CONFIGURATION.md 的小节编号没有按升序排列（读者会以为漏了小节）：\n  ' + bad.join('\n  '),
  )
})

register('⑨ 结论索引表覆盖全部记忆（新记忆不该「写出来没人找得到」）', () => {
  // 为什么需要：`索引-结论去哪查.md` 自称「结论去哪查（**权威入口**）」，是模型与人在需要某主题时
  // 的第一站。新加一条记忆却忘了登记，它就变成「存在但没人找得到」——2026-10-18 实测漏了 **10 条**
  // （占 49 条的 20%），而没有任何检查会报。
  const logPath = '.coder/memory/索引-结论去哪查.md'
  const log = readFileSync(path.join(ROOT, logPath), 'utf8')
  // 索引表里的记忆名（反引号里的 *.md）；只看「结论去哪查」一节，别把「当前状态」里的提及算进来
  const secStart = log.indexOf('## 结论去哪查')
  assert.ok(secStart > 0, '找不到「结论去哪查」一节——标题被改名，判据已失联')
  const secEnd = log.indexOf('\n## ', secStart + 5)
  const section = log.slice(secStart, secEnd > 0 ? secEnd : undefined)
  const indexed = new Set()
  for (const m of section.matchAll(/`([^`\n]+?\.md)`/g)) indexed.add(path.basename(m[1], '.md'))

  // 实际的记忆文件（顶层；子目录不要求登记）。复用 MEM_FILES 而不是再 listdir 一遍。
  const actual = MEM_FILES.filter((f) => f.startsWith('.coder/memory/')).map((f) =>
    path.basename(f, path.extname(f)),
  )

  const missing = actual.filter((n) => n !== '索引-结论去哪查' && !indexed.has(n))
  assert.deepEqual(
    missing,
    [],
    '这些记忆没有被 `索引-结论去哪查.md` 的「结论去哪查」表登记——按主题找不到它们。\n' +
      '修法：在该表里加一行「主题 | `文件名.md`」（索引文件自己不必登记）。\n  ' + missing.join('\n  '),
  )
})

/**
 * 用例 ⑩ 的扫描面判据：只认**指向具体文件**的反引号路径（末段带扩展名）。
 *
 * 为什么不能用「任意 `xxx/yyy`」：实测（2026-10-28 校准）那一版报出 60+ 条误报——
 * `pending/running`（枚举）、`let/const`（语法）、`dist/`（生成物）、
 * `pnpm.io/cli/link`（URL 域名）、`127.0.0.0/8`（网段）全被当成仓库路径。
 * 误报会让人直接关掉门禁，比少报更糟。带扩展名的末段把这几类全部排除：
 * 它们都不是「指向一个仓库文件」的形态。
 */
const ANY_BACKTICK_FILE_PATH = /`([A-Za-z0-9_.-][A-Za-z0-9_./-]*\/[A-Za-z0-9_.-]+\.(?:rs|ts|tsx|js|jsx|mjs|md|json|toml|ps1|py|yml|yaml|html|css|sh|bat|exe))`/g

register('⑩ 反引号里的路径前缀必须真的存在于仓库里（目录改名不得留下整族死引用）', () => {
  // 为什么需要（2026-10-28 实测）：`frontend-term/` 并入 `frontend/` 后，规则 / 记忆 /
  // docs 里 12 处 `frontend-term/gates/*.test.mjs` 全成了死路径，而本文件全绿——
  // 因为 `BACKTICK_PATH` 的前缀是**手写白名单**，`frontend-term` 不在里面，
  // 那些片段从未被当成路径。这是「门禁的射程靠人记得维护」的典型失效形态。
  //
  // 判据：把每处反引号路径的首段当**目录名**，要求它满足其一：
  //   ① 仓库里**任意位置**存在同名目录（`db/mod.rs` 指 `crates/app/src/db/mod.rs`、
  //      `research/` 指 `docs/research/`——本仓大量文档用模块相对形态，只认仓库根
  //      会把 40+ 处正确引用判死，误报会让人直接关掉这条门禁）；
  //   ② 在下面这份「已知非本仓 / 不靠仓库存在」清单里。
  // 只查首段而不查整条：目录改名会一次性废掉整族引用，单文件名笔误另有 ③/⑤ 管。
  const NON_REPO_PREFIXES = new Set([
    // 运行期用户可能创建的位置（「现在不存在」是正常状态，见 RUNTIME_PATHS）
    '.pi', '.qoder', '.claude', '.codex', '.cursor', '.github', 'specs', 'home', 'tmp', 'var', 'usr',
    // claude 插件自己的目录约定（住在用户主目录的 `.claude/plugins` 或插件根内，不在本仓）
    '.claude-plugin',
    // 构建生成物：本仓 `.gitignore` 掉、从不入库，写到它们不是死链
    'dist', 'target', 'node_modules',
    // 一次性探针脚本的落点（`AGENTS.md` 要求写在 `.tmp/`、同一轮清理干净）：
    // 它**不存在**才是正常状态，于是记忆与 docs 里记录「当时用了哪个探针」必然全是
    // 「首段不在仓库内」。2026-11-18 实测：没有这一项时，refIntegrity 的 ⑩ 会一次性
    // 点名 11 处正确的历史引用，连带 refScope 的基线用例一起红。
    '.tmp',
    // 相对路径（`../../docs/x.md` 之类）：另有 markdown 链接用例 ④ 管
    '..',
    // 外部项目 / 上游仓库的目录结构（调研型记忆与文档里记录别人仓库时会出现）
    'earendil-works', 'deepseek-ai', 'NousResearch', 'anthropics', 'openai', 'google', 'aider',
    'codex-rs', 'archived_sessions', 'pake-cli', 'inject', 'packages',
    // 2026-11-26：Qoder CN 逆向文档（DESIGN-goal-qoder 等）引用其 asar 解包后的
    // `app.asar` / `out/main/*.js` / `resources/app.asar.unpacked/...`——本机安装目录里的产物，不入仓。
    'app.asar', 'out', 'resources',
    // 2026-11-24：工具说明契约对账时引了两者的源码路径（cline 已重组为 monorepo，
    // 路径形如 `cline/executors/*.ts`，与仓库内没有同名首段目录）
    'cline', 'roo',
    // 举例占位（`x/mod.rs` 这类「随便一个模块」的写法，不是真路径）
    'x',
  ])

  /** 仓库内**任意层级**出现过的目录名（排除生成物与依赖）。 */
  const dirNames = new Set()
  const collect = (rel) => {
    let entries
    try {
      entries = readdirSync(path.join(ROOT, rel), { withFileTypes: true })
    } catch {
      return
    }
    for (const e of entries) {
      if (!e.isDirectory()) continue
      if (['node_modules', 'target', '.git', 'dist', '.venv', '__pycache__'].includes(e.name)) continue
      dirNames.add(e.name)
      collect(rel ? `${rel}/${e.name}` : e.name)
    }
  }
  collect('')
  assert.ok(dirNames.size > 20, `只扫到 ${dirNames.size} 个目录名——遍历失联，判据已失联`)

  const bad = []
  for (const f of SCAN_FILES_FOR_PREFIX) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    lines.forEach((line, idx) => {
      if (inHistoricalContext(lines, idx)) return // 历史声明里可以提已删目录
      for (const m of line.matchAll(ANY_BACKTICK_FILE_PATH)) {
        const token = m[1]
        // 跳过明显不是「仓库内路径」的形态：URL、绝对路径、占位符
        if (/^[a-z]+:\/\//.test(token) || token.startsWith('/') || isPlaceholder(token)) continue
        const head = token.split('/')[0]
        if (!head || NON_REPO_PREFIXES.has(head)) continue
        if (dirNames.has(head)) continue
        bad.push(`${path.basename(f)}:${idx + 1}  →  ${token}（首段 \`${head}\` 不在仓库内任何位置）`)
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    '反引号里的路径首段不是仓库内任何目录、也不在「已知非本仓」清单里——目录大概改名了。\n' +
      '整族引用会一起失效，而手写白名单式的路径体检（`BACKTICK_PATH`）看不见它们。\n' +
      '修法：改成现目录名；若它确实是外部项目/运行期产物，把它加进 NON_REPO_PREFIXES。\n  ' +
      bad.join('\n  '),
  )
})


register('⑪ 已删除子系统的符号不得出现在「当前状态」描述里（文档漂移）', () => {
  /*
   * 为什么需要（2026-11-17 实测）：长期目标（goal）子系统已于 2026-11 整份删除，
   * 但 `docs/CONFIGURATION.md` §2.12 的提示音判据仍写着「且不是『长期目标还会继续』
   * 的中间轮」，接线清单还列着早已不存在的
   * `live/runCue.ts::decideRunEnd`（代码里连 `continuing` 这个词都没有了）。
   *
   * 这类漂移没有任何东西会变红：符号是被删的、文档是散文，
   * 而 ③（符号必须定义在所指模块）只扫**记忆/规则**，不扫 docs 的散文段。
   *
   * 判据：**当前状态描述**（不带历史声明的行）里出现已删除子系统的专属符号 → 红。
   * 带「已删除/已移除/历史」等措辞的行按既有 `inHistoricalContext` 口径排除。
   */
  // 已整份删除的子系统 → 只属于它的符号。往这张表加词前先确认真的删干净了。
  //
  // `run_subagent` / `find_codex` 属于 2026-12 整份移除的旧 codex 版子代理
  // （`subagent` 模块 + 宿主内置规则 `coder-subagent-delegation.md`）：要走外部执行器直接
  // `run_command` 跑 `codex exec`，没有中间层可写。
  //
  // `append_subagent_defs` **已从本名单移除**（2026-12 重新实现的子代理）：它现在是
  // `tool_assembly` 里真实存在的装配函数（`request_teammate` / `assign_task` 等队友工具的定义
  // 由它按会话归属条件性追加）。留在名单里会把「文档引用一个现行符号」误判成文档漂移，
  // 而 ⑪ 的判据是「读者会去找一个不存在的东西」——那个前提此刻不成立。
  const REMOVED_SYMBOLS = [
    'decideRunEnd', 'submit_goal_draft', 'finish_goal', 'get_goal_status',
    'run_subagent', 'find_codex',
  ]
  const bad = []
  for (const f of [...DOC_FILES, ...MEM_FILES]) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    // 小节归属：`### 3.4 长期目标（Goal，已移除）` 这种带历史措辞的标题之下、
    // 直到出现的**最近一个**标题之间的行都算历史。这比「行窗口」稳：
    // markdown 折行会把一句话拆到多行，而窗口会让上一行的措辞替下一行的现行描述背书
    // （反向对照实测假绿过一次）。
    const historicalLine = (idx) => {
      for (let i = idx; i >= 0; i -= 1) {
        if (!/^#{2,5}\s/.test(lines[i])) continue
        return HISTORICAL.test(lines[i]) || /整份删除|已移除|已删除|不再/.test(lines[i])
      }
      return false
    }
    lines.forEach((line, idx) => {
      // ① 本行自己带历史措辞（有意保留旧名）。
      //    比 `HISTORICAL` 宽一点：markdown 加粗会把词拆开（`**整份删除**` 里没有连续的
      //    「已删除」），而那种句子恰恰**正是**在讲「这个子系统没了」。
      if (HISTORICAL.test(line) || /整份删除|已删|删除了|不再存在|已下线/.test(line)) return
      // ② 所在小节的标题就是历史小节（`### 3.4 长期目标（Goal，已移除）`）：整节跳过。
      if (historicalLine(idx)) return
      for (const sym of REMOVED_SYMBOLS) {
        if (line.includes(sym)) bad.push(`${f}:${idx + 1} 引用了已删除的符号 ${sym}: ${line.trim()}`)
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    '「当前状态」描述里引用了已整份删除的子系统的符号——读者会去找一个不存在的东西。\\n' +
      '修法：改成现行实现；若这一行确实在讲历史，加上「已删除/旧实现」之类的措辞。\\n  ' +
      bad.join('\\n  '),
  )
})

// ---------------------------------------------------------------------------
// 记忆 / 文档的 Markdown 结构本身
//
// 为什么需要（2026-11 实测事故）：一次「改一句」的编辑把 `.coder/memory/前端展示.md`
// 整份重写成**隔行空行**（105 行 → 210 行，128 行是空行）——frontmatter 里夹空行、
// 表格被拆成「每行一个段落」（`|---|---|` 单独成段），Markdown 从此不再渲染那张表，
// 而 `git blame` 也失去意义。它不报错、不影响任何功能用例，所以只能靠结构判据抓。
//
// 判据只取**两种不可能是有意的形态**（不猜「空行多不多」——列表之间夹空行是合法的）：
//   ① frontmatter（文件开头的 `---` … `---`）内部不得有空行；
//   ② 表格分隔行（`|---|` / `| --- | --- |`）上一行不得为空行——空行意味着表格被拆开。
// ---------------------------------------------------------------------------

register('记忆与 docs 的 Markdown 结构不得被打散（frontmatter / 表格不得夹空行）', () => {
  const bad = []
  for (const f of [...MEM_FILES, ...DOC_FILES]) {
    const lines = readFileSync(path.join(ROOT, f), 'utf8').split(/\r?\n/)
    // ① frontmatter：首行 `---`，下一个 `---` 收尾。
    if (lines[0]?.trim() === '---') {
      const end = lines.findIndex((l, i) => i > 0 && l.trim() === '---')
      if (end > 0) {
        for (let i = 1; i < end; i += 1) {
          if (lines[i].trim() === '') {
            bad.push(`${f}:${i + 1} frontmatter 里夹了空行（整块 frontmatter 会失效）`)
            break
          }
        }
      }
    }
    // ② 表格分隔行必须紧跟表头行。
    lines.forEach((line, idx) => {
      if (!/^\s*\|[\s:|-]+\|\s*$/.test(line)) return
      if (!line.includes('-')) return
      const prev = lines[idx - 1]
      if (prev === undefined || prev.trim() === '') {
        bad.push(`${f}:${idx + 1} 表格分隔行 ${line.trim()} 与表头之间夹了空行——表格不会被渲染`)
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    'Markdown 结构被打散（夹空行让 frontmatter / 表格失效）。\n' +
      '修法：还原成连续的行，不要整份重写；只需要改的那一行做精确替换。\n  ' +
      bad.join('\n  '),
  )
})

await runCases(cases)

// 实测记录（2026-10-18，勿重复调查）：
//   · 反向对照（三类各一次）：往靶文件注入 `[[不存在的条目-zz]]` / `crates/app/src/zz_ghost.rs`
//     → 用例 ① / ③ 变红并点名；还原后逐字节等于原文、复绿。
//   · 「历史声明被正确排除」也单独验过：带「已删除」的旧名注入**不报**（那是预期行为）。
//   · 首次上线时它抓到过什么：`modeSuffix`（函数从未存在）、`EXPECTED_BYTES`（已随重构消失）、
//     两处已删的 `toolsTab/toolsLive` 测试、`check-unused-imports` 缺 `.mjs` 后缀。
//   · 用例 ⑪（已删除子系统的符号）反向对照（2026-12，删子代理时补）：
//     往 `docs/CONFIGURATION.md` §6.1 的表格注入一行 ``| `run_subagent` | … |``（不带任何历史措辞）
//     → 红并点名 `docs/CONFIGURATION.md:1704 引用了已删除的符号 run_subagent`；删掉该行即复绿。
//     带「曾有」/「已整份移除」的行与历史小节按既有口径放行，也验过（本仓 DESIGN-codex-parity §3
//     与 `.coder/memory/codex-CLI用法.md` 正靠这条活着）。
//   · 用例 ⑥″（Rust 注释里的 crates/ 路径）反向对照（2026-12 实测）：
//     往 `crates/app/src/rules/mod.rs` 的模块文档追加一行「宿主说明放
//     `crates/common/build-in-rules/coder-*.md`」（不带任何历史措辞）
//     → 红并点名 `crates/app/src/rules/mod.rs:59  →  crates/common/build-in-rules/coder-*.md
//     （crates 下没有任何文件匹配）`；删掉该行即复绿。
//     通配符分支是这条的**主要**价值：那个模式里没有真实文件，`isPlaceholder` 会整条跳过，
//     所以它必须单独走 glob —— 只判「目录存不存在」会漏掉「目录还在、文件全没了」。
//     上线当天它抓到的三处真断链（`prompt_builtin.rs` / `prompt_builtin/tests.rs` 指着
//     `crates/common/build-in-rules/`，`prompt_builtin/tests.rs` 指着已删的
//     `crates/common/build-in-docs/`）全部靠「改成现行落点」或「写成历史声明」修掉，无一需要白名单。
