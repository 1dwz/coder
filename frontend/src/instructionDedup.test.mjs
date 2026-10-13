// 指令文本去重契约：**同一句行为要求只能住在一处**。
//
// 为什么需要（这条是「改一处漏一处」的唯一防线）：
//   同一句纪律同时住在两处时（例如 CORE 与 AGENTS.md 各写一遍「先做后做」），改一处
//   就漏一处，而模型看到的是两份文本的**并集**——漏改的那份会长期以旧要求指挥模型，
//   没有任何报错。项目硬规则见 `.coder/rules/系统指令构建.md`：
//   「同一句话只能属于一处，写进多处即 DRY 破坏，改一处会留下过期副本」。
//
// 判据用**长公共子串**而不是「全文出现次数」：
//   同一处内容会因 markdown 记号、标点、换行而字形不同（`**不加粗**` vs 「加粗」），
//   逐字比对会假绿；而「出现次数」会把「引用某文件路径」这类必要重复也判红。
//   只衡量**连续汉字**，长度阈值由实测校准：改动前 CORE ⇄ AGENTS.md 达 10 字、
//   子代理协作段 ⇄ spawn_subagent description 达 18 字；把重复删掉后分别降到 5 / 10 字。
//
// 覆盖范围刻意**不包含** FACTS 与 docs/、.coder/memory/：
//   FACTS 是「世界是什么样」的客观事实，与行为要求不同层；docs/ 是给人看的设计说明、
//   memory/ 是事实缓存，它们复述指令原文是正常的（且不在模型的行为约束面内）。
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => fs.readFileSync(new URL(p, ROOT), 'utf8')

/** 抽出 Rust 常量正文：`const NAME: &str = r#"..."#;` 或 `"..."` 两种形态。
 *
 * 手写扫描而非正则：普通字符串形态里带 `\` + 换行的行连接（`agents.rs` 的子代理指令
 * 就是这种），用 `[^"\\]|\\.` 这类正则会把 `.` 卡在换行上而**静默返回空串**——
 * 那会让下面的载体清单检查通过、逐对比较失去一侧，门禁变成假绿。
 */
function rustConst(src, name) {
  const decl = `const ${name}: &str`
  const i = src.indexOf(decl)
  if (i < 0) return ''
  const eq = src.indexOf('=', i + decl.length)
  if (eq < 0) return ''
  let p = eq + 1
  while (p < src.length && /\s/.test(src[p])) p++
  if (src.startsWith('r#"', p)) {
    const end = src.indexOf('"#', p + 3)
    return end < 0 ? '' : src.slice(p + 3, end)
  }
  if (src[p] !== '"') return ''
  let out = ''
  for (p++; p < src.length; p++) {
    const c = src[p]
    if (c === '"') return out
    if (c === '\\') {
      const n = src[++p]
      if (n === 'n') out += '\n'
      else if (n === 'r') out += '\r'
      else if (n === 't') out += '\t'
      else if (n === '\n') out += '' // 行连接：反斜杠 + 换行 = 消除换行与缩进
      else out += n // \" \\ 等
      continue
    }
    out += c
  }
  return ''
}

/** 抽出 Rust 源码里某个 `"description": "..."` 的值（needle 用于定位所属工具定义）。 */
function rustDescription(src, needle) {
  const i = src.indexOf(needle)
  if (i < 0) return ''
  const m = src.slice(i).match(/"description": "((?:[^"\\]|\\.)*)"/)
  return m ? m[1].replace(/\\"/g, '"').replace(/\\n/g, '\n') : ''
}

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
// 载体：模型会被要求遵守的**指令文本**（不是客观事实、不是给人看的文档）
//
// 分两组：
// - `CARRIERS`：彼此独立、应当互不重复的载体（工具 description、AGENTS.md、工作区规则）。
// - `TEMPLATE_CARRIERS`：内置提示词与内置规则模板（每个模式 = 一个自足智能体）。
//   它们**有意**各自包含共享的工程事实与工具纪律（用户明确选择「模式自足」），
//   因此**组内不比较**，只与本组以外的载体比较。
// ---------------------------------------------------------------------------
const subagentSrc = read('crates/app/src/subagent/mod.rs')

