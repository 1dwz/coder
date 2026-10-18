// `insertStage.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/insertStage.test.mjs
//
// 为什么值得单独钉（两个真实缺陷，都已实测复现）：
//
//   A. **阶段标错**：旧实现从提交那一刻就打 `inserted`（「↩ 任务执行中插入」），而真正的
//      注入要等 agent 走到轮边界——这段窗口可能长达一整轮 LLM 请求。于是**最长**的那段
//      等待里，界面陈述的是一件尚未发生的事：「模型已经看到纠偏」。
//      修法：提交时是 `pending`（⏳ 已提交，等待生效），只有 `input_inserted` 才升级。
//
//   B. **落位漂移**：气泡在实时视图里按 `insertAnchor`（那一刻已产生的 block 数）定位。
//      旧实现在**提交时**记锚点、注入时沿用，而提交到注入之间隔着一整轮 LLM 请求——
//      那一轮产生的 block 在 DB 里排在插入消息**之前**（实测上游请求的角色序列：
//      `system,user,assistant,user,user`）。用提交时的锚点，实时视图把这轮输出排在插入
//      气泡**之后**，刷新（按 DB 重建）后又变样。本仓铁律是「流式期顺序必须与 F5 后一致」。
//
// 因此下面每条都断言**阶段与锚点**这两个字段，而不只是「消息在列表里」——
// 只断言存在的话，两个缺陷都能通过（假绿）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { applyInputInserted, pendingInsertMessage, INPUT_KIND } from './insertStage.js'
import { BACKGROUND_TASK_KIND } from './backgroundTaskText.js'

let passed = 0
function ok(name, fn) {
  fn()
  passed++
  console.log(`  ✓ ${name}`)
}

const EV = { message_id: 42, content: '纠偏：改用递归' }

console.log('pendingInsertMessage')

ok('提交时阶段是「待生效」，不是「已插入」', () => {
  const m = pendingInsertMessage({ localId: 'i-1', content: '纠偏：改用递归', anchor: 3 })
  assert.equal(m.pending, true, '提交只代表已受理 → 必须打 pending')
  assert.ok(!m.inserted, '不得提前打 inserted（缺陷 A）')
  assert.equal(m.mid_turn, true, '属于本轮之后：不打 mid_turn 会把本轮输出截断在它之前')
  assert.equal(m.insertAnchor, 3)
  assert.equal(m.role, 'user')
})

ok('无图时省略 images 字段（不写 undefined 占位）', () => {
  assert.ok(!('images' in pendingInsertMessage({ localId: 'i-1', content: 'x', anchor: 0 })))
})

ok('有图时原样带上 images', () => {
  const imgs = JSON.stringify([{ mime: 'image/png', data: 'AAA' }])
  assert.equal(pendingInsertMessage({ localId: 'i-1', content: 'x', anchor: 0, images: imgs }).images, imgs)
})

console.log('applyInputInserted')

ok('乐观气泡就地升级为「已插入」，且阶段互斥（pending 必须清掉）', () => {
  const local = [pendingInsertMessage({ localId: 'i-1', content: '纠偏：改用递归', anchor: 0 })]
  const out = applyInputInserted(local, EV, 5)
  assert.equal(out.length, 1, '不得新增第二条')
  assert.equal(out[0].id, 42, '必须对齐到真实 message id')
  assert.equal(out[0].kind, 'input')
  assert.equal(out[0].inserted, true)
  assert.equal(out[0].pending, false, '两档必须互斥，否则会同时渲染两个角标')
})

// ── 核心回归 B：锚点必须取**注入时刻**的入参，而不是气泡里原有那个 ──────────────
ok('锚点取注入时刻（缺陷 B 的回归）', () => {
  const local = [pendingInsertMessage({ localId: 'i-1', content: '纠偏：改用递归', anchor: 0 })]
  const out = applyInputInserted(local, EV, 7)
  assert.equal(out[0].insertAnchor, 7, '必须用入参 anchorNow：提交时那个锚点会让实时顺序与 F5 后不一致')
})

ok('另一台设备插入（本端无乐观气泡）→ 插在流式气泡之前，且同样带上注入时刻锚点', () => {
  const streamed = { id: 'a-1', role: 'assistant', content: '正在写', streaming: true }
  const out = applyInputInserted([streamed], EV, 4)
  assert.equal(out.length, 2)
  assert.deepEqual(out.map((m) => m.id), [42, 'a-1'], '插入行必须落在流式气泡之前')
  assert.equal(out[0].insertAnchor, 4, '漏了锚点它会落进 midsTail、漂到 blocks 末尾')
  assert.ok(!out[0].pending, '事件已确认注入 → 直接是已插入')
})

