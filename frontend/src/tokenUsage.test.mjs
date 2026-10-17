// tokenUsage.js 的单测：空值 / API 映射 / usage 累加 / 汇总。
//   node frontend/src/tokenUsage.test.mjs
//
// 这些函数原先是 App.jsx 组件内的三份副本（useState 初值、emptyTokens()、
// tokensFromApi() 的 subagent 兜底），外加 usage 事件里的逐字段累加与顶栏汇总。
// 抽出来后它们第一次可以被直接断言——分量与合并口径都在这里钉住。
//
// 注：`emptySubagent` 刻意**不导出**（外部没有单独构造子段的场景），
// 因此下面的断言一律通过 `emptyTokens().subagent` 取到空子段——
// 这同时也在守「空面板的子段结构必须完整」这件事。
import assert from 'node:assert/strict'

import {
  emptyTokens, tokensFromApi, addUsage, tokenTotals, tokenPanelVisible,
} from './tokenUsage.js'
import { cacheHitRate } from './format.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

const EMPTY_SUB = {
  prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0,
}

t('emptyTokens：结构含 subagent 子段，且两次调用互不共享引用', () => {
  const a = emptyTokens()
  assert.deepEqual(Object.keys(a).sort(), [
    'cache_read_tokens', 'cache_write_tokens', 'completion_tokens',
    'current_prompt_tokens', 'prompt_tokens_billed', 'subagent',
  ])
  assert.deepEqual(a.subagent, EMPTY_SUB)
  // 必须是新对象：共享同一个 subagent 会让「复位一个会话」把别处的也清零
  const b = emptyTokens()
  assert.notEqual(a, b)
  assert.notEqual(a.subagent, b.subagent)
})

t('tokensFromApi：缺字段回落 0，缺 subagent 用空子段兜底', () => {
  const v = tokensFromApi({ prompt_tokens_billed: 120, completion_tokens: 30 })
  assert.equal(v.prompt_tokens_billed, 120)
  assert.equal(v.completion_tokens, 30)
  assert.equal(v.current_prompt_tokens, 0)
  assert.deepEqual(v.subagent, EMPTY_SUB)
  // null / undefined / 空对象都不抛（老版本后端少给字段时面板不能变 NaN）
  for (const bad of [null, undefined, {}]) {
    const r = tokensFromApi(bad)
    assert.equal(r.prompt_tokens_billed, 0, `输入 ${JSON.stringify(bad)}`)
    assert.deepEqual(r.subagent, EMPTY_SUB)
  }
})

t('addUsage：累计量相加，current_prompt_tokens 取新值而不是相加', () => {
  const base = tokensFromApi({ prompt_tokens_billed: 100, completion_tokens: 10, current_prompt_tokens: 500 })
  const next = addUsage(base, {
    prompt_tokens_billed: 20, completion_tokens: 5,
    current_prompt_tokens: 800, cache_read_tokens: 7, cache_write_tokens: 3,
  })
  assert.equal(next.prompt_tokens_billed, 120, '输入是累计量')
  assert.equal(next.completion_tokens, 15, '输出是累计量')
  assert.equal(next.cache_read_tokens, 7)
  assert.equal(next.cache_write_tokens, 3)
  // 当前上下文占用是瞬时读数：800 而不是 500+800
  assert.equal(next.current_prompt_tokens, 800, '上下文占用不得累加（那会越用越大）')
  // 不可变：原对象不被改动
  assert.equal(base.prompt_tokens_billed, 100)
})

t('addUsage：旧字段名 prompt_tokens 作为 current_prompt_tokens 的别名', () => {
  const r = addUsage(emptyTokens(), { prompt_tokens: 640 })
  assert.equal(r.current_prompt_tokens, 640)
})

t('addUsage：prev 为 null 时按空面板起步，不抛', () => {
  const r = addUsage(null, { prompt_tokens_billed: 9 })
  assert.equal(r.prompt_tokens_billed, 9)
  assert.deepEqual(r.subagent, EMPTY_SUB)
})

t('tokenTotals：主会话与子代理合并，命中率分母用合并值', () => {
  const tokens = {
    ...tokensFromApi({ prompt_tokens_billed: 100, completion_tokens: 20, cache_read_tokens: 300, cache_write_tokens: 100 }),
    subagent: { prompt_tokens_billed: 50, completion_tokens: 5, cache_read_tokens: 200, cache_write_tokens: 0 },
  }
  const x = tokenTotals(tokens)
  assert.equal(x.billed, 150)
  assert.equal(x.completion, 25)
  assert.equal(x.cacheRead, 500)
  assert.equal(x.cacheWrite, 100)
  assert.equal(x.hasSubagent, true)
  assert.equal(x.subagentBilled, 50)
  // 命中率分母必须是合并后的三者之和：500/(500+150+100) = 67%
  assert.equal(cacheHitRate(x.cacheRead, x.billed, x.cacheWrite), '67%')
})

t('tokenTotals：hasSubagent 判据是「真的花了」而不是「字段存在」', () => {
  // 空子段恒存在，但没花过 → 不打 ♙
  assert.equal(tokenTotals(emptyTokens()).hasSubagent, false)
  // 只有缓存读写、没有实收/输出 → 仍不算子代理消耗（面板没有可展示的合并增量）
  const onlyCache = { ...emptyTokens(), subagent: { ...EMPTY_SUB, cache_read_tokens: 999 } }
  assert.equal(tokenTotals(onlyCache).hasSubagent, false)
  // 有任何实收或输出 → 算
  assert.equal(tokenTotals({ ...emptyTokens(), subagent: { ...EMPTY_SUB, completion_tokens: 1 } }).hasSubagent, true)
})

t('tokenPanelVisible：三项全零才隐藏（只有上下文占用时也要显示）', () => {
  assert.equal(tokenPanelVisible(emptyTokens()), false)
  assert.equal(tokenPanelVisible(null), false)
  assert.equal(tokenPanelVisible({ ...emptyTokens(), current_prompt_tokens: 12 }), true, '有上下文占用就要显示')
  assert.equal(tokenPanelVisible({ ...emptyTokens(), prompt_tokens_billed: 1 }), true)
  assert.equal(tokenPanelVisible({ ...emptyTokens(), completion_tokens: 1 }), true)
  // 只有子代理消耗也算（合并后 billed 非零）
  assert.equal(tokenPanelVisible({ ...emptyTokens(), subagent: { ...EMPTY_SUB, prompt_tokens_billed: 3 } }), true)
})

await runCases(cases)
