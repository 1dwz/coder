import { describe, expect, it } from 'vitest'

import { comparableBuild, deriveConnection, sameBuild } from '@/state/connection'
import { healthRefetchInterval } from '@/state/query'

/**
 * ADR-19 版本比对的判据。
 *
 * 为什么值得单测：它的失效形态是**恒亮的假提示**（用户报「新版本已部署 · 刷新一直不消失」），
 * 而这类「永远为真」的判据没有任何运行时错误可看——只有把两侧的真实读数形态喂进来才暴露。
 * 2026-10-28 的现场读数就是 `e76d488+dirty`（前端 vite build 实时算）vs `e76d488`
 * （后端 build.rs 编译期常量，`rerun-if-changed` 不盯源码）。
 */

describe('构建标识：可比形态', () => {
  it('丢掉 +dirty 后缀（两侧取样时刻不同，它不是「哪一份部署」的信息）', () => {
    expect(comparableBuild('e76d488+dirty')).toBe('e76d488')
    expect(comparableBuild('e76d488')).toBe('e76d488')
    expect(comparableBuild(' e76d488 ')).toBe('e76d488')
  })

  it('非 dirty 的其它形态原样保留（不误删）', () => {
    expect(comparableBuild('t1793111902')).toBe('t1793111902')
    expect(comparableBuild('')).toBe('')
    expect(comparableBuild(null)).toBe('')
    expect(comparableBuild(undefined)).toBe('')
  })
})

describe('构建标识：同一次部署判据', () => {
  it('仅差 +dirty → 视为同一次部署（这是横幅永不消失的直接成因）', () => {
    expect(sameBuild('e76d488+dirty', 'e76d488')).toBe(true)
    expect(sameBuild('e76d488', 'e76d488+dirty')).toBe(true)
    expect(sameBuild('e76d488+dirty', 'e76d488+dirty')).toBe(true)
  })

  it('提交号不同 → 真的新版本，必须提示', () => {
    expect(sameBuild('e76d488', 'abc1234')).toBe(false)
    expect(sameBuild('e76d488+dirty', 'abc1234')).toBe(false)
  })

  it('dev / 空串 → 不提示（开发模式没有版本概念；旧后端没提供该字段）', () => {
    expect(sameBuild('dev', 'e76d488')).toBe(true)
    expect(sameBuild('e76d488', 'dev')).toBe(true)
    expect(sameBuild('e76d488', '')).toBe(true)
    expect(sameBuild('e76d488', null)).toBe(true)
    expect(sameBuild('', 'e76d488')).toBe(true)
  })
})

describe('连接态：与构建标识互不影响', () => {
  it('health 成功即 online，不看构建标识', () => {
    expect(deriveConnection({ ok: true, status: 'ok' })).toEqual({ connection: 'online', reasons: [] })
  })

  it('探测失败 → offline；degraded 带上判据码', () => {
    expect(deriveConnection({ ok: false }).connection).toBe('offline')
    expect(deriveConnection({ ok: true, status: 'degraded', reasons: ['db'] })).toEqual({
      connection: 'degraded',
      reasons: ['db'],
    })
  })
})

describe('health 轮询节奏：离线时快速探测', () => {
  it('上一次成功 → 30s 常规节奏（不在空闲期白烧请求）', () => {
    expect(healthRefetchInterval({ state: { data: { status: 'ok' } } })).toBe(30_000)
  })

  it('上一次失败（或还没有数据）→ 2s 快速探测', () => {
    // 重启替换的停机窗口只有 2~4 秒；若仍用 30s 节奏，界面要在「后端失联」里多等最多 30s
    expect(healthRefetchInterval({ state: { error: new Error('x') } })).toBe(2_000)
    expect(healthRefetchInterval({ state: {} })).toBe(2_000)
  })
})