ok('有流式气泡时插在它之前（顺序：正文 → 插入 → 后文）', () => {
  const streamed = { id: 'a-1', role: 'assistant', content: '正在写', streaming: true }
  const out = applyInputInserted([{ id: 'u1', role: 'user', content: '提问' }, streamed], EV, 4)
  assert.deepEqual(out.map((m) => m.id), ['u1', 42, 'a-1'])
})

ok('同 message_id 重放 → 幂等（不重复渲染）', () => {
  const already = { id: 42, role: 'user', content: '纠偏：改用递归', kind: 'input', inserted: true }
  const out = applyInputInserted([already], EV, 2)
  assert.equal(out.length, 1)
  assert.equal(out[0], already, '已存在时原样返回（不换引用）')
})

// ── 核心回归 C：kind 必须跟着**后端事件**走，不得写死 `input` ────────────────────
//
// 同一个 `input_inserted` 事件承载两种来源：用户纠偏（`input`）与后台任务回注
// （`background_task`）。旧实现无条件写 `kind:'input', inserted:true`，于是后台任务结果在
// 实时视图里被渲染成「↩ 任务执行中插入」虚线气泡（界面把宿主代写的结果说成了用户插的话），
// 而 F5 后由 DB 重建才变回折叠卡片——同一个事实两种形态，违反本仓「流式期渲染必须与
// F5 后一致」铁律。
const BG = '[后台任务结束] t1792abc-0185\n命令: pwsh ./check.ps1\n状态: completed（退出码 0）\n'
const BG_EV = { message_id: 77, content: BG, kind: 'background_task' }

ok('事件带 background_task → 行保留该 kind、**不**打 inserted（否则谎报为用户插话）', () => {
  const streamed = { id: 'a-1', role: 'assistant', content: '正在写', streaming: true }
  const out = applyInputInserted([streamed], BG_EV, 3)
  assert.equal(out.length, 2)
  const row = out[0]
  assert.equal(row.id, 77)
  assert.equal(row.kind, 'background_task', 'kind 必须取事件里的那一份（渲染侧据此走卡片）')
  assert.ok(!row.inserted, '后台任务回注没有「已插入」这一档语义，不得打 inserted')
  assert.ok(!row.pending, '事件已确认注入 → 不是待生效')
  assert.equal(row.mid_turn, true, '同样落在轮边界 → 必须算中途插入，否则会被当成本轮提问')
  assert.equal(row.insertAnchor, 3, '漏锚点它会漂到 blocks 末尾')
})

ok('事件不带 kind（旧后端）→ 回落 input，与后端 resolve_message_kind 同口径', () => {
  const out = applyInputInserted([], { message_id: 80, content: '纠偏' }, 1)
  assert.equal(out[0].kind, 'input')
  assert.equal(out[0].inserted, true)
})

ok('后台任务回注行已存在时重放幂等（幂等判据看 kind，不得写死 input）', () => {
  const already = { id: 77, role: 'user', content: BG, kind: 'background_task' }
  const out = applyInputInserted([already], BG_EV, 3)
  assert.equal(out.length, 1, '同 id 同 kind 且非 pending → 原样返回')
  assert.equal(out[0], already)
})

ok('kind 字面量必须与后端 Rust 常量逐字一致（跨语言契约）', () => {
  // 任一边改名都不会有编译错、也不会让另一边的单测红 —— 后果是「卡片永不出现」这种静默失效。
  const rs = readFileSync(new URL('../../crates/app/src/db/mod.rs', import.meta.url), 'utf8')
  const rustKind = (name) => {
    const m = new RegExp(`pub const ${name}: &str = "([^"]+)"`).exec(rs)
    assert.ok(m, `Rust 侧找不到 pub const ${name} —— 取样判据失配，本条会变假绿`)
    return m[1]
  }
  assert.equal(INPUT_KIND, rustKind('INPUT_MESSAGE_KIND'), 'input kind 字面量漂移')
  assert.equal(BACKGROUND_TASK_KIND, rustKind('BACKGROUND_TASK_MESSAGE_KIND'), 'background_task kind 漂移')
})

ok('旧事件（不带 kind）重放不得把已落库的回注行拆成两条', () => {
  // 升级窗口里真实发生的事（线上实测）：事件日志是旧后端写的、不带 kind，
  // 而 DB 行带 kind=background_task。旧幂等判据要求「id 与 kind 同时相等」，
  // 于是两者认不出是同一条 → 追加第二行 → 同一条结果同时出现「卡片」与
  // 「↩ 任务执行中插入」气泡各一份（7 张卡 + 7 个气泡，id 集合一致）。
  const row = { id: 77, role: 'user', content: BG, kind: 'background_task' }
  const out = applyInputInserted([row], { message_id: 77, content: BG }, 3)
  assert.equal(out.length, 1, '同 message_id 就是同一条，不得追加')
  assert.equal(out[0], row, '事件没带 kind → 保留库里那份 kind，不得降级成 input（那会变回气泡）')
})

