// 门禁：**改了 DDL 却没升 SCHEMA_VERSION**，以及**升了版本却没写迁移步骤**。
//
// 背景（1.0 起）：`Db::open` 对版本不符的库**就地升级**（`upgrade_schema` 跑
// `MIGRATIONS` 版本链），`sessions` / `messages` / `settings` 等用户数据表只补列、
// 永不丢行。因此「升版本」不再等于「清空历史会话」，但它仍有一个必须满足的契约：
//
//   升了 `SCHEMA_VERSION`，就必须在 `db/schema.rs` 的 `MIGRATIONS` 里登记一条
//   目标版本等于新版本号的迁移函数。
//
// 判据用 git：把当前 `db/schema.rs` 的 DDL 与 `HEAD` 版本比对。
// - DDL 变了而版本没变 → 红（旧库会带缺列继续跑）；
// - 版本变了而 `MIGRATIONS` 里没有对应条目 → 红（升级链断了，下次启动无从对齐）；
// - DDL 与版本都没变 → 绿。
//
// 边界（必须如实处理，否则门禁会变成噪声源）：
// - 不在 git 仓库 / 没有 HEAD（首次提交）→ SKIP 并打印原因，不判红；
// - DDL 抽取失配（语句数过少）→ **FAIL**（零次比较全绿是最危险的形态）；
// - 注释与空行不参与比对（否则改一句注释就要求升版本，人会直接把门禁关掉）。
//
// 反向对照（2026-11-21 实测）：
// - 把 SCHEMA_VERSION 从 5 改成 6、MIGRATIONS 不动 → 「升了版本就必须登记迁移」红，
//   并点名「MIGRATIONS 里没有目标版本 = 6 的条目」；
// - 改了 create_schema 的 DDL 而不动版本号 → 「改了 DDL 就必须同时升」红。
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

/**
 * 取 `MIGRATIONS` 常量的声明体（`= &[` 到匹配的 `];` 之间）。
 *
 * 取不到返回空串——调用方的断言随即变红并点名，而不是静默通过。
 * 为什么必须收窄到这个块：整份文件里还有别处会出现 `(数字, …)` 形态的元组
 * （例如 `delete_session_rows` 的注释），整文件正则会被它们满足。
 */
