// `turnMessages.js::beginToolRound` 的时序契约。
//
// 这份测试存在的唯一理由：它守着一个**已实测复现于线上**的渲染缺陷——
//   工具行 `splice` 插在 `idx` 之后，原 assistant 气泡下移到 `idx + 1`。
//   若仍按 `copy[idx]` 判断「当前气泡有没有正文」，读到的就是刚插入的工具行
//   （没有 content），判据恒为假 → 「冻结旧气泡 + 新建空气泡」整段失效 →
//   本轮与后续每一轮的正文被连续追加进同一个气泡。
//
// 用户可见形态：一次多轮任务里，第 1 轮与第 3 轮的正文拼成
// `AAA 第一段BBB 第二段` 这样一段无分隔长文；轮次边界消失，看起来就像
// 「任务结论没说清就意外结束了」。而 DB 里其实是两条独立行（写入侧无误），
// 所以**刷新后反而正常**——正是这类「刷新就好」的症状最容易让人误判为网络问题。
//
// 因此下面每条用例都必须断言「气泡**数量与归属**」，而不只是断言文本存在：
// 只断言 `content` 含某个词的话，合并与不合并两种实现都会通过（假绿）。
import assert from 'node:assert'
import { beginToolRound } from './turnMessages.js'

let passed = 0
const ok = (name, fn) => {
  try { fn(); console.log('  ok  ' + name); passed++ }
  catch (e) { console.error('  FAIL ' + name + '\n      ' + e.message); process.exitCode = 1 }
}

const TURN = 'turn-1'
const emptyBubble = (id) => ({ id, role: 'assistant', content: '', streaming: true })
const append = (list, id, text) =>
  list.map((m) => (m.id === id ? { ...m, content: (m.content || '') + text } : m))
const asstTexts = (list) => list.filter((m) => m.role === 'assistant').map((m) => m.content)
const toolCount = (list) => list.filter((m) => m.role === 'tool').length
const shape = (list) => list.map((m) => (m.role === 'tool' ? `tool(${m.call_id})` : `asst(${m.content || '空'})`))

console.log('beginToolRound')

// ── 核心回归：跨工具轮的正文不得被合并进同一个气泡 ────────────────────────────
ok('跨两轮工具的正文各自独立：AAA / BBB / CCC 必须是三个气泡（本次线上缺陷的回归）', () => {
  let msgs = [emptyBubble('a-init')]
  let ptr = 'a-init'
  msgs = append(msgs, ptr, 'AAA 第一段')

  let r = beginToolRound(msgs, ptr, { turnId: TURN, callId: 'c1', toolName: 'run_command', toolArgs: '{}', keySeq: 1 })
  assert.equal(r.applied, true, '指针有效时应 applied=true')
  msgs = r.messages; ptr = r.assistantId
  msgs = append(msgs, ptr, 'BBB 第二段')

  r = beginToolRound(msgs, ptr, { turnId: TURN, callId: 'c2', toolName: 'run_command', toolArgs: '{}', keySeq: 2 })
  msgs = r.messages; ptr = r.assistantId
  msgs = append(msgs, ptr, 'CCC 第三段')

  assert.deepStrictEqual(asstTexts(msgs), ['AAA 第一段', 'BBB 第二段', 'CCC 第三段'],
    '每轮正文必须是独立气泡；被合并时这里会看到 ["AAA 第一段BBB 第二段CCC 第三段"]')
  // 反向对照：任何气泡都不得含两段内容
  for (const t of asstTexts(msgs)) {
    const hits = ['AAA', 'BBB', 'CCC'].filter((x) => t.includes(x))
    assert.ok(hits.length <= 1, `气泡同时含多轮正文（${hits.join('+')}）：${JSON.stringify(t)}`)
  }
})

