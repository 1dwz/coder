// 跨端契约门禁：后端 text 块 BlockDone 的 payload 键名（`data.content`）。
//
// 为什么补这条：`App.jsx` / `messageDecorate.js` / `messages.jsx` / `finishCard.js`
// 共 6 处按 `data.content` 读正文气泡。本轮把后端两处 emit 合成一个宏后做反向对照，
// 发现把宏里的 `content` 键改成 `text` 时**全部 agent:: 用例照旧全绿**——此前没有任何守卫。
// 这正是本仓反复出过的形态（`.coder/memory/代码质量基线.md` 铁律 6）：
// 前端副本与后端字面量各写一份、靠注释维系。
//
// 判据取「宏内那一行 JSON 的键名」，而不是全文搜 `"content"`（后者在那个文件里有几十处）。
// 反向对照（已实测会红）：把宏里的 `"content"` 改成 `"text"` → 本文件失败。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const AGENT_RS = readFileSync(new URL('../../crates/app/src/agent/mod.rs', import.meta.url), 'utf8')
const CHAT_EVENT_RS = readFileSync(new URL('../../crates/app/src/agent/chat_event.rs', import.meta.url), 'utf8')

/// 「后端从不会发送某个 type」的核查范围：`crates/app/src` 下的**全部** `.rs`。
/// 逐文件读（而不是 `include_str!` 一个汇总），这样失败信息能点名是哪个文件出现了那个字面量。
const RUST_SRC_FILES = (() => {
  const repoRoot = fileURLToPath(new URL('../../', import.meta.url))
  const out = []
  const walk = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = `${dir}${e.name}`
      if (e.isDirectory()) walk(`${full}/`)
      else if (e.name.endsWith('.rs')) out.push(relative(repoRoot, full).split('\\').join('/'))
    }
  }
  walk(fileURLToPath(new URL('../../crates/app/src/', import.meta.url)))
  return out
})()

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('text 块 BlockDone 的 payload 键名与前端读取口径一致', () => {
  const at = AGENT_RS.indexOf('macro_rules! emit_text_done')
  assert.ok(
    at > 0,
    '找不到 emit_text_done 宏——判据已和实现失联（宏被改名或挪走），请同步更新本用例',
  )
  const rest = AGENT_RS.slice(at)
  const end = rest.search(/\r?\n {8}\}\r?\n/)
  assert.ok(end > 0, '宏体边界解析失败（结构变了就要改本用例，不允许静默放过）')
  const macro = rest.slice(0, end)

  const m = macro.match(/BlockDone\s*\{([\s\S]*?)\}\s*\)/)
  assert.ok(m, '宏里必须有 BlockDone 事件（结构变了就要改本用例）')
  const payload = m[1]

  assert.match(
    payload,
    /"content":/,
    'text 块 BlockDone 的 payload 必须以 content 为键：前端 App.jsx / messageDecorate.js / messages.jsx / finishCard.js 共 6 处按它取正文',
  )
  // 且必须是**裸文本字段**，不能偷偷换成嵌套对象（前端直接当字符串用）
  assert.match(
    payload,
    /"content":\s*message\.content/,
    'content 必须直接来自 message.content（不是嵌套结构）',
  )
})

// 对照：同样口径必须覆盖 reasoning 块的 elapsed_ms（「思考中 Ns」按它显示）
t('reasoning 块 BlockDone 仍带 content 与 elapsed_ms', () => {
  const at = AGENT_RS.indexOf('macro_rules! close_reasoning')
  assert.ok(at > 0, '找不到 close_reasoning 宏')
  const rest = AGENT_RS.slice(at)
  const end = rest.search(/\r?\n {8}\}\r?\n/)
  const macro = rest.slice(0, end > 0 ? end : undefined)
  const m = macro.match(/BlockDone\s*\{([\s\S]*?)\}\s*\)/)
  assert.ok(m, 'close_reasoning 宏里必须有 BlockDone 事件')
  assert.match(m[1], /"content":/, 'reasoning 块必须有 content（前端读取侧累积显示）')
  assert.match(m[1], /"elapsed_ms":/, 'reasoning 块必须有 elapsed_ms（前端显示「思考中 Ns」）')
})

