// 门禁：**改了 DDL 却没升 SCHEMA_VERSION**，以及**迁移层不得被重新引入**。
//
// 背景（2026-12）：本仓**不做跨版本迁移**——版本号不符即 `VACUUM INTO` 归档成
// `data.db.rebuild-<stamp>` 后重建空库。版本号仍必须与 DDL 同生共死：忘了 +1 的后果
// 是旧结构带着缺列继续跑，症状只在运行时以 `no such column` 暴露。
//
// 两条判据：
// ① 改了 `create_schema` / `create_indexes` 的 DDL 就必须升 `SCHEMA_VERSION`。
// ② `db/migrations/` 不得回来：它曾经存在，2026-12 按「不保留任何兼容代码」整层删除。
//    重新引入迁移层就是在恢复兼容代码，必须显式改本门禁并写明理由。
//
// 边界（必须如实处理，否则门禁会变成噪声源）：
// - 不在 git 仓库 / 没有 HEAD（首次提交）→ ① SKIP 并打印原因，不判红；
// - DDL 抽取失配（语句数过少）→ **FAIL**（零次比较全绿是最危险的形态）；
// - 注释与空行不参与比对（否则改一句注释就要求升版本，人会直接把门禁关掉）。
//
// 反向对照（2026-11-21 实测，①）：改了 `create_schema` 的 DDL 而不动版本号 → 点名红。
// 反向对照（2026-12 实测，②）：新建 `db/migrations/mod.rs` → 红并点名路径。
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const SCHEMA_RS = 'crates/app/src/db/schema.rs'
const SESSIONS_RS = 'crates/app/src/db/sessions.rs'
const DB_MOD_RS = 'crates/app/src/db/mod.rs'
const MIGRATIONS_DIR = 'crates/app/src/db/migrations'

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
      '并在版本历史注释里记一行原因。',
  )
})

t('迁移层不得被重新引入（版本不符走归档重建，不做跨版本迁移）', () => {
  assert.equal(
    existsSync(new URL(MIGRATIONS_DIR, ROOT)),
    false,
    `${MIGRATIONS_DIR} 又出现了：本仓 2026-12 已按「不保留任何兼容代码」删除迁移层。\n` +
      '重新引入它等于恢复旧版本兼容代码；确有需要请显式修改本门禁并在提交信息里写明理由。',
  )
  const dbMod = read(DB_MOD_RS)
  assert.ok(
    !/\bmod\s+migrations\b|migrations::/.test(dbMod),
    `${DB_MOD_RS} 仍在声明或引用 migrations——迁移层必须保持删除状态。`,
  )
})

await runCases(cases)
