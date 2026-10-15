// goal 前后端契约：后端 `goal/mod.rs` 的状态常量、工具名、Goal DTO 字段、
// 文本上限必须与前端 goalCard.js 的消费一致。
//
// 为什么需要（与 runChanges 的 kind 契约同理）：后端把某个状态改名
// （如 active → running）时，前端 `status === 'active'` 全部静默失效——
// 活性标记消失、状态徽标回落「未知」，而任何一边的单测都还是绿的。
// 这里直接解析 Rust 源码，让不同步变成 FAIL。
//
// 运行：node frontend/src/goalContract.test.mjs（已登记进 npm test 链）
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  GOAL_STATUS,
  GOAL_TOOL,
  GOAL_TEXT_LIMIT,
  goalStatusLabel,
  isGoalActive,
  isGoalTerminal,
} from './goalCard.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const GOAL_RS = new URL('../../crates/app/src/goal/mod.rs', import.meta.url)
const src = readFileSync(GOAL_RS, 'utf8')

/** 解析 `pub const STATUS_FOO: &str = "bar";` → Map(FOO → bar)；解析失败即测试失败（假护栏防护）。
 *  排除 `STATUS_TOOL_NAME`（get_goal_status 的工具名常量，不是目标状态——值是工具名不是状态）。 */
function backendStatuses() {
  const map = new Map()
  for (const m of src.matchAll(/pub const STATUS_([A-Z_]+): &str = "([^"]+)";/g)) {
    if (m[1] === 'TOOL_NAME') continue
    map.set(m[1], m[2])
  }
  assert.ok(map.size >= 5, `后端状态常量解析异常（只解析到 ${map.size} 个），断言已无意义`)
  return map
}

/** 解析 `pub struct Goal { ... }` 的命名字段集合（无 serde rename 时字段名即 JSON 键）。 */
function backendDtoFields() {
  const m = src.match(/pub struct Goal \{([\s\S]*?)\n\}/)
  assert.ok(m, '解析不到 Goal struct，后端写法变了要同步改这里')
  const fields = []
  for (const line of m[1].split('\n')) {
    const f = line.match(/^\s*(?:pub\s+)?([a-z_][a-z0-9_]*)\s*:/)
    if (f) fields.push(f[1])
  }
  assert.ok(fields.includes('status') && fields.includes('objective'), `Goal 字段解析异常: ${fields}`)
  return new Set(fields)
}

t('后端五个状态常量与前端 GOAL_STATUS 同集合、同字面量', () => {
  const be = backendStatuses()
  const beValues = [...be.values()].sort()
  const feValues = Object.values(GOAL_STATUS).sort()
  assert.deepStrictEqual(feValues, beValues, '状态集合或字面量漂移（后端改名 / 前端漏改）')
  // 键名语义也要对得上
  assert.deepStrictEqual([...be.keys()].sort(), ['ACTIVE', 'BLOCKED', 'CANCELLED', 'COMPLETED', 'FAILED'])
})

t('每个后端状态都有真实中文标签，且终态/活性判据完整覆盖', () => {
  const be = backendStatuses()
  for (const [, value] of be) {
    const label = goalStatusLabel(value)
    assert.ok(label && label !== '未知', `状态 ${value} 没有界面措辞（回落「未知」）`)
  }
  assert.equal(isGoalActive({ status: GOAL_STATUS.active }), true)
  for (const terminal of [GOAL_STATUS.completed, GOAL_STATUS.failed, GOAL_STATUS.cancelled]) {
    assert.equal(isGoalTerminal({ status: terminal }), true, `${terminal} 必须是终态`)
    assert.equal(isGoalActive({ status: terminal }), false)
  }
})

t('工具名与后端 goal::TOOL_NAME 逐字一致', () => {
  const m = src.match(/pub const TOOL_NAME: &str = "([^"]+)";/)
  assert.ok(m, '解析不到 goal::TOOL_NAME 常量')
  assert.equal(GOAL_TOOL, m[1])
})

t('前端消费的 DTO 字段在 Goal struct 里都存在（改名即红）', () => {
  const fields = backendDtoFields()
  // goalCard.js / goalCard.jsx / useGoal.js 实际读取的键
  for (const name of [
    'id', 'session_id', 'objective', 'done_when', 'status', 'turns', 'max_turns',
    'current_run_id', 'report', 'stop_reason', 'created_at', 'updated_at', 'finished_at',
    // blocked 语义与 token 预算（前端目标条消费）
    'finish_outcome', 'blocked_count', 'last_blocker', 'token_budget', 'tokens_used',
  ]) {
    assert.ok(fields.has(name), `前端消费的字段 ${name} 在后端 Goal struct 中不存在`)
  }
})

t('文本上限与后端 start_handler 同口径', () => {
  const limits = [...src.matchAll(/chars\(\)\.count\(\) > (\d+)/g)].map((m) => Number(m[1]))
  assert.ok(limits.length >= 2, `解析不到字符上限: ${limits}`)
  // goal 文本（objective/done_when）上限一律 8000；唯一允许的另一个值是 blocker 的 1000
  //（blocker 是一句话阻塞条件，与目标描述不是同一份契约）。
  const textLimits = limits.filter((n) => n !== 1000)
  for (const n of textLimits) assert.equal(n, GOAL_TEXT_LIMIT)
  assert.ok(limits.includes(1000), 'blocker 一句话上限必须是 1000')
})

