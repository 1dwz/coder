// `contextHistory.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/contextHistory.test.mjs
//
// 为什么值得单独钉（真实缺陷）：「工作区上下文」卡在任务运行期间整块不出现，
// 只有 F5 才看到。原因是那一行由 agent 在 `run_exec` 开头才落库，而消息列表是
// 提交任务**之前**拿的快照；后端补发 `context_injected` 后，前端必须重拉并**合并**。
//
// 合并这一步有两个相反方向的坑，都必须有断言：
//   A. 直接替换（`setMessages(refetch)`）→ 正在流式输出的正文气泡被抹掉（看起来像输出丢了）；
//   B. 一律拼到末尾（既有 `compacted` 分支的做法）→ 本轮那条 user 消息在 refetch 里
//      已经有一份、本地乐观气泡又算一份 → **用户输入显示两遍**。
// 所以判据是「按 id 或 user 正文去重后，只补真正未入库的在飞气泡」。
import assert from 'node:assert/strict'
import { mergeServerHistoryWithInflight } from './contextHistory.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const ctx = { id: 10, role: 'user', content: '⟦ctx⟧ 工作区上下文', kind: 'context' }
const q = { id: 11, role: 'user', content: '帮我改代码' }
const streamed = { id: 'a-1', role: 'assistant', content: '正在写的正文', streaming: true }

t('上下文段能被带回（这就是「运行期看不到卡片」的修复点）', () => {
  const server = [ctx, q]
  const local = [{ id: 1, role: 'user', content: '历史提问' }, q, streamed]
  const out = mergeServerHistoryWithInflight(server, local)
  assert.ok(out.some((m) => m.kind === 'context'), '重拉后必须带回顾工作区上下文卡')
  // 服务端顺序为准：ctx 在提问之前（与 F5 后的 DB 重建一致）
  assert.ok(
    out.findIndex((m) => m.kind === 'context') < out.findIndex((m) => m.id === 11),
    '上下文卡必须排在用户提问之前（DB 里就是表面顺序如此）',
  )
})

t('本地乐观提问不得重复（refetch 里已有同一条 user）', () => {
  const server = [ctx, q]
  // 乐观气泡：本地 id（Date.now）与服务端行 id 永不相等，只能靠正文认出同一条
  const local = [{ id: 1234567890, role: 'user', content: '帮我改代码' }, streamed]
  const out = mergeServerHistoryWithInflight(server, local)
  const users = out.filter((m) => m.role === 'user' && m.content === '帮我改代码')
  assert.equal(users.length, 1, `用户输入被显示 ${users.length} 遍：${JSON.stringify(out.map((m) => m.id))}`)
})

t('在飞的流式气泡必须保留（直接替换就会把正在写的正文抹掉）', () => {
  const out = mergeServerHistoryWithInflight([ctx, q], [q, streamed])
  assert.ok(out.includes(streamed), 'streaming 气泡被丢弃 = 看起来输出突然消失')
  assert.equal(out[out.length - 1].id, 'a-1', '在飞气泡留在末尾（下一个 token 继续往里写）')
})

t('运行中的工具行也算在飞（不能只认 streaming）', () => {
  const tool = { id: 't-1', role: 'tool', call_id: 'c1', running: true }
  const out = mergeServerHistoryWithInflight([q], [q, tool])
  assert.ok(out.includes(tool), '工具卡被抹掉会让「本轮 N 个工具」分组头闪没')
})

t('已入库的普通历史不重复追加：只有带在飞标记的才补', () => {
  const old = { id: 1, role: 'assistant', content: '上一轮回答' }
  const out = mergeServerHistoryWithInflight([ctx, q], [old, q, streamed])
  assert.equal(out.filter((m) => m.id === 1).length, 0, '服务端没带回的行不该由本地补回（那是被取代/已删的行）')
})

t('按 id 命中即视为同一条（服务端已落库的乐观气泡不再补）', () => {
  const inserted = { id: 21, role: 'user', content: '中途纠偏', kind: 'input', inserted: true }
  const out = mergeServerHistoryWithInflight([ctx, q, inserted], [q, inserted, streamed])
  assert.equal(out.filter((m) => m.id === 21).length, 1)
  assert.equal(out.filter((m) => m.role === 'user' && m.content === '中途纠偏').length, 1)
})

t('assistant 只按 id 认、不按正文认（按正文会把正在写的气泡吃掉）', () => {
  // 服务端已有一条同正文的 assistant（例如上一轮就说过这句话），本地这个气泡仍在流式
  const server = [{ id: 5, role: 'assistant', content: '正在写的正文' }]
  const out = mergeServerHistoryWithInflight(server, [streamed])
  assert.ok(out.includes(streamed), 'assistant 按正文去重会误删在飞气泡（它的正文每帧都在变）')
})

