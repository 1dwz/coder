// 门禁：工具展示层不许「退回 JSON」，也不许漏配展示器。
//
// 为什么必须有：展示器漏配/失效是**静默的**——界面不报错，只是那条工具调用
// 又变回一坨花括号。没有任何功能测试会红（工具照常执行、结果照常入库），
// 只有人眼能发现，而人眼只在这条命令恰好被打开时才看得见。
//
// 四条判据：
//   ① 后端声明的每个内置工具名（`tool_catalog::catalog_names` 的构成源）都在
//      前端注册表里，或**明确**属于「已有专属卡片」那一组——漏一个就红；
//   ② 展示器实现里不得把原始 `result` 直接铺进 `<pre>`（那是改造前的形态）；
//   ③ `+N/−M` 与 diff 行数必须同源（不许各算一遍）；
//   ④ 注册表必须有自检：扫到的工具名数量足够（否则正则会对着空集通过）。
// 反向对照（2026-11-15 实测）：从 `toolview/index.ts` 的 `PRESENTERS` 里删掉
// `read_file: readFileView` → 「后端每个内置工具要么有展示器，要么有专属卡片」变红并点名。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const RUST_TOOLS = read('crates/app/src/tools/mod.rs')
const RUST_CATALOG = read('crates/app/src/tool_catalog.rs')
const TS_INDEX = read('frontend/src/features/thread/toolview/index.ts')
const TS_CARD = read('frontend/src/features/thread/toolview/ToolCard.tsx')
const TS_FS = read('frontend/src/features/thread/toolview/presenters/fs.ts')
const TS_TOOLROW = read('frontend/src/features/thread/ToolRow.tsx')
const TS_FINISH = read('frontend/src/features/thread/FinishCard.tsx')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 剥掉 TS/CSS 注释：注释里写着示例代码（本仓踩过多次假绿/假红）。 */
function stripJs(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '')
}

/**
 * 后端的内置工具名清单。
 *
 * 工具定义**分散在多个文件**（本轮实测：只扫 `tools/mod.rs` 只能拿到 5 个，
 * 而实际有 14 个以上）——所以必须把每个定义源都读进来：
 * - `tools/fs/mod.rs`：`read_file` / `write_file` / `list_dir`（`name: "x".into()`）；
 * - `tools/search.rs`：`search_code`；
 * - `tools/edit/mod.rs`：`edit_file`（`pub const TOOL_NAME`）；
 * - `tools/mod.rs`：shell 系（`tool("run_command", …)`）；
 * - 各协议模块的 `pub const TOOL_NAME`（`todo_write` / `use_skill` / `use_command` /
 *   `finish_task` / `ask_user_question`）。
 *
 * 这一条本身就是「解析失配会让门禁空转」的正例：第一版只扫了一个文件，
 * 自检立刻报「只解析到 5 个」。
 */
const RUST_SOURCES = [
  'crates/app/src/tools/mod.rs',
  'crates/app/src/tools/fs/mod.rs',
  'crates/app/src/tools/search.rs',
  'crates/app/src/tools/edit/mod.rs',
  'crates/app/src/todo.rs',
  'crates/app/src/skills.rs',
  'crates/app/src/commands.rs',
  'crates/app/src/finish.rs',
  'crates/app/src/ask.rs',
]

function rustToolNames() {
  const names = new Set()
  for (const rel of RUST_SOURCES) {
    const src = read(rel)
    // `name: "read_file".into()` / `name: "x".to_string()`
    for (const m of src.matchAll(/name:\s*"([a-z_][a-z0-9_]*)"/g)) names.add(m[1])
    // shell 系的 `tool("run_command", …)`
    for (const m of src.matchAll(/\btool\(\s*"([a-z_][a-z0-9_]*)"/g)) names.add(m[1])
    // 协议模块的 `pub const TOOL_NAME: &str = "x";` / `SEND_TOOL: &str = "x"`
    for (const m of src.matchAll(/const\s+[A-Z_]*(?:TOOL|NAME)[A-Z_]*\s*:\s*&str\s*=\s*"([a-z_][a-z0-9_]*)"/g)) {
      names.add(m[1])
    }
  }
  // 外部命名空间的工具不是内置（`mcp__` / `ex__` 由注册表兜底），别混进来
  for (const n of [...names]) if (n.startsWith('mcp__') || n.startsWith('ex__')) names.delete(n)
  return names
}

/** 前端注册表的键。按 `键: 值` 形态扫全文件（两张表都在同一文件里）。 */
function tsPresenterNames() {
  const code = stripJs(TS_INDEX)
  // 注释里没有这种形态（已剥），所以「任何对象字面量的键」都是展示器键
  return new Set([...code.matchAll(/^\s+([a-z][a-z0-9_]*):/gm)].map((m) => m[1]))
}

/**
 * 已有**专属卡片**的工具：它们由 `ToolRow` 在调 `present()` 之前分派掉，
 * 因此不需要展示器。这张名单必须与 `ToolRow.tsx` 的分派分支逐条对上
 * （下面的用例 ② 会核对，防止有人往这里塞一个其实没接线的名字）。
 */
/**
 * 有专属卡片（不走 `present()`）的工具名 →「ToolRow 里必须有它的分派分支」的判据。
 *
 * 分派键接受 `key` 与 `name` 两种形态：2026-11 起 `ToolRow` 用**后端声明的 `view`**
 * （`key = view ?? name`）分派——归一化只有服务端一份实现，前端不再按原始名猜。
 * 两种写法都要求「出现按名字比较的分支」，所以漏接线仍然会红；
 * 只认 `name === …` 的旧写法会让实现按契约搬家时产生一次**假红**（判据本身没错，
 * 是解析口径太窄）。判据一（谁必须有卡）完全没有放宽。
 */
const DEDICATED = {
  finish_task: /(?:key|name) === 'finish_task'/,
  ask_user_question: /(?:key|name) === 'ask_user_question'/,
}

t('自检：两侧都解析到足量工具名（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  const rust = rustToolNames()
  const ts = tsPresenterNames()
  assert.ok(rust.size >= 10, `后端只解析到 ${rust.size} 个工具名（期望 ≥10）——正则失配`)
  assert.ok(ts.size >= 12, `前端只解析到 ${ts.size} 个展示器（期望 ≥12）——结构变了`)
})

