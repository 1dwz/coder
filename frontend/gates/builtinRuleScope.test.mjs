// 门禁：内置正文是**系统指令**，不是本仓说明。
//
// 为什么需要（操作者直接指出的形态，不是洁癖）：
// `crates/app/src/prompt_builtin/` 与 `crates/app/src/rules/builtin/` 下的正文随二进制发给
// **每一个工作区**：`Default.md` 进 role 段（人格），`mechanism.md` 进 rules 段末尾（机制），
// `base/` 下的六份 Markdown 组成 `BaseSystemRules` 进 base 段（任何角色都在场）。
// 绝大多数用户的工作区跟 coder 源码毫无关系：那里没有
// 源码树、没有本仓的构建脚本。把「本仓源码在哪、本仓怎么构建」写进这些正文，在那个工作区里
// 不是「略微冗余」，而是**指向一个根本不存在的路径**：模型会照着去读、去跑、去引用，然后全部
// 扑空；更糟的是它每轮都在场，所以这份噪声是每轮都在付。
//
// 沿革（2026-12）：这份判据原先扫 `crates/common/build-in-rules/coder-*.md`（宿主规则层，已删除）。
// 那一层整层删除、机制说明搬成内部变量后，**判据的守护对象没消失，只是换了文件**——
// 所以这里换扫描面，而不是把门禁删掉（删掉等于静默取消保护，那正是
// `gateInventory.test.mjs` 要防的事）。同年末又从 `Default.md` 拆出执行纪律，
// 2026-12 末再整层重构成 `rules/builtin/base/`（五模块 + 执行纪律）。
//
// 判据两条，都可机械判定：
//   ① 自检：必须真的读到那两份正文——路径写错时对着空集通过，是本仓记过的假绿形态；
//   ② 正文不得出现本仓专属字面量：源码前缀、本仓构建脚本、编译/检查命令、源文件后缀、
//      Rust 符号分隔符、schema 常量、本仓设计文档。
//
// 反向对照（2026-12 实测，两个方向）：
//   · 往 `mechanism.md` 加一行「详见 `crates/app/src/rules/mod.rs`」→ ② 点名该文件与该行；
//   · 把 `TARGETS` 里的路径改错 → ① 变红（而不是对着空集报绿）。
//
// 明写的盲区：「这条内容是否真的与工作区无关」是语义判断，黑名单只能拦住**已知形态**。
// 它拦不住「换一种说法讲本仓内部的事」——那由 `.coder/rules/内置规则维护.md` 的判据管人，
// 本门禁只管机器能认出来的那部分。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

/**
 * 内置角色正文目录（`roles::BUILTINS` 里那四个非默认角色）。
 *
 * **动态收集**：新增一个角色就自动进靶子。手写清单的失效形态是静默的——
 * 加了第五个角色、忘了登记，它就永久不参与判据，而门禁照样全绿。
 */
const ROLES_DIR = fileURLToPath(
  new URL('../../crates/app/src/prompt_builtin/roles', import.meta.url),
)
const ROLE_FILES = readdirSync(ROLES_DIR)
  .filter((f) => f.endsWith('.md'))
  .sort()

/**
 * 基础规则目录（`rules::builtin::BASE_SYSTEM_RULES`）。
 *
 * 与角色目录同样**动态收集**：新增一个模块就自动进靶子；手写清单会让新模块永久不参与
 * 判据（静默假绿）。
 */
const BASE_DIR = fileURLToPath(
  new URL('../../crates/app/src/rules/builtin/base', import.meta.url),
)
const BASE_FILES = readdirSync(BASE_DIR)
  .filter((f) => f.endsWith('.md'))
  .sort()

