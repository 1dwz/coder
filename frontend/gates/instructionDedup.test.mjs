// 指令文本去重契约：**同一句行为要求只能住在一处**。
//
// 为什么需要（这条是「改一处漏一处」的唯一防线）：
//   同一句纪律同时住在两处时（例如角色定义与工具 description 各写一遍），改一处就漏一处，
//   而模型看到的是两份文本的**并集**——漏改的那份会长期以旧要求指挥模型，没有任何报错。
//   项目硬规则见 `.coder/rules/系统指令构建.md`。
//
// 判据用**长公共子串**而不是「全文出现次数」：
//   同一处内容会因 markdown 记号、标点、换行而字形不同（`**不加粗**` vs 「加粗」），
//   逐字比对会假绿；而「出现次数」会把「引用某文件路径」这类必要重复也判红。
//   只衡量**连续汉字**，长度阈值由实测校准。
//
// 载体形态（2026-10-23 起）：内置提示词与内置规则**不再是 `.md` 文件**，而是
// `crates/app/src/prompt_builtin.rs` 里的常量。因此本文件从 Rust 源码里抽取常量正文，
// 而不是 readFile 那些已删除的路径——否则门禁会在抽取阶段就 ENOENT 崩掉（那是「静默失效」的
// 另一种形态：崩溃不像断言失败那样指出问题在哪个载体上）。
import assert from 'node:assert/strict'
import fs from 'node:fs'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { rustConst, rustConstChain, rustDescription } from './rustConsts.mjs'
const ROOT = new URL('../../', import.meta.url)
const read = (p) => fs.readFileSync(new URL(p, ROOT), 'utf8')

/** 只保留汉字：标点、markdown 记号、拉丁词与路径都不参与度量。 */
const cjk = (s) => (s || '').replace(/[^\u4e00-\u9fff]/g, '')

/** 最长连续公共子串（经典的滚动数组 DP；输入已压成纯汉字）。 */
function longestCommonRun(a, b) {
  let best = ''
  let prev = new Int32Array(b.length + 1)
  for (let i = 1; i <= a.length; i++) {
    const cur = new Int32Array(b.length + 1)
    for (let j = 1; j <= b.length; j++) {
      if (a[i - 1] !== b[j - 1]) continue
      const len = prev[j - 1] + 1
      cur[j] = len
      if (len > best.length) best = a.slice(i - len, i)
    }
    prev = cur
  }
  return best
}

// ---------------------------------------------------------------------------
// 载体
// ---------------------------------------------------------------------------

/** 内置提示词源码（唯一出处：常量全在这里）。 */
const builtinSrc = read('crates/app/src/prompt_builtin.rs')

/** 内置正文常量名 → 人读标签。表里少一个，对应正文就不再被任何重复对覆盖。 */
const BUILTIN_CONSTS = [
  ['DEFAULT_ROLE', 'prompt_builtin::DEFAULT_ROLE（身份）'],
  // 2026-11-20: `DEFAULT_INSTRUCTIONS` 已随 `<instructions>` 整段删除，不在此表。
  // 2026-11 内置技能整族删除（`builtin_skills::BODY`）；随后操作者把配置事实页也删了：
  // 事实现在只住代码与实测，注入规则里不再有这类正文，因此这里也不再有对应常量。
  // 事实不再是一份内置常量，而是 `build-in-rules/` 下的普通规则，**已被下面的
  // `HOST_RULE_FILES` 动态收集**——再单列一行会让同一份正文被比两遍。
]

/**
 * 英文正文载体：按**汉字**度量时天然接近 0，因此「逐句重复」对它不构成检查。
 *
 * 为什么要显式列出来：判据只认汉字，一个正文如果既该被检查又是中文，抽出失败时 cjk 长度
 * 也接近 0——那时所有比较都会通过，门禁变成假绿。把「不参与度量的载体」写死成一份清单，
 * 再由下面的用例断言「cjk 长度接近 0 的载体必须在这张表里」，抽取失败就一定会被点名。
 *
 * 2026-11 起 `DEFAULT_ROLE` 经 `include_str!` 拼进 `prompt_builtin/Default.md`。抽取器会把
 * 它展开（见 `rustConsts.mjs`），所以它**仍然参与**下面的英文散文判据——中文开篇
 * 只有两三句，cjk 长度仍远低于 20，登记在这里不代表豁免。
 */
