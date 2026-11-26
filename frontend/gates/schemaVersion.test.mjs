// 门禁：**改了 DDL 却没升 SCHEMA_VERSION**，以及**迁移链必须自洽**。
//
// 背景（2026-11-26 起）：本仓**恢复了逐链迁移**（`db/migrations/`）。`Db::open` 碰到
// 版本不符且在可迁移范围内的库时，先落 `data.db.premigrate-<stamp>` 回滚副本，再逐步
// `v(n) → v(n+1)` 就地迁移（数据保留）；低于 `MIN_MIGRATABLE_VERSION` 或相距超过
// `MAX_MIGRATION_STEPS` 才归档重建；比程序新则拒绝启动。
// 完整契约见 `docs/DESIGN-db-upgrade.md`。
//
// 五条判据：
// ① 改了 DDL 就必须升 `SCHEMA_VERSION`（忘了 +1 的后果是旧库带着旧结构继续跑，
//    症状只在运行时以 `no such column` 暴露）。
// ② `chainContinuity`：`MIGRATIONS` 的 `from` 必须从 `MIN_MIGRATABLE_VERSION` 连续到
//    `SCHEMA_VERSION - 1`，无重复、无断档、无跨级——升了版本却忘了追加迁移步，
//    旧库会在启动时撞「迁移链断层」而拒绝启动。
// ③ `noDestructiveMigration`：迁移体里不得出现 `DROP` / `RENAME` / 表重建特征。
//    删列之后旧二进制读新库会直接 `no such column`，而「回滚到上一个 exe」是本仓唯一的
//    现场回滚手段。
// ④ `versionWriteOnlyInDriver`：`apply` 函数里不得出现 `user_version`——版本号由驱动统一写，
//    迁移体自己写会让 C2「版本号与结构同生共死」的形状不一致。
// ⑤ `indexLast`：`CREATE INDEX` 只许出现在链的**最后一步**——建索引是唯一的行数量级开销
//    （20 万行 ≈ 675 ms），放最后能让中途失败的代价最小。
//
// 边界（必须如实处理，否则门禁会变成噪声源）：
// - 不在 git 仓库 / 没有 HEAD（首次提交）→ ① SKIP 并打印原因，不判红；
// - DDL 抽取失配（语句数过少）→ **FAIL**（零次比较全绿是最危险的形态）；
// - 注释与空行不参与比对（否则改一句注释就要求升版本，人会直接把门禁关掉）。
//
// 反向对照（2026-11-21 实测，①）：把 SCHEMA_VERSION 从 5 改成 6 但不动 DDL、
// 或改了 `create_schema` 的 DDL 而不动版本号 → 各自点名红。
// 反向对照（2026-11-26，②）：删掉 `MIGRATIONS` 里 `from: 8` 那一项 → 红并点名缺 `from = 8`。
// 反向对照（2026-11-26，③）：在 `v9_multi_agent` 里写一句 `DROP TABLE x` → 红并点名。
// 反向对照（2026-11-26，④）：在某个 `apply` 函数体里写 `user_version` → 红并点名。
// 反向对照（2026-11-26，⑤）：链有两步时把 `CREATE INDEX` 挪到第一步 → 红并点名。
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const SCHEMA_RS = 'crates/app/src/db/schema.rs'
const SESSIONS_RS = 'crates/app/src/db/sessions.rs'
const MIGRATIONS_RS = 'crates/app/src/db/migrations/mod.rs'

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

/**
 * 解析 `MIGRATIONS` 数组里每一项的 `from` 与 `apply` 函数名（按出现顺序）。
 *
 * 只认本仓的固定写法 `Migration { from: N, why: "…", apply: fn_name }`：写法变了这里会
 * 抽出 0 项——所以调用方必须对「抽到 0 项」判红，不能当「没有迁移」放行。
 */
function migrationEntriesOf(src) {
  const code = stripRustComments(src)
  const body = /const MIGRATIONS:\s*&\[Migration\]\s*=\s*&\[(.*)\];/s.exec(code)
  if (!body) return null
  return [...body[1].matchAll(/Migration\s*\{\s*from:\s*(\d+)\s*,\s*why:\s*"(?:[^"\\]|\\.)*"\s*,\s*apply:\s*([A-Za-z_][A-Za-z0-9_]*)/g)].map(
    (m) => ({ from: Number(m[1]), apply: m[2] }),
  )
}

/** 取 `fn <name>(…)` 的函数体（到**顶格** `}` 为止：Rust 顶层函数以此闭合）。 */
function fnBodyOf(src, name) {
  const code = stripRustComments(src)
  const m = new RegExp(`\\bfn ${name}\\s*\\(`).exec(code)
  if (!m) return null
  const rest = code.slice(m.index)
  // 顶格 `}` = 函数结束；缩进的 `}` 是函数体内部（if/块）的闭合。
  const end = rest.slice(1).search(/\n\}/)
  return end < 0 ? rest : rest.slice(0, end + 2)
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
      '在版本历史注释里记一行原因，并在 db/migrations/mod.rs 的 MIGRATIONS 链尾加一步迁移。',
  )
})