// 用户报的真缺陷（2026-10-15）：「使用 goal 会强制切换为默认 mode，我想用的是自定义 mode」。
// 根因：`POST /api/sessions/:id/goal` 建首轮时硬编码 `resolve_with_lock(None, …)`，
// 而 `None` 的含义是「默认全能力」——于是首轮跑在默认模式上，**且把会话锁成了它**
// （此后普通任务也跟着错）。前端也没把用户选的模式传过去。
//
// 这条把「整条链路上 mode 真的被透传」钉住（少一环就静默退回默认）：
//   ① 前端 `startGoal` 必须带 `mode` 字段；
//   ② `useGoal.start` 必须取当下模式并传进去（**用函数取值**，不能传会过期的快照）；
//   ③ 后端 `start_with_budget` 必须接 `requested_mode` 并交给 `resolve_with_lock`。
t('开启目标必须带上用户选的模式（三个环节都要真透传，否则静默退回默认）', () => {
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(
    api, /export const startGoal = \([^)]*mode[^)]*\)/,
    'api.js 的 startGoal 必须接 mode 参数',
  )
  assert.match(
    api, /startGoal[\s\S]{0,600}?\.\.\.\(mode \? \{ mode \} : \{\}\)/,
    'startGoal 的请求体必须带上 mode（条件展开：空值不发）',
  )
  // ⚠ **不能只查文本里有 `{ mode }`**：把 `mode ?` 改成 `false ?` 时那句字面仍在，
  // 断言照旧绿（实测过的假绿）。因此**先切出 startGoal 那一段**再判它。
  // 切法：从 `export const startGoal` 到**下一个** `export const` 为止（不能按行数或 `\n\n`，
  // 箭头函数体里本来就有空行）。
  const sgStart = api.indexOf('export const startGoal')
  assert.ok(sgStart > 0, 'api.js 里找不到 startGoal')
  const sgNext = api.indexOf('export const', sgStart + 10)
  const seg = api.slice(sgStart, sgNext > 0 ? sgNext : undefined)
  assert.match(seg, /export const startGoal = \([^)]*\bmode\b[^)]*\)/, 'startGoal 的形参里必须有 mode')
  // 判据写**完整形态** `...(mode ? { mode } : {})`：
  // 只写 `mode ? { mode }` 时，破坏成 `false ? { mode }` 仍会命中（`{ mode }` 部分没变）——
  // 实测过这个假绿，所以条件与取值两个 `mode` 必须都在、且相邻结构完整。
  assert.match(
    seg, /\.\.\.\(\s*mode\s*\?\s*\{\s*mode\s*\}\s*:\s*\{\}\s*\)/,
    '请求体必须写 `...(mode ? { mode } : {})`（条件与取值都必须是 mode，空值不发）',
  )

  const hook = readFileSync(new URL('./useGoal.js', import.meta.url), 'utf8')
  assert.match(
    hook, /export function useGoal\(\{[^}]*currentMode[^}]*\}\)/,
    'useGoal 必须接收 currentMode（取当下模式的函数）',
  )
  assert.match(
    hook, /typeof currentMode === 'function' \? currentMode\(\) : undefined/,
    '必须**调用** currentMode 取值：传快照会被首渲染钉住（与 currentCwdRef 同一类陷阱）',
  )
  assert.match(
    hook, /startGoal\(sid,[^)]*\bmode\b[^)]*\)/,
    'startGoal 调用必须把 mode 传下去',
  )

  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(app, /currentMode: \(\) => modePayloadValue/, 'App 必须把当下模式接给 useGoal')

  const rs = readFileSync(new URL('../../crates/app/src/goal/mod.rs', import.meta.url), 'utf8')
  assert.match(rs, /pub fn start_with_budget\([\s\S]{0,300}?requested_mode: Option<&str>/, '后端 start_with_budget 必须接 requested_mode')
  assert.match(
    rs, /resolve_with_lock\(requested\.as_db\(\), locked\)/,
    '必须把 requested 交给 resolve_with_lock（硬编码 None = 默认全能力，就是本缺陷）',
  )
  // 且必须**先**过 `RunMode::parse_requested`（只比字符串的 resolve_with_lock 不做名字校验，
  // 会放行 plan 与不存在的名字；与 routes::chat 同一顺序，不可颠倒）。
  assert.match(
    rs, /RunMode::parse_requested\([\s\S]{0,120}?requested_mode/,
    'goal 必须先过 RunMode::parse_requested（非法模式名要 400 而不是静默放行）',
  )
  // ⚠ 必须**限定在 StartGoalReq 块内**：写成 `[\s\S]*?mode` 会跳出去匹配到别处的
  // `mode: Option<String>`（如 db::Session / Message），断言变成恒真（假绿）。
  const reqStruct = /struct StartGoalReq \{([\s\S]*?)\n\}/.exec(rs)
  assert.ok(reqStruct, '找不到 StartGoalReq 结构体（改名时请同步本用例）')
  assert.match(reqStruct[1], /mode: Option<String>/, 'StartGoalReq 必须有 mode 字段')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
