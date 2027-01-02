/**
 * 门禁：前端 DTO 字段必须真的在后端下发。
 *
 * 为什么需要：`api.ts` 里的类型是**手写的契约**，写错字段名不会编译报错、也不会 404——
 * 它只会让界面上一块东西变成空白。2026-12 重写后实际发生过两起：
 * 定时任务按 `instruction` / `cron` / `next_run` 读（后端叫 `title` / `spec` / `next_run_at`），
 * 整个列表只剩空白行；队友按 `id` 读（后端叫 `session_id`），点击毫无反应。
 *
 * 判据：每张表把「TS 类型」钉到一个后端符号（struct 的 `pub` 字段，或那个函数的 `json!` 键），
 * 要求 **TS 声明的每个字段都能在后端符号里找到**（⊆，不是相等——前端少声明是允许的）。
 *
 * 每条都带 `min`：后端符号解析到的键太少说明锚点失联（格式改过），当场报错而不是静默放行。
 * 锚点找不到时也直接失败——判据失联比判据误报更危险。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const TS = readFileSync(join(ROOT, 'frontend/src/api/types.ts'), 'utf8')

const read = (rel) => readFileSync(join(ROOT, rel), 'utf8')

/** 从 `{` 起按花括号配对切出整段（忽略字符串里的括号：这些 Rust 片段里没有裸花括号字面量）。 */
function braceBlock(src, openAt) {
  let depth = 0
  for (let i = openAt; i < src.length; i++) {
    const c = src[i]
    if (c === '{') depth++
    else if (c === '}') {
      depth--
      if (depth === 0) return src.slice(openAt, i + 1)
    }
  }
  return null
}

