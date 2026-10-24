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

import { runCases } from './testRunner.mjs'
const ROOT = new URL('../../', import.meta.url)
const read = (p) => fs.readFileSync(new URL(p, ROOT), 'utf8')

/** 抽出 Rust 常量正文：`const NAME: &str = r#"..."#;` 或 `"..."` 两种形态。
 *
 * 手写扫描而非正则：普通字符串形态里带 `\` + 换行的行连接，用 `[^"\\]|\\.` 这类正则
 * 会把 `.` 卡在换行上而**静默返回空串**——那会让下面的载体清单检查通过、逐对比较失去一侧，
 * 门禁变成假绿。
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
// 载体
// ---------------------------------------------------------------------------

/** 内置提示词与内置规则的源码（唯一出处：常量全在这里）。 */
const builtinSrc = read('crates/app/src/prompt_builtin.rs')

/** 内置正文常量名 → 人读标签。表里少一个，对应正文就不再被任何重复对覆盖。 */
const BUILTIN_CONSTS = [
  ['DEFAULT_ROLE', 'prompt_builtin::DEFAULT_ROLE（身份）'],
  ['DEFAULT_INSTRUCTIONS', 'prompt_builtin::DEFAULT_INSTRUCTIONS（行为契约）'],
  ['ENGINEERING_FACTS', 'prompt_builtin::ENGINEERING_FACTS（工程事实）'],
  ['GENERAL_INSTRUCTIONS', 'prompt_builtin::GENERAL_INSTRUCTIONS（通用子代理）'],
  ['EXPLORE_INSTRUCTIONS', 'prompt_builtin::EXPLORE_INSTRUCTIONS（探索子代理）'],
]

/**
 * 英文正文载体：按**汉字**度量时天然接近 0，因此「逐句重复」对它不构成检查。
 *
 * 为什么要显式列出来：判据只认汉字，一个正文如果既该被检查又是中文，抽出失败时 cjk 长度
 * 也接近 0——那时所有比较都会通过，门禁变成假绿。把「不参与度量的载体」写死成一份清单，
 * 再由下面的用例断言「cjk 长度接近 0 的载体必须在这张表里」，抽取失败就一定会被点名。
 */
const LATIN_ONLY = new Set([
  'prompt_builtin::DEFAULT_ROLE（身份）',
  'prompt_builtin::DEFAULT_INSTRUCTIONS（行为契约）',
])

const subagentSrc = read('crates/app/src/subagent/mod.rs')

/**
 * 独立载体：彼此之间**不得**逐句重复。
 *
 * 内置正文之间也互相比较（它们曾经是「每个模式自足」的模板，各有意重复；现在
 * 只有一份 system 装配路径，重复就没有任何正当理由了）。
 */
const CARRIERS = [
  ...BUILTIN_CONSTS.map(([name, label]) => [label, rustConst(builtinSrc, name)]),
  ['AGENTS.md（工作区硬约束）', read('AGENTS.md')],
  ['spawn_subagent.description', rustDescription(subagentSrc, '"name": TOOL_NAME')],
  ['finish_task.description', read('crates/app/src/finish.rs')],
  ['todo_write.description', read('crates/app/src/todo.rs')],
  ['run_command.description', read('crates/app/src/tools/mod.rs')],
  ['read_file.description', read('crates/app/src/tools/fs/mod.rs')],
  ['search_code.description', read('crates/app/src/tools/search.rs')],
  ['.coder/rules/build-test.md', read('.coder/rules/build-test.md')],
  ['.coder/rules/系统指令构建.md', read('.coder/rules/系统指令构建.md')],
  ['.coder/rules/规则与记忆时效性.md', read('.coder/rules/规则与记忆时效性.md')],
  ['.coder/rules/工具调用纪律.md', read('.coder/rules/工具调用纪律.md')],
]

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
  // 阈值按**原始字符数**而不是汉字数：`cjk()` 会把拉丁词、路径、代码标识符全部抹掉，
  // 若拿汉字数当判据，任何含大量代码片段的载体（工具 description 尤其明显）都会被误判成空，
  // 于是「抽取失效」这一类假绿就再也报不出来。
  const empty = CARRIERS.filter(([, text]) => (text || '').trim().length < 50).map(([l]) => l)
  assert.deepStrictEqual(
    empty,
    [],
    `以下载体没取到正文（抽取逻辑或常量名漂移了，门禁会变成假绿）：\n  - ${empty.join('\n  - ')}`,
  )

  // 判据只认汉字：英文契约的 cjk 长度本来就接近 0，所以它必须出现在 LATIN_ONLY 里。
  // 反向对照：把 LATIN_ONLY 里 `DEFAULT_INSTRUCTIONS` 那一行删掉，本用例即红并点名。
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
      `同一句行为要求只能住一处：行为要求 → DEFAULT_INSTRUCTIONS；单工具专属规则 → 该工具 description；` +
      `行为内核 → DEFAULT_INSTRUCTIONS；客观事实 → ENGINEERING_FACTS。删掉重复的那份。`,
  )
}

// 两两比较（全部载体之间）
for (let i = 0; i < CARRIERS.length; i++) {
  for (let j = i + 1; j < CARRIERS.length; j++) {
    const [la, lb] = [CARRIERS[i][0], CARRIERS[j][0]]
    t(`${la} ⇄ ${lb} 不得逐句重复`, () => assertNoDup(CARRIERS[i], CARRIERS[j]))
  }
}

await runCases(cases)
