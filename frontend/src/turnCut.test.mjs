// `turnCut.js` 的回合内渲染切点契约。
//
// 这份测试存在的唯一理由：它守着一条**已在线上复现过**的渲染缺陷 ——
//   任务运行中插入的纠偏气泡，**F5 刷新 / 切换会话后消失**（2026-10-18 用户报，附截图）。
//
// 根因链（三处缺一不可地成立）：
//   ① `insertStage.js` 在乐观插入时给气泡打 `mid_turn: true`，但 **DB 不存这个标记**；
//   ② 重载后历史由 DB 重建，那条 `kind='input'` 行丢了 `mid_turn`；
//   ③ `threadPane` 用 `!m.mid_turn` 找「本轮用户输入」→ 插入行被当成提问 → `end` 前移到
//      它之后 → 它之后的所有输出被 `slice` 掉，气泡与后续正文一起消失。
//
// 修法是把判据补成「`mid_turn` 或 `kind === 'input'`」（两个来源谁在场认谁），
// 并把这段逻辑从 JSX 抽到纯函数——内联在 `.jsx` 里时只能靠静态扫描来守，
// 而「判据少写一个条件」这类错误静态扫描挡不住。
//
// 2026-10-19 补第三个来源 `kind='background_task'`：后台任务回注与用户插入走**同一个注入点**
// （`agent::inject_pending_inputs`），因此同样落在轮边界。旧判据不认它 → F5 后切点前移到它
// 之后，而 blocks 从本轮第一个块开始编号 → 切点到它之间那批工具行被渲染两遍。
//
// 反向对照（已实测）：把 `isMidTurnMessage` 里的 `|| m.kind === 'input'` 删掉 →
// 下面「F5 后」那组用例立刻变红；把 `|| m.kind === BACKGROUND_TASK_KIND` 删掉 →
// 「后台任务回注行不得成为切点」那条变红（end 从 1 变成 4）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { historyEndIndex, inferAnchorFromTools, isMidTurnMessage, splitMidTurnMessages } from './turnCut.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 服务端注入的上下文段（`⟦ctx⟧` 开头，`kind='context'`）。
const isCtx = (m) => !!m && typeof m.content === 'string' && m.content.startsWith('⟦ctx⟧')
const ctx = (id) => ({ id, role: 'user', content: '⟦ctx⟧ 可用技能…', kind: 'context' })

t('isMidTurnMessage：mid_turn / kind=input / kind=background_task 三个来源都认', () => {
  // 内存态（乐观插入，还没落库）
  assert.equal(isMidTurnMessage({ role: 'user', mid_turn: true }), true)
  // DB 态（F5 后重建，mid_turn 不在场，只剩落库的 kind）
  assert.equal(isMidTurnMessage({ role: 'user', kind: 'input' }), true)
  // 后台任务回注：注入点与用户插入相同（都在轮边界），必须同等对待
  assert.equal(isMidTurnMessage({ role: 'user', kind: 'background_task' }), true)
  // 普通提问
  assert.equal(isMidTurnMessage({ role: 'user', content: '原始任务' }), false)
  // 目标轮提示词就是**本轮的 user 输入**（它是切点本身），不得归入中途插入
  assert.equal(isMidTurnMessage({ role: 'user', kind: 'goal_round' }), false)
  assert.equal(isMidTurnMessage({ role: 'user', kind: 'context' }), false)
  assert.equal(isMidTurnMessage(null), false)
  assert.equal(isMidTurnMessage(undefined), false)
})

t('【P1】F5 后：后台任务回注行不得成为切点，其前的工具行不得被渲染两遍', () => {
  // 与「插入气泡 F5 后消失」同一形态的第二个来源：正文不同、kind 不同，但注入点相同。
  // 旧判据在这里算出 end=4：id 2/3 既进历史切片、又会被 blocks 从头再渲染一遍 → 工具行重复。
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '第一轮输出' },
    { id: 3, role: 'tool', content: '', tool_name: 'run_background' },
    { id: 4, role: 'user', content: '[后台任务结束] t1\n命令: x\n', kind: 'background_task' },
    { id: 5, role: 'assistant', content: '回注之后的输出' },
  ]
  assert.equal(historyEndIndex(msgs, isCtx), 1, '切点必须停在原始提问之后（旧判据会得到 4）')
  const { live } = splitMidTurnMessages(msgs, 1)
  assert.equal(live.length, 1, '回注行必须归入待定位档（不丢、也不与历史切片重复）')
  assert.equal(live[0].id, 4)
})