t('迁移链必须从可迁移基线连续到当前版本的前一版（升版本不追加迁移步 = 旧库启动即拒）', () => {
  const src = read(MIGRATIONS_RS)
  const ver = schemaVersionOf(read(SESSIONS_RS))
  const min = /const MIN_MIGRATABLE_VERSION:\s*i64\s*=\s*(\d+);/.exec(src)
  assert.ok(min, `解析不到 MIN_MIGRATABLE_VERSION（${MIGRATIONS_RS}）——写法变了要同步改这里`)
  const entries = migrationEntriesOf(src)
  assert.ok(entries !== null, `解析不到 MIGRATIONS 数组（${MIGRATIONS_RS}）`)
  assert.ok(entries.length >= 1, 'MIGRATIONS 抽到 0 项——要么写法变了，要么链被清空了')
  const lo = Number(min[1])
  const hi = ver - 1
  const want = []
  for (let v = lo; v <= hi; v++) want.push(v)
  const got = entries.map((e) => e.from)
  assert.deepEqual(
    got,
    want,
    `MIGRATIONS 的 from 序列必须是 [${lo}…${hi}] 连续无重复（当前 SCHEMA_VERSION=${ver}）。\n` +
      `实际: [${got.join(', ')}]。\n` +
      '升了 SCHEMA_VERSION 却没在链尾追加 `from = 旧版本` 的一步，旧库会在启动时撞「迁移链断层」拒绝启动；\n' +
      '前向不兼容的变更（删列/改类型/改主键）不走迁移，而是把 MIN_MIGRATABLE_VERSION 抬到新版本（见 docs/DESIGN-db-upgrade.md §9）。',
  )
})

t('迁移体只增不删：不得出现 DROP / RENAME / 表重建（旧 exe 读新库必须仍可用）', () => {
  const src = read(MIGRATIONS_RS)
  const entries = migrationEntriesOf(src)
  assert.ok(entries && entries.length >= 1, '解析不到 MIGRATIONS，无法检查迁移体')
  for (const e of entries) {
    const body = fnBodyOf(src, e.apply)
    assert.ok(body, `找不到迁移体 fn ${e.apply}`)
    // 只看字符串字面量里的 SQL（DDL/DML 都写在字符串里），注释已剥。
    const sql = [...body.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => m[1]).join('\n').toUpperCase()
    for (const bad of [/\bDROP\s+(TABLE|INDEX|COLUMN)\b/, /\bALTER\s+TABLE\s+\w+\s+RENAME\b/, /\bINSERT\s+INTO\s+\w+\s+SELECT\b/]) {
      assert.ok(!bad.test(sql), `迁移体 ${e.apply}（from=v${e.from}）含前向不兼容语句（${bad}）。\n` +
        '删列/改类型/改主键/表重建之后，回滚到上一个 exe 会直接 `no such column`——而那是本仓唯一的现场回滚手段。\n' +
        '这类变更走「重设基线」：升 SCHEMA_VERSION + 把 MIN_MIGRATABLE_VERSION 抬到新版本。')
    }
  }
})

t('版本号只许由迁移驱动写：apply 函数体里不得出现 user_version', () => {
  const src = read(MIGRATIONS_RS)
  const entries = migrationEntriesOf(src)
  assert.ok(entries && entries.length >= 1, '解析不到 MIGRATIONS，无法检查迁移体')
  for (const e of entries) {
    const body = fnBodyOf(src, e.apply)
    assert.ok(body, `找不到迁移体 fn ${e.apply}`)
    assert.ok(
      !/user_version/.test(body),
      `迁移体 ${e.apply}（from=v${e.from}）自己写了 user_version。\n` +
        '版本号由 migrate_to 在每一步的事务里统一写（C2：版本号与结构同生共死）；\n' +
        '迁移体自己写会让「一步一事务」的形状在各步之间不一致。',
    )
  }
})

t('CREATE INDEX 只许出现在链的最后一步（建索引是唯一的行数量级开销）', () => {
  const src = read(MIGRATIONS_RS)
  const entries = migrationEntriesOf(src)
  assert.ok(entries && entries.length >= 1, '解析不到 MIGRATIONS，无法检查索引位置')
  const last = entries[entries.length - 1].apply
  for (const e of entries) {
    if (e.apply === last) continue
    const body = fnBodyOf(src, e.apply)
    assert.ok(body, `找不到迁移体 fn ${e.apply}`)
    const sql = [...body.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => m[1]).join('\n').toUpperCase()
    assert.ok(
      !/CREATE\s+(UNIQUE\s+)?INDEX/.test(sql),
      `迁移体 ${e.apply}（from=v${e.from}）建了索引，但它不是链的最后一步（最后一步是 ${last}）。\n` +
        '建索引随行数线性增长（20 万行 ≈ 675 ms），放最后能让中途失败的代价最小。\n' +
        '修法：把索引挪到链尾那一步；若本步之后还有迁移，就在链尾那一步补建。',
    )
  }
})

await runCases(cases)
