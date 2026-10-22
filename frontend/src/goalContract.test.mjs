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
  isGoalResumable,
} from './goalCard.js'
import {
  TOOL_NAME as GOAL_DRAFT_TOOL,
  REVIEW_TIMEOUT_SECS as DRAFT_REVIEW_TIMEOUT_SECS,
  MAX_FEEDBACK_CHARS as DRAFT_MAX_FEEDBACK_CHARS,
  GOAL_DOC_RELATIVE,
} from './goalDraft.js'

import { runCases } from './testRunner.mjs'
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
  assert.ok(map.size >= 6, `后端状态常量解析异常（只解析到 ${map.size} 个），断言已无意义`)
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

t('后端状态常量与前端 GOAL_STATUS 同集合、同字面量', () => {  const be = backendStatuses()
  const beValues = [...be.values()].sort()
  const feValues = Object.values(GOAL_STATUS).sort()
  assert.deepStrictEqual(feValues, beValues, '状态集合或字面量漂移（后端改名 / 前端漏改）')
  // 键名语义也要对得上
  assert.deepStrictEqual(
    [...be.keys()].sort(),
    ['ACTIVE', 'BLOCKED', 'CANCELLED', 'COMPLETED', 'DRAFTING', 'FAILED', 'PAUSED'],
  )
})

t('每个后端状态都有真实中文标签，且终态/活性判据完整覆盖', () => {
  const be = backendStatuses()
  for (const [, value] of be) {
    const label = goalStatusLabel(value)
    assert.ok(label && label !== '未知', `状态 ${value} 没有界面措辞（回落「未知」）`)
  }
  assert.equal(isGoalActive({ status: GOAL_STATUS.active }), true)
  // 草稿阶段也占会话活跃位（库级部分唯一索引把 active 与 drafting 视为同一槽位），
  // 因此它必须走 `isGoalActive`：否则目标条不会显示「停止目标」，
  // 用户只能等 180 秒自动批准或刷新页面。但它**不是终态**。
  assert.equal(isGoalActive({ status: GOAL_STATUS.drafting }), true, '草稿阶段必须有停止入口')
  assert.equal(isGoalTerminal({ status: GOAL_STATUS.drafting }), false, '草稿阶段不是终态')
  for (const terminal of [GOAL_STATUS.completed, GOAL_STATUS.failed, GOAL_STATUS.cancelled, GOAL_STATUS.blocked, GOAL_STATUS.paused]) {
    assert.equal(isGoalTerminal({ status: terminal }), true, `${terminal} 必须是终态`)
    assert.equal(isGoalActive({ status: terminal }), false)
  }
  // `paused` 与其余终态的差别：它是**可恢复**的（后端保留轮次与用量原地续跑）
  assert.equal(isGoalResumable({ status: GOAL_STATUS.paused }), true, 'paused 必须有恢复入口')
  assert.equal(isGoalResumable({ status: GOAL_STATUS.completed }), false, '已达成不可恢复')
})

t('工具名与后端 goal::TOOL_NAME 逐字一致', () => {
  const m = src.match(/pub const TOOL_NAME: &str = "([^"]+)";/)
  assert.ok(m, '解析不到 goal::TOOL_NAME 常量')
  assert.equal(GOAL_TOOL, m[1])
})

