import { describe, expect, it } from 'vitest'

import {
  KIND_OPTIONS,
  draftFromTask,
  draftProblems,
  emptyDraft,
  fmtCountdown,
  fmtLocal,
  fmtSeconds,
  kindLabel,
  lastRunTone,
  specHint,
  specPlaceholder,
  specSummary,
} from '@/features/settings/schedulesModel'
import type { ScheduledTask } from '@/api/types'

/**
 * 「定时」分区的纯逻辑。
 *
 * 这里**不**测 cron 语法：那是服务端的判据（`crates/app/src/schedule/cron.rs`）。
 * 前端再实现一份会在两边分叉，而分叉的表现是「界面说能存、点了却 400」。
 * 本文件只钉三件事：草稿构造、明显缺项的预检、读数格式化。
 */

const task = (over: Partial<ScheduledTask> = {}): ScheduledTask => ({
  id: 'sch-1',
  title: '每日巡检',
  cwd: 'D:\\work\\proj',
  prompt: '看日志',
  kind: 'cron',
  spec: '0 9 * * *',
  enabled: true,
  next_run_at: 1_800_000_000,
  run_count: 0,
  created_at: '2026-03-10T09:00:00+08:00',
  updated_at: '2026-03-10T09:00:00+08:00',
  ...over,
})

describe('草稿构造', () => {
  it('新建草稿带默认排期，工作目录跟当前会话（没有会话则留空）', () => {
    expect(emptyDraft('D:\\work\\a').cwd).toBe('D:\\work\\a')
    expect(emptyDraft(null).cwd).toBe('')
    const d = emptyDraft(null)
    expect(d.kind).toBe('cron')
    expect(d.enabled).toBe(true)
    // 默认排期必须是**合法**的 cron（否则新建表单打开就带着一个存不进去的值）
    expect(d.spec.split(/\s+/)).toHaveLength(5)
  })

  it('编辑时只回填可编辑字段（服务端算的 next_run_at 等一个都不带）', () => {
    const d = draftFromTask(task({ kind: 'interval', spec: '3600' }))
    expect(d).toEqual({
      title: '每日巡检',
      cwd: 'D:\\work\\proj',
      prompt: '看日志',
      kind: 'interval',
      spec: '3600',
      enabled: true,
    })
    expect(Object.keys(d).sort()).toEqual(
      ['cwd', 'enabled', 'kind', 'prompt', 'spec', 'title'].sort(),
    )
  })
})

describe('客户端预检', () => {
  it('缺项逐条点名，齐全时为空数组', () => {
    const bad = emptyDraft(null)
    expect(draftProblems(bad)).toEqual([
      '标题不能为空',
      '请选择工作目录',
      '任务指令不能为空',
    ])
    expect(draftProblems({ ...bad, title: 't', cwd: 'D:\\w', prompt: 'p' })).toEqual([])
  })

  it('只有空白字符也算空（trim 后的判据与后端一致）', () => {
    const d = { ...emptyDraft('D:\\w'), title: '   ', prompt: '\n\t' }
    expect(draftProblems(d)).toEqual(['标题不能为空', '任务指令不能为空'])
  })

  it('排期为空时按种类给不同说法', () => {
    const base = { ...emptyDraft('D:\\w'), title: 't', prompt: 'p', spec: ' ' }
    expect(draftProblems({ ...base, kind: 'cron' })).toContain('cron 表达式不能为空')
    expect(draftProblems({ ...base, kind: 'interval' })).toContain('间隔秒数不能为空')
  })
})

describe('读数格式化', () => {
  it('fmtSeconds 取最大两个单位（够读就行）', () => {
    expect(fmtSeconds(30)).toBe('30 秒')
    expect(fmtSeconds(90)).toBe('1 分 30 秒')
    expect(fmtSeconds(3600)).toBe('1 小时')
    expect(fmtSeconds(5400)).toBe('1 小时 30 分')
    expect(fmtSeconds(90_000)).toBe('1 天 1 小时')
    // 0 / 负数 / NaN 都是「读不到」，不能显示成 0 秒
    expect(fmtSeconds(0)).toBe('—')
    expect(fmtSeconds(-5)).toBe('—')
    expect(fmtSeconds(Number.NaN)).toBe('—')
  })

  it('fmtLocal 给本地时间，读不到给 —（不回落成 0 或空串）', () => {
    expect(fmtLocal(undefined)).toBe('—')
    expect(fmtLocal(null)).toBe('—')
    expect(fmtLocal(0)).toBe('—')
    const ts = 1_800_000_000
    const d = new Date(ts * 1000)
    const p = (n: number) => String(n).padStart(2, '0')
    const want = `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
    expect(fmtLocal(ts)).toBe(want)
    // 形状固定（与旁边「还有 X」对齐读）
    expect(fmtLocal(ts)).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/)
  })

  it('fmtCountdown 用调用方给的 now（不在函数里读时钟）', () => {
    const next = 1_800_000_000
    expect(fmtCountdown(next, next - 3600)).toBe('还有 1 小时')
    expect(fmtCountdown(next, next + 1)).toBe('已到点（等下一轮检查）')
    expect(fmtCountdown(undefined, next)).toBe('—')
  })

  it('排期摘要区分种类，缺值不编造', () => {
    expect(specSummary('interval', '3600')).toBe('每 1 小时')
    expect(specSummary('cron', ' 0 9 * * 1-5 ')).toBe('cron 0 9 * * 1-5')
    expect(specSummary('interval', '')).toBe('间隔未填')
  })
})

describe('呈现判据', () => {
  it('「没跑过」不能画成成功', () => {
    expect(lastRunTone(undefined)).toBe('dim')
    expect(lastRunTone('done')).toBe('ok')
    expect(lastRunTone('error')).toBe('err')
    expect(lastRunTone('running')).toBe('warn')
    // 未知状态按 dim 处理，不冒充成功
    expect(lastRunTone('weird')).toBe('dim')
  })

  it('种类标签与下拉选项只有一处定义', () => {
    expect(kindLabel('cron')).toBe('cron')
    expect(kindLabel('interval')).toBe('间隔')
    expect(KIND_OPTIONS.map((o) => o.value)).toEqual(['cron', 'interval'])
  })

  it('排期输入的占位与说明按种类切换', () => {
    expect(specPlaceholder('cron').split(/\s+/)).toHaveLength(5)
    expect(specPlaceholder('interval')).toBe('3600')
    expect(specHint('cron')).toContain('5 段')
    expect(specHint('interval')).toContain('秒')
  })
})
