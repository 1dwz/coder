// streamFinalize.js 的单测（纯逻辑，无需浏览器/React）。
//
// 回归背景（真实缺陷，已实测复现）：任务结束后输出展示不全，F5 刷新才完整。
// 成因：终态收尾依赖可变指针 turnRef.current.assistantId，指针失效时 findIndex 返回 -1，
// 写入被静默丢弃，气泡停在打字机最后一次 tick 的部分文本上。实测同一会话
// DB=3413 字符 / DOM=1629 字符（全部 delta 已到达，done 也带完整文本）。
// 本文件钉住「退化为末条 assistant 气泡」与「权威全文优先」两条不变量。

import assert from 'node:assert/strict'
import {
  findAssistantTargetIndex,
  finalizeAssistantContent,
  applyFinalize,
  appendAssistantNotice,
  withFailureNotice,
  needsAuthoritativeReload,
} from './streamFinalize.js'

let passed = 0
function ok(name, fn) {
  fn()
  passed++
  console.log(`  ✓ ${name}`)
}

const A = 'a-1-init'
const msgs = [
  { id: 'u1', role: 'user', content: '问题' },
  { id: A, role: 'assistant', content: '前半', streaming: true },
]

console.log('findAssistantTargetIndex')

ok('指针有效 → 命中该气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, A), 1)
})

// 核心回归：指针失效（null / 已不存在 / 指向旧气泡）时不得返回 -1
ok('assistantId 为 null → 退化为末条 assistant 气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, null), 1)
})
ok('assistantId 已不在列表中 → 退化为末条 assistant 气泡', () => {
  assert.equal(findAssistantTargetIndex(msgs, 'a-gone'), 1)
})
ok('多条 assistant 时取最后一条（不看较早那条）', () => {
  const many = [
    { id: 'a1', role: 'assistant', content: '旧' },
    { id: 't1', role: 'tool' },
    { id: 'a2', role: 'assistant', content: '新', streaming: true },
  ]
  assert.equal(findAssistantTargetIndex(many, null), 2)
})
ok('无 assistant 气泡 → -1', () => {
  assert.equal(findAssistantTargetIndex([{ id: 'u', role: 'user' }], null), -1)
})
ok('空数组 / 非法输入 → -1', () => {
  assert.equal(findAssistantTargetIndex([], A), -1)
  assert.equal(findAssistantTargetIndex(null, A), -1)
  assert.equal(findAssistantTargetIndex(undefined, A), -1)
})

console.log('finalizeAssistantContent')

ok('有权威全文 → 直接采用（丢弃打字机进度）', () => {
  assert.equal(finalizeAssistantContent('一半', '剩下的', '完整全文'), '完整全文')
})

// 核心回归：权威全文比已渲染内容短或长都必须采用它，不得按长度取舍
ok('权威全文与已渲染内容不同长度 → 仍采用权威全文', () => {
  assert.equal(finalizeAssistantContent('很长的一段已渲染内容', '', '短'), '短')
})

ok('无权威全文 → 已渲染 + 队列剩余（不丢字）', () => {
  assert.equal(finalizeAssistantContent('一半', '剩下的', null), '一半剩下的')
  assert.equal(finalizeAssistantContent('一半', '剩下的', undefined), '一半剩下的')
  assert.equal(finalizeAssistantContent('一半', '剩下的', ''), '一半剩下的')
})
ok('无权威全文且队列为空 → 保持已渲染内容', () => {
  assert.equal(finalizeAssistantContent('一半', '', null), '一半')
})
ok('全部为空 → 空串（不是 undefined）', () => {
  assert.equal(finalizeAssistantContent('', '', null), '')
})

console.log('applyFinalize')

ok('目标气泡写入终态内容并清 streaming', () => {
  const out = applyFinalize(msgs, 1, '完整全文')
  assert.equal(out[1].content, '完整全文')
  assert.equal(out[1].streaming, false)
})