// ---------------------------------------------------------------------------
// ChatEvent 枚举 ⇄ 前端分支：**双向**契约门禁
//
// 为什么要有它：`ChatEvent`（`crates/app/src/agent/chat_event.rs`）是 SSE 帧的唯一来源，
// 前端按 `ev.type` 分支处理。**后端新增一个变体而前端没加分支**，后果完全静默：
// 事件到达 → 落到一堆 `if` 全不命中 → 视图不动（例如新增一种「上下文已被裁剪」的提示，
// 用户永远看不到）。反向也危险：前端凭空处理一个后端从不发送的 type，是死分支，
// 会让人以为某功能还活着。
//
// 这是铁律 6 的形态（同一事实两种语言各一份副本、靠注释维系），因此：
// - **权威源是 Rust 源码**，前端是投影；
// - 解析失败必须 FAIL（枚举被改名/挪走、`rename_all` 变了都要红），
//   否则正则失配 → 集合空 → 双向断言双双零次迭代 → 永远绿（本仓踩过的假绿）；
// - **双向断言**：少一个红、多一个也红（多余的走白名单，且白名单本身要能被机械核对）。
//
// 反向对照（本轮实测）：① 往 Rust 枚举注入 `FooBar {}` → 点名 `foo_bar` 前端没有分支；
// ② 往 App.jsx 注入 `ev.type === 'bogus_kind'` → 点名前端多出 bogus_kind；③ 把
// `rename_all = "snake_case"` 删掉 → 折算口径那条红。三条各自还原后全绿。
// ---------------------------------------------------------------------------