/**
 * 内置基础规则（`BaseSystemRules`）也是内置语料。
 *
 * 2026-12 末从 `Default.md` / 规则段整层搬成 `rules/builtin/base/` 下的六份 Markdown，
 * 组成 `rules::builtin::BASE_SYSTEM_RULES`，随 system 的 base 段每轮下发、任何角色都在场。
 * 与 `AGENTS.md` / 工作区规则 / 角色文件逐句重复同样会把「改一处漏一处」放进来。
 *
 * **动态收集**：新增一个模块自动参与比较，不靠人记得补一行（手写清单的失效形态是静默的）。
 */
const BASE_DIR_REL = 'crates/app/src/rules/builtin/base'
const BASE_FILES = readdirSync(fileURLToPath(new URL(`../../${BASE_DIR_REL}`, import.meta.url)))
  .filter((f) => f.endsWith('.md'))
  .sort()

const LATIN_ONLY = new Set([
  'prompt_builtin::DEFAULT_ROLE（身份）',
  // 基础规则以英文条款为主，中文只在模块标题与少量小节标题上；按汉字度量天然接近 0。
  ...BASE_FILES.map((name) => `${BASE_DIR_REL}/${name}`),
])

/**
 * 独立载体：彼此之间**不得**逐句重复。
 *
 * 内置正文之间也互相比较（它们曾经是「每个模式自足」的模板，各有意重复；现在
 * 只有一份 system 装配路径，重复就没有任何正当理由了）。
 *
 * **`.coder/rules/*.md` 从文件系统动态收集**（2026-10-25 改）。此前是手写四项，
 * 而目录里实际有 7 个 `alwaysApply: true` 的文件——`7x24服务器标准.md`（3970 字符）
 * 与 `mcp配置字段.md`（2501 字符）从未参与过任何一对比较。手写清单的失败模式是
 * **静默的**：新增一个规则文件、忘了登记，它就永久不参与判据，而门禁照样全绿。
 * 动态收集 + 下面那条「每个 alwaysApply 都必须在清单里」的自检把这条路堵死。
 */
const RULES_DIR = fileURLToPath(new URL('../../.coder/rules', import.meta.url))
const RULE_FILES = readdirSync(RULES_DIR, { withFileTypes: true })
  .filter((e) => e.isFile() && e.name.endsWith('.md'))
  .map((e) => e.name)
  .sort()

/**
 * 规则与记忆的**机制说明**也是内置语料。
 *
 * 它曾经住 `crates/common/build-in-rules/coder-*.md`（随版本释放到 `<数据目录>/rules/` 的宿主规则），
 * 2026-12 宿主规则层整层删除后搬成内部变量 `prompt_builtin::MECHANISM`——
 * 仍随 `{{ mechanism }}` 每轮进 `<rules>`，所以与工作区规则逐句重复同样会把「改一处漏一处」放进来。
 */
const MECHANISM_SRC = read('crates/app/src/prompt_builtin/mechanism.md')

/**
 * 内置角色正文（`roles::BUILTINS` 里那四个非默认角色）也进比较面。
 *
 * 它们整份替换 `<role>`，是某些会话里**全部**的身份正文——与 `AGENTS.md` /
 * 工作区规则逐句重复会把「改一处漏一处」直接写进那个会话的行为约束里。
 * 动态收集：新增一个角色自动参与，不靠人记得补一行。
 */
const ROLES_DIR_REL = 'crates/app/src/prompt_builtin/roles'
const ROLE_FILES = readdirSync(fileURLToPath(new URL(`../../${ROLES_DIR_REL}`, import.meta.url)))
  .filter((f) => f.endsWith('.md'))
  .sort()