// 核心回归：指针失效（index 由兜底逻辑给出）时也必须写入，不能只在 index === assistantId 时写
ok('经兜底得到的 index 同样写入（不依赖指针命中）', () => {
  const idx = findAssistantTargetIndex(msgs, null)
  const out = applyFinalize(msgs, idx, '完整全文')
  assert.equal(out[1].content, '完整全文')
})

ok('全部消息清掉 streaming / running / mid_turn', () => {
  const out = applyFinalize(
    [
      { id: 'a', role: 'assistant', content: 'x', streaming: true, mid_turn: true },
      { id: 't', role: 'tool', running: true, mid_turn: true },
      { id: 'u', role: 'user', mid_turn: true },
    ],
    0,
    'y',
  )
  assert.equal(out[0].streaming, false)
  assert.equal(out[0].mid_turn, false)
  assert.equal(out[1].running, false)
  assert.equal(out[1].mid_turn, false)
  assert.equal(out[2].mid_turn, false)
})

ok('index 为 -1 → 只清标记不写内容（不误写别的消息）', () => {
  const out = applyFinalize(msgs, -1, '完整全文')
  assert.equal(out[1].content, '前半')
  assert.equal(out[1].streaming, false)
})

// 回归：终态后「等待生效」必须归一为「已插入」。
// 逐字依据：`db::finish_run` 的终态事务会把未注入的 `run_inputs` 补写成
// `messages(kind='input')` 行再删副本 —— 回合结束后库里它已经是一条真实消息。
// 不清 `pending` 就会「实时说『等待生效』、F5 后说『已插入』」，同一条消息两种说法。
ok('终态后 pending 归一为 inserted（否则与 F5 后的说法不一致）', () => {
  const out = applyFinalize(
    [
      { id: 'p1', role: 'user', content: '纠偏', kind: 'input', pending: true, mid_turn: true },
      { id: 'p2', role: 'user', content: '本地乐观', pending: true },
      { id: 'n1', role: 'user', content: '普通提问' },
    ],
    -1,
    undefined,
  )
  assert.equal(out[0].pending, false, 'pending 必须清掉')
  assert.equal(out[0].inserted, true, '它已是 DB 里的真实消息 → 显示为「已插入」')
  assert.equal(out[1].inserted, true, '本地乐观气泡同样归一（终态后它也已落库）')
  assert.equal(out[2].inserted, undefined, '普通提问不得被标成插入消息')
})

// 回归（2026-10-19）：后台任务回注**没有**「已插入」这一档语义。
// 它不是用户插话，给它打 `inserted` 就是谎报「用户中途插了一句话」；
// 而渲染侧现在按 `kind` 分流成卡片，不看 inserted —— 打了反而会在解析退化时走进气泡分支。
ok('终态归一不得把后台任务回注标成 inserted（它不是用户插话）', () => {
  const out = applyFinalize(
    [
      { id: 'b1', role: 'user', content: '[后台任务结束] t1\n', kind: 'background_task', pending: true, mid_turn: true },
      { id: 'b2', role: 'user', content: '纠偏', kind: 'input', pending: true, mid_turn: true },
    ],
    -1,
    undefined,
  )
  assert.equal(out[0].pending, false, 'pending 仍要清掉（终态后它已是真实消息）')
  assert.ok(!out[0].inserted, '后台任务回注不得被归一成「已插入」（那是用户插话的说法）')
  assert.equal(out[1].inserted, true, '用户插话那一档的归一行为必须保持不变')
})

ok('finalContent 为空串 → 不覆盖已有内容', () => {
  const out = applyFinalize(msgs, 1, '')
  assert.equal(out[1].content, '前半')
})

ok('不修改入参（纯函数）', () => {
  const src = [{ id: A, role: 'assistant', content: '前半', streaming: true }]
  const out = applyFinalize(src, 0, '完整')
  assert.equal(src[0].content, '前半')
  assert.equal(src[0].streaming, true)
  assert.notEqual(out, src)
})