/// 解析 `pub enum ChatEvent { … }` 的顶层变体名（按 4 空格缩进的 `Name {` / `Name,`）。
///
/// 只认顶层：变体内部字段也是 8+ 空格缩进，因此这个缩进判据不会把字段当变体。
/// 注释先剥掉——变体 doc 里出现过 `ChatEvent::Retry` 这类字样，不剥会被误记成变体。
function parseChatEventVariants() {
  const at = CHAT_EVENT_RS.indexOf('pub enum ChatEvent {')
  assert.ok(at > 0, '找不到 `pub enum ChatEvent {` —— 契约源被改名或挪走，本门禁必须先修判据')
  const open = CHAT_EVENT_RS.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < CHAT_EVENT_RS.length; i++) {
    const ch = CHAT_EVENT_RS[i]
    if (ch === '{') depth++
    else if (ch === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'enum ChatEvent 的花括号没配平（取样失败，先修取样别改断言）')
  const raw = CHAT_EVENT_RS.slice(open + 1, end)
  const body = raw
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .split('\n')
    .map((l) => l.replace(/\/\/.*$/, ''))
    .join('\n')
  const names = []
  for (const line of body.split('\n')) {
    const m = /^ {4}([A-Z][A-Za-z0-9]*)\s*(?:\{|,)/.exec(line)
    if (m) names.push(m[1])
  }
  return { names, body }
}

/// serde 的 `rename_all = "snake_case"` 折算：`SubagentDone` → `subagent_done`。
function snakeCase(name) {
  return name.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toLowerCase()
}

const FRONTEND_SSE_MODULES = [
  // 只有这三个模块处理的是**SSE 事件对象**（`ev` / `p.type`）。
  // 其余（`toolCards` / `messages` / `finishCard` / `messageDecorate` / `turnCut` / `toolDiff`）
  // 按 `type` 分支的是**消息/block** 的形态，不是事件 kind，纳入会造出一堆假阳性。
  'frontend/src/App.jsx',
  'frontend/src/subagentActivity.js',
  'frontend/src/api.js',
]

/// 前端只在**自身**有、后端从不发送的 kind。
/// 每一项都必须能在 Rust 侧核到「确实没人发」（见下一条用例），否则白名单就退化成一张
/// 「用来让门禁变绿」的手写清单。
///
/// `block_update` 的取证（2026-10-21，`git log -S` 全历史查过，别再重查）：
/// `crates/` 下它**只**出现在 `db/tests.rs` 的一条测试夹具 payload 里
/// （`{"type":"block_update","block_id":"b1"}`，用来验「结构事件只增不减」）；
/// `agent/` 与 `routes/` 从未构造过这个 type，也就是**没有任何后端版本发过它**。
/// 它是 Typed UI Block 三态设计里没落地的那一态，属历史遗留死分支。
/// 本轮留着而不删：它与 `block_start/delta/done` 三支同住一条 if 链，删除属于无关清理，
/// 不在「加契约门禁」的范围内；真要清掉时，**必须连同这条白名单项一起删**（否则门禁会
/// 因为「白名单里剩一条谁也核不到的说法」而失去意义）。
const FRONTEND_ONLY_KINDS = new Map([
  ['block_update', '历史遗留死分支：后端从未发送过它（crates/ 下只在 db 测试夹具 payload 里出现过，' +
    'agent/routes 从未构造）。留着是为了不做无关清理，清理时须连同本项一起删'],
])

t('ChatEvent 枚举解析成功且折算口径成立（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  const { names } = parseChatEventVariants()
  // 解析失败的兜底：数量下限 + 必须含几个长期稳定的变体
  assert.ok(names.length >= 15, `只解析出 ${names.length} 个变体，明显少于当前实际数量 —— 解析器已和实现失联`)
  for (const must of ['Delta', 'ToolStart', 'ToolResult', 'Done', 'Error', 'Usage']) {
    assert.ok(names.includes(must), `解析结果里缺 ${must}：解析器失联（不是枚举缺了它）`)
  }
  // `rename_all` 是**枚举上方的属性**（`#[serde(tag = "type", rename_all = "snake_case")]`），
  // 不在花括号体内，因此取 enum 声明之前的那一小段属性区来判。
  const declAt = CHAT_EVENT_RS.indexOf('pub enum ChatEvent {')
  const attrs = CHAT_EVENT_RS.slice(Math.max(0, declAt - 400), declAt)
  assert.match(
    attrs, /rename_all\s*=\s*"snake_case"/,
    'enum 上方的 serde 属性里没有 rename_all = "snake_case"（被改或挪走）：' +
      '下面所有按 snake_case 折算的断言都会失真',
  )
  // 折算自检：两段式、三段的变体都要正确
  assert.equal(snakeCase('SubagentDone'), 'subagent_done')
  assert.equal(snakeCase('Usage'), 'usage')
  assert.equal(snakeCase('BlockStart'), 'block_start')
  assert.equal(snakeCase('SessionTitle'), 'session_title')
})

t('后端每个 ChatEvent 变体都能在前端找到分支（少一个 = 该事件到达后被静默丢弃）', () => {
  const { names } = parseChatEventVariants()
  const frontendKinds = new Set()
  for (const rel of FRONTEND_SSE_MODULES) {
    const src = readFileSync(new URL(`../../${rel}`, import.meta.url), 'utf8')
    for (const m of src.matchAll(/\.type\s*===?\s*'([a-z_]+)'/g)) frontendKinds.add(m[1])
    for (const m of src.matchAll(/\.type\s*!==?\s*'([a-z_]+)'/g)) frontendKinds.add(m[1])
  }
  assert.ok(frontendKinds.size >= 10, `前端只扫到 ${frontendKinds.size} 个 kind —— 判据已和实现失联`)
  const missing = names.map(snakeCase).filter((k) => !frontendKinds.has(k))
  assert.deepEqual(
    missing, [],
    `后端有、前端没有分支：${missing.join(' / ')}。` +
      '这些事件到达后所有 if 都不命中 → 界面毫无反应（静默丢事件）。' +
      '要么在 App.jsx::handleRunEvent 补分支，要么说明该变体已废弃并同时从枚举里删掉。',
  )
})

