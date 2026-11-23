// 门禁：**插件 manifest 契约**——`docs/PLUGIN-API.md` §2.1 的字段表 ⇄
// `crates/app/src/plugins/manifest.rs` 的结构体。
//
// 为什么需要：那份文档对插件作者是**唯一契约**（插件可以用任何语言写，不会读到 Rust 源码）。
// 表与结构体漂移的后果分两类，且都不报错：
//   · 文档写了、代码不认 → 插件作者按文档发字段，serde 默认**静默忽略**，功能「就是不生效」；
//   · 代码认了、文档没写 → 插件作者不知道有这个能力（例如 `vars[].default` 预填）。
//
// 判据：对 `Manifest` 的顶层字段做**双向**差集。`name` / `version` 是**明确不读取**的
// 插件自述（文档自己也这么写），列为允许「文档有、代码无」的唯一例外。
//
// 反向对照（2026-11-24 实测）：把文档表里 `vars` 那一行删掉 → 红并点名
// 「Manifest 认但文档没写: vars」；还原即绿。

import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const DOC = join(ROOT, 'docs/PLUGIN-API.md')
const RS = join(ROOT, 'crates/app/src/plugins/manifest.rs')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 剥 Rust 注释（行注释与块注释），字符串原样保留。 */
function stripRustComments(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const c = src[i]
    const n = src[i + 1]
    if (c === '/' && n === '/') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? src.length : e
      continue
    }
    if (c === '/' && n === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? src.length : e + 2
      continue
    }
    out += c
    i++
  }
  return out
}

/** 从 `openIdx` 处的 `{` 起配平，返回花括号内的文本。 */
function bracesOf(src, openIdx) {
  let depth = 0
  for (let i = openIdx; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) return src.slice(openIdx + 1, i)
    }
  }
  return ''
}

/** 取 `struct <name> { … }` 的字段名集合（含 `pub` / `pub(in …)` 前缀）。 */
function rustStructFields(src, structName) {
  const re = new RegExp('struct\\s+' + structName + '\\s*\\{')
  const m = re.exec(src)
  assert.ok(m, 'manifest.rs 里找不到 `struct ' + structName + '`')
  const body = bracesOf(src, src.indexOf('{', m.index))
  const out = new Set()
  for (const line of body.split('\n')) {
    const f = /^\s*(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(line)
    if (f) out.add(f[1])
  }
  return out
}

t('自检：两侧都解析到足量字段（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  const rs = stripRustComments(readFileSync(RS, 'utf8'))
  const manifest = rustStructFields(rs, 'Manifest')
  const varDef = rustStructFields(rs, 'ManifestVar')
  const tool = rustStructFields(rs, 'ManifestTool')
  assert.ok(manifest.size >= 3, 'Manifest 只解析出 ' + manifest.size + ' 个字段')
  assert.ok(varDef.size >= 5, 'ManifestVar 只解析出 ' + varDef.size + ' 个字段')
  assert.ok(tool.size >= 3, 'ManifestTool 只解析出 ' + tool.size + ' 个字段')
})