console.log('appendAssistantNotice')

ok('指针有效 → 追加到该气泡', () => {
  const out = appendAssistantNotice(msgs, A, '[错误：上游 400]')
  assert.equal(out[1].content, '前半\n\n[错误：上游 400]')
})

// 核心回归（本次实测缺陷）：终态提示的 updater 在 turnRef 被清空之后才执行，
// 裸 findIndex 会返回 -1 并静默丢弃提示；界面表现就是「发出去完全没有响应」。
ok('指针已失效（null）→ 仍追加到末条 assistant 气泡，不丢提示', () => {
  const out = appendAssistantNotice(msgs, null, '[错误：上游 400]')
  assert.equal(out[1].content, '前半\n\n[错误：上游 400]')
})
ok('空气泡 → 内容就是提示本身（不产生多余前缀）', () => {
  const empty = [
    { id: 'u1', role: 'user', content: 'hi' },
    { id: A, role: 'assistant', content: '', streaming: true },
  ]
  assert.equal(appendAssistantNotice(empty, A, '[错误：x]')[1].content, '\n\n[错误：x]')
})
ok('列表里没有任何 assistant 气泡 → 原样返回', () => {
  const onlyUser = [{ id: 'u1', role: 'user', content: 'hi' }]
  const out = appendAssistantNotice(onlyUser, null, '[错误：x]')
  assert.equal(out, onlyUser)
})
ok('notice 为空 / 非法入参 → 原样返回', () => {
  assert.equal(appendAssistantNotice(msgs, A, ''), msgs)
  assert.equal(appendAssistantNotice(null, A, '[错误：x]'), null)
})

// 核心回归（部署后真浏览器实测发现）：终态错误在事件日志里有两份（中途提示 + 终态摘要），
// 且重订阅固定 since=0 重放整段日志，不去重就会把同一句话叠两遗。
ok('同一条提示重复到达 → 只追加一次（幂等）', () => {
  const once = appendAssistantNotice(msgs, A, '[错误：上游 400]')
  const twice = appendAssistantNotice(once, A, '[错误：上游 400]')
  assert.equal(twice[1].content, '前半\n\n[错误：上游 400]')
  assert.equal(twice, once)
})
ok('不同的提示仍会各自追加上去（幂等不得误吞新信息）', () => {
  const a = appendAssistantNotice(msgs, A, '[错误：上游 400]')
  const b = appendAssistantNotice(a, A, '[已取消]')
  assert.equal(b[1].content, '前半\n\n[错误：上游 400]\n\n[已取消]')
})
ok('不修改入参（纯函数）', () => {
  const src = [{ id: A, role: 'assistant', content: '前半', streaming: true }]
  const out = appendAssistantNotice(src, A, '[错误：x]')
  assert.equal(src[0].content, '前半')
  assert.equal(out[0].content, '前半\n\n[错误：x]')
  assert.notEqual(out, src)
})

console.log('withFailureNotice')

const RUN = { id: 'run-1', status: 'error', error: 'LLM 调用失败: 上游返回错误: 400 model not found' }

ok('error → 末尾补一条 assistant 失败提示（自带稳定 id）', () => {
  const out = withFailureNotice(msgs, RUN)
  assert.equal(out.length, msgs.length + 1)
  const last = out[out.length - 1]
  assert.equal(last.role, 'assistant')
  assert.equal(last.id, 'err-run-1')
  assert.match(last.content, /上游返回错误/)
})
ok('error 但无 error 文案 → 回落通用文案（不显示 undefined）', () => {
  const out = withFailureNotice(msgs, { id: 'run-2', status: 'error' })
  assert.equal(out[out.length - 1].content, '[错误：任务已失败]')
})
ok('非 error（done / running / cancelled / 缺 run）→ 原样返回', () => {
  assert.equal(withFailureNotice(msgs, { id: 'r', status: 'done' }), msgs)
  assert.equal(withFailureNotice(msgs, { id: 'r', status: 'cancelled' }), msgs)
  assert.equal(withFailureNotice(msgs, { id: 'r', status: 'running' }), msgs)
  assert.equal(withFailureNotice(msgs, undefined), msgs)
})
ok('不修改入参（纯函数）', () => {
  const src = [{ id: 'u1', role: 'user', content: 'hi' }]
  const out = withFailureNotice(src, RUN)
  assert.equal(src.length, 1)
  assert.notEqual(out, src)
})