function migrationsBody(src) {
  const code = stripRustComments(src)
  const start = code.indexOf('const MIGRATIONS')
  if (start < 0) return ''
  const open = code.indexOf('&[', start)
  if (open < 0) return ''
  const close = code.indexOf('];', open)
  if (close < 0) return ''
  return code.slice(open + 2, close)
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

t('升了 SCHEMA_VERSION 就必须在 MIGRATIONS 里登记对应版本（升级链不能断）', () => {
  const curVerSrc = read(SESSIONS_RS)
  const oldVerSrc = headFile(SESSIONS_RS)
  if (oldVerSrc === null) {
    console.log('    ⊘ SKIP：读不到 HEAD 版本，本次未验证')
    return
  }
  const curVer = schemaVersionOf(curVerSrc)
  const oldVer = schemaVersionOf(oldVerSrc)
  if (curVer === oldVer) return

  const schema = read(SCHEMA_RS)
  // 迁移表条目形如 `(5, migrate_v4_to_v5)`：目标版本是元组的第一项。
  //
  // **只在 `MIGRATIONS` 的声明体内找，且先剥掉注释**。
  //
  // 反向对照（2026-11-23 实测，这条判据原来有假绿）：把 `(7, migrate_v6_to_v7),`
  // 注释成 `// RC (7, migrate_v6_to_v7),`，旧实现照样报绿——它对整份文件跑正则，
  // 注释里的数字也匹配。也就是说「先写迁移、后来被注释掉」这种回退不会被发现。
  const body = migrationsBody(schema)
  const hasStep = new RegExp('[(]\\s*' + curVer + '\\s*,').test(body)
  assert.ok(
    hasStep,
    `SCHEMA_VERSION 升到了 ${curVer}，但 db/schema.rs 的 MIGRATIONS 里没有目标版本 = ${curVer} 的条目。\n` +
      '升级链从「版本不符」到「当前结构」会缺一段，旧库数据可能对不齐新 schema。\n' +
      `修法：在 MIGRATIONS 里加 (${curVer}, migrate_v${oldVer ?? 0}_to_v${curVer}) 并实现该函数。`,
  )
})


/**
 * 文档里的「用户数据表 / 派生表」两张清单必须与 `db/schema.rs` 的常量逐字一致。
 *
 * 为什么需要：这两张清单决定了**升级时会不会丢用户数据**——用户数据表只补列、
 * 派生表整表重建。清单漂移的后果不是报错，而是「文档说这张表安全，代码却把它当派生的
 * 整表重建」。
 *
 * 2026-11-24 实测到的漂移：`docs/CONFIGURATION.md` 与 `.coder/memory/数据与回收.md`
 * 都把 **已删除** 的 `session_messages` 还列在派生表里（schema v7 整份移除），
 * 且都漏了 v6 新增的用户数据表 `session_goals`。两份文档、两处都错。
 *
 * 判据：从 `db/schema.rs` 取两个常量的字符串列表，要求文档同一行里**每个**都出现，
 * 且文档里不得出现代码中不存在的表名（在两张清单的行内扫描 `\x60表名\x60`）。
 *
 * 反向对照（2026-11-24 实测）：把文档里的 `session_goals` 删掉 → 本用例点名
 * 「少 session_goals」；把 `session_messages` 加回派生表那行 → 点名「多 session_messages」。
 */
t('文档的两张表清单与 db/schema.rs 常量一致（漂移会导致升级丢数据）', () => {
  const schema = read(SCHEMA_RS)
  const listOf = (name) => {
    const m = new RegExp(name + '\\s*:\\s*&\\[&str\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];').exec(schema)
    assert.ok(m, `schema.rs 里找不到 ${name}`)
    return [...m[1].matchAll(/"([a-z_]+)"/g)].map((x) => x[1])
  }
  const user = listOf('USER_DATA_TABLES')
  const derived = listOf('DERIVED_TABLES')
  assert.ok(user.length >= 5, `USER_DATA_TABLES 只解析出 ${user.length} 张表`)
  assert.ok(derived.length >= 3, `DERIVED_TABLES 只解析出 ${derived.length} 张表`)

  const BACKTICK = String.fromCharCode(96)
  const docs = [['docs/CONFIGURATION.md', read('docs/CONFIGURATION.md')], ['.coder/memory/数据与回收.md', read('.coder/memory/数据与回收.md')]]
  for (const [name, text] of docs) {
    for (const [label, want, other] of [
      ['用户数据', user, derived],
      ['派生', derived, user],
    ]) {
      // 找到含该类别标签的起始行，再把**续行**拼进来。
      //
      // 为什么必须拼接：清单在 Markdown 里常被折成两行（本仓 `数据与回收.md` 就是
      // 「… / `session_todos` /」换行接「`session_goals` 只允许…」）。只看单行会让
      // 门禁逼着文档为一行的长度改排版——那是门禁在管版式，不是管事实。
      // 续行判据：缩进开始、且不是新的编号/标题。
      const lines = text.split('\n')
      const at = lines.findIndex(
        (l) => l.includes(label) && want.some((tb) => l.includes(BACKTICK + tb + BACKTICK)),
      )
      assert.ok(at >= 0, `${name} 里找不到「${label}」表清单行（或该行一张表都没列）`)
      let joined = lines[at]
      for (let k = at + 1; k < lines.length; k++) {
        const nxt = lines[k]
        if (!/^\s+\S/.test(nxt) || /^\s*([-*]|\d+\.)\s/.test(nxt) || nxt.trim().startsWith('|')) break
        joined += ' ' + nxt
      }
      const listed = [...joined.matchAll(new RegExp(BACKTICK + '([a-z_]+)' + BACKTICK, 'g'))].map(
        (x) => x[1],
      )
      const missing = want.filter((tb) => !listed.includes(tb))
      // 多出来的判定**不能**只比 `other`（另一类别）：
      // 第一版写成 `!want.includes(tb) && other.includes(tb)`，于是「文档里还列着
      // 一张代码中已彻底删除的表」时两边都不命中——反向对照当场证明了这条假绿
      // （把 `session_messages` 加回去仍然全绿）。判据必须是「凡是列出的表名，
      // 都必须在 `want` 里」。
      const extra = listed.filter((tb) => !want.includes(tb))
      assert.deepEqual(missing, [], `${name} 的「${label}」清单少了：${missing.join(', ')}`)
      assert.deepEqual(
        extra,
        [],
        `${name} 的「${label}」清单列了代码里不属于该类别的表（含已删除的）：${extra.join(', ')}`,
      )
    }
  }
})

await runCases(cases)