t('文档 manifest 字段表与 Manifest 结构体双向一致', () => {
  const doc = readFileSync(DOC, 'utf8')
  const rs = stripRustComments(readFileSync(RS, 'utf8'))

  // 文档 §2.1 的字段表：**先把小节截到 §2.2 之前**，再取「| 字段 |」表头到下一个空行。
  // 不先截小节会把 §6「管理 API」的表也扫进来（那里的字段列是 `/api/...` 路径，
  // 2026-11-24 实测这样会误报 7 条「文档写了但 Manifest 不认」）。
  const secStart = doc.indexOf('### 2.1 `GET <url>/manifest`')
  assert.ok(secStart > 0, '文档里找不到 §2.1 manifest 小节——标题改名后判据已失联')
  const secEnd = doc.indexOf('### 2.2', secStart)
  assert.ok(secEnd > secStart, '找不到 §2.2——小节边界变了，判据已失联')
  const sec = doc.slice(secStart, secEnd)
  const tblStart = sec.indexOf('| 字段 |')
  assert.ok(tblStart >= 0, '§2.1 里找不到「| 字段 |」表头')
  // **不能用 `indexOf('\n\n')`**：本仓文档是 CRLF，空行是 `\r\n\r\n`，那样返回 -1，
  // 于是 `blank > 0` 为假、取整节 `sec.slice(tblStart)`——表段吞掉后面所有内容。
  // 2026-11-24 实测：这处 `blank` 一直是 -1，表段 775 字符（真实表格只有前 ~200 字符），
  // 只是因为吞进来的内容恰好没让下面的断言失败，所以一直「绿」。
  // 与本文件 318 行那处同一修法：按「连续的 `|` 开头行」取表段。
  const tableLines = []
  for (const line of sec.slice(tblStart).split(/\r?\n/)) {
    if (!line.trim().startsWith('|')) {
      if (tableLines.length) break
      continue
    }
    tableLines.push(line)
  }
  const tbl = tableLines.join('\n')
  assert.ok(tableLines.length >= 3, '§2.1 的字段表只取到 ' + tableLines.length + ' 行')

  const docRows = []
  for (const line of tbl.split('\n')) {
    // 字段列可能写多个：`| \`name\` / \`version\` | …`，也可能写 `\`tools[].name\``
    const cells = line.split('|')
    if (cells.length < 3) continue
    for (const m of cells[1].matchAll(/`([^`]+)`/g)) docRows.push(m[1].trim())
  }
  assert.ok(docRows.length >= 5, '文档 manifest 表只解析到 ' + docRows.length + ' 个字段名')

  // 顶层字段 = 不带 `.` 的那些
  const docTop = new Set(docRows.filter((x) => !x.includes('.') && !x.includes('[')))
  const rustTop = rustStructFields(rs, 'Manifest')

  // `name` / `version`：插件自述，coder 明确不读取（文档行文里也说明了）。
  const IGNORED = new Set(['name', 'version'])
  const onlyDoc = [...docTop].filter((x) => !rustTop.has(x) && !IGNORED.has(x))
  const onlyRust = [...rustTop].filter((x) => !docTop.has(x) && !IGNORED.has(x))

  assert.deepEqual(
    onlyDoc,
    [],
    '文档写了但 Manifest 不认（serde 会静默忽略）：' + onlyDoc.join(', '),
  )
  assert.deepEqual(
    onlyRust,
    [],
    'Manifest 认但文档没写（插件作者不知道有这能力）：' + onlyRust.join(', '),
  )
})

t('ManifestVar / ManifestTool 的每个字段都在文档里出现过', () => {
  const doc = readFileSync(DOC, 'utf8')
  const rs = stripRustComments(readFileSync(RS, 'utf8'))
  const secStart = doc.indexOf('### 2.1 `GET <url>/manifest`')
  const sec = doc.slice(secStart, doc.indexOf('### 2.2', secStart))

  const missing = []
  for (const [structName, where] of [
    ['ManifestVar', 'vars'],
    ['ManifestTool', 'tools'],
  ]) {
    for (const f of rustStructFields(rs, structName)) {
      // 文档里对嵌套字段的写法有好几种，都要认：
      //   反引号单独出现 `` `default` ``、行内简写 `{name, label?, secret?}`、
      //   带前缀 `` `tools[].parameters` ``、以及 `f?` 形式。
      const padded = sec.replace(/`/g, ' ')
      const mentioned =
        new RegExp('\\b' + f + '\\?').test(sec) || new RegExp('\\b' + f + '\\b').test(padded)
      if (!mentioned) missing.push(structName + '.' + f + '（' + where + ' 的字段）')
    }
  }
  assert.deepEqual(missing, [], '结构体字段没在文档 §2.1 里出现：\n  ' + missing.join('\n  '))
})