console.log('needsAuthoritativeReload')

// 守的是「跑到一半断流、重连时 run 已终态」这条路径：此时终态帧是 outcome 摘要，
// **不带 text**（实测 {"message":"","outcome":true,"status":"done",...}），
// 不回拉的话最终答复永不显示 —— 用户看到的就是「叙述停在一半、像没做完」，
// 必须手动 F5 才看得到答案。
ok('done 但没拿到权威全文 → 必须回拉（本组即线上「像没做完」缺陷的回归）', () => {
  assert.equal(needsAuthoritativeReload('done', null), true, 'done + 无 text ⇒ 答案只在 DB')
  assert.equal(needsAuthoritativeReload('done', undefined), true)
  assert.equal(needsAuthoritativeReload('done', ''), true, '空串等同没拿到')
})
ok('done 且已拿到权威全文 → 不回拉（避免每次收尾都多一次请求）', () => {
  assert.equal(needsAuthoritativeReload('done', '收到了。'), false)
})
ok('非 done 终态一律不回拉：error/cancelled/interrupted 各有自己的提示路径', () => {
  assert.equal(needsAuthoritativeReload('error', null), false)
  assert.equal(needsAuthoritativeReload('cancelled', null), false)
  assert.equal(needsAuthoritativeReload('interrupted', null), false)
  assert.equal(needsAuthoritativeReload(undefined, null), false)
})

// 用户报的真缺陷（2026-10-15）：「会话中插入信息的气泡位置不对 —— 多个要么移到最前面
// 要么全部移到最后面（点击停止按钮）」。
//
// 根因：插入气泡在实时视图里靠 `insertAnchor` 钉位，而本端乐观气泡是**追加到 messages
// 末尾**的；一旦 busy 变 false（点停止 / 任务结束）渲染就退出 blocks 分支、改按**数组顺序**
// 渲染 → 它于是“全跑到最后面”。修复不能只靠重算前端位置：**DB 才是权威基准**
// （插入行在库里落在「上一轮输出之后」），所以只要本轮插过东西就回拉一次。
ok('本轮插过东西 → 无论终态是什么都必须回拉（点停止后位置不对的回归）', () => {
  for (const st of ['done', 'cancelled', 'error', 'interrupted']) {
    assert.equal(needsAuthoritativeReload(st, null, true), true,
      `${st} + 有中途插入 ⇒ 必须回拉（本地气泡在数组末尾，不回拉就与 F5 后不一致）`)
  }
  // 已拿到权威全文也仍要回拉：位置问题与正文无关
  assert.equal(needsAuthoritativeReload('done', '收到了。', true), true,
    '有插入时即便拿到全文也要回拉：要的是**顺序**不是正文')
})
ok('没插入时不改变既有判据（不多发请求）', () => {
  assert.equal(needsAuthoritativeReload('done', '收到了。', false), false)
  assert.equal(needsAuthoritativeReload('cancelled', null, false), false)
  assert.equal(needsAuthoritativeReload('error', null, false), false)
  // 默认参数与显式 false 等价（既有调用点不传第三参）
  assert.equal(needsAuthoritativeReload('done', null), needsAuthoritativeReload('done', null, false))
})

console.log(`\n全部通过：${passed} 项`)
