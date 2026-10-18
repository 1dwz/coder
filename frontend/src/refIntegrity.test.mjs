// 跨载体门禁：`.coder/memory/`、`.coder/rules/`、`docs/`、前端源码注释里的**引用**必须指得到真东西。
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
//   · 双链：目标名必须等于某个记忆文件（顶层或 `archive/`）去掉扩展名的名字；
//     Cargo 清单键（`[[bin]]` 等）与示例占位不算双链。
//   · 代码符号：名字必须出现在 `crates/app/src` + `frontend/src` + `frontend/scripts` 的
//     源码语料里。**排除「历史声明」**——句子里带「已不存在/已删除/已移除/旧称/不再」的
//     是有意保留旧名（本仓规则明确要求保留它们，否则读者会到处找）。
//   · 文件路径：按仓库根解析（前端文件额外试 `frontend/` 前缀），markdown 相对链接按
//     所在目录解析。**排除「运行期用户可能创建的位置」**（`.coder/system*.md`、`.coder/mcp.json`、
//     `.coder/tools.json`、`.coder/modes/`、`.coder/agents/`、`.coder/tmp/`、`.pi/`、`specs/`）
//     ——它们「现在不存在」是正常状态，不是断链。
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

/** 记忆/规则文件（顶层，不含 archive/ 子目录的正文扫描；含规则）。 */
const MEM_FILES = [
  ...readdirSync(path.join(ROOT, '.coder/memory'), { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/.test(e.name))
    .map((e) => `.coder/memory/${e.name}`),
  ...readdirSync(path.join(ROOT, '.coder/rules'), { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/.test(e.name))
    .map((e) => `.coder/rules/${e.name}`),
]

/** 双链的合法目标集：记忆文件名（含 archive/）。 */
const MEM_NAMES = new Set(
  [
    ...readdirSync(path.join(ROOT, '.coder/memory'), { withFileTypes: true })
      .filter((e) => e.isFile())
      .map((e) => e.name),
    ...readdirSync(path.join(ROOT, '.coder/memory/archive'), { withFileTypes: true })
      .filter((e) => e.isFile())
      .map((e) => e.name),
  ].map((n) => n.replace(/\.(md|txt)$/, '')),
)

/** docs 文件（含 research/ 子目录）。 */
const DOC_FILES = walk('docs', ['.md'])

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
const SYMBOL_FILES = [...MEM_FILES, ...DOC_FILES.filter((f) => !f.startsWith('docs/research/'))]

/** 前端源码与脚本（引号里的仓库相对路径要能落地）。 */
const FRONT_FILES = [...walk('frontend/src', ['.js', '.jsx', '.mjs']), ...walk('frontend/scripts', ['.mjs'])]

/** 源码语料：代码符号必须在这三处之一找得到。 */
const CODE_SRC = [...walk('crates/app/src', ['.rs']), ...FRONT_FILES]
  .map((f) => readFileSync(path.join(ROOT, f), 'utf8'))
  .join('\n')

// ---------------------------------------------------------------------------
// 判据用的小工具
// ---------------------------------------------------------------------------



/** 运行期用户可能创建的位置——「现在不存在」是正常状态。 */
const RUNTIME_PATHS = [
  '.coder/system', '.coder/mcp.json', '.coder/tools.json',
  '.coder/modes/', '.coder/agents/', '.coder/tmp/',
  '.pi/', 'specs/',
]

const isPlaceholder = (s) => /[*{}<>…[\]]/.test(s)

const escRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
const hasSymbol = (name) => new RegExp(`\\b${escRe(name)}\\b`).test(CODE_SRC)

/** 反引号里的仓库相对路径 / 限定符号。 */
const BACKTICK_PATH = /`((?:docs|crates|frontend|assets|scripts|\.coder|\.specify)\/[^`\s)\]]+)`/g
const QUALIFIED_SYMBOL = /`((?:[A-Za-z0-9_./-]+\.(?:rs|js|jsx|mjs)|crate)(?:::[A-Za-z0-9_]+)+)`/g
const BARE_SYMBOL = /`([A-Z][A-Z0-9_]{3,}|[a-z][a-z0-9_]{3,}\(\))`/g

/** 「历史声明」标记：句子里出现这些词 = 有意保留旧名，不是失效引用。 */
const HISTORICAL = /已不存在|已删除|已移除|已删|旧称|不再|已废弃|曾(?:经)?|原名|旧名|找它们|已一并|旧实现/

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
  return existsSync(path.join(ROOT, p)) || existsSync(path.join(ROOT, 'frontend', p))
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
  //   ① 上游仓库的目录结构（`docs/core/subagents.md` 这类三层以上）；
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

register('① 记忆双链都指向真实存在的记忆文件', () => {
  assert.ok(MEM_NAMES.size > 30, `记忆文件太少（${MEM_NAMES.size}）——路径可能不对，判据已失联`)
  assert.ok(MEM_FILES.length > 30, `扫描到的记忆/规则文件太少（${MEM_FILES.length}）`)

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
        if (!hasSymbol(name)) bad.push(`${path.basename(f)}:${idx + 1}  →  ${m[1]}`)
      }
    })
  }
  assert.deepEqual(
    bad,
    [],
    '记忆/规则/docs 里引用的代码符号在 crates/app/src、frontend/src、frontend/scripts 里都找不到。\n' +
      '（扫描面 = 记忆 + 规则 + docs，但排除 docs/research/——那是外部调研存档）\n' +
      '两种情况：① 名字漂移了 → 改成现名；② 它本就在讲「这个东西已删」→ 把句子写成明确的\n' +
      '历史声明（含「已删除 / 已不存在 / 旧称」等词），那是本仓有意保留旧名的唯一形态。\n  ' +
      bad.join('\n  '),
  )
})

register('③ 记忆/规则里的仓库相对路径真实存在', () => {
  const bad = []
  for (const f of MEM_FILES) {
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
    '记忆/规则里写的仓库相对路径不存在（文件可能已改名/删除）。\n' +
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
    if (f === 'frontend/src/refIntegrity.test.mjs') continue // 本文件含判据示例路径，自指必误报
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
 * 判据 ⑧ 的文件集：模型会读的**散文文本**（记忆 / 规则 / 宪法 / 本仓 docs / 内置提示词与规则）。
 *
 * 为什么排除 `crates/app/resources/speckit/`：它是**上游产物**，`spec_kit.rs` 会自动
 * 检查并覆盖更新（`templates/` 里的 `====` 分隔线与占位符成对重复是设计如此），
 * 本仓改不了也不该管——把会自动被上游覆写的文件纳入本门禁，只会制造无法修复的红。
 */
const DUP_SCAN_FILES = [
  ...MEM_FILES,
  '.specify/memory/constitution.md',
  ...DOC_FILES.filter((f) => !f.startsWith('docs/research/')),
  ...walk('crates/app/resources/prompt', ['.md']),
  ...walk('crates/app/resources/rules', ['.md']),
]

register('⑧ 同一文件里没有整行重复（编辑事故的残留）', () => {
  // 为什么需要（2026-10-18 实测）：两处**整行重复**已潜伏多日且无任何报错——
  //   · `.specify/memory/constitution.md` 第 V 条的「具体做法见 AGENTS.md…」写了两遍
  //     （宪法**每轮注入**，冗余直接进提示词）；
  //   · `docs/DESIGN-spec-kit.md` 的表格里同一行连着出现两次。
  // 两处都是各自提交「一次就带进来」的（`git blame` 可查），说明这是**改文件时的常见事故**：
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

register('⑨ self-iteration-log 的索引表覆盖全部记忆（新记忆不该「写出来没人找得到」）', () => {
  // 为什么需要：`self-iteration-log.md` 自称「结论去哪查（**权威入口**）」，是模型与人在需要某主题时
  // 的第一站。新加一条记忆却忘了登记，它就变成「存在但没人找得到」——2026-10-18 实测漏了 **10 条**
  // （占 49 条的 20%），而没有任何检查会报。
  const logPath = '.coder/memory/self-iteration-log.md'
  const log = readFileSync(path.join(ROOT, logPath), 'utf8')
  // 索引表里的记忆名（反引号里的 *.md）；只看「结论去哪查」一节，别把「当前状态」里的提及算进来
  const secStart = log.indexOf('## 结论去哪查')
  assert.ok(secStart > 0, '找不到「结论去哪查」一节——标题被改名，判据已失联')
  const secEnd = log.indexOf('\n## ', secStart + 5)
  const section = log.slice(secStart, secEnd > 0 ? secEnd : undefined)
  const indexed = new Set()
  for (const m of section.matchAll(/`([^`\n]+?\.md)`/g)) indexed.add(path.basename(m[1], '.md'))

  // 实际的记忆文件（顶层；archive/ 是归档，不要求登记）
  const actual = readdirSync(path.join(ROOT, '.coder/memory'), { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/.test(e.name))
    .map((e) => path.basename(e.name, path.extname(e.name)))

  const missing = actual.filter((n) => n !== 'self-iteration-log' && !indexed.has(n))
  assert.deepEqual(
    missing,
    [],
    '这些记忆没有被 `self-iteration-log.md` 的「结论去哪查」表登记——按主题找不到它们。\n' +
      '修法：在该表里加一行「主题 | `文件名.md`」（索引文件自己不必登记）。\n  ' + missing.join('\n  '),
  )
})

await runCases(cases)

// 实测记录（2026-10-18，勿重复调查）：
//   · 反向对照（三类各一次）：往靶文件注入 `[[不存在的条目-zz]]` / `crates/app/src/zz_ghost.rs`
//     → 用例 ① / ③ 变红并点名；还原后逐字节等于原文、复绿。
//   · 「历史声明被正确排除」也单独验过：带「已删除」的旧名注入**不报**（那是预期行为）。
//   · 首次上线时它抓到过什么：`modeSuffix`（函数从未存在）、`EXPECTED_BYTES`（已随重构消失）、
//     两处已删的 `toolsTab/toolsLive` 测试、`check-unused-imports` 缺 `.mjs` 后缀。
