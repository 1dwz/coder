// 门禁：内置规则是**系统指令**，不是本仓说明。
//
// 为什么需要（操作者本轮直接指出的形态，不是洁癖）：
// `crates/common/build-in-rules/coder-*.md` 随二进制释放到 `<数据目录>/rules/`，对**每一个
// 工作区**生效。绝大多数用户的工作区跟 coder 源码毫无关系——那里没有源码树、没有本仓的构建
// 脚本。把「本仓源码在哪、本仓怎么构建」写进内置规则，在那个工作区里不是「略微冗余」，而是
// **指向一个根本不存在的路径**：模型会照着去读、去跑、去引用，然后全部扑空；更糟的是它每轮
// 都在场，所以这份噪声是每轮都在付。
//
// 判据三条，都可机械判定：
//   ① 自检：必须真的收集到足量 `coder-*.md`——路径写错时对着空集通过，是本仓记过的假绿形态；
//   ② 每份都必须带 `name` 与 `description`（否则介绍行退化成正文首行，触发条件也丢了）；
//   ③ 正文不得出现本仓专属字面量：源码前缀、本仓构建脚本、编译/检查命令、源文件后缀、
//      Rust 符号分隔符、schema 常量、本仓设计文档。
//
// 反向对照（2026-11-27 实测，两个方向）：
//   · 往 `coder-delivery.md` 加一行「详见 `crates/app/src/rules/mod.rs`」→ 第③条点名该文件
//     与该行内容并变红；
//   · 把 `HOST_RULES_DIR` 指向一个不存在的目录 → 第①条变红（而不是对着空集报绿）。
//
// 明写的盲区：「这条内容是否真的与工作区无关」是语义判断，黑名单只能拦住**已知形态**。
// 它拦不住「换一种说法讲本仓内部的事」——那由 `.coder/rules/内置规则维护.md` 的判据管人，
// 本门禁只管机器能认出来的那部分。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const HOST_RULES_DIR = fileURLToPath(
  new URL('../../crates/common/build-in-rules', import.meta.url),
)

let FILES = []
try {
  FILES = readdirSync(HOST_RULES_DIR, { withFileTypes: true })
    .filter((e) => e.isFile() && e.name.endsWith('.md'))
    .map((e) => e.name)
    .sort()
} catch {
  FILES = []
}

/**
 * 本仓专属字面量：出现即说明这份内置规则在讲**这个仓库**，而不是在讲 agent。
 *
 * 每一项都是「在别人工作区里必然查无此物」的东西。为什么不拦得更宽（比如所有反引号里的
 * 路径）：宿主路径（数据目录、端点、`.coder/` 下的约定）本来就该出现在内置规则里，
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
  // `coder-rules-architecture.md` 里那句 `globs: ["src/**/*.rs"]`——一条**通用**的
  // frontmatter 示例——误判成本仓内容。误报会让人直接关掉门禁，等于没有。
  [/[\w.-]+\/[^\s`'"]*[\w-]\.(?:rs|mjs|tsx?|vue)\b/, '本仓源文件路径'],
  [/::/, 'Rust 符号路径分隔符'],
  [/\bSCHEMA_VERSION\b/, '本仓常量'],
  [/docs\/DESIGN-/, '本仓设计文档'],
]

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：真的收集到了内置规则文件（否则后面两条对着空集通过）', () => {
  assert.ok(
    FILES.length >= 4,
    `只在内置规则目录里扫到 ${FILES.length} 份 .md（应 ≥ 4）——目录路径可能不对，` +
      '本门禁此刻什么也没守',
  )
})

t('每份内置规则都带 name 与 description', () => {
  const bad = []
  for (const f of FILES) {
    const src = readFileSync(join(HOST_RULES_DIR, f), 'utf8')
    if (!src.startsWith('---')) {
      bad.push(`${f}：没有 frontmatter（档位与触发条件都会退化成默认）`)
      continue
    }
    const head = src.split('---')[1] || ''
    if (!/^\s*name:\s*\S/m.test(head)) bad.push(`${f}：缺 name`)
    if (!/^\s*description:\s*\S/m.test(head)) bad.push(`${f}：缺 description（模型不知道该不该读它）`)
  }
  assert.deepEqual(bad, [], '内置规则的 frontmatter 不全：\n  ' + bad.join('\n  '))
})

t('内置规则正文不得出现本仓专属字面量', () => {
  const bad = []
  for (const f of FILES) {
    const lines = readFileSync(join(HOST_RULES_DIR, f), 'utf8').split(/\r?\n/)
    for (const [i, line] of lines.entries()) {
      // 每行只报第一处：一行同时含 `crates/` 与 `.rs` 时报两条只会让修的人以为有两个问题。
      const hit = LOCAL_LITERALS.find(([re]) => re.test(line))
      if (hit) bad.push(`${f}:${i + 1}  ${hit[1]}\n      ${line.trim()}`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '这些内置规则里出现了本仓专属内容，但它们会被发给**每一个工作区**：\n  ' +
      bad.join('\n  ') +
      '\n修法：把这段搬回 `.coder/rules/`（只对本仓生效），内置规则里只留「换掉 cwd 仍成立」的' +
      '行为条款。判据与五类错位形态见 `.coder/rules/内置规则维护.md`。',
  )
})

await runCases(cases)