t('原始任务与上下文段：切点在本轮提问之后（含紧跟的上下文卡）', () => {
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    ctx(2),
    { id: 3, role: 'assistant', content: '输出' },
  ]
  assert.equal(historyEndIndex(msgs, isCtx), 2, '必须含提问与其后的上下文卡，输出由 blocks 接续')
})

t('【P1】F5 后（DB 重建、无 mid_turn）：插入气泡不得成为切点，其后输出必须留在历史里', () => {
  // 这是用户报的缺陷的**逐字复现**：注意这些行都没有 mid_turn（DB 不存该字段）。
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '第一轮输出' },
    { id: 3, role: 'user', content: '插入的纠偏', kind: 'input' },
    { id: 4, role: 'assistant', content: '插入之后的输出' },
  ]
  const end = historyEndIndex(msgs, isCtx)
  assert.equal(end, 1, '切点必须停在本轮提问之后；把插入行当 lastUser 会得到 3')
  // 关键断言：插入行与其后的输出**都**落在 [0, end) 之外，由 blocks 区接续，
  // 而不是被整段丢掉。旧实现在这里 end=3，会导致 id=4 永远不显示。
  assert.ok(end <= 1, `切点必须是 1，实际 ${end}（=3 时插入行之后的所有输出被 slice 掉）`)
})

t('运行中（有 mid_turn）：插入气泡同样不得成为切点', () => {
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '输出' },
    { id: 'local-1', role: 'user', content: '刚插入', mid_turn: true, pending: true },
  ]
  assert.equal(historyEndIndex(msgs, isCtx), 1)
})

t('负 id 的待生效补入输入不得成为切点（它属于本轮之后）', () => {
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '输出' },
    { id: -7, role: 'user', content: '待生效的纠偏', pending: true, mid_turn: true },
  ]
  assert.equal(historyEndIndex(msgs, isCtx), 1)
})

t('插入行之后又出现真正的新提问：切点必须前移到那条新提问', () => {
  // 这一条防「修过头」：把「跳过插入行」实现成「永远不认 user 行」会让新提问也失去切点。
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '输出' },
    { id: 3, role: 'user', content: '插入的纠偏', kind: 'input' },
    { id: 4, role: 'assistant', content: '纠偏后的输出' },
    { id: 5, role: 'user', content: '用户真的发了一条新任务' },
    { id: 6, role: 'assistant', content: '新任务的输出' },
  ]
  assert.equal(historyEndIndex(msgs, isCtx), 5, '切点必须落在最后那条真提问之后（含它）')
})

t('没有 user 行时退化为全量渲染（宁可多渲染也不能整回合消失）', () => {
  const onlyAssistant = [
    { id: 1, role: 'assistant', content: 'a' },
    { id: 2, role: 'tool', content: 'b' },
  ]
  assert.equal(historyEndIndex(onlyAssistant, isCtx), 2)
  assert.equal(historyEndIndex([], isCtx), 0)
})

t('入参缺失 / 非数组不抛，按空列表处理', () => {
  assert.equal(historyEndIndex(null, isCtx), 0)
  assert.equal(historyEndIndex(undefined, isCtx), 0)
  assert.equal(historyEndIndex('x', isCtx), 0)
  // isContextNotice 缺省时不得抛（它只影响「跳过哪些 user 行」）
  assert.equal(historyEndIndex([{ id: 1, role: 'user', content: 'q' }]), 1)
})

t('接线：threadPane 必须用这份纯函数，不得再内联判据', () => {
  // 防的漂移：修好之后有人把 for 循环抄回去（判据就有了两份，其中一份会过期）。
  // 反向对照：把 threadPane 的 `historyEndIndex(messages` 换回内联 for → 本条红。
  const pane = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(pane, /import \{[^}]*historyEndIndex[^}]*\} from '\.\/turnCut\.js'/, '必须从 turnCut.js 引入判据')
  assert.match(pane, /const end = historyEndIndex\(messages, isInjectedUserMessage\)/, '切点必须走纯函数')
  assert.match(pane, /splitMidTurnMessages\(messages, end\)/, '落位拆分必须走纯函数（否则两处判据会漂移）')
  // 不得再内联 `!m.mid_turn` 这类判据（它是本次缺陷的原始写法）
  assert.doesNotMatch(pane, /!m\.mid_turn/, 'threadPane 不得再内联 mid_turn 判据')
  // 每条插入行的锚点必须**只解一次**并缓存：下面的 `midsAfter(n)` 会对每个 block 位置各过滤
  // 一遍，不缓存就会在每次渲染里重复跑 `inferAnchorFromTools`（内部 `indexOf` 扫整份 messages），
  // 流式期间每帧重渲染 → 长会话卡顿（推断路径只在 F5 / 切会话后无 `insertAnchor` 时才走）。
  // 反向对照：删掉 `anchorCache` 那两行、退回每次现算 → 本条红。
  assert.match(pane, /const anchorCache = new Map\(\)/, '锚点推断必须按每条消息缓存一次')
})