t('待生效的补入输入（pending）也算在飞，且服务端同正文时不重复', () => {
  const pend = { id: -3, role: 'user', content: '纠偏内容', pending: true }
  // 后端把它以负 id 下发（见 blocks.js::mergePendingInputs）→ 按 id 命中
  assert.deepEqual(
    mergeServerHistoryWithInflight([pend], [pend]).filter((m) => m.id === -3).length,
    1,
  )
  // 还没落成消息时服务端不会带它 → 本地这份必须保留
  assert.ok(mergeServerHistoryWithInflight([], [pend]).includes(pend))
})

t('脏输入不抛：任一侧非数组就退回安全结果', () => {
  assert.deepEqual(mergeServerHistoryWithInflight(null, null), [])
  assert.deepEqual(mergeServerHistoryWithInflight(undefined, [streamed]), [streamed])
  assert.deepEqual(mergeServerHistoryWithInflight('x', 42), [])
  // 数组里混 null / 缺字段：既不抛也不产生 undefined 气泡
  const out = mergeServerHistoryWithInflight([ctx, null, {}], [null, streamed])
  assert.ok(out.every((m) => m != null))
  assert.ok(out.includes(streamed))
})

t('返回值是新数组（React 状态不可就地变异）', () => {
  const server = [ctx]
  const local = [streamed]
  const out = mergeServerHistoryWithInflight(server, local)
  assert.notEqual(out, server)
  assert.notEqual(out, local)
  assert.equal(server.length, 1, '入参不许被撑长')
})

// 回归（真实缺陷）：重拉回来的行是 DB 原文，**不带**运行期才有的 `mid_turn` /
// `insertAnchor`。丢了 `mid_turn`，`ThreadPane` 会把这则插入消息当成「本轮用户输入」，
// 把本轮输出截断在它之前；丢了 `insertAnchor`，它会被扔进 `midsTail` 漂到 blocks 末尾。
// 两者都表现为「切会话/重拉一下，插入消息的位置与样式就变了」。
t('重拉后插入消息的 mid_turn 与 insertAnchor 不得丢失', () => {
  const dbRow = { id: 21, role: 'user', content: '中途纠偏', kind: 'input' }
  const localRow = { ...dbRow, mid_turn: true, insertAnchor: 3, inserted: true }
  const out = mergeServerHistoryWithInflight([dbRow], [localRow])
  assert.equal(out.length, 1, '同一条不得出现两遍')
  assert.equal(out[0].mid_turn, true, '丢 mid_turn 会让本轮输出被截断在它之前')
  assert.equal(out[0].insertAnchor, 3, '丢 insertAnchor 会让它漂到 blocks 末尾')
  assert.equal(out[0].inserted, true, '已落成消息的行按「已插入」展示')
  assert.equal(out[0].pending, false, '已落库的行不得留在「等待生效」档')
})

// 阶段归一：历史里已有这一行 = 它真的落成消息了 → 至少是「已插入」。
// 反向对照：把 `pending: false` 那行去掉，本条即红（界面会永久停在「等待生效」）。
t('服务端已有该行时 pending 一律清掉（不永久停在等待生效）', () => {
  const dbRow = { id: 31, role: 'user', content: '纠偏', kind: 'input' }
  const localRow = { ...dbRow, pending: true, mid_turn: true }
  const out = mergeServerHistoryWithInflight([dbRow], [localRow])
  assert.equal(out[0].pending, false)
})

// 未落库的待生效输入（负 id、不在服务端列表里）必须原样保留 pending。
t('服务端没有该负 id → 待生效状态保留', () => {
  const pend = { id: -7, role: 'user', content: '刚提交', kind: 'input', pending: true, mid_turn: true }
  const out = mergeServerHistoryWithInflight([ctx], [pend])
  assert.equal(out.filter((m) => m.id === -7).length, 1, '在飞气泡必须保留')
  assert.equal(out.find((m) => m.id === -7).pending, true)
})

// 这条最易错：待生效项由 `mergePendingInputs` 以**负 id** 追加，而它进入的是
// `server` 那侧（`historyWithPending` 的产物）——所以「服务端列表里已有这一行」对
// 负 id **不等于**「它已落成消息」。判据只能是 id 的符号：负 = 尚未落成消息。
t('服务端列表里的负 id 行仍是待生效（不得被当成已落库）', () => {
  const pend = { id: -7, role: 'user', content: '刚提交', kind: 'input', pending: true, mid_turn: true }
  // 真实形态：server 与 local 都是 `historyWithPending(page)` 那份，两侧都有负 id 行
  const out = mergeServerHistoryWithInflight([ctx, pend], [pend])
  const row = out.find((m) => m.id === -7)
  assert.equal(out.filter((m) => m.id === -7).length, 1, '不得重复')
  assert.equal(row.pending, true, '负 id = 尚未落成消息，必须仍显示「等待生效」')
  assert.ok(!row.inserted, '不得被标成已插入')
  assert.equal(row.mid_turn, true, 'mid_turn 仍要保留')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