// 草稿工具名与自动批准时限：前端卡片按它们渲染倒计时与按钮，写错一个字就永远命中不了
// （工具行回落成裸英文名、没有审批按钮，用户只能干等 180 秒超时）。
// 反向对照：把 goalDraft.js 的 TOOL_NAME 改成 'submit_goal' → 本条立刻红。
t('草稿工具名与自动批准时限与后端 draft 模块逐字一致', () => {
  const dsrc = readFileSync(new URL('../../crates/app/src/goal/draft.rs', import.meta.url), 'utf8')
  const name = dsrc.match(/pub const TOOL_NAME: &str = "([^"]+)";/)
  assert.ok(name, '解析不到 goal::draft::TOOL_NAME')
  assert.equal(GOAL_DRAFT_TOOL, name[1], '草稿工具名漂移（审批卡会永远命中不了）')

  const secs = dsrc.match(/pub const REVIEW_TIMEOUT_SECS: u64 = (\d+);/)
  assert.ok(secs, '解析不到 REVIEW_TIMEOUT_SECS（倒计时的唯一依据）')
  assert.equal(
    DRAFT_REVIEW_TIMEOUT_SECS, Number(secs[1]),
    '自动批准时限漂移：前端倒计时会与后端实际超时不一致',
  )

  const fb = dsrc.match(/pub const MAX_FEEDBACK_CHARS: usize = (\d+);/)
  assert.ok(fb, '解析不到 MAX_FEEDBACK_CHARS')
  assert.equal(DRAFT_MAX_FEEDBACK_CHARS, Number(fb[1]), '反馈上限漂移（前端放行、后端 400）')
})

t('目标文档路径：前端指路的相对路径与后端两段常量拼出来的一致', () => {
  // 卡片在模型省略 `document` 时告诉用户「全文在 .coder/goal.md」。后端只改
  // `PROJECT_CONFIG_DIR` 或 `GOAL_DOC_NAME` 而没人改前端，这句指路会静默失效
  // （用户按它去开文件，那里是空的或不存在）。
  const paths = readFileSync(new URL('../../crates/app/src/paths.rs', import.meta.url), 'utf8')
  const dir = paths.match(/pub const PROJECT_CONFIG_DIR: &str = "([^"]+)";/)
  assert.ok(dir, '解析不到 paths::PROJECT_CONFIG_DIR')
  const rs = readFileSync(GOAL_RS, 'utf8')
  const name = rs.match(/pub const GOAL_DOC_NAME: &str = "([^"]+)";/)
  assert.ok(name, '解析不到 goal::GOAL_DOC_NAME')
  assert.equal(
    GOAL_DOC_RELATIVE, `${dir[1]}/${name[1]}`,
    '目标文档相对路径漂移（卡片会指到一个不存在的文件）',
  )
})

t('前端消费的 DTO 字段在 Goal struct 里都存在（改名即红）', () => {
  const fields = backendDtoFields()
  // goalCard.js / goalCard.jsx / useGoal.js 实际读取的键
  for (const name of [
    'id', 'session_id', 'objective', 'status', 'turns', 'max_turns',
    'current_run_id', 'report', 'stop_reason', 'created_at', 'updated_at', 'finished_at',
    // blocked 语义与 token 预算（前端目标条消费）
    'finish_outcome', 'blocked_count', 'last_blocker', 'token_budget', 'tokens_used',
    // 草稿流程：`goalTitle` 优先读它（用户原话），`draft_approved`/`draft_rounds` 供排查
    'raw_request', 'draft_approved', 'draft_rounds',
  ]) {
    assert.ok(fields.has(name), `前端消费的字段 ${name} 在后端 Goal struct 中不存在`)
  }
  // 反向：`done_when` 已整体移除（2026-10-18），前端不得再消费它。
  // 留着这一条是因为「后端删了字段、前端还在读」不报错，只会永远拿到 undefined。
  assert.ok(!fields.has('done_when'), 'done_when 已移除，前端不得再消费该字段')
})

t('文本上限与后端 start_handler 同口径', () => {
  const limits = [...src.matchAll(/chars\(\)\.count\(\) > (\d+)/g)].map((m) => Number(m[1]))
  assert.ok(limits.length >= 2, `解析不到字符上限: ${limits}`)
  // 唯一剩下的目标文本是 objective，上限 8000；另一个允许值是 blocker 的 1000
  //（blocker 是一句话阻塞条件，与目标描述不是同一份契约）。
  // done_when 已于 2026-10-18 移除，它的 8000 上限一并消失。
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

await runCases(cases)
