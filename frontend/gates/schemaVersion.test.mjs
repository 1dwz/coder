// 门禁：**改了 DDL 却没升 SCHEMA_VERSION / 没补迁移步骤**。
//
// 背景（2026-12-09 改口径）：本仓**做跨版本迁移**，不再「版本不符即归档重建空库」。
// 起因是一次真实事故：v16→v17 的升级按旧口径把用户数据全部归档成
// `data.db.rebuild-<stamp>`、界面只剩空库。结构演进必须在原库上完成，所以现在：
//
//   `user_version < LATEST` → 落 `premigrate` 快照 → 逐级执行 `MIGRATIONS` 里的步骤
//   每步一个事务、成功即推进版本号；失败回滚，库停在上一步，数据完好。
//
// 三条判据：
// ① 改了 `create_schema` / `create_indexes` 的 DDL 就必须升 `SCHEMA_VERSION`；
// ② 升了版本就必须在 `MIGRATIONS` 里有对应 `to` 的那一步（链不能断）；
// ③ 迁移层必须被真正接线（`db/mod.rs` 声明 + `Db::open` 里有 `preflight` 与 `prepare`）——
//    「写了一个没人调用的迁移模块」比没有更糟：图形上看起来有迁移能力，实际仍是旧路径。
//
// 边界（必须如实处理，否则门禁会变成噪声源）：
// - 不在 git 仓库 / 没有 HEAD（首次提交）→ ① SKIP 并打印原因，不判红；
// - DDL 抽取失配（语句数过少）→ **FAIL**（零次比较全绿是最危险的形态）；
// - 注释与空行不参与比对（否则改一句注释就要求升版本，人会直接把门禁关掉）。
//
// 反向对照（2026-11-21 实测，①）：改了 `create_schema` 的 DDL 而不动版本号 → 点名红。
// 反向对照（2026-12-09 实测，②）：把 `MIGRATIONS` 里的 `to: 2` 改成 `to: 3` → 点名「v2 缺步骤」。
// 反向对照（2026-12-09 实测，③）：删掉 `db/mod.rs` 的 `mod migrations;` → 红。
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const SCHEMA_RS = 'crates/app/src/db/schema.rs'
const SESSIONS_RS = 'crates/app/src/db/sessions.rs'
const DB_MOD_RS = 'crates/app/src/db/mod.rs'
const MIGRATIONS_RS = 'crates/app/src/db/migrations.rs'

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

t('升了版本就必须有对应的迁移步骤（链不能断）', () => {
  const src = read(MIGRATIONS_RS)
  const ver = schemaVersionOf(read(SESSIONS_RS))
  if (ver === null) {
    assert.fail(`解析不到 SCHEMA_VERSION（${SESSIONS_RS}）——写法变了要同步改这里`)
  }
  // 抽 `to: N` 形式的步骤声明（迁移表的唯一写法）。
  const steps = [...src.matchAll(/\bto:\s*(\d+)\s*,/g)].map((m) => Number(m[1]))
  const sorted = [...steps].sort((a, b) => a - b)
  assert.deepEqual(
    steps,
    sorted,
    `MIGRATIONS 的 to 必须按升序书写（实际 ${steps.join(',')}）——顺序错乱时链的断点无法判读`,
  )
  // 期望：2..=ver 每级都有一条。
  const want = []
  for (let v = 2; v <= ver; v++) want.push(v)
  const missing = want.filter((v) => !steps.includes(v))
  assert.deepEqual(
    missing,
    [],
    `SCHEMA_VERSION 已是 v${ver}，但 MIGRATIONS 缺少这些步骤：v${missing.join(', v')}。\n` +
      '版本号先动、迁移步骤没补，老库升级会在中途报「链断了」——而全新安装的库一切正常，' +
      '只有老用户会撞上。\n' +
      '修法：在 crates/app/src/db/migrations.rs 的 MIGRATIONS 里补上缺的那几步。',
  )
  const extra = steps.filter((v) => v > ver)
  assert.deepEqual(
    extra,
    [],
    `MIGRATIONS 里有超出 SCHEMA_VERSION(v${ver}) 的步骤：v${extra.join(', v')}——` +
      '版本号没升却先写了步骤，链的终点与版本号已经漂移。',
  )
})

t('迁移层必须被真正接线（写了没人调用的模块比没有更糟）', () => {
  assert.ok(
    existsSync(new URL(MIGRATIONS_RS, ROOT)),
    `${MIGRATIONS_RS} 不存在：本仓已改为「逐级迁移」，闸门实现必须住在那里。`,
  )
  const dbMod = read(DB_MOD_RS)
  assert.ok(
    /\bmod\s+migrations\s*;/.test(dbMod),
    `${DB_MOD_RS} 没有声明 \`mod migrations;\`——迁移实现存在但没被编进模块树。`,
  )
  const sessions = read(SESSIONS_RS)
  for (const fn of ['migrations::preflight', 'migrations::prepare']) {
    assert.ok(
      sessions.includes(fn),
      `${SESSIONS_RS} 没有调用 \`${fn}\`：Db::open 仍在走旧路径（或迁移只接了一半）。\n` +
        '  正确顺序是 preflight（只读判定，不改文件）→ PRAGMA → prepare（建表/迁移）。',
    )
  }
  // 旧口径的痕迹不得复活：归档重建的 helper 若回到 sessions.rs 并被调用，
  // 说明两条互斥的路径同时存在——那时「版本不符」到底走哪条取决于调用顺序。
  assert.ok(
    !/archive_for_rebuild\s*\(/.test(sessions),
    `${SESSIONS_RS} 仍在调用 archive_for_rebuild：归档重建是旧口径，` +
      '与迁移链互斥。要重建只能是显式的人工动作。',
  )
})

await runCases(cases)
