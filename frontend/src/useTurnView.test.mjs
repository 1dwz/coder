// 回合视图（busy / 阶段 / 重试 / 只读）的归属判据。
//
// 这一组用例守的是**结构**而不是文案：所有「跨会话显示」的缺陷都是同一形态——
// 上一个会话的读数被画到当前会话上。2026-10-19 用户报的「重试显示跨会话了」
// 就是其中一例（`runRetry` 只有一个全局槽位，切换会话时没有对应的复位行）。
//
// 判据只有两条，都钉在这里：
//   ① 写必须带 sessionId，归属不符的写被丢弃；
//   ② 读一律经 `viewFor`，不归属当前会话就是空视图。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import {
  EMPTY_TURN_VIEW, belongsToSession, viewFor, reduceTurnView,
} from './useTurnView.js'
import { runCases } from './testRunner.mjs'
import { stripNoise } from '../scripts/stripNoise.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('空视图：不归属任何会话、没在跑、无阶段无重试', () => {
  assert.equal(EMPTY_TURN_VIEW.sessionId, null)
  assert.equal(EMPTY_TURN_VIEW.busy, false)
  assert.equal(EMPTY_TURN_VIEW.phase, null)
  assert.equal(EMPTY_TURN_VIEW.retry, null)
  assert.equal(EMPTY_TURN_VIEW.plan, false)
  // 冻结：就地改写会当场抛错，而不是静默污染所有渲染
  assert.throws(() => { EMPTY_TURN_VIEW.busy = true }, '空视图必须冻结')
})

t('归属判据：currentId 为空一律 false（不许 null === null 蒙对）', () => {
  assert.equal(belongsToSession({ sessionId: 'a' }, 'a'), true)
  assert.equal(belongsToSession({ sessionId: 'a' }, 'b'), false)
  assert.equal(belongsToSession({ sessionId: 'a' }, null), false)
  assert.equal(belongsToSession(EMPTY_TURN_VIEW, null), false)
  assert.equal(belongsToSession(null, 'a'), false)
})

t('viewFor：不归属当前会话就返回空视图（渲染处唯一入口）', () => {
  const v = { sessionId: 'a', busy: true, phase: 'retrying', retry: { attempt: 6 }, plan: true }
  assert.equal(viewFor(v, 'a'), v, '归属相符时原样返回（同引用，不制造新对象）')
  const other = viewFor(v, 'b')
  assert.equal(other, EMPTY_TURN_VIEW, '别的会话 → 空视图')
  assert.equal(other.busy, false)
  assert.equal(other.phase, null)
  assert.equal(other.retry, null, '重试读数不得跨会话')
  assert.equal(other.plan, false)
})

t('begin：一次写入归属与读数，未给的走空视图默认值（无残留）', () => {
  // 上一回合是 plan + retrying，下一次 begin 没带这些字段 → 必须回到默认值
  let v = reduceTurnView(EMPTY_TURN_VIEW, { type: 'begin', sessionId: 'a', phase: 'retrying', plan: true })
  assert.equal(v.sessionId, 'a')
  assert.equal(v.busy, true, 'begin 默认就是「在跑」')
  assert.equal(v.phase, 'retrying')
  assert.equal(v.plan, true)

  v = reduceTurnView(v, { type: 'begin', sessionId: 'b' })
  assert.equal(v.sessionId, 'b')
  assert.equal(v.phase, null, '新回合不得继承上一回合的阶段')
  assert.equal(v.plan, false, '只读标记不得漏进新回合')
  assert.equal(v.retry, null, '重试读数不得漏进新回合')

  // 无 sessionId 的 begin 是无效写（不许把归属写成 null）
  assert.equal(reduceTurnView(v, { type: 'begin' }), v)
})

