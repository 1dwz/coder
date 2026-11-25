// 门禁：**改了 DDL 却没升 SCHEMA_VERSION**，以及**迁移层被重新引入**。
//
// 背景（2026-11-25 起）：本仓**没有迁移层**。`Db::open` 碰到版本不符的库时，
// 先 `VACUUM INTO` 归档成 `data.db.rebuild-<stamp>`，再删原库、重建空库
// （见 `db/sessions.rs` 的 `Db::open` 与 `db/schema.rs` 文件头）。
//
// 因此「升版本」不再是「补一步迁移」，而只是「让版本闸门认出这批库结构变了」：
// 忘了 +1 的后果是旧库带着旧结构继续跑，症状只在运行时以 `no such column` 暴露。
//
// 第二条判据守的是**反向漂移**：迁移层（`MIGRATIONS` / `upgrade_schema` /
// `align_columns` / 表清单常量）已整份删除，若有人只加回一半（例如只加常量与函数、
// 不接进 `Db::open`），库里就会出现「看似有迁移、实际走重建」的两套语义，
// 而任何一条都读不出这件事。要恢复迁移层必须是一次自洽改动：同时删掉本用例。
//
// 边界（必须如实处理，否则门禁会变成噪声源）：
// - 不在 git 仓库 / 没有 HEAD（首次提交）→ SKIP 并打印原因，不判红；
// - DDL 抽取失配（语句数过少）→ **FAIL**（零次比较全绿是最危险的形态）；
// - 注释与空行不参与比对（否则改一句注释就要求升版本，人会直接把门禁关掉）。
//
// 反向对照（2026-11-21 实测，第一条）：把 SCHEMA_VERSION 从 5 改成 6 但不动 DDL、
// 或改了 `create_schema` 的 DDL 而不动版本号 → 各自点名红。
// 反向对照（2026-11-25 实测，第二条）：在 `db/schema.rs` 写回
// `const MIGRATIONS: &[Migration] = &[];` → 红并点名 `MIGRATIONS`。
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const SCHEMA_RS = 'crates/app/src/db/schema.rs'
const SESSIONS_RS = 'crates/app/src/db/sessions.rs'

/** 抽出 `CREATE TABLE / CREATE INDEX / CREATE UNIQUE INDEX` 语句，归一空白与大小写。 */
function ddlOf(src) {
  // Rust 源码里的 DDL 写在字符串字面量中；先把字面量取出来再按 `;` 切。
  const literals = [...src.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => m[1])
  const statements = literals
    .filter((s) => /CREATE\s+(UNIQUE\s+)?(TABLE|INDEX)/i.test(s))
    .join('\n')
    .replace(/--[^\n]*/g, '')
    .split(';')
    .map((s) => s.replace(/\s+/g, ' ').trim().toUpperCase())
    .filter(Boolean)
    .sort()
  return statements
}

function schemaVersionOf(src) {
  const m = /const SCHEMA_VERSION: i64 = (\d+);/.exec(src)
  return m ? Number(m[1]) : null
}

/** HEAD 版本的某文件内容；不在 git 仓库或无 HEAD 时返回 null（调用方据此 SKIP）。 */
function headFile(rel) {
  try {
    return execFileSync('git', ['show', `HEAD:${rel}`], {
      cwd: ROOT,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    })
  } catch {
    return null
  }
}

/** 剥掉 Rust 行注释与块注释，只留代码骨架。 */
function stripRustComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '')
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：DDL 抽取得到足量语句（抽取失配必须 FAIL，不许零次比较全绿）', () => {
  const cur = ddlOf(read(SCHEMA_RS))
  assert.ok(
    cur.length >= 15,
    `只从 ${SCHEMA_RS} 抽出 ${cur.length} 条 DDL——抽取逻辑漂移了，下面的比较会变成空转`,
  )
  const v = schemaVersionOf(read(SESSIONS_RS))
  assert.ok(
    v !== null && v >= 1,
    `解析不到 SCHEMA_VERSION（${SESSIONS_RS}）——写法变了要同步改这里`,
  )
})

t('改了 DDL 就必须同时升 SCHEMA_VERSION（否则旧库带缺列继续跑）', () => {
  const curSrc = read(SCHEMA_RS)
  const oldSrc = headFile(SCHEMA_RS)
  const curVerSrc = read(SESSIONS_RS)
  const oldVerSrc = headFile(SESSIONS_RS)

  if (oldSrc === null || oldVerSrc === null) {
    console.log('    ⊘ SKIP：读不到 HEAD 版本（不在 git 仓库或尚无提交），本次未验证 schema 版本一致性')
    return
  }

  const curDdl = ddlOf(curSrc)
  const oldDdl = ddlOf(oldSrc)
  const changed = curDdl.join(';\n') !== oldDdl.join(';\n')
  if (!changed) return // 没动表结构，不要求升版本

  const curVer = schemaVersionOf(curVerSrc)
  const oldVer = schemaVersionOf(oldVerSrc)
  assert.notEqual(
    curVer,
    oldVer,
    '表结构（CREATE TABLE / CREATE INDEX）变了，但 SCHEMA_VERSION 没变。\n' +
      '版本号是「库结构与代码是否匹配」的唯一判据，忘了 +1 的后果是旧库带着缺列/多列\n' +
      '继续跑，症状只在运行时以 `no such column` 暴露。\n' +
      `修法：把 sessions.rs 的 SCHEMA_VERSION 从 ${oldVer} 改成 ${(oldVer ?? 0) + 1}，` +
      '在版本历史注释里记一行原因，并在 db/schema.rs 的 MIGRATIONS 里加一步迁移。',
  )
})

/**
 * 迁移层不得被重新引入。
 *
 * 判据是**符号存在性**，不是「函数有没有被调用」：半套迁移层最危险的形态正是
 * 「定义了 `upgrade_schema` 与 `MIGRATIONS`，但 `Db::open` 已经不调用它」——
 * 读者会以为旧库会被就地升级，实际它被归档重建了。
 *
 * 要恢复迁移层：删掉本用例、在 `sessions.rs` 的版本历史里写清原因，并同时接回
 * `Db::open`。一次自洽的改动才能通过评审，而不是让门禁自己消失。
 */
t('迁移层已删除，不得只加回一半（MIGRATIONS / upgrade_schema / align_columns）', () => {
  const schema = stripRustComments(read(SCHEMA_RS))
  const forbidden = ['MIGRATIONS', 'upgrade_schema', 'align_columns', 'USER_DATA_TABLES', 'DERIVED_TABLES']
  const found = forbidden.filter((name) => new RegExp('\\b' + name + '\\b').test(schema))
  assert.deepEqual(
    found,
    [],
    `db/schema.rs 里又出现了迁移层符号：${found.join(', ')}。\n` +
      '本仓没有迁移层：版本不符时归档旧库并重建空库（见 db/schema.rs 文件头）。\n' +
      '只加回一半（定义但没接进 Db::open）会让「就地升级」与「归档重建」两套语义同时存在。\n' +
      '确实要恢复迁移层：删掉本用例，并在同一改动里把它接回 Db::open。',
  )
})

await runCases(cases)
