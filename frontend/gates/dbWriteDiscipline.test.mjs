// 门禁：**生产路径不得用 `let _ =` 吞掉一次数据库写**。
//
// 为什么值得钉（这不是洁癖，是本仓两次实测事故的形态）：
// `.coder/rules/长期维护规程.md` 三写着「落库失败不得静默。生产路径上 `db_*` 写入失败
// 一律显式处理，**不允许 `let _ = db_xxx(...)`**」。2026-11-24 扫出三处违反：
//   · `goal/engine.rs`：没有可用模型时把目标标 blocked——这条写失败=目标停在 active，
//     而整段注释正是在讲「不标 blocked 会无限 mock 空转」。静默失败 = 循环照样成立，
//     且没有任何读数说明原因；
//   · `agent/mod.rs` 两处 `touch_session`：`updated_at` 是侧栏 `ORDER BY` 的依据，
//     静默失败的表现是「这条会话不再上浮」，无从诊断；
//   · `agent/run_loop.rs`：mock 分支把回复落库——失败则刷新后这一轮是空会话。
//
// 为什么不能只靠 clippy：`let _ = f()?;` 与 `let _ = f();` 都是合法写法，clippy 没有
// 理由报第二种——丢掉的是一个 `Result` 值，而不是一个 `#[must_use]` 返回值。
//
// 判据：剥注释/字符串后，逐个**语句**找 `let _ = <expr>;`（含跨行的多行语句），
// 若该语句文本里出现 `.db` / `.db.` 或调用了已知的 DB 写方法名 → 红。
//
// 已知边界（如实写明，不假装覆盖）：
// - 只认**语句形态** `let _ = …;`。`let _ = …;` 之外还有别的吞法
//   （`if let Ok(_) =`、`x.ok();`），本门禁不判它们——它们各有独立风险面，混在一起
//   判会误报；
// - `let _ = sink.emit(...)` 是**有意**允许的：它投递的是 SSE 事件，不是 DB 写
//   （`.coder/memory/代码质量基线.md` 区分了这两者）。
//
// 反向对照（2026-11-24 实测，两种语句形态各一次）：
// ① 把 `goal/engine.rs` 的 `if let Err(e) = state.db.update_session_goal(…) { … }`
//    改回**跨行**的 `let _ = state.db.update_session_goal( … );` →
//    红，点名 `goal/engine.rs:252  let _ = state.db.update_session_goal( …`；
// ② 把 `agent/mod.rs` 的 `if let Err(e) = …touch_session(&run.session_id) { … }`
//    改回**单行** `let _ = state.db.touch_session(&run.session_id);` →
//    红，点名 `agent/mod.rs:161  let _ = state.db.touch_session(&run.session_id);`。
// 两次还原后均回到 3/3 绿。
//
// ③ `goal/tool.rs` 的 `update_goal` 读取改回 `.ok().flatten()` →
//    「DB 读不得用 `.ok().flatten()`…」红，点名 `goal/tool.rs:183`。还原即 4/4 绿。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const SRC_DIR = path.join(ROOT.pathname.replace(/^\//, ''), 'crates/app/src')

/** 剥注释与字符串字面量（含原始字符串 `r"…"` / `r#"…"#`），保留语法结构。 */
function strip(src) {
  let out = ''
  let i = 0
  const n = src.length
  while (i < n) {
    const c = src[i]
    // 行注释
    if (c === '/' && src[i + 1] === '/') {
      while (i < n && src[i] !== '\n') i++
      continue
    }
    // 块注释（Rust 支持嵌套）
    if (c === '/' && src[i + 1] === '*') {
      let depth = 1
      i += 2
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') {
          depth++
          i += 2
        } else if (src[i] === '*' && src[i + 1] === '/') {
          depth--
          i += 2
        } else i++
      }
      continue
    }
    // 原始字符串 r"…" / r#"…"# / br"…"
    const rawStart = c === 'r' && (src[i + 1] === '"' || src[i + 1] === '#') ? i : c === 'b' && src[i + 1] === 'r' ? i : -1
    if (rawStart >= 0) {
      let j = rawStart + (c === 'b' ? 2 : 1)
      let hashes = 0
      while (src[j] === '#') {
        hashes++
        j++
      }
      if (src[j] === '"') {
        j++
        const closer = '"' + '#'.repeat(hashes)
        const e = src.indexOf(closer, j)
        i = e < 0 ? n : e + closer.length
        out += '""'
        continue
      }
    }
    // 普通字符串
    if (c === '"') {
      i++
      while (i < n && src[i] !== '"') {
        if (src[i] === '\\') i++
        i++
      }
      i++
      out += '""'
      continue
    }
    // 字符字面量：'\'' / 'a' / '\n'（小心生命周期 `'a` ——只有闭合的才当字面量）
    if (c === "'") {
      const m = /^'(\\.[^']*|[^'\\])'/.exec(src.slice(i))
      if (m && !/^'[A-Za-z0-9_]+$/.test(m[0]) ) {
        i += m[0].length
        out += "''"
        continue
      }
    }
    out += c
    i++
  }
  return out
}

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (e.name.endsWith('.rs')) out.push(p)
  }
  return out
}