// ── 结构：本轮正文在工具行**之前**，下轮正文在工具行**之后** ──────────────────
// 权威基准：F5 后的 DB 重建视图里，assistant 正文都在其工具卡之前。
ok('有正文时：顺序为「本轮正文 → 工具行 → 新气泡」，与 F5 重载视图一致', () => {
  const msgs = append([emptyBubble('a-init')], 'a-init', '前半段')
  const r = beginToolRound(msgs, 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  assert.deepStrictEqual(shape(r.messages), ['asst(前半段)', 'tool(c1)', 'asst(空)'],
    '工具卡必须落在本轮正文之后；顺序错位会让流式期与刷新后的顺序不一致')
  assert.equal(r.assistantId, r.messages[2].id, '新指针必须指向工具行之后的那个气泡')
})

// ── 空气泡：模型先调工具再说话，工具行插在其前（保住并行分组）─────────────────
// 若一律「插在之后 + 开新气泡」，并行工具行之间会被夹出一串空气泡，
// `messageDecorate.js` 的「连续 tool 归为一组」判据随之失配——
// 线上的「本轮 N 个工具并行执行」分组头会消失，而刷新后又有。
ok('当前气泡为空时：工具行插在它之前，不新建气泡，且连续工具行保持原序', () => {
  const msgs = [emptyBubble('a-init')]
  const r1 = beginToolRound(msgs, 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  const r2 = beginToolRound(r1.messages, r1.assistantId, { turnId: TURN, callId: 'c2', toolName: 'read_file', toolArgs: '{}', keySeq: 2 })
  assert.deepStrictEqual(shape(r2.messages), ['tool(c1)', 'tool(c2)', 'asst(空)'],
    '并行工具行必须相邻且保序，空气泡留在末尾——否则分组头消失')
  assert.equal(asstTexts(r2.messages).length, 1, '不应新增气泡')
  assert.equal(r2.assistantId, 'a-init', '指针应仍指向原气泡（下轮正文要继续落在它上面）')
})

// ── 冻结语义：旧气泡必须停止 streaming，否则打字机会继续往它里面写 ──────────
ok('旧气泡被冻结（streaming=false），新气泡为 streaming', () => {
  const msgs = append([emptyBubble('a-init')], 'a-init', '有正文')
  const r = beginToolRound(msgs, 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  const old = r.messages.find((m) => m.id === 'a-init')
  const nb = r.messages.find((m) => m.id === r.assistantId)
  assert.equal(old.streaming, false, '旧气泡仍在 streaming → 后续 delta 会写回已定稿的气泡')
  assert.equal(nb.streaming, true)
})

// ── 指针失效：必须原样返回，不得凭空插入半截结构 ────────────────────────────
ok('指针失效时 applied=false 且列表原样返回（不插入工具行）', () => {
  const msgs = [emptyBubble('a-init')]
  const r = beginToolRound(msgs, 'a-不存在的', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  assert.equal(r.applied, false)
  assert.deepStrictEqual(r.messages, msgs, '不得产生任何改动')
  assert.equal(toolCount(r.messages), 0)
})

// ── 不可变性：调用方（React state）依赖「返回新数组」 ────────────────────────
ok('不修改入参（纯函数）', () => {
  const msgs = append([emptyBubble('a-init')], 'a-init', 'x')
  const snapshot = JSON.stringify(msgs)
  beginToolRound(msgs, 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  assert.equal(JSON.stringify(msgs), snapshot, '入参被就地修改 → React.memo 会漏更新')
})

// ── key 唯一性：并行工具调用不得撞 key（撞 key 会让 React 迁移节点、内容跳动）──
ok('连续两条工具行 key 不同（用计数器而非 Date.now）', () => {
  const msgs = [emptyBubble('a-init')]
  const a = beginToolRound(msgs, 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  const b = beginToolRound(a.messages, a.assistantId, { turnId: TURN, callId: 'c2', toolName: 'read_file', toolArgs: '{}', keySeq: 2 })
  const ids = b.messages.map((m) => m.id)
  assert.equal(new Set(ids).size, ids.length, '存在重复 id：' + JSON.stringify(ids))
})

// ── 缺 call_id 时的退化：仍要有稳定唯一 id ──────────────────────────────────
ok('缺 call_id 时用 keySeq 构造 id', () => {
  const msgs = [emptyBubble('a-init')]
  const r = beginToolRound(msgs, 'a-init', { turnId: TURN, toolName: 'read_file', toolArgs: '{}', keySeq: 7 })
  assert.equal(r.messages.find((m) => m.role === 'tool').id, `t-${TURN}-n7`)
})

// ── 附带字段：run_id（交互式工具据此提交答案）与 started_at（计时）───────────
ok('带上 run_id 与 started_at；未要求 started_at 时不写该字段', () => {
  const msgs = [emptyBubble('a-init')]
  const r = beginToolRound(msgs, 'a-init', {
    turnId: TURN, callId: 'c1', toolName: 'ask_user_question', toolArgs: '{}', keySeq: 1,
    hasStartedAt: true, startedAt: 12345, runId: 'run-x',
  })
  const row = r.messages.find((m) => m.role === 'tool')
  assert.equal(row.run_id, 'run-x', 'run_id 缺失会让提问卡片无法提交答案')
  assert.equal(row.started_at, 12345)
  assert.equal(row.tool_name, 'ask_user_question')
  assert.equal(row.running, true)

  const r2 = beginToolRound([emptyBubble('a-init')], 'a-init', { turnId: TURN, callId: 'c1', toolName: 'read_file', toolArgs: '{}', keySeq: 1 })
  assert.ok(!('started_at' in r2.messages.find((m) => m.role === 'tool')), '未要求时不应写 started_at')
})

// ── 边界：空列表 / 非数组入参不得抛错 ───────────────────────────────────────
ok('空列表与非数组入参安全返回 applied=false', () => {
  assert.equal(beginToolRound([], 'x', { turnId: TURN, keySeq: 1 }).applied, false)
  assert.equal(beginToolRound(null, 'x', { turnId: TURN, keySeq: 1 }).applied, false)
  assert.equal(beginToolRound(undefined, 'x', { turnId: TURN, keySeq: 1 }).applied, false)
})

// ── 长链条：10 轮工具 + 10 段正文 → 恰好 10 个正文气泡（合并会塌成 1 个）──────
ok('十轮工具后仍为十个独立正文气泡，且每条工具行紧跟本轮正文', () => {
  let msgs = [emptyBubble('a-init')]
  let ptr = 'a-init'
  const words = []
  for (let i = 1; i <= 10; i++) {
    const w = `W${i}`
    words.push(w)
    msgs = append(msgs, ptr, w)
    const r = beginToolRound(msgs, ptr, { turnId: TURN, callId: `c${i}`, toolName: 'run_command', toolArgs: '{}', keySeq: i })
    msgs = r.messages; ptr = r.assistantId
  }
  // 末轮又回到一个空气泡（本轮正文已写进它），故只比较有正文的那些气泡
  const texts = asstTexts(msgs).filter((t) => t !== '')
  assert.deepStrictEqual(texts, words, '正文气泡数应等于轮数（末尾那个空气泡不计）')
  assert.equal(toolCount(msgs), 10, '十轮应恰好十条工具行')
  for (let i = 1; i <= 10; i++) {
    const ti = msgs.findIndex((m) => m.role === 'tool' && m.call_id === `c${i}`)
    assert.ok(ti > 0 && msgs[ti - 1].content === `W${i}`,
      `第 ${i} 条工具行必须紧跟本轮正文（实际前一条是 ${JSON.stringify(msgs[ti - 1] && msgs[ti - 1].content)}）`)
  }
})

console.log(`\n全部 ${passed} 个用例通过`)