/** 以 `anchor` 定位一段代码，返回它的函数体 / 结构体体。 */
function block(src, anchor, label) {
  const re = typeof anchor === 'string' ? new RegExp(anchor.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')) : anchor
  const m = re.exec(src)
  assert.ok(m, `找不到锚点「${label}」——判据已失联，先修本门禁`)
  const open = src.indexOf('{', m.index + m[0].length - 1)
  assert.ok(open >= 0, `锚点「${label}」后面没有 {`)
  const got = braceBlock(src, open)
  assert.ok(got, `锚点「${label}」的括号没有配对`)
  return got
}

/** struct 的 `pub name:` 字段名。 */
const structFields = (body) => new Set([...body.matchAll(/\bpub\s+([a-z_0-9]+)\s*:/g)].map((m) => m[1]))

/** `json!({ … })` 里的 `"key":` 与 `obj.insert("key", …)` 式键名。 */
const jsonKeys = (body) => {
  const out = new Set([...body.matchAll(/"([A-Za-z_][A-Za-z0-9_]*)"\s*:/g)].map((m) => m[1]))
  // `list_tools` 把 `group` / `dynamic` 用 `obj.insert("group", …)` 补进去——那同样是下发字段。
  for (const m of body.matchAll(/\.insert\(\s*"([A-Za-z_][A-Za-z0-9_]*)"/g)) out.add(m[1])
  // `out["planId"] = …` / `v["blockedBy"] = …` 也是回执字段（不在 json! 内联里）。
  for (const m of body.matchAll(/\["([A-Za-z_][A-Za-z0-9_]*)"\]\s*=/g)) out.add(m[1])
  return out
}

/** serde `rename_all = "camelCase"` 的字段在 Rust struct 里是 snake_case；比对时两边归一。 */
const snakeOf = (key) => key.replace(/[A-Z]/g, (c) => `_${c.toLowerCase()}`)

/** TS 类型字面量里声明的字段名（跳过索引签名与注释；单行写法按分号切）。 */
function tsFields(name) {
  const re = new RegExp(`export type ${name} = \\{`)
  const body = block(TS, re, `${name}（types.ts）`)
  const inner = body.slice(1, -1)
  const chunks = inner.includes('\n') ? inner.split('\n') : inner.split(';')
  const out = new Set()
  for (const chunk of chunks) {
    const text = chunk.replace(/\/\/.*$/, '').trim()
    if (!text || text.startsWith('*') || text.startsWith('/*') || text.startsWith('[')) continue
    const m = /^([A-Za-z_][A-Za-z0-9_]*)\??\s*:/.exec(text)
    if (m) out.add(m[1])
  }
  return out
}

/**
 * 一张表：TS 类型 → 后端符号。
 * `min` 是后端符号里至少要解析出的键数（防止「锚点还在、内容被清空」的假绿）。
 */
const CASES = [
  {
    ts: 'ScheduleRow',
    label: 'db/scheduled.rs::ScheduledTask（struct）',
    rust: 'crates/app/src/platform/db/scheduled.rs',
    anchor: /pub struct ScheduledTask \{/,
    kind: 'struct',
    min: 12,
  },
  {
    ts: 'TodoItem',
    label: 'engine/todo.rs::TodoItem（struct）',
    rust: 'crates/app/src/engine/todo.rs',
    anchor: /pub struct TodoItem \{/,
    kind: 'struct',
    min: 4,
  },
  {
    ts: 'TodosPayload',
    label: 'engine/todo.rs::execute（json 键 + 下标赋值）',
    rust: 'crates/app/src/engine/todo.rs',
    anchor: /pub fn execute\(args: &Value\) -> Value \{/,
    kind: 'json',
    min: 10,
  },
  {
    ts: 'TodoChanges',
    label: 'engine/todo.rs::execute（json 键 + 下标赋值）',
    rust: 'crates/app/src/engine/todo.rs',
    anchor: /pub fn execute\(args: &Value\) -> Value \{/,
    kind: 'json',
    min: 10,
    minFields: 2,
  },
  {
    ts: 'TodosView',
    label: 'routes/runs.rs::session_todos（json 键）',
    rust: 'crates/app/src/api/routes/runs.rs',
    anchor: /pub\(super\) async fn session_todos\(/,
    kind: 'json',
    min: 5,
  },
  {
    ts: 'SubagentRow',
    label: 'subagent/report.rs::list（json 键）',
    rust: 'crates/app/src/engine/subagent/report.rs',
    anchor: /pub fn list\(state: &SharedState, parent_session: &str\)/,
    kind: 'json',
    min: 6,
  },
  // 队友名册的顶层读数：`teammates` / `active` / `limits` 由 `list` 的 `json!` 给，
  // `limits` 里三键（`max_active` / `max_teammates` / `max_depth`）是同一份 json 的嵌套键。
  // TS 侧只写顶层三键（`limits` 的嵌套字段 tsFields 不解析），嵌套三键靠 `min` 钉住：
  // 整段 `list` 体当前 16 个键 = 10 个行键（含 `error`）+ 3 个顶层键 + 3 个 limits 键，
  // 删掉任一个（如 limits 某项、行里的 error）都跌破下界 → 红。
  {
    ts: 'SubagentsView',
    label: 'subagent/report.rs::list（json 键）',
    rust: 'crates/app/src/engine/subagent/report.rs',
    anchor: /pub fn list\(state: &SharedState, parent_session: &str\)/,
    kind: 'json',
    min: 16,
  },
  {
    ts: 'TaskRow',
    label: 'tools/tasks/mod.rs::list_snapshots（json 键）',
    rust: 'crates/app/src/tools/tasks/mod.rs',
    anchor: /pub fn list_snapshots\(/,
    kind: 'json',
    min: 15,
  },
  // `/api/tasks` 的顶层读数：`tasks` / `stats` / `durable` / `session_id`。
  // `session_id` 是会话过滤的回显（右栏按当前会话取数、设置页全局）；写错字段名会让
  // 前端误以为过滤没生效、或者拿不到回显。
  {
    ts: 'TasksView',
    label: 'routes/tasks.rs::list_tasks（json 键）',
    rust: 'crates/app/src/api/routes/tasks.rs',
    anchor: /pub\(super\) async fn list_tasks\(/,
    kind: 'json',
    min: 4,
    minFields: 4,
  },
  {
    ts: 'GoalRecord',
    label: 'engine/goal/protocol.rs::GoalRecord（struct，camelCase 线名）',
    rust: 'crates/app/src/engine/goal/protocol.rs',
    anchor: /pub struct GoalRecord \{/,
    kind: 'struct',
    min: 15,
  },
  {
    ts: 'GoalSnapshotV2',
    label: 'engine/goal/protocol.rs::GoalSnapshotV2（struct）',
    rust: 'crates/app/src/engine/goal/protocol.rs',
    anchor: /pub struct GoalSnapshotV2 \{/,
    kind: 'struct',
    min: 4,
  },
  {
    ts: 'GoalCard',
    label: 'engine/goal/card.rs::GoalCard（struct）',
    rust: 'crates/app/src/engine/goal/card.rs',
    anchor: /pub struct GoalCard \{/,
    kind: 'struct',
    min: 6,
  },
  {
    ts: 'GoalOrder',
    label: 'engine/goal/protocol.rs::GoalOrder（struct）',
    rust: 'crates/app/src/engine/goal/protocol.rs',
    anchor: /pub struct GoalOrder \{/,
    kind: 'struct',
    min: 3,
  },
  {
    ts: 'GitView',
    label: 'workspace/git/mod.rs::report（json 键）',
    rust: 'crates/app/src/workspace/git/mod.rs',
    anchor: /pub async fn report\(cwd: &str\) -> serde_json::Value \{/,
    kind: 'json',
    min: 20,
  },
  {
    ts: 'GitCounts',
    label: 'workspace/git/mod.rs::report（json 键）',
    rust: 'crates/app/src/workspace/git/mod.rs',
    anchor: /pub async fn report\(cwd: &str\) -> serde_json::Value \{/,
    kind: 'json',
    min: 20,
    minFields: 5,
  },
  {
    ts: 'GitFile',
    label: 'workspace/git/mod.rs::report（json 键）',
    rust: 'crates/app/src/workspace/git/mod.rs',
    anchor: /pub async fn report\(cwd: &str\) -> serde_json::Value \{/,
    kind: 'json',
    min: 20,
  },
  {
    ts: 'ToolRow',
    label: 'routes/catalog.rs::list_tools（json 键）',
    rust: 'crates/app/src/api/routes/catalog.rs',
    anchor: /async fn list_tools\(/,
    kind: 'json',
    min: 4,
  },
  {
    ts: 'RuleRow',
    label: 'routes/files.rs::list_rules（json 键）',
    rust: 'crates/app/src/api/routes/files.rs',
    anchor: /async fn list_rules\(/,
    kind: 'json',
    min: 8,
  },
  {
    ts: 'McpServerRow',
    label: 'mcp/calling.rs::status（json 键）',
    rust: 'crates/app/src/integrations/mcp/calling.rs',
    anchor: /pub async fn status\(&self, cwd: &str\) -> Vec<serde_json::Value> \{/,
    kind: 'json',
    min: 8,
  },
  {
    ts: 'PluginRow',
    label: 'plugins/calling.rs::status（json 键）',
    rust: 'crates/app/src/integrations/plugins/calling.rs',
    anchor: /pub async fn status\(&self\) -> Vec<serde_json::Value> \{/,
    kind: 'json',
    min: 6,
  },
  // 角色行：`tools` / `tools_declared` / `team_tools` 是 `row()` 的 json 键
  //（旧名 `groups` / `groups_declared` 已改名）；改动 TS 字段这里按同表核对。
  {
    ts: 'AgentRow',
    label: 'routes/agents.rs::row（json 键）',
    rust: 'crates/app/src/api/routes/agents.rs',
    anchor: /fn row\(role: &crate::prompt::roles::Role, selected: &str\) -> serde_json::Value \{/,
    kind: 'json',
    min: 8,
  },
  // 角色清单的顶层读数：`selected` / `session_selected` / `locked` 是「当前是谁、锁没锁」的
  // 唯一来源（输入区弹层与设置页都读它）。写错字段名不会报错，只会让 chip 显示错身份、
  // 或把已锁会话显示成可切换。`root` / `agents` 由 json! 给，另两个由 map.insert 补。
  {
    ts: 'AgentsView',
    label: 'routes/agents.rs::list_agents（json 键 + insert）',
    rust: 'crates/app/src/api/routes/agents.rs',
    anchor: /async fn list_agents\(/,
    kind: 'json',
    min: 4,
    minFields: 5,
  },
  // 健康快照是嵌套 DTO（`Health` + 子表），全部钉在 `health::snapshot` 的 `json!` 上；
  // 降级时 503 也返回这一份，所以字段名错就是「降级原因/失败明细整块空白」。
  {
    ts: 'Health',
    label: 'api/health/mod.rs::snapshot（json 键）',
    rust: 'crates/app/src/api/health/mod.rs',
    anchor: /pub async fn snapshot\(state: &SharedState\) -> serde_json::Value \{/,
    kind: 'json',
    min: 30,
  },
  // hooks 观测：视图是扁平的嵌套 DTO（`HooksView` + 四张子表），都钉在同一个同源符号上。
  // `min` 是 `describe()` 全程（含嵌套 json）的键数下界：只留顶层 8 个键时当场红。
  {
    ts: 'HooksView',
    label: 'integrations/hooks/mod.rs::describe（json 键）',
    rust: 'crates/app/src/integrations/hooks/mod.rs',
    anchor: /pub fn describe\(&self\) -> serde_json::Value \{/,
    kind: 'json',
    min: 22,
  },
  {
    ts: 'HookEventRow',
    label: 'integrations/hooks/mod.rs::describe（json 键）',
    rust: 'crates/app/src/integrations/hooks/mod.rs',
    anchor: /pub fn describe\(&self\) -> serde_json::Value \{/,
    kind: 'json',
    min: 22,
    minFields: 2,
  },
  {
    ts: 'HookMatcherRow',
    label: 'integrations/hooks/mod.rs::describe（json 键）',
    rust: 'crates/app/src/integrations/hooks/mod.rs',
    anchor: /pub fn describe\(&self\) -> serde_json::Value \{/,
    kind: 'json',
    min: 22,
    minFields: 2,
  },
  {
    ts: 'HookItemRow',
    label: 'integrations/hooks/mod.rs::describe（json 键）',
    rust: 'crates/app/src/integrations/hooks/mod.rs',
    anchor: /pub fn describe\(&self\) -> serde_json::Value \{/,
    kind: 'json',
    min: 22,
  },
  {
    ts: 'HookSourceRow',
    label: 'integrations/hooks/mod.rs::describe（json 键）',
    rust: 'crates/app/src/integrations/hooks/mod.rs',
    anchor: /pub fn describe\(&self\) -> serde_json::Value \{/,
    kind: 'json',
    min: 22,
  },
]

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫描面足够大', () => {
  assert.ok(CASES.length >= 8, `只有 ${CASES.length} 条映射`)
  const decl = (TS.match(/export type /g) ?? []).length
  assert.ok(decl >= 20, `types.ts 只解析到 ${decl} 个类型（读错文件？）`)
})

for (const c of CASES) {
  t(`${c.ts} ⊆ ${c.label}`, () => {
    const body = block(read(c.rust), c.anchor, c.label)
    const rustKeys = c.kind === 'struct' ? structFields(body) : jsonKeys(body)
    assert.ok(
      rustKeys.size >= c.min,
      `${c.label} 只解析出 ${rustKeys.size} 个键（期望 ≥${c.min}）——锚点还在但内容变了`,
    )
    const declared = tsFields(c.ts)
    // 默认 ≥3 防类型被掏空；真正只有两个键的 DTO（如 `{ event, handlers }`）可显式写 `minFields: 2`。
    const minFields = c.minFields ?? 3
    assert.ok(
      declared.size >= minFields,
      `${c.ts} 只声明了 ${declared.size} 个字段（期望 ≥${minFields}；类型被掏空了？）`,
    )
    const missing = [...declared].filter((k) => !rustKeys.has(k) && !rustKeys.has(snakeOf(k))).sort()
    assert.deepEqual(
      missing,
      [],
      `${c.ts} 声明了后端没有的字段：${missing.join(', ')}\n      后端实际有：${[...rustKeys].sort().join(', ')}`,
    )
  })
}

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`contract: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`contract: 全部 ${cases.length} 个用例通过（${CASES.length} 张 DTO 表）`)
