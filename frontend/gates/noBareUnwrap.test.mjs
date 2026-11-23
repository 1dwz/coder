// 门禁：**生产路径不得出现裸 `.unwrap()`**。
//
// 为什么值得钉（7x24 部署形态最严重的单点失效）：
// 本仓是**常驻进程**，一个 panic 会让整个 agent 死掉——不是「这次请求 500」，
// 而是所有会话一起停，只能等看门狗发现并重启。而 `.unwrap()` 恰恰是
// 「看起来能过、某天线上过一次就整进程倒」的那类写法：它把一个可恢复的 `Result`
// 变成一个不可恢复的进程终止，且没有任何日志说明当时的值是什么。
//
// 判据：剥注释/字符串后，在**生产路径**（排除 `tests.rs` / `test_support.rs` /
// `*_tests.rs` / `routes/tests/` / `#[cfg(test)]` 之后的模块体）里，任何 `.unwrap()`
// 都判红。
//
// 为什么 `expect("…")` **不在**判据内（2026-11-24 实测 10 处）：
// 它们每一处都带一句「为什么这里的不变量成立」，且逐条核过全部成立——
// `ask.rs` 的 `get` 确认后 `remove`、`plugins/calling.rs` 的 `configured` 蕴含
// `config.is_some()`、`exec/mod.rs` 的 `from_utf8` 成功后再 `String::from_utf8`、
// `Stdio::piped()` 之后的 `take()`。`expect` 的价值正在于它**强制**写下那句话；
// 把它也禁掉会把人推回 `match + unreachable!()` 或 `.ok()?` 丢语义。
//
// 已知边界（如实写明）：只认**方法调用**形态 `.unwrap()`。`unreachable!()` /
// `panic!()` / 数组越界不判——它们各自有独立风险面，混在一起判会误报。
//
// 反向对照（2026-11-24 实测）：把 `plugins/calling.rs` 里那句
// `config.expect("configured 为真时必有 config")` 改回 `config.unwrap()` →
// 红并点名 `plugins/calling.rs:60`；还原即绿。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const SRC_DIR = path.join(ROOT.pathname.replace(/^\//, ''), 'crates/app/src')

/**
 * 删掉 `#[cfg(test)]` 之后的**整个模块体**。
 *
 * 不能用 `src.slice(0, 第一个 #[cfg(test)])`：那会把「测试模块写在文件中间、
 * 后面还有生产代码」的情况整段砍掉（实测这种写法本仓存在）。
 * 这里按花括号配平剥掉标记之后紧跟的那个块。
 */
function dropTestModules(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const at = src.indexOf('#[cfg(test)]', i)
    if (at < 0) {
      out += src.slice(i)
      break
    }
    out += src.slice(i, at)
    // 找标记之后的那个 `{`，配平到它的 `}`
    let j = src.indexOf('{', at)
    if (j < 0) {
      i = src.length
      break
    }
    let depth = 0
    for (; j < src.length; j++) {
      if (src[j] === '{') depth++
      else if (src[j] === '}') {
        depth--
        if (depth === 0) {
          j++
          break
        }
      }
    }
    i = j
  }
  return out
}

/** 剥注释与字符串字面量，保留语法结构（与 `dbWriteDiscipline` 同一口径）。 */
function strip(src) {
  let out = ''
  let i = 0
  const n = src.length
  while (i < n) {
    const c = src[i]
    if (c === '/' && src[i + 1] === '/') {
      while (i < n && src[i] !== '\n') i++
      continue
    }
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
    // 原始字符串
    if ((c === 'r' && (src[i + 1] === '"' || src[i + 1] === '#')) || (c === 'b' && src[i + 1] === 'r')) {
      let j = i + (c === 'b' ? 2 : 1)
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

/**
 * 测试文件不判。
 *
 * 文件名里含 `test` 的一律算测试——本仓的命名并不统一（`tests.rs` / `test_support.rs` /
 * `*_tests.rs` / `tests_flow.rs`），只列前三种时会漏掉 `tests_flow.rs`，
 * 于是它的 10 处 `.unwrap()` 被当成生产代码报出来（实测踩到）。
 * 另加 `routes/tests/` 目录前缀，覆盖不叫 test 的夹具文件。
 */
const IS_TEST_FILE = (abs) => {
  const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
  return /test/i.test(path.basename(rel)) || rel.startsWith('routes/tests/')
}

const files = walk(SRC_DIR).filter((f) => !IS_TEST_FILE(f))
const bad = []
let scanned = 0

for (const abs of files) {
  const rel = path.relative(SRC_DIR, abs).split(path.sep).join('/')
  const code = strip(dropTestModules(readFileSync(abs, 'utf8')))
  scanned++
  const lines = code.split('\n')
  for (let i = 0; i < lines.length; i++) {
    if (/\.unwrap\(\)/.test(lines[i])) {
      bad.push(`${rel}:${i + 1}  ${lines[i].trim().slice(0, 90)}`)
    }
  }
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫到了足量生产文件（路径失配会让下面的断言对着空集通过）', () => {
  assert.ok(files.length >= 100, `只扫到 ${files.length} 个生产 .rs 文件（<100）——路径或过滤变了`)
  assert.ok(scanned === files.length)
})

t('生产路径没有裸 .unwrap()', () => {
  assert.deepEqual(
    bad,
    [],
    '这些生产路径上的 `.unwrap()` 会在某一次失败时 panic 掉**整个常驻进程**，\n' +
      '所有会话一起停，且没有日志说明当时的值是什么。\n' +
      '改法：用 `expect("这里的不变量为什么成立")` 写下理由，或显式处理错误。\n  ' +
      bad.join('\n  '),
  )
})

await runCases(cases)
