import { describe, expect, it } from 'vitest'

import { goalView } from './goal'

/**
 * 目标类展示器的回归用例。
 *
 * 每条钉**一个会静默出错的行为**：展示器错了不抛异常，只是卡片上少一行读数或
 * 胶囊说错话——用户看到的是「一张看着正常的卡」。
 *
 * 反向对照（改坏 → 报告）：
 * - `goalOf` 里去掉 `output` 内层 JSON 的二次解析（只留 `parseEnvelope().raw`）→
 *   第 1 条红（`objective` 变成整段 JSON 的文本，`stats` 两格全空）；
 * - `state` 改成无条件 `{ label: '已建立', tone: 'ok' }` → 第 4 条红
 *   （没有结果时也表态，把「还在跑」写成「已建立」）；
 * - `maxTurns === null` 分支删掉、改写成 `goal.maxTurns ?? 0` → 第 3 条红。
 */

/** 后端真实形态：`goal::tool::execute` 的 JSON 被 `tools/mod.rs` 套进通用信封。 */
function enveloped(payload: Record<string, unknown>): string {
  return JSON.stringify({ ok: true, output: JSON.stringify(payload) })
}

describe('goalView：结果在信封的 `output` 里（最容易漏的一层）', () => {
  it('从 output 的 JSON 串里取出目标，并给出轮次与用时两格读数', () => {
    const r = enveloped({
      objective: '把本仓推向商业生产标准',
      status: 'active',
      turns_used: 3,
      max_turns: 20,
      remaining_turns: 17,
      time_used_seconds: '12 分 30 秒',
    })
    const v = goalView('get_goal', {}, r)
    // 目标陈述完整呈现（折叠态由 CSS 单行省略）
    expect(v.target).toBe('把本仓推向商业生产标准')
    // 两格槽位固定：`[0]` 轮次进度，`[1]` 用时
    expect(v.stats[0]?.text).toBe('3 / 20 轮')
    expect(v.stats[1]?.text).toBe('12 分 30 秒')
    expect(v.state).toEqual({ label: '进行中', tone: 'ok' })
    // 展开体是原始文本，**不丢内容**
    expect(v.body).toEqual({ kind: 'text', text: expect.stringContaining('"objective"') })
  })

  it('turns_used 缺失时该格留空而不是写 0（0 是真实读数，缺是缺）', () => {
    const v = goalView('update_goal', {}, enveloped({ objective: 'x', status: 'paused' }))
    expect(v.stats[0]?.text).toBe('')
    expect(v.stats[1]?.text).toBe('')
  })

  it('max_turns 为 null = 不限轮次，不许编一个数字', () => {
    const v = goalView('create_goal', {}, enveloped({
      objective: '无限跑',
      status: 'active',
      turns_used: 5,
      max_turns: null,
      turn_limit_note: 'unlimited',
    }))
    expect(v.stats[0]?.text).toBe('5 轮 · 不限')
  })
})

describe('goalView：非 JSON 的两条人话路径', () => {
  it('「这个会话还没有目标」如实显示为无目标，不当成失败', () => {
    const v = goalView('get_goal', {}, JSON.stringify({ ok: true, output: '当前会话没有活跃目标' }))
    expect(v.target).toBe('当前会话没有活跃目标')
    expect(v.state).toEqual({ label: '无目标', tone: 'ok' })
    expect(v.sev).toBe(0)
  })

  it('工具自身的失败（`cannot create …`）显示为失败，与「无目标」区分开', () => {
    const v = goalView('create_goal', {}, JSON.stringify({ ok: true, output: 'cannot create a new goal because the objective is empty' }))
    expect(v.state).toEqual({ label: '失败', tone: 'fail' })
    expect(v.sev).toBe(2)
  })

  it('没有结果时不表态（胶囊交给平台判 running / 中断）', () => {
    const v = goalView('create_goal', { objective: '刚发起' }, undefined)
    expect(v.state).toBeUndefined()
    // 折叠态仍能看出这次在干什么
    expect(v.target).toBe('刚发起')
  })
})