const CARRIERS = [
  ...BUILTIN_CONSTS.flatMap(([name, label]) => {
    const parts = rustConstChain(builtinSrc, name)
    // 多段（`concat!` + `include_str!`）逐段成为**各自带标签**的独立载体：外部正文
    // （`include_str!` 资源）是最长的一段，沿用原标签——`LATIN_ONLY` 与既有报错文案都认它；
    // 其余短段（开篇、规则）单独标注，报错时能直接定位到是哪一段重复。
    if (parts.length > 1) {
      let longest = 0
      parts.forEach((part, k) => {
        if (part.length > parts[longest].length) longest = k
      })
      return parts.map((part, k) => [
        k === longest ? label : `${label} · 段${k + 1}`,
        part,
      ])
    }
    return [[label, parts[0] || '']]
  }),
  ['AGENTS.md（工作区硬约束）', read('AGENTS.md')],
  ['finish_task.description', read('crates/app/src/finish.rs')],
  ['todo_write.description', read('crates/app/src/todo.rs')],
  ['run_command.description', read('crates/app/src/tools/mod.rs')],
  ['read_file.description', read('crates/app/src/tools/fs/mod.rs')],
  ['search_code.description', read('crates/app/src/tools/search.rs')],
  ...RULE_FILES.map((name) => [`.coder/rules/${name}`, read(`.coder/rules/${name}`)]),
  ['prompt_builtin::MECHANISM（规则与记忆机制）', MECHANISM_SRC],
  ...BASE_FILES.map((name) => [`${BASE_DIR_REL}/${name}`, read(`${BASE_DIR_REL}/${name}`)]),
  ...ROLE_FILES.map((name) => [`${ROLES_DIR_REL}/${name}`, read(`${ROLES_DIR_REL}/${name}`)]),
]

/** 从规则文件的 frontmatter 里读 `alwaysApply`（缺省 false，与 rules::Rule::apply 一致）。 */
function ruleAlwaysApply(src) {
  if (!src.startsWith('---')) return false
  const head = src.split('---')[1] || ''
  return /^\s*alwaysApply:\s*true\s*$/m.test(head)
}

// 阈值：连续重合的汉字数超过它就判红。
//
// 实测校准：修复前最严重的三处是 10 / 20 / 37 字；修复后同层之间最高读数是 12 字
// （general 与 explore 的「用要点而非段落，不复述你的…」——两者同为「怎么汇报」的要求，
// 属同一类要点，保留各自的宾语差异）。
//
// 因此取 16：既能让历史缺陷全部变红，又不把「报告纪律」这类合理的同义开句误判成整句照抄。
// **改大这个数前先跑一遍反向对照**，否则门禁会退化成摆设。
const LIMIT = 16

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('载体清单非空且每个载体都取到了正文', () => {
  // 「取到正文」按**非空**判，不设长度下限：`DEFAULT_ROLE` 的开篇段就是两句话（不足 50 字），
  // 拿长度当判据会把它误判成抽取失败。真正的抽取失效是**空串**——`rustConstChain`
  // 遇到不认识的实参就返回空段，这里一定点名；比长度更准，也不逼作者为凑数而注水。
  const empty = CARRIERS.filter(([, text]) => !(text || '').trim()).map(([l]) => l)
  assert.deepStrictEqual(
    empty,
    [],
    `以下载体没取到正文（抽取逻辑或常量名漂移了，门禁会变成假绿）：\n  - ${empty.join('\n  - ')}`,
  )

  // 判据只认汉字：英文身份段的 cjk 长度本来就接近 0，所以它必须出现在 LATIN_ONLY 里。
  const unexpected = CARRIERS.filter(
    ([label, text]) => cjk(text).length < 20 && !LATIN_ONLY.has(label) && text.trim().length > 50,
  ).map(([l]) => l)
  assert.deepStrictEqual(
    unexpected,
    [],
    `以下载体几乎不含汉字，却没有登记进 LATIN_ONLY——它们与中文载体之间的重复不会被任何比较抓到：\n  - ` +
      unexpected.join('\n  - '),
  )
})

/** 逐对比较一对载体；超过阈值即红，并报出**重合的那句原文**，便于直接定位。 */
function assertNoDup(pairA, pairB) {
  const [la, ta] = pairA
  const [lb, tb] = pairB
  const run = longestCommonRun(cjk(ta), cjk(tb))
  assert.ok(
    run.length <= LIMIT,
    `${la} 与 ${lb} 有 ${run.length} 个连续汉字完全重合（上限 ${LIMIT}）：\n` +
      `  「${run}」\n` +
      `同一句行为要求只能住一处：单工具专属规则 → 该工具 description；` +
      `行为要求 → 内置身份正文（\`prompt_builtin/Default.md\`）、\`AGENTS.md\` 或 \`.coder/rules/\`；` +
      `规则 / 记忆的机制 → \`prompt_builtin/mechanism.md\`（内部变量）；` +
      `客观事实 → 代码与实测（读数不写进提示词）。删掉重复的那份。`,
  )
}