/** 随二进制发给每一个工作区的内置正文。新增一份就要登记进来（自检会因缺文件而红）。 */
const TARGETS = [
  {
    name: 'prompt_builtin/Default.md',
    path: fileURLToPath(new URL('../../crates/app/src/prompt_builtin/Default.md', import.meta.url)),
  },
  {
    name: 'prompt_builtin/mechanism.md',
    path: fileURLToPath(
      new URL('../../crates/app/src/prompt_builtin/mechanism.md', import.meta.url),
    ),
  },
  // 2026-12 末：执行纪律与五大基础规则搬到 `rules/builtin/base/`（`BaseSystemRules`）。
  // 它们**同样是随二进制发给每一个工作区**的正文，所以进同一份靶子——不登记的话，
  // 往基础规则里写一句「本仓怎么构建」就能一路带到所有工作区而没人拦。
  ...BASE_FILES.map((name) => ({
    name: `rules/builtin/base/${name}`,
    path: join(BASE_DIR, name),
  })),
  // 2026-12：内置角色池（`roles::BUILTINS`）。角色正文**整份替换 `<role>`**，
  // 也就是它在某个会话里就是全部的身份正文——里面写一句本仓源码路径，那个会话从此
  // 每轮都在读一个不存在的东西。与 `Default.md` 同一条判据。
  ...ROLE_FILES.map((name) => ({
    name: `prompt_builtin/roles/${name}`,
    path: join(ROLES_DIR, name),
  })),
]

const SOURCES = TARGETS.map((t) => {
  let text = ''
  try {
    text = readFileSync(t.path, 'utf8')
  } catch {
    text = ''
  }
  return [t.name, text]
})

/**
 * 本仓专属字面量：出现即说明这份内置正文在讲**这个仓库**，而不是在讲 agent。
 *
 * 每一项都是「在别人工作区里必然查无此物」的东西。为什么不拦得更宽（比如所有反引号里的
 * 路径）：宿主路径（数据目录、端点、`.coder/` 下的约定）本来就该出现在内置正文里，
 * 宽判据会把正确写法一起判红——误报会让人直接关掉门禁，等于没有。
 */
const LOCAL_LITERALS = [
  [/crates\//, '本仓源码前缀 `crates/`'],
  [/frontend\//, '本仓源码前缀 `frontend/`'],
  [/\b(?:build|check|gates|cpu-guard)\.ps1\b/, '本仓构建 / 门禁脚本'],
  [/\bcargo\s+(?:test|clippy|check|build|fmt|audit)\b/, '本仓编译 / 检查命令'],
  [/\bnpm\s+(?:run\s+)?(?:test|build|typecheck)\b/, '本仓前端命令'],
  [/\bCargo\.toml\b/, '本仓清单文件'],
  // 只认**带路径段的**源文件（`rules/mod.rs`），不认裸后缀与通配形态（`src/**/*.rs`）。
  // 实测校准（2026-11-27）：写成裸 `\.(rs|mjs|tsx?|vue)\b` 会把
  // `globs: ["src/**/*.rs"]`——一条**通用**的 frontmatter 示例——误判成本仓内容。
  [/[\w.-]+\/[^\s`'"]*[\w-]\.(?:rs|mjs|tsx?|vue)\b/, '本仓源文件路径'],
  [/::/, 'Rust 符号路径分隔符'],
  [/\bSCHEMA_VERSION\b/, '本仓常量'],
  [/docs\/DESIGN-/, '本仓设计文档'],
]

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：真的读到了内置正文字（否则后面那条对着空集通过）', () => {
  const empty = SOURCES.filter(([, text]) => text.trim().length === 0).map(([n]) => n)
  assert.deepStrictEqual(
    empty,
    [],
    `这些内置正文没读到（路径可能不对，本门禁此刻什么也没守）：\n  - ${empty.join('\n  - ')}`,
  )
})

t('内置正文不得出现本仓专属字面量', () => {
  const bad = []
  for (const [name, text] of SOURCES) {
    const lines = text.split(/\r?\n/)
    for (const [i, line] of lines.entries()) {
      // 每行只报第一处：一行同时含 `crates/` 与 `.rs` 时报两条只会让修的人以为有两个问题。
      const hit = LOCAL_LITERALS.find(([re]) => re.test(line))
      if (hit) bad.push(`${name}:${i + 1}  ${hit[1]}\n      ${line.trim()}`)
    }
  }
  assert.deepStrictEqual(
    bad,
    [],
    '这些内置正文里出现了本仓专属内容，但它们会被发给**每一个工作区**：\n  ' +
      bad.join('\n  ') +
      '\n修法：把这段搬回 `.coder/rules/`（只对本仓生效），内置正文里只留「换掉 cwd 仍成立」的' +
      '内容。判据与五类错位形态见 `.coder/rules/内置规则维护.md`。',
  )
})

await runCases(cases)