t('【P1】splitMidTurnMessages：历史区间内的插入行不得被扔到末尾', () => {
  // 用户报的缺陷的**第二半**（实测踩到）：气泡不再消失之后，5 条插入气泡全挤在对话末尾。
  // 根因是旧实现把所有 mid_turn 一律按 insertAnchor 定位，而 F5 后锚点为空 → 全进 midsTail。
  // 正确分工：落在历史区间内的交给 `decorated.slice`（DB 顺序 = 真实时间线）。
  const msgs = [
    { id: 1, role: 'user', content: '原始任务' },
    { id: 2, role: 'assistant', content: '输出' },
    { id: 3, role: 'user', content: '插入的纠偏', kind: 'input' },   // idx 2，落在历史内
    { id: 4, role: 'assistant', content: '之后的输出' },
  ]
  const end = historyEndIndex(msgs, isCtx)   // = 1
  const { inHistory, live } = splitMidTurnMessages(msgs, end)
  // idx 2 >= end(1)，属于实时区间 → 进入 live（本轮实时视图里按锚点定位）
  assert.equal(live.length, 1, 'idx >= end 的插入行属于实时视图')
  assert.equal(inHistory.length, 0)

  // 换一个切点，让它落在历史区间内：此时**必须**交给历史切片，不得再进 live
  const r2 = splitMidTurnMessages(msgs, 3)
  assert.equal(r2.inHistory.length, 1, 'idx < end 的插入行必须交给历史切片（否则会被重复或挪位）')
  assert.equal(r2.live.length, 0, '历史区间内的插入行不得再进实时视图（会渲染两遍）')
  assert.equal(r2.inHistory[0].id, 3)
})

t('splitMidTurnMessages：无 mid_turn 但有 kind=input 的行同样参与拆分', () => {
  const msgs = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'user', content: '插入', kind: 'input', insertAnchor: 3 },  // 内存态：有锚点
    { id: 3, role: 'user', content: '插入2', kind: 'input' },                  // F5 态：无锚点
  ]
  const { inHistory, live } = splitMidTurnMessages(msgs, 1)
  assert.equal(inHistory.length, 0)
  assert.equal(live.length, 2, '两条都要进实时视图（无锚点那条由 midsTail 兜底）')
  // 普通用户消息不参与
  const r2 = splitMidTurnMessages([{ id: 1, role: 'user', content: 'q' }], 0)
  assert.equal(r2.inHistory.length + r2.live.length, 0)
})

t('splitMidTurnMessages：后台任务回注行同样参与拆分', () => {
  const msgs = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'user', content: '[后台任务结束] t1\n', kind: 'background_task' },
  ]
  const { live } = splitMidTurnMessages(msgs, 1)
  assert.equal(live.length, 1, '回注行必须被定位，而不是既不进历史也不进 live（那等于消失）')
  assert.equal(live[0].id, 2)
})

t('splitMidTurnMessages：入参缺失 / 非法 end 不抛', () => {
  assert.deepEqual(splitMidTurnMessages(null, 0), { inHistory: [], live: [] })
  assert.deepEqual(splitMidTurnMessages([], 0), { inHistory: [], live: [] })
  const msgs = [{ id: 1, role: 'user', content: 'x', kind: 'input' }]
  // end 非有限数 → 视为「全部都是历史」
  assert.equal(splitMidTurnMessages(msgs, undefined).inHistory.length, 1)
  assert.equal(splitMidTurnMessages(msgs, NaN).inHistory.length, 1)
})