/** 测试文件不判：它们是夹具，且大量使用 `let _ =` 清理临时目录。 */
const IS_TEST = (abs) => {
  const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
  return /(^|\/)(tests\.rs|test_support\.rs|[^/]*_tests\.rs)$/.test(rel) || rel.startsWith('routes/tests/')
}

/** 已知的 DB 方法名（读写都有）——判据用「语句里出现 `.db`」覆盖绝大多数，
 *  这里兜住「先 `let db = &state.db;` 再 `let _ = db.xxx()`」那种别名写法。 */
const DB_METHODS = /\.(insert_message|insert_message_on|update_session_goal|create_session_goal|finish_run|finish_run_or_log|touch_session|set_setting|delete_session|save_message|commit_compaction|mark_run_input_consumed|append_event|record_event)\b/

const files = walk(SRC_DIR).filter((f) => !IS_TEST(f))
const bad = []
let statements = 0

for (const abs of files) {
  const code = strip(readFileSync(abs, 'utf8'))
  // 逐个 `let _ =` 起点，向后取到第一个不在括号深度 0 的分号 —— 这样跨行语句也能整段取到。
  const re = /let\s+_\s*=\s*/g
  let m
  while ((m = re.exec(code)) !== null) {
    let depth = 0
    let j = m.index + m[0].length
    for (; j < code.length; j++) {
      const ch = code[j]
      if (ch === '(' || ch === '[' || ch === '{') depth++
      else if (ch === ')' || ch === ']' || ch === '}') {
        if (depth === 0) break // 语句在块尾，没有分号
        depth--
      } else if (ch === ';' && depth === 0) break
    }
    const stmt = code.slice(m.index, j + 1)
    statements++
    // SSE 投递是有意允许的：不是 DB 写。
    if (/\.emit\s*\(/.test(stmt)) continue
    const touchesDb = /\.db\b/.test(stmt) || DB_METHODS.test(stmt)
    if (!touchesDb) continue
    const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
    const line = code.slice(0, m.index).split('\n').length
    bad.push(`${rel}:${line}  ${stmt.replace(/\s+/g, ' ').slice(0, 90)}`)
  }
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫到了足量文件与语句（路径/正则失配会让下面的断言对着空集通过）', () => {
  assert.ok(files.length >= 100, `只扫到 ${files.length} 个生产 .rs 文件`)
  assert.ok(statements >= 20, `只扫到 ${statements} 条 let _ = 语句（实测应约 40），正则可能失配`)
})

t('生产路径不得用 `let _ =` 吞掉数据库写（失败必须记日志或上抛）', () => {
  assert.deepEqual(
    bad,
    [],
    [
      '这些语句把 DB 写的失败静默吞掉了（.coder/rules/长期维护规程.md 三）：',
      ...bad,
      '',
      '改法：`if let Err(e) = … { tracing::warn!(… "{e:#}") }` 或 `?` 上抛。',
      '唯一的「尽力而为」出口是 `Db::finish_run_or_log`，不要另起一个。',
    ].join('\n'),
  )
})

/**
 * 第二条判据：`.ok().flatten()` 把「读库失败」塌成「没有这一行」。
 *
 * 为什么与 `let _ =` 同属一门禁：两者都是**处境压缩**（把两种不同的失败画成一种），
 * 只是形态不同 —— 前者丢 `Result`，后者丢 `Err` 分支。`.coder/memory/代码质量基线.md`
 * 把 `.ok().flatten()` 列为点名禁止的写法。
 *
 * 2026-11-24 实测的五处都在 `goal/`：
 *   · `account_round_usage` 读失败 → 本轮 token **不计账**，预算永不耗尽（7x24 烧钱）；
 *   · `after_run` 读失败 → 终态迁移整段跳过，目标停在 active 继续续跑；
 *   · `continue_if_idle` 读失败 → 与「目标不在 active」不可区分；
 *   · `update_goal` 读失败 → 模型被告知「没有目标」，它会新建一个覆盖原进度。
 *
 * 判据：剥注释/字符串后，`session_goal(` / `get_setting(` / 其它 `.db.xxx(` 调用后
 * 紧跟 `.ok()` 且同一表达式里有 `.flatten()` 或 `?` 收尾 → 红。
 */