/**
 * `_coder` 信封与两个兼容头：文档 §3 声明的字段/头名必须与实现逐字一致。
 *
 * 为什么需要：插件作者**只读文档**。信封字段名对不上时，插件读 `body._coder.session` 而
 * coder 发的是 `session_id`——拿到 `undefined`，行为随插件语言不同（Python 报 KeyError、
 * JS 静默 undefined），而 coder 侧一切正常、没有任何日志。
 *
 * 判据只取**常量与字面量**：`build_invoke_body` 的 `json!({...})` 键集合，以及
 * `HEADER_SESSION_ID` / `HEADER_CWD` 两个常量的值。
 *
 * 反向对照（2026-11-24 实测）：把文档里的 `_coder.vars` 改成 `_coder.variables` → 红并点名；
 * 还原即绿。
 */
t('文档 §3 的 _coder 信封字段与两个兼容头与实现一致', () => {
  const doc = readFileSync(DOC, 'utf8')
  const secStart = doc.indexOf('## 3.')
  assert.ok(secStart > 0, '文档里找不到 §3——标题变了，判据已失联')
  const secEnd = doc.indexOf('## 4.', secStart)
  const sec = doc.slice(secStart, secEnd > 0 ? secEnd : undefined)

  // 文档声明的 `_coder.*` 字段
  const docFields = new Set([...sec.matchAll(/`_coder\.([a-z_]+)`/g)].map((m) => m[1]))
  assert.ok(docFields.size >= 3, '文档 §3 只解析到 ' + docFields.size + ' 个 `_coder.*` 字段')

  // 实现：`build_invoke_body` 里的 json!({...}) 键
  const httpSrc = stripRustComments(readFileSync(join(ROOT, 'crates/app/src/plugins/http.rs'), 'utf8'))
  const at = httpSrc.indexOf('"_coder".to_string(),')
  assert.ok(at > 0, 'http.rs 里找不到 `_coder` 信封的构造')
  const jsonAt = httpSrc.indexOf('json!({', at)
  assert.ok(jsonAt > 0, '`_coder` 信封不是 json! 字面量——构造方式变了')
  const envBody = bracesOf(httpSrc, httpSrc.indexOf('{', jsonAt))
  const rustFields = new Set([...envBody.matchAll(/"([a-z_]+)"\s*:/g)].map((m) => m[1]))
  assert.ok(rustFields.size >= 3, '`_coder` 信封只解析到 ' + rustFields.size + ' 个键')

  const onlyDoc = [...docFields].filter((x) => !rustFields.has(x))
  const onlyRust = [...rustFields].filter((x) => !docFields.has(x))
  assert.deepEqual(onlyDoc, [], '文档写了但信封不发：' + onlyDoc.join(', '))
  assert.deepEqual(onlyRust, [], '信封发了但文档没写（插件作者读不到契约）：' + onlyRust.join(', '))

  // 两个兼容头：文档提到的名字必须在代码常量里逐字存在
  const headerSrc =
    stripRustComments(readFileSync(join(ROOT, 'crates/app/src/plugins/mod.rs'), 'utf8')) +
    stripRustComments(readFileSync(join(ROOT, 'crates/app/src/plugins/config.rs'), 'utf8'))
  const missingHeaders = []
  for (const m of sec.matchAll(/`(X-Coder-[A-Za-z-]+)`/g)) {
    const name = m[1]
    if (!headerSrc.includes('"' + name + '"')) missingHeaders.push(name)
  }
  assert.ok(
    sec.includes('X-Coder-Session-Id') || sec.includes('X-Coder-Cwd'),
    '文档 §3 里没有任何 `X-Coder-*` 头——兼容头说明被删了？',
  )
  assert.deepEqual(missingHeaders, [], '文档提到的头在代码里找不到（改名后插件读不到）：' + missingHeaders.join(', '))
})