t('【P1】inferAnchorFromTools：无锚点时按工具序号映射回真实位置（不得堆到末尾）', () => {
  // 用户报的缺陷的第二半：气泡不再消失之后，5 条插入气泡全挤在对话末尾。
  // `insertAnchor` 只活在内存里，F5 后一条都没有 → 全进 midsTail。
  // 修法：按「该插入行之前执行过几个工具」映射到 blocks 的同序号工具块之后。
  const messages = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'assistant', content: 'a' },
    { id: 3, role: 'tool', content: '' },          // 第 1 个工具
    { id: 4, role: 'assistant', content: 'a2' },
    { id: 5, role: 'tool', content: '' },          // 第 2 个工具
    { id: 6, role: 'user', content: '插入', kind: 'input' },  // 之前有 2 个工具
    { id: 7, role: 'assistant', content: 'a3' },
    { id: 8, role: 'tool', content: '' },          // 第 3 个工具
  ]
  const blocks = [
    { id: 'b0', type: 'reasoning' },
    { id: 'b1', type: 'tool' },     // 第 1 个工具块
    { id: 'b2', type: 'text' },
    { id: 'b3', type: 'tool' },     // 第 2 个工具块 ← 应插在它之后（下标 4）
    { id: 'b4', type: 'tool' },     // 第 3 个工具块
  ]
  const anchor = inferAnchorFromTools(messages, messages[5], blocks)
  assert.equal(anchor, 4, '应钉在第 2 个工具块之后（下标 4），而不是扔到末尾')
  assert.notEqual(anchor, blocks.length, '不得退化成「末尾兜底」——那正是本缺陷的形态')
})

t('inferAnchorFromTools：插入行位于更早的位置时锚点更靠前', () => {
  const messages = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'tool', content: '' },          // 第 1 个工具
    { id: 3, role: 'user', content: '插入', kind: 'input' },  // 之前只有 1 个工具
    { id: 4, role: 'tool', content: '' },
  ]
  const blocks = [{ id: 'b0', type: 'tool' }, { id: 'b1', type: 'tool' }]
  assert.equal(inferAnchorFromTools(messages, messages[2], blocks), 1, '应钉在第 1 个工具块之后')
})

t('inferAnchorFromTools：后台任务回注行同样能按工具序号定位', () => {
  const messages = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'tool', content: '' },
    { id: 3, role: 'user', content: '[后台任务结束] t1\n', kind: 'background_task' },
    { id: 4, role: 'tool', content: '' },
  ]
  const blocks = [{ id: 'b0', type: 'tool' }, { id: 'b1', type: 'tool' }]
  assert.equal(inferAnchorFromTools(messages, messages[2], blocks), 1, '钉在第 1 个工具块之后')
})

t('【P1】inferAnchorFromTools：只数本轮的工具行（多轮会话里不得固定到会话底部）', () => {
  // 用户报的缺陷（2026-10-20）：「任务执行中插入」气泡与「任务结束卡片」**固定在会话底部**。
  // 根因是两侧统计范围不一致：`blocks` 只含本轮块，旧实现却从 `messages[0]` 数工具行，
  // 于是前几轮的工具行全被算进来，N 远大于本轮工具块数 → 落到「工具块比 DB 少」兜底 → 一律末尾。
  // 实测（会话 3eb4…，运行中 F5）：全表 336 个工具行 vs 本轮 6 个，本轮共 32 个工具块。
  const messages = [
    // ---- 前几轮：5 个工具行，全都不属于本轮 ----
    { id: 1, role: 'user', content: '上一轮提问' },
    { id: 2, role: 'tool', content: '' },
    { id: 3, role: 'tool', content: '' },
    { id: 4, role: 'tool', content: '' },
    { id: 5, role: 'tool', content: '' },
    { id: 6, role: 'tool', content: '' },
    { id: 7, role: 'assistant', content: '上一轮结论' },
    // ---- 本轮（turnStart = 7）----
    { id: 8, role: 'user', content: '本轮提问' },
    { id: 9, role: 'tool', content: '' },          // 本轮第 1 个工具
    { id: 10, role: 'tool', content: '' },         // 本轮第 2 个工具
    { id: 11, role: 'user', content: '插入', kind: 'input' },  // 之前本轮只有 2 个工具
    { id: 12, role: 'tool', content: '' },
  ]
  const blocks = [
    { id: 'b0', type: 'text' },
    { id: 'b1', type: 'tool' },   // 本轮第 1 个
    { id: 'b2', type: 'tool' },   // 本轮第 2 个 ← 应插在它之后（下标 3）
    { id: 'b3', type: 'tool' },   // 本轮第 3 个
  ]
  // 旧口径（不传 turnStart）会数到 7 个工具行 → 超过本轮 3 个工具块 → 退末尾
  assert.equal(inferAnchorFromTools(messages, messages[10], blocks), blocks.length,
    '反向对照：不传 turnStart 时应落到末尾兜底（这就是用户报的症状）')
  // 新口径：只数本轮 → 2 → 钉在第 2 个工具块之后
  const anchor = inferAnchorFromTools(messages, messages[10], blocks, 7)
  assert.equal(anchor, 3, '必须钉在本轮第 2 个工具块之后（下标 3），而不是会话底部')
  assert.notEqual(anchor, blocks.length, '不得退化成末尾兜底')
})