t('前端处理的事件 kind 都得是后端真会发送的（多余的走白名单，且白名单须可真核）', () => {
  const { names } = parseChatEventVariants()
  const rustKinds = new Set(names.map(snakeCase))
  const frontendKinds = new Set()
  for (const rel of FRONTEND_SSE_MODULES) {
    const src = readFileSync(new URL(`../../${rel}`, import.meta.url), 'utf8')
    for (const m of src.matchAll(/\.type\s*===?\s*'([a-z_]+)'/g)) frontendKinds.add(m[1])
    for (const m of src.matchAll(/\.type\s*!==?\s*'([a-z_]+)'/g)) frontendKinds.add(m[1])
  }
  const extra = [...frontendKinds].filter((k) => !rustKinds.has(k) && !FRONTEND_ONLY_KINDS.has(k))
  assert.deepEqual(
    extra, [],
    `前端有、后端从不发送：${extra.join(' / ')} —— 死分支，会让人误以为该功能还活着。` +
      '确认后端真的不发之后，登记进 FRONTEND_ONLY_KINDS 并写明理由（或删掉分支）。',
  )
  // 白名单不得成为「写了就绿」的便条：每条都要能证明后端真的不发送。
  const rustAll = []
  for (const rel of RUST_SRC_FILES) rustAll.push([rel, readFileSync(new URL(`../../${rel}`, import.meta.url), 'utf8')])
  for (const [kind, why] of FRONTEND_ONLY_KINDS) {
    assert.ok(why && why.trim().length >= 20, `白名单项 ${kind} 必须写清理由（≥20 字）`)
    const emitters = rustAll
      .filter(([rel]) => !/tests\.rs$/.test(rel))          // 测试夹具造这种 payload 是正常的
      .filter(([, src]) => src.includes(`"${kind}"`))
      .map(([rel]) => rel)
    assert.deepEqual(
      emitters, [],
      `白名单项 ${kind} 声称「后端从不发送」，但 ${emitters.join(' / ')} 里出现了这个字面量 —— ` +
        '要么后端开始发它了（那就必须在 App.jsx 真正处理），要么这条白名单过期了。',
    )
  }
})

t('usage 事件的字段名与前端 addUsage 读取口径一致（改后端字段名 = 顶栏 token 数静默归零）', () => {
  const { body } = parseChatEventVariants()
  const m = /\n {4}Usage\s*\{([\s\S]*?)\n {4}\}/.exec(body)
  assert.ok(m, '取不到 `Usage { … }` 变体体 —— 结构变了就要改本用例，不允许静默放过')
  // 字段行形如 `        prompt_tokens: u64,`（剥掉已去掉注释的正文）
  const rustFields = new Set()
  for (const line of m[1].split('\n')) {
    const f = /^\s{8}([a-z0-9_]+)\s*:/.exec(line)
    if (f) rustFields.add(f[1])
  }
  assert.ok(rustFields.size >= 5, `只解析出 ${rustFields.size} 个 Usage 字段 —— 判据失联`)

  const usageJs = readFileSync(new URL('./tokenUsage.js', import.meta.url), 'utf8')
  const at = usageJs.indexOf('export function addUsage(')
  assert.ok(at > 0, '找不到 tokenUsage.js::addUsage —— 顶栏 token 面板的累加口径已挪走，请同步本用例')
  let depth = 0
  let end = -1
  const open = usageJs.indexOf('{', at)
  for (let i = open; i < usageJs.length; i++) {
    if (usageJs[i] === '{') depth++
    else if (usageJs[i] === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'addUsage 花括号没配平（取样失败）')
  const jsBody = usageJs.slice(open + 1, end)
  const readFields = new Set()
  for (const mm of jsBody.matchAll(/ev\?\.([a-z0-9_]+)/g)) readFields.add(mm[1])
  for (const mm of jsBody.matchAll(/\bev\.([a-z0-9_]+)/g)) readFields.add(mm[1])
  assert.ok(readFields.size >= 3, `addUsage 里只扫到 ${readFields.size} 个字段读取 —— 判据失联`)
  const unknown = [...readFields].filter((f) => !rustFields.has(f))
  assert.deepEqual(
    unknown, [],
    `addUsage 读了后端 Usage 事件里不存在的字段：${unknown.join(' / ')}` +
      `（Rust 现有：${[...rustFields].join(', ')}）。后果是顶栏那几个数字静默变成 0 或 NaN，不报错。`,
  )
})

await runCases(cases)