ok('旧事件重放遇到 DB 行为 input 时也不得拆行', () => {
  const row = { id: 78, role: 'user', content: '纠偏：改用递归', kind: 'input', inserted: true }
  const out = applyInputInserted([row], { message_id: 78, content: '纠偏：改用递归' }, 1)
  assert.equal(out.length, 1)
  assert.equal(out[0], row)
})

ok('事件带的 kind 与 DB 行不一致时以事件为准修正（后端才是落库事实）', () => {
  // 乐观气泡先被归为 input，随后事件说它是 background_task → 必须改成卡片形态。
  const local = pendingInsertMessage({ localId: 79, content: BG, anchor: 0 })
  const out = applyInputInserted([local], BG_EV, 4)
  assert.equal(out.length, 1, '就地升级，不新增')
  assert.equal(out[0].kind, 'background_task')
  assert.ok(!out[0].inserted, '回注行不得带「已插入」标记')
})

ok('同 id 但仍待生效、正文也对不上 → 不追加（撞 React key 会整块闪屏）', () => {
  // 本条专守第 129 行那道守卫，因此必须把入参造到能**走到那一行**：
  //   sameId 存在且 `pending: true` → 跳过开头的幂等分支；
  //   正文与事件不等（@引用时乐观气泡存的是增强正文）→ 跳过就地升级分支。
  // 实测教训：上一版本例用了「非 pending 且 kind 相同」的入参，它在第一个分支就 return 了，
  // 注掉守卫后仍绿（假绿）。反向对照才能发现这一点。
  const row = { id: 80, role: 'user', content: '增强后的正文', kind: 'input', pending: true, inserted: true }
  const out = applyInputInserted([row], { message_id: 80, content: '原文', kind: 'input' }, 2)
  assert.equal(out.length, 1, '同 id 两行会撞 key → 不得追加')
  assert.equal(out[0], row)
})

ok('非数组入参安全（不抛）', () => {
  assert.equal(applyInputInserted(null, EV, 1).length, 1)
  assert.equal(applyInputInserted(undefined, EV, 1).length, 1)
})

ok('不修改入参（React 状态不可就地变异）', () => {
  const local = [pendingInsertMessage({ localId: 'i-1', content: '纠偏：改用递归', anchor: 0 })]
  const snapshot = JSON.stringify(local)
  applyInputInserted(local, EV, 9)
  assert.equal(JSON.stringify(local), snapshot, '入参被就地修改 → React.memo 会漏更新')
})

// 用户报的真缺陷（2026-10-15）：「会话中插入信息的气泡位置不对 —— 多个要么移到最前面
// 要么全部移到最后面（点击停止按钮）」。
//
// 根因：插入气泡在实时视图里靠 `insertAnchor` 钉位，而本端乐观气泡是**追加到 messages
// 末尾**的；一旦 busy 变 false（点停止 / 任务结束）渲染就退出 blocks 分支、改按**数组
// 顺序**渲染 → 它于是“全跑到最后面”。修法是「本轮插过东西 → 收尾时必回拉 DB」
// （DB 才是权威基准：插入行在库里落在“上一轮输出之后”）。
//
// 但**光有判据不够**：判据住在 `streamFinalize.js`（有单测），而调用点在 `App.jsx`；
// 调用点漏传第三个实参时判据永不生效，而单测（测纯函数）照旧全绿——
// 这类「加了判据却漏接」是本仓反复出现的静默失效形态。所以这里补一条**接线守卫**。
ok('回拉判据必须真的被调用点接上（否则判据永不生效且单测照旧全绿）', () => {
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(
    app, /needsAuthoritativeReload\([A-Za-z_$][\w$]*,\s*[A-Za-z_$][\w$]*,\s*[A-Za-z_$][\w$]*\)/,
    '调用点必须传第三个实参（本轮有无中途插入）；漏传 = 判据死代码、位置修复不生效',
  )
  // 且那个实参必须真的扫 messages 的 mid_turn（不能传常量 true 把每次收尾都变成回拉）
  assert.match(
    app, /const hadMidTurn[^\n]*\.some\(\(m\) => m && m\.mid_turn\)/,
    'hadMidTurn 必须真的扫 messages 的 mid_turn 标记',
  )
})

console.log(`\n全部通过：${passed} 项`)