/**
 * 每个 `alwaysApply: true` 的规则文件都必须在载体清单里。
 *
 * 这条守的是「清单与目录漂移」这一个失败模式：规则目录里新加一个恒注入的文件、
 * 忘了登记，它就永久不参与比较，而 121 个用例照样全绿——静默失效里最难发现的一种
 * （实测就是这样漏掉了 `7x24服务器标准.md` 与 `mcp配置字段.md`）。
 */
t('每个规则文件都进了载体清单（含全部 alwaysApply）', () => {
  const inCarriers = new Set(CARRIERS.map(([l]) => l))
  const missing = RULE_FILES.filter((name) => !inCarriers.has(`.coder/rules/${name}`))
  assert.deepStrictEqual(
    missing,
    [],
    `这些规则文件没进载体清单，它们的正文与别的载体的重复不会被任何比较抓到：\n  - ${missing.join('\n  - ')}`,
  )

  const always = RULE_FILES.filter((name) =>
    ruleAlwaysApply(read(`.coder/rules/${name}`)),
  )
  assert.ok(
    always.length >= 7,
    `只认出 ${always.length} 个 alwaysApply 文件（实测应为 7）——frontmatter 解析漂移了，本判据已失联`,
  )
  const notCarried = always.filter((name) => !inCarriers.has(`.coder/rules/${name}`))
  assert.deepStrictEqual(
    notCarried,
    [],
    `alwaysApply: true 的文件必须逐对参与比较（它们每轮都进提示词）：\n  - ${notCarried.join('\n  - ')}`,
  )
})

// ---------------------------------------------------------------------------
// 英文散文重复判据（汉字判据对英文载体天然零覆盖）
// ---------------------------------------------------------------------------
//
// 为什么必需：`cjk()` 会把拉丁词全部抹掉，而 `DEFAULT_ROLE` 与
// `DEFAULT_INSTRUCTIONS` **整段都是英文**——它们与任何载体之间的「汉字重合」恒为 0，
// 于是「同一句要求住了两处」这件事在两个英文载体之间**完全不可见**。
// 实测：加这条之前，英文侧最长公共词串只有 3 词（等于零覆盖）。
//
// 两条归一化都是实测踩出来的，不是洁癖：
//   ① **先剔除代码行**：工具 description 载体是整文件读进来的，
//      `use std::path::{Path, PathBuf};` 这类 import 会让两个工具文件凑出 15 词「重合」
//      ——那是同一个 crate 的 import 表，不是重复的句子。
//   ② **剔除标识符样式的 token**（含 `_`、全大写、命中代码词表）：否则
//      `encoding decode file bytes UTF BOM` 这种字段名拼接会凑出 7 词。

