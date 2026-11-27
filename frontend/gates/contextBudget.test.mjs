// 恒注入载体的**容量**门禁：记忆条目数与本仓记忆元数据。
//
// 为什么需要（这不是体重秤，是防「静默丢东西」）：
//   `memory.rs::collect` 在条数超过 `MAX_MEMORY_ITEMS` 时按「层优先级 + mtime」
//   **静默驱逐**——「写进去」不等于「还在索引里」，而没有任何告警。
//   本条门禁同时盯住条数与「每条都有 description」（没 description 的条目在索引里
//   显示的是正文首行连 markdown 符号一起，读者无法按它判断相关度）。
//
// **字符数 / 体积上限已按要求整族删除**：`DEFAULT_INSTRUCTIONS` ≤19000、system 全长 ≤56000、
// alwaysApply 规则合计 ≤19500、`AGENTS.md` ≤2851、记忆索引体量 ≤7500 五条棘轮不再存在，
// 装配链路也不再因长度拒绝或截断任何载体（`rules::collect` 不截断正文，`/api/prompt`
// 原样返回整份 system）。文件名与路径保留，是因为它被 `.coder/rules/` 与 `.coder/memory/`
// 多处按字面引用（改名会让这些锚点静默失效）。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, existsSync } from 'node:fs'
import { join } from 'node:path'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/** 记忆条目总数上限，必须与 `memory.rs::MAX_MEMORY_ITEMS` 一致（那边 60）。
 *
 * 这是**条数**上限，不是字节上限：字节多只是浪费 token，条数超会**丢东西**。
 */
const MEMORY_ITEMS_LIMIT = 60

/**
 * 记忆条数下限（防「这份门禁失联」）。
 *
 * 为什么是 8 而不是旧值 40：它是**自检**，守的是「路径或遍历方式变了，于是两边都读到 0、
 * 任何阈值都绿」。这个数只该随记忆库规模下调，**不该跟着记忆条数往上加**——加严会让一次正当的
 * 记忆合并（把十几条并成一条）变成红，而那正是本仓鼓励的动作。当前实测 21 条，留足余量。
 */
const MEMORY_MIN_FILES = 8

/** 顶层 `*.md` / `*.txt`（与 `memory.rs::collect_dir` 同口径：不递归）。 */
function memoryFiles(dirRel) {
  const abs = join(ROOT.pathname.replace(/^\//, ''), dirRel)
  if (!existsSync(abs)) return []
  return readdirSync(abs, { withFileTypes: true })
    .filter((e) => e.isFile() && /\.(md|txt)$/i.test(e.name))
    .map((e) => `${dirRel}/${e.name}`)
}

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------
// 反向对照（2026-11-15 实测）：把任一条记忆的 `description:` 改成 `x-description:` →
// 「每条记忆都有 frontmatter description」变红并点名该文件。
//
// 反向对照（2026-11-21 记忆库重建那轮，两个下限同时验过）：把 `.coder/memory` 顶层 14 份文件临时搬走
// （剩 7 < 下限 8）→ ① 变红「只扫到 7 份工作区记忆（下限 8）——路径变了，本门禁已失联」、
// ② 变红「只扫到 7 份……路径或读取方式变了」；原样搬回后复绿（21 份）。
// 注意这轮对照**同时**暴露了记忆极小的一个副作用：`refIntegrity` ⑨ 会因为索引文件本身被搬走而
// 先红（ENOENT），那是另一条判据在报，不是本条——判红时看的是文案点名的是哪一条。

t(`记忆条目数 ≤ ${MEMORY_ITEMS_LIMIT}（超限会被静默驱逐）`, () => {
  const ws = memoryFiles('.coder/memory')
  // 全局层在数据目录，不在仓库里：只在可用时一起算，不可用时明确跳过（不是静默）
  const globalMarker = process.env.APPDATA
    ? join(process.env.APPDATA, 'coder', 'memory')
    : null
  let global = 0
  if (globalMarker && existsSync(globalMarker)) {
    global = readdirSync(globalMarker, { withFileTypes: true }).filter(
      (e) => e.isFile() && /\.(md|txt)$/i.test(e.name),
    ).length
  }
  // 自检：路径或解析失联时两边都会是 0，那时任何阈值都绿
  assert.ok(
    ws.length >= MEMORY_MIN_FILES,
    `只扫到 ${ws.length} 份工作区记忆（下限 ${MEMORY_MIN_FILES}）——路径变了，本门禁已失联`,
  )
  const total = ws.length + global
  assert.ok(
    total <= MEMORY_ITEMS_LIMIT,
    `记忆共 ${total} 条（工作区 ${ws.length} + 全局 ${global}），上限 ${MEMORY_ITEMS_LIMIT}。\n` +
      `超限时 \`memory.rs::collect\` 会按「层优先级 + mtime」保留前 ${MEMORY_ITEMS_LIMIT} 条，\n` +
      `其余整条丢弃——新增的条目可能把旧的挤掉，日志里只有一行 warn，界面不提示。先合并同主题条目。`,
  )
})

t('每条记忆都有 frontmatter description（否则索引行会带上 markdown 符号）', () => {
  const files = memoryFiles('.coder/memory')
  assert.ok(
    files.length >= MEMORY_MIN_FILES,
    `只扫到 ${files.length} 份工作区记忆（下限 ${MEMORY_MIN_FILES}）——路径或读取方式变了`,
  )
  const missing = files.filter((f) => {
    const src = read(f)
    if (!src.startsWith('---')) return true
    const head = src.split('---')[1] || ''
    return !/^\s*description:\s*\S/m.test(head)
  })
  assert.deepStrictEqual(
    missing,
    [],
    `这些记忆文件没有 description：\n  - ${missing.join('\n  - ')}\n` +
      `索引行的回退规则是「正文首行且不剥 markdown」，于是 \`# 标题\` 会连井号一起进提示词。`,
  )
})

await runCases(cases)