t('patch：归属不符的写被丢弃（这就是「跨会话」的结构性防线）', () => {
  const v = reduceTurnView(EMPTY_TURN_VIEW, { type: 'begin', sessionId: 'a', phase: 'thinking' })
  // 属于当前会话 → 生效
  const p1 = reduceTurnView(v, { type: 'patch', sessionId: 'a', patch: { phase: 'retrying' } })
  assert.equal(p1.phase, 'retrying')
  assert.equal(v.phase, 'thinking', '不可就地改写原视图')
  // 属于**别的**会话（例如上一个回合的迟到事件） → 原对象、零变化
  const p2 = reduceTurnView(v, { type: 'patch', sessionId: 'b', patch: { phase: 'retrying', retry: { x: 1 } } })
  assert.equal(p2, v, '归属不符必须返回同一引用（React 不重渲染，也不污染）')
  assert.equal(p2.phase, 'thinking')
  assert.equal(p2.retry, null)
  // 缺 sessionId 的写同样丢弃（不是「写到当前会话」）
  assert.equal(reduceTurnView(v, { type: 'patch', patch: { phase: 'tool' } }), v)
})

t('clear 无条件清空；clearIf 只清自己那条（回合收尾）', () => {
  const v = reduceTurnView(EMPTY_TURN_VIEW, { type: 'begin', sessionId: 'a', phase: 'tool' })
  assert.equal(reduceTurnView(v, { type: 'clear' }), EMPTY_TURN_VIEW)
  // clearIf 命中：清空
  assert.equal(reduceTurnView(v, { type: 'clearIf', sessionId: 'a' }), EMPTY_TURN_VIEW)
  // clearIf 不命中：保留（期间已 begin 了别的回合，其读数不得被抹掉）
  assert.equal(reduceTurnView(v, { type: 'clearIf', sessionId: 'b' }), v)
})

t('未知动作不改状态（防手滑的新 action 静默清空视图）', () => {
  const v = reduceTurnView(EMPTY_TURN_VIEW, { type: 'begin', sessionId: 'a', phase: 'tool' })
  assert.equal(reduceTurnView(v, { type: 'oops' }), v)
  assert.equal(reduceTurnView(v, null), v)
})

t('ref 必须在 dispatch 里前移，且不得在渲染期回写（SSE 首事件的归属判据）', () => {
  // 这一条守的是 hook 的**副作用时序**，`reduceTurnView` 的纯逻辑测不到：
  // SSE 回调在 `begin` 之后、下一帧渲染之前就可能到达，它读的是 `ref.current`。
  //
  // ① 若 `ref` 只在渲染期同步（`ref.current = view` 那种写法），中间任何一次
  //    「用旧 view 的重渲染」都会把它拖回上一个会话 → 首个事件把阶段/读数写进
  //    错误的会话（正是本模块要根除的形态）。
  // ② 若 `dispatch` 不先判「无变化」，归属不符的写也会触发一次渲染（白跑）。
  //
  // 判据扫**剥掉注释与字符串后**的代码（`stripNoise`）：解释性注释里就写着那条
  // 反面写法（`ref.current = view`），直接扫原文会把「讲清为什么不行」判成「就是不行」
  // ——这是本仓反复出现的「扫代码还是扫原文」混淆。
  const src = readFileSync(new URL('./useTurnView.js', import.meta.url), 'utf8')
  const code = stripNoise(src)
  assert.match(code, /ref\.current = next/, 'ref 必须在 dispatch 内前移（不是渲染期同步）')
  assert.match(
    code,
    /if \(next === ref\.current\) return/,
    '无变化的写必须早退（归属不符的写不得触发渲染）',
  )
  assert.ok(
    !/ref\.current = view\b/.test(code),
    '不得在渲染期把 ref 回写成 view：那会把乐观前移拖回去，首个 SSE 事件就会写错会话',
  )
  // 写通道必须**只有** dispatch 一处：任何绕过它直接 setView 的写法都绕过归属判据。
  const setViews = (code.match(/setView\(/g) || []).length
  assert.equal(setViews, 1, `setView 只允许出现在 dispatch 内（实为 ${setViews} 处）`)
})

await runCases(cases)