/** 代码行的起始形态：这些行不参与英文散度度量。 */
// 2026-10-27（finish v2）补一条：**方法链续行**（`    .get("k")`）也必须是代码。
// 起因：`finish.rs` 与 `todo.rs` 的链式读取各有一段
// `.get(..).and_then(..).as_str()…trim()…filter(..)…is_empty()`，续行不以任何关键字开头，
// 于是被当成英文散文，凑出 8 词「重合」（`get and then as trim filter is empty`）——
// 那是同一个 crate 的方法名，不是同一句行为要求。散文行不会以 `.` 开头（列表项是 `-`/`1.`）。
const CODE_LINE =
  /^\s*(use |pub const |pub fn |pub\(|pub struct |pub enum |fn |impl |mod |let |#\[|#!|\/\/|\/\*|\*|\}|\)|static |const |type |extern |macro_rules|\.)/

/** 代码词表：出现在散文里也不构成「重复句子」。 */
const CODE_WORDS = new Set([
  'use', 'pub', 'const', 'str', 'mod', 'let', 'fn', 'impl', 'self', 'super', 'crate',
  'serde', 'json', 'mut', 'vec', 'std', 'fs', 'io', 'api', 'url', 'html', 'http',
  'https', 'utf', 'bom', 'md', 'rs', 'mjs', 'js', 'jsx', 'css', 'ts', 'toml', 'yaml',
  'path', 'pathbuf', 'value', 'option', 'result', 'string', 'box', 'arc', 'rc',
  'async', 'await', 'true', 'false', 'none', 'some', 'ok', 'err', 'type', 'static',
  'struct', 'enum', 'trait', 'where', 'return', 'match', 'else', 'for', 'while', 'loop',
  'encoding', 'decode', 'encode', 'bytes', 'buffer', 'read', 'write', 'file', 'files',
  'dir', 'dirs', 'line', 'lines', 'text', 'byte', 'len', 'size', 'id', 'ids', 'key',
  'keys', 'map', 'set', 'list', 'args', 'arg', 'name', 'names', 'data',
])

/** 该 token 是否算「散文词」。 */
function isProseToken(tok) {
  if (tok.includes('_') || tok.includes('::')) return false
  if (tok === tok.toUpperCase()) return false // UTF / BOM / AGENTS / MCP
  return !CODE_WORDS.has(tok.toLowerCase())
}

/** 把正文归一化成小写散文词序列。 */
function proseWords(text) {
  const out = []
  for (const line of (text || '').split(/\r?\n/)) {
    if (CODE_LINE.test(line)) continue
    for (const m of line.matchAll(/[A-Za-z][A-Za-z'-]+/g)) {
      if (isProseToken(m[0])) out.push(m[0].toLowerCase())
    }
  }
  return out
}

/** 最长公共**连续词串**（滚动数组 DP），返回 { len, words }。 */
function longestCommonWordRun(a, b) {
  if (!a.length || !b.length) return { len: 0, words: [] }
  let best = 0
  let endI = 0
  let prev = new Array(b.length + 1).fill(0)
  for (let i = 1; i <= a.length; i++) {
    const cur = new Array(b.length + 1).fill(0)
    for (let j = 1; j <= b.length; j++) {
      if (a[i - 1] === b[j - 1]) {
        cur[j] = prev[j - 1] + 1
        if (cur[j] > best) {
          best = cur[j]
          endI = i
        }
      }
    }
    prev = cur
  }
  return { len: best, words: a.slice(endI - best, endI) }
}

/** 英文散文重合的**词**数上限。实测当前最高 6 词，取 8（余量 2 词）。 */
const LIMIT_WORDS = 8

t('英文散文重合不得超过阈值（汉字判据对英文载体零覆盖）', () => {
  const words = CARRIERS.map(([label, text]) => [label, proseWords(text)])
  const total = words.reduce((n, [, w]) => n + w.length, 0)
  // 自检：散文词太少说明归一化把正文吃空了，这条判据会退化成恒真。
  // 下限只防「归一化把正文吃空」，不随载体变长上调：轮换 `DEFAULT_ROLE` 正文是可预期动作。
  assert.ok(
    total > 1500,
    `散文词总数只有 ${total}（应 >1500）——归一化过度，本判据已失联`,
  )

  const bad = []
  for (let i = 0; i < words.length; i++) {
    for (let j = i + 1; j < words.length; j++) {
      const [la, wa] = words[i]
      const [lb, wb] = words[j]
      const run = longestCommonWordRun(wa, wb)
      if (run.len >= LIMIT_WORDS) {
        bad.push(`${la} ⇄ ${lb}: ${run.len} 词  「${run.words.join(' ')}」`)
      }
    }
  }
  assert.deepStrictEqual(
    bad,
    [],
    `以下载体之间有 ≥${LIMIT_WORDS} 个连续英文词完全重合（同一句要求只能住一处）：\n  ` +
      bad.join('\n  '),
  )
})

// 两两比较（全部载体之间）
for (let i = 0; i < CARRIERS.length; i++) {
  for (let j = i + 1; j < CARRIERS.length; j++) {
    const [la, lb] = [CARRIERS[i][0], CARRIERS[j][0]]
    t(`${la} ⇄ ${lb} 不得逐句重复`, () => assertNoDup(CARRIERS[i], CARRIERS[j]))
  }
}

// ---------------------------------------------------------------------------
// 中英双写：AGENTS.md 只能有「本仓特有内容」+ 一行权威指针
// ---------------------------------------------------------------------------
//
// 背景：`d28cd28` 改了英文契约里的「operator 异议优先」，中文侧（AGENTS.md）漏了，
// 三个 commit 之后才发现。上面所有判据都按**汉字**度量，英文契约与中文载体之间恒为 0——
// 这类漂移在旧判据下完全不可见。
//
// 修法不是「再加一条中英对照」，而是**消灭双写**：通用行为只住 `AGENTS.md` / `.coder/rules/`，
// 重复就删一份。
//
// **2026-11-20 起**：内置英文契约 `DEFAULT_INSTRUCTIONS` 已随 `<instructions>` 整段删除，
// 所以本节现在只需要守两件仍成立的事：
//   ① 被移走的中文复述不得重新长回 `AGENTS.md`（通用行为只住一处）；
//   ② 删除台账不得被悄悄删空（台账是这条判据的输入，删空等于取消保护）。
// 原来还有一条「台账英文锚点必须仍在内置契约里」——契约没了，那条判据失去对象，一并删除。
//
// 盲区（明写）：**改写式复述**（换一种说法、或带一句具体命令的复述）拦不住；
// 中英语义等价不在任何机械判据的射程内。

const AGENTS_SRC = read('AGENTS.md')

/** 剥掉行内强调记号与空白，只留下可比较的正文。 */
const normalizeZh = (s) => (s || '').replace(/[*_`\s]/g, '')

const RETIRED = [
  // 2026-10-28 英文契约改写（operator 精简）：台账的逐字锚点跟着改。
  // 改锚点时已回核中文侧：下面几句在 `AGENTS.md` 里**都不存在**（已实测），
  // 所以这里只是把「验据」换成当前措辞，不是在把中文复述重新许可。
  //
  // 2026-11-02 二次改写（契约再精简为分条式）：四条锚点的原句被换成了
  // `Read-Only Tasks` / `Contention Handling` 这类分条标题式措辞。
  // 改锚点前已重新实测：那四句中文复述在 `AGENTS.md` 里**依旧不存在**（grep 命中 0），
  // 台账要防的「中文复述回流」这件事仍然成立，只是验据要跟到新措辞。
  ['只读任务的合法验证是读真字节', 'Verify by reading raw files/bytes'],
  // 2026-11 操作者删掉了「Operator Objection Outranks the Task」整段（异议不阻塞任务
  // 修改的自主权）。该台账项随之删除：它的英文锚点已不在契约里，留着只会逼下一次
  // 改措辞的人去追一个不存在的位置。中文复述的回流风险仍在——那条判据由下面
  // 「共享资源」等项继续承担，台账长度下限不变。
  ['共享资源即使在工作区内也不属于你', 'are not exclusively yours'],
  ['失败后别盲目重推同一做法', 'mean the approach is wrong'],
  // `Handing work back` 条目（改写后仍限定「只能问外部东西」）。
  // 锚点里的身份载体已从 `.coder/system.md` 改为角色文件——工作区身份文件已删除，
  // 台账必须指向仍然存在的载体，否则下一个人会去追一个已删的路径。
  ['项目级要求写文件而不是写进对话', 'a project-level role goes in'],
]

// 权威指针用例已于 2026-11-20 删除：它守的是 `AGENTS.md` 里那一行指向
// `DEFAULT_INSTRUCTIONS` 的指针，而契约已整段删除，指针本身也一并去掉了。
// 剩下两条仍有效的判据在下面。

t('被移走的中文复述不得重新长回 AGENTS.md', () => {
  assert.ok(RETIRED.length >= 4, `删除台账只剩 ${RETIRED.length} 项——台账被删空，判据已退化`)
  const agents = normalizeZh(AGENTS_SRC)
  const back = RETIRED.filter(([zh]) => agents.includes(normalizeZh(zh))).map(([zh]) => zh)
  assert.deepStrictEqual(
    back,
    [],
    `这些通用契约的中文复述又回到了 AGENTS.md（通用行为只能住一处）：\n  - ${back.join('\n  - ')}`,
  )
})

// 留个显式提醒：台账里的英文锚点已不再被任何用例校对（`DEFAULT_INSTRUCTIONS` 已删除）。
// 下次改这里的人应当知道：第②列现在只是**历史备注**，不是可校验的断言。
assert.ok(
  RETIRED.every(([, en]) => typeof en === 'string' && en.length > 0),
  '删除台账的第②列（英文锚点）虽有不再校验，但不得留空',
)

await runCases(cases)