t('① 后端每个内置工具要么有展示器，要么有专属卡片', () => {
  const rust = rustToolNames()
  const ts = tsPresenterNames()
  const missing = [...rust].filter((n) => !ts.has(n) && !(n in DEDICATED))
  assert.deepEqual(
    missing,
    [],
    `这些内置工具既没有展示器也没有专属卡片——它们会落到 generic 兜底（界面显示成一坨键值）：\n  ${missing.join('\n  ')}`,
  )
})

t('② 「专属卡片」名单里的每个名字都真的有分派分支（不许挂空名）', () => {
  // 挂一个其实没接线的名字到 DEDICATED 里，等于让判据 ① 放过一个漏配的工具。
  const code = stripJs(TS_TOOLROW)
  for (const [name, re] of Object.entries(DEDICATED)) {
    assert.match(code, re, `DEDICATED 声明了 ${name} 有专属卡片，但 ToolRow.tsx 里找不到它的分派分支`)
  }
})

t('③ 展示器不得把原始 result 直接铺进 <pre>（那是改造前的 JSON 形态）', () => {
  const bad = []
  // 判据：出现 `<pre>` 且渲染 `result` / `view.body.text` 之外的裸字符串
  const files = [
    ['toolview/ToolCard.tsx', TS_CARD],
    ['toolview/presenters/fs.ts', TS_FS],
  ]
  for (const [name, src] of files) {
    const code = stripJs(src)
    if (/<pre[^>]*>\s*\{?\s*result\b/.test(code)) bad.push(`${name}: 把 result 直接塞进 <pre>`)
    if (/JSON\.stringify\(\s*result/.test(code)) bad.push(`${name}: 对 result 做了 JSON.stringify 展示`)
  }
  assert.deepEqual(bad, [], `工具结果又变回原始 JSON 了：\n  ${bad.join('\n  ')}`)
})

t('④ +N/−M 与 diff 行数同源（不许各算一遍）', () => {
  // 展示器里必须**同一个** `diffStats(rows)` 结果同时喂给 stats 与 body，
  // 出现两次独立计算就是漂移的开始。
  const code = stripJs(TS_FS)
  const calls = [...code.matchAll(/diffStats\(/g)].length
  assert.equal(calls, 1, `fs.ts 里 diffStats 被算了 ${calls} 次（应当正好 1 次：一份结果两处用）`)
  // stats 里的 +N/−M 必须取自那次结果
  assert.match(code, /const\s*\{\s*add,\s*del\s*\}\s*=\s*diffStats/, 'diffStats 的返回值必须解构成 add/del 再复用')
})

t('⑤ 结论卡的 md 块不折叠（"展开完整报告" 不得回到实现里）', () => {
  const code = stripJs(TS_FINISH)
  assert.ok(
    !/<details[\s\S]{0,200}?f-finish__md/.test(code),
    'FinishCard.tsx 里 md 块又被包进 <details> 了——那正是「每段一个展开完整报告」的成因',
  )
  assert.ok(!/展开完整报告/.test(code), 'FinishCard.tsx 里又出现了写死的「展开完整报告」文案')
  // md 渲染器里不得再引用 `b.open` 决定折叠（字段可留，但不能影响渲染）
  assert.ok(
    !/open=\{b\.open\}/.test(code),
    'md 块又按 `b.open` 决定折叠状态了——`open` 字段不参与渲染',
  )
})

await runCases(cases)