const CARRIERS = [
  ['AGENTS.md（工作区硬约束）', read('AGENTS.md')],
  // 项目宪法：它天然想复述 AGENTS.md / 规则的内容（本来就是从那里提炼的），
  // 因此必须纳入本门禁——这是**唯一**能机械拦住「宪法开始照抄细则」的手段。
  ['项目宪法（.specify/memory/constitution.md）', read('.specify/memory/constitution.md')],
  ['spawn_subagent.description', rustDescription(subagentSrc, '"name": TOOL_NAME')],
  ['finish_task.description', read('crates/app/src/finish.rs')],
  ['update_plan.description', read('crates/app/src/plan.rs')],
  ['run_command.description', read('crates/app/src/tools/mod.rs')],
  ['.coder/rules/build-test.md', read('.coder/rules/build-test.md')],
  ['.coder/rules/系统指令构建.md', read('.coder/rules/系统指令构建.md')],
  ['.coder/rules/规则与记忆时效性.md', read('.coder/rules/规则与记忆时效性.md')],
]

const TEMPLATE_CARRIERS = [
  ['prompt/mode/default.md', read('crates/app/resources/prompt/mode/default.md')],
  ['prompt/mode/minimal.md', read('crates/app/resources/prompt/mode/minimal.md')],
  ['prompt/mode/plan.md', read('crates/app/resources/prompt/mode/plan.md')],
  ['prompt/agent/general.md', read('crates/app/resources/prompt/agent/general.md')],
  ['prompt/agent/explore.md', read('crates/app/resources/prompt/agent/explore.md')],
  ['resources/rules/working-principles.md', read('crates/app/resources/rules/working-principles.md')],
  ['resources/rules/engineering-facts.md', read('crates/app/resources/rules/engineering-facts.md')],
  ['resources/rules/tool-discipline.md', read('crates/app/resources/rules/tool-discipline.md')],
  ['resources/rules/rule-maintenance.md', read('crates/app/resources/rules/rule-maintenance.md')],
  ['resources/rules/how-to-write-mode.md', read('crates/app/resources/rules/how-to-write-mode.md')],
  ['resources/rules/how-to-write-agent.md', read('crates/app/resources/rules/how-to-write-agent.md')],
]

// 阈值：连续重合的汉字数超过它就判红。
//
// 实测校准（见文件头与 `.tmp` 校准探针的记录）：
// - 修复前最严重的三处是 10 / 20 / 37 字（CORE⇄AGENTS.md、子代理指令互抄收尾句、
//   内置只读子代理互抄「独立会话 + 硬约束」整段）；
// - 修复后**同一层**之间的最高读数是 12 字（general 与 explore 的「用要点而非段落，不复述你的…」
//   ——两者同为「怎么汇报」的要求，属同一类要点，保留各自的宾语差异）。
//
// 因此取 16：既能让上面那三处历史缺陷全部变红，又不把「报告纪律」这类合理的
// 同义开句误判成整句照抄。**改大这个数前先跑一遍反向对照**，否则门禁会退化成摆设。
const LIMIT = 16

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('载体清单非空且每个载体都取到了正文', () => {
  // 阈值按**原始字符数**而不是汉字数：`cjk()` 会把拉丁词、路径、代码标识符全部抹掉，
  // 若拿汉字数当判据，任何含大量代码片段的载体（工具 description 尤其明显）都会被误判成空，
  // 于是「抽取失效」这一类假绿就再也报不出来。
  const empty = [...CARRIERS, ...TEMPLATE_CARRIERS]
    .filter(([, text]) => (text || '').trim().length < 50)
    .map(([label]) => label)
  assert.deepStrictEqual(
    empty,
    [],
    `以下载体没取到正文（抽取逻辑或常量名漂移了，门禁会变成假绿）：\n  - ${empty.join('\n  - ')}`,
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
      `同一句行为要求只能住在一处：跨工具通用纪律 → 内置规则 tool-discipline；单工具专属规则 → 该工具 description；` +
      `通用行为内核 → 各模式提示词；客观事实 → 内置规则 engineering-facts。删掉重复的那份。`,
  )
}

// 组内两两比较（独立载体之间）
for (let i = 0; i < CARRIERS.length; i++) {
  for (let j = i + 1; j < CARRIERS.length; j++) {
    const [la, lb] = [CARRIERS[i][0], CARRIERS[j][0]]
    t(`${la} ⇄ ${lb} 不得逐句重复`, () => assertNoDup(CARRIERS[i], CARRIERS[j]))
  }
}

// 跨组比较：每个独立载体 对 每个模板载体（模板组内**不比较**——它们有意各自自足）
for (const indep of CARRIERS) {
  for (const tpl of TEMPLATE_CARRIERS) {
    t(`${indep[0]} ⇄ ${tpl[0]} 不得逐句重复`, () => assertNoDup(indep, tpl))
  }
}

for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`ok   ${name}`)
  } catch (e) {
    console.error(`FAIL ${name}\n${e.message}\n`)
    process.exitCode = 1
  }
}

if (!process.exitCode) console.log(`instructionDedup.test.mjs: ${cases.length} 项通过（阈值 ${LIMIT} 字）`)