t('【P1】inferAnchorFromTools：后台任务结束卡同样按本轮工具序号落位', () => {
  // 与上一条同源：后台任务回注走同一个注入点、同一条推断路径。
  const messages = [
    { id: 1, role: 'user', content: '上一轮' },
    { id: 2, role: 'tool', content: '' },
    { id: 3, role: 'tool', content: '' },
    { id: 4, role: 'tool', content: '' },
    { id: 5, role: 'user', content: '本轮提问' },
    { id: 6, role: 'tool', content: '' },   // 本轮第 1 个
    { id: 7, role: 'user', content: '[后台任务结束] t1\n', kind: 'background_task' },
    { id: 8, role: 'tool', content: '' },
  ]
  const blocks = [{ id: 'b0', type: 'tool' }, { id: 'b1', type: 'tool' }]
  assert.equal(inferAnchorFromTools(messages, messages[6], blocks, 4), 1, '钉在本轮第 1 个工具块之后')
})

t('inferAnchorFromTools：本轮内没有工具（或插入行在本轮起点之前）→ 如实返回 null', () => {
  // 宁可退末尾兜底，也不假装知道位置
  const messages = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'tool', content: '' },                 // 上一轮的工具
    { id: 3, role: 'user', content: '插入', kind: 'input' },
  ]
  const blocks = [{ id: 'b0', type: 'tool' }]
  assert.equal(inferAnchorFromTools(messages, messages[2], blocks, 2), null, '本轮还没有工具 → 无法推断')
})

t('【P1】接线：threadPane 必须把本轮起点传给 inferAnchorFromTools', () => {
  // 判据住在纯模块里、调用点在 threadPane.jsx：**漏传第四个实参时判据永不生效而单测照旧全绿**
  // （本仓反复出现的静默失效形态，`needsAuthoritativeReload` 的第三个实参踩过同一条）。
  const pane = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(
    pane,
    /inferAnchorFromTools\(messages, m, blocks, end\)/,
    '必须传本轮起点 end，否则推断会混入前几轮的工具行、一律退到会话末尾',
  )
})

t('inferAnchorFromTools：无法推断时返回 null（调用方才退末尾兜底）', () => {
  // 插入行之前没有任何工具 → 推不出位置，如实返回 null 而不是假装知道
  const messages = [
    { id: 1, role: 'user', content: 'q' },
    { id: 2, role: 'user', content: '插入', kind: 'input' },
  ]
  assert.equal(inferAnchorFromTools(messages, messages[1], [{ id: 'b0', type: 'tool' }]), null)
  // 没有 blocks
  assert.equal(inferAnchorFromTools(messages, messages[1], []), null)
  // 消息不在列表里
  assert.equal(inferAnchorFromTools(messages, { id: 99, role: 'user' }, [{ id: 'b0', type: 'tool' }]), null)
  // 入参缺失不抛
  assert.equal(inferAnchorFromTools(null, null, null), null)
  // 工具块比 DB 少（block 裁窗）：放末尾，至少不丢内容
  const many = [
    { id: 1, role: 'tool', content: '' },
    { id: 2, role: 'tool', content: '' },
    { id: 3, role: 'tool', content: '' },
    { id: 4, role: 'user', content: '插入', kind: 'input' },
  ]
  const fewBlocks = [{ id: 'b0', type: 'tool' }]
  assert.equal(inferAnchorFromTools(many, many[3], fewBlocks), fewBlocks.length, '工具块不足时退到末尾（不丢）')
})

t('testRunner：本文件必须登记进 npm test 链', () => {
  // 新增测试文件时若忘记登记，门禁不会报红——它只是永远不跑（本仓反复出现过的假绿形态）。
  const pkg = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
  assert.ok(pkg.scripts.test.includes('src/turnCut.test.mjs'), 'turnCut.test.mjs 必须登记进 npm test')
})

await runCases(cases)