/**
 * **有意保留的回落**（每条都要能被反驳，写清为什么这里塌成默认值是对的）。
 *
 * 键是 `(文件, 行号所在的表达式片段)`，值是理由。新增一条必须回答：
 * 「读失败了，用默认值继续，会不会让用户看到一句假话？」
 */
const ALLOWED_FALLBACK = [
  // 健康读数：缺口设计。`snapshots` 的统计读失败一律回 JSON null（前端 `?? 0` 只用于
  // 渲染），同理这里读不到配置就按默认安装路径探测——否则一次读库失败会让
  // 「桌面壳在不在」变成「库坏了」，而健康页的用途恰恰是回答「进程还好吗」。
  ['health/mod.rs', 'shell_readout'],
  // 收尾通知：读不到配置就用默认路径去弹。失败面是「弹不出通知」，这条路径本身就是
  // 尽力而为（`notify_run_end` 返回 bool，调用方不看）。改 500 无处可回。
  ['toast.rs', 'notify_run_end'],
  // 常驻巡检（每 2 秒一次）：读失败当「没启用」不改变监听状态，下一次巡检会再读。
  // 已确认这是唯一剩下的「配置读失败但不改行为」的点——`boot.rs` 启动路径上的同类
  // 读取改成 `?` 直接失败退出（见其注释）。
  ['watch.rs', 'spawn_lan_supervisor'],
]

const DB_READ_COLLAPSE = /\.(session_goal|get_setting|get_run|list_queued_runs|session_presets_get|health_probe)\s*\([^;]*?\)\s*\.ok\(\)/g

const collapsed = []
const skippedFallbacks = []
for (const abs of files) {
  const code = strip(readFileSync(abs, 'utf8'))
  const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
  for (const m of code.matchAll(DB_READ_COLLAPSE)) {
    const line = code.slice(0, m.index).split('\n').length
    // 命中白名单：同一文件 + 命中点位于该函数签名之后、下一个顶层 fn 之前。
    // 命中点所在的**外层函数名**：取它之前最近的 `fn name`。
    // （按「签名之后、下一个 fn 之前」的区间判也不行——嵌套 fn / 闭包会让区间和直觉不符。）
    const fnMatch = [...code.slice(0, m.index).matchAll(/\bfn\s+([A-Za-z0-9_]+)/g)].at(-1)
    const enclosing = fnMatch ? fnMatch[1] : ''
    const allowed = ALLOWED_FALLBACK.some(([file, fn]) => file === rel && fn === enclosing)
    if (allowed) {
      skippedFallbacks.push(`${rel}:${line}`)
      continue
    }
    collapsed.push(`${rel}:${line}  ${m[0].replace(/\s+/g, ' ').slice(0, 80)}`)
  }
}

t('DB 读不得用 `.ok().flatten()` 把「读不出来」塌成「没有这一行」', () => {
  assert.deepEqual(
    collapsed,
    [],
    [
      '这些读取把 `Err` 与 `Ok(None)` 压成同一种结果（.coder/memory/代码质量基线.md）：',
      ...collapsed,
      '',
      '改法：`match … { Ok(Some(x)) => x, Ok(None) => …, Err(e) => { log / 上抛 } }`。',
    ].join('\n'),
  )
})

t('允许的例外确实存在（否则上一条可能在扫空气）', () => {
  // 反向护栏：`sink.emit` 的 `let _ =` 必须仍在源码里，证明这个判据真的在看代码，
  // 而不是因为文件都没读到而恰好全绿。
  const anyEmit = files.some((f) => /let\s+_\s*=\s*sink\s*\n?\s*\.?\s*emit\s*\(/.test(readFileSync(f, 'utf8')))
  assert.ok(anyEmit, '没有找到任何 `let _ = sink.emit(...)`——扫描面可能不对')
})

await runCases(cases)