/**
 * `mcp.json` 的字段闭集：文档里那句「只认这些，多写的键被静默忽略」必须与
 * `McpServerConfig` 的 **serde 线上名**一致。
 *
 * 为什么值得钉：这份文件是**用户手写**的（`%APPDATA%\coder\mcp.json`），多写或写错一个字
 * 都不报错——serde 静默忽略，症状是「按文档配了 `requestTimeoutMs`，可它就是不生效」。
 * 反方向（代码认、文档没写）同样有害：用户不知道有这个能力。
 *
 * 判据要处理 `#[serde(rename_all = "camelCase")]`：结构体是 `request_timeout_ms`，
 * 线上名是 `requestTimeoutMs`。只比对线上名，不比 Rust 标识符。
 *
 * 单独放行 `idleTimeout`：文档明确写「仅为兼容旧配置保留，当前实现不生效」，
 * 它在结构体里带 `#[allow(dead_code)]`。
 *
 * 反向对照（2026-11-24 实测）：把文档里的 `requestTimeoutMs` 改成 `timeoutMs` → 红并点名；
 * 还原即绿。
 */
t('文档 mcp.json 的字段闭集与 McpServerConfig 的线上名一致', () => {
  const doc = readFileSync(join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
  const rs = stripRustComments(readFileSync(join(ROOT, 'crates/app/src/mcp/config.rs'), 'utf8'))

  // 结构体字段 + serde 线上名（尊重 rename_all = camelCase）
  const at = rs.indexOf('struct McpServerConfig')
  assert.ok(at > 0, 'config.rs 里找不到 `struct McpServerConfig`——改名后判据已失联')
  // rename_all 在结构体**上方**的属性里，窗口取前面 400 字符
  const head = rs.slice(Math.max(0, at - 400), at)
  const camel = /rename_all\s*=\s*"camelCase"/.test(head)
  const body = bracesOf(rs, rs.indexOf('{', at))
  const toCamel = (s) => s.replace(/_([a-z])/g, (_, c) => c.toUpperCase())
  const wire = new Set()
  for (const line of body.split('\n')) {
    const f = /^\s*(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(line)
    if (!f) continue
    wire.add(camel ? toCamel(f[1]) : f[1])
  }
  assert.ok(wire.size >= 8, 'McpServerConfig 只解析出 ' + wire.size + ' 个字段')

  // 文档那句「字段闭集（…）」之后到下一个空行，反引号里的标识符就是声明的闭集。
  //
  // **必须是 `\r?\n\r?\n`，不能写 `\n\n`**：本仓文档是 CRLF，空行是 `\r\n\r\n`。
  // 2026-11-24 实测：用 `\n\n` 时这条用例**永远**匹配失败（本文件从 03:26 起就是红的），
  // 而它与其它 5 条在同一个 `run-all.mjs` 汇总里，被「46/47 files, 1 failed」盖住。
  const m = /字段闭集[^：:]*[：:]([\s\S]*?)\r?\n\r?\n/.exec(doc)
  assert.ok(m, '文档里找不到「字段闭集…」那一段——写法变了，判据已失联')
  const seg = m[1]
  const docNames = new Set()
  for (const mm of seg.matchAll(/`([A-Za-z][A-Za-z0-9]*)`/g)) docNames.add(mm[1])
  // 段里还有 `eager` / `lazy` / `true` / `false` / `0` / `30s` 这类**取值**与
  // `stdio` / `HTTP` 这类**说明词**，它们不是字段名。用显式白名单剔掉——
  // 靠「像不像字段名」猜会漏（`eager` 长得就像）。
  const NOT_FIELDS = new Set(['eager', 'lazy', 'true', 'false', 'stdio', 'HTTP', 'AND', 'OR'])
  const declared = [...docNames].filter((x) => !NOT_FIELDS.has(x) && !/^\d/.test(x))
  assert.ok(declared.length >= 6, '文档字段闭集只解析到 ' + declared.length + ' 个名字')

  const IGNORED_IN_DOC = new Set(['idleTimeout']) // 文档明确写「仅为兼容保留、不生效」
  const onlyDoc = declared.filter((x) => !wire.has(x))
  const onlyWire = [...wire].filter((x) => !declared.includes(x) && !IGNORED_IN_DOC.has(x))

  assert.deepEqual(
    onlyDoc,
    [],
    '文档声明了但 McpServerConfig 不认（serde 静默忽略，用户配了不生效）：' + onlyDoc.join(', '),
  )
  assert.deepEqual(
    onlyWire,
    [],
    'McpServerConfig 认但文档没写（用户不知道有这能力）：' + onlyWire.join(', '),
  )
})

/**
 * `plugins.json` 的字段表：文档 §1 的四行 ⇄ `PluginConfig` 的字段。
 *
 * 与上一条（mcp.json）同一个理由：这份文件也是**用户手写**的，写错键名 serde 静默忽略。
 * 区别是这里没有 `rename_all`（结构体名即线上名），比对直接。
 *
 * 反向对照（2026-11-24 实测）：把文档表里的 `enabled` 一行删掉 → 红并点名
 * 「PluginConfig 认但文档没写: enabled」；还原即绿。
 */
t('文档 plugins.json 的字段表与 PluginConfig 一致', () => {
  const doc = readFileSync(DOC, 'utf8')
  const rs = stripRustComments(readFileSync(join(ROOT, 'crates/app/src/plugins/config.rs'), 'utf8'))

  // **必须带词边界**：`indexOf('struct PluginConfig')` 会先命中 `struct PluginConfigFile`
  // （同文件里它排在前面），于是解析出的字段集只有一个 `plugins`——判据看着在跑，
  // 实际比对的是错的结构体（2026-11-24 实测到）。
  const at = rs.search(/struct\s+PluginConfig\s*\{/)
  assert.ok(at > 0, 'config.rs 里找不到 `struct PluginConfig {`——改名后判据已失联')
  const body = bracesOf(rs, rs.indexOf('{', at))
  const wire = new Set()
  for (const line of body.split('\n')) {
    const f = /^\s*(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:/.exec(line)
    if (f) wire.add(f[1])
  }
  assert.ok(wire.size >= 4, 'PluginConfig 只解析出 ' + wire.size + ' 个字段')

  // 文档 §1「| 字段 | 必需 | 说明 |」那张表（第一张出现在 §1 里）
  const secStart = doc.indexOf('## 1.')
  assert.ok(secStart > 0, '文档里找不到 §1——标题变了，判据已失联')
  const secEnd = doc.indexOf('## 2.', secStart)
  const sec = doc.slice(secStart, secEnd > 0 ? secEnd : undefined)
  const tblStart = sec.indexOf('| 字段 |')
  assert.ok(tblStart >= 0, '§1 里找不到「| 字段 |」表头')
  // 表段 = 连续的 `|` 开头行。**不能**用 `indexOf('\n\n')` 找结尾：本仓文档是 CRLF，
  // 空行是 `\r\n\r\n`，用 `\n\n` 找不到 → 截取跑到下一节，把后面的表也吞进来
  // （2026-11-24 实测：删一行字段后报的是「只解析到 3 个字段」而不是「少了 enabled」）。
  const tableLines = []
  for (const line of sec.slice(tblStart).split(/\r?\n/)) {
    if (!line.trim().startsWith('|')) {
      if (tableLines.length) break
      continue
    }
    tableLines.push(line)
  }
  const docFields = new Set()
  for (const line of tableLines) {
    const m = /^\|\s*`([A-Za-z][A-Za-z0-9]*)`/.exec(line.trim())
    if (m) docFields.add(m[1])
  }
  assert.ok(docFields.size >= 3, '文档 §1 字段表只解析到 ' + docFields.size + ' 个字段')

  const onlyDoc = [...docFields].filter((x) => !wire.has(x))
  const onlyWire = [...wire].filter((x) => !docFields.has(x))
  assert.deepEqual(onlyDoc, [], '文档写了但 PluginConfig 不认（serde 静默忽略）：' + onlyDoc.join(', '))
  assert.deepEqual(onlyWire, [], 'PluginConfig 认但文档没写：' + onlyWire.join(', '))
})

await runCases(cases)
