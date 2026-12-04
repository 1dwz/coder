import { describe, expect, it } from 'vitest'

import {
  EVERY_UNITS,
  MODE_OPTIONS,
  WEEKDAY_LABELS,
  composeSpec,
  draftFromTask,
  draftProblems,
  emptyDraft,
  emptyForm,
  fmtCountdown,
  fmtLocal,
  fmtSeconds,
  fmtShortLocal,
  formFromSchedule,
  kindLabel,
  lastRunTone,
  splitTime,
  specSummary,
} from '@/features/settings/schedulesModel'
import type { ScheduledTask } from '@/api/types'

/**
 * 「定时」分区的纯逻辑。
 *
 * 钉的是**预设 ↔ spec 的互转**与读数格式化。cron 的**语义**不在这里判——那是
 * 服务端的判据（`crates/app/src/schedule/cron.rs`），本文件只保证「拼出来的字符串
 * 是那几种固定形状」，而「这次到底什么时候跑」一律由服务端预览回答。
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

describe('预设 → spec', () => {
  it('六个预设各拼固定形状的 cron', () => {
    const base = emptyForm()
    expect(composeSpec({ ...base, mode: 'daily', time: '09:00' })).toEqual({
      kind: 'cron',
      spec: '0 9 * * *',
    })
    expect(composeSpec({ ...base, mode: 'weekdays', time: '09:30' })).toEqual({
      kind: 'cron',
      spec: '30 9 * * 1-5',
    })
    expect(composeSpec({ ...base, mode: 'weekly', weekday: 5, time: '18:05' })).toEqual({
      kind: 'cron',
      spec: '5 18 * * 5',
    })
    expect(composeSpec({ ...base, mode: 'monthly', dayOfMonth: 1, time: '00:00' })).toEqual({
      kind: 'cron',
      spec: '0 0 1 * *',
    })
  })

  it('「每隔」按单位换算成秒，且不低于 60 秒（服务端下限）', () => {
    const base = emptyForm()
    expect(composeSpec({ ...base, mode: 'every', everyN: 2, everyUnit: 'hour' })).toEqual({
      kind: 'interval',
      spec: '7200',
    })
    expect(composeSpec({ ...base, mode: 'every', everyN: 1, everyUnit: 'day' })).toEqual({
      kind: 'interval',
      spec: '86400',
    })
    // 1 分钟以下会被服务端拒：界面上先抬到 60，免得用户先看到一次红字
    expect(composeSpec({ ...base, mode: 'every', everyN: 1, everyUnit: 'minute' })).toEqual({
      kind: 'interval',
      spec: '60',
    })
  })

  it('自定义原样提交（trim 掉首尾空白，不改写内容）', () => {
    const base = emptyForm()
    expect(composeSpec({ ...base, mode: 'custom', kind: 'cron', spec: '  15 3 * * 0  ' })).toEqual({
      kind: 'cron',
      spec: '15 3 * * 0',
    })
    expect(composeSpec({ ...base, mode: 'custom', kind: 'interval', spec: '90' })).toEqual({
      kind: 'interval',
      spec: '90',
    })
  })

  it('时间格式坏掉时退回 09:00（不让用户卡在一个空值上）', () => {
    expect(splitTime('')).toEqual([9, 0])
    expect(splitTime('abc')).toEqual([9, 0])
    expect(splitTime('25:99')).toEqual([23, 59])
    expect(composeSpec({ ...emptyForm(), mode: 'daily', time: '' }).spec).toBe('0 9 * * *')
  })

  it('每月几号钳在 1–28（29/30/31 在某些月份永不触发，用户看不出原因）', () => {
    expect(composeSpec({ ...emptyForm(), mode: 'monthly', dayOfMonth: 31 }).spec).toBe('0 9 28 * *')
  })
})

describe('spec → 表单（编辑回填）', () => {
  it('认出自己生成的四种 cron 形状', () => {
    expect(formFromSchedule('cron', '0 9 * * *')).toMatchObject({ mode: 'daily', time: '09:00' })
    expect(formFromSchedule('cron', '30 9 * * 1-5')).toMatchObject({ mode: 'weekdays', time: '09:30' })
    expect(formFromSchedule('cron', '5 18 * * 5')).toMatchObject({ mode: 'weekly', weekday: 5, time: '18:05' })
    expect(formFromSchedule('cron', '0 0 1 * *')).toMatchObject({ mode: 'monthly', dayOfMonth: 1, time: '00:00' })
  })

  it('规整的间隔秒数认成「每隔」，不规整的进自定义并原样可见', () => {
    expect(formFromSchedule('interval', '7200')).toMatchObject({ mode: 'every', everyN: 2, everyUnit: 'hour' })
    expect(formFromSchedule('interval', '86400')).toMatchObject({ mode: 'every', everyN: 1, everyUnit: 'day' })
    // 90 秒不是整分：**不**替用户四舍五入，原样放进自定义
    expect(formFromSchedule('interval', '90')).toMatchObject({ mode: 'custom', kind: 'interval', spec: '90' })
  })

  it('手写的复杂表达式原样进自定义（不被界面「解释」成别的东西）', () => {
    const f = formFromSchedule('cron', '*/15 8-10 * * 1,3')
    expect(f.mode).toBe('custom')
    expect(f.spec).toBe('*/15 8-10 * * 1,3')
    expect(f.kind).toBe('cron')
  })

  it('互转是往返稳定的（自己生成的 spec 一定能被自己认回来）', () => {
    const forms = [
      { ...emptyForm(), mode: 'daily' as const, time: '07:05' },
      { ...emptyForm(), mode: 'weekdays' as const, time: '23:45' },
      { ...emptyForm(), mode: 'weekly' as const, weekday: 0, time: '12:00' },
      { ...emptyForm(), mode: 'monthly' as const, dayOfMonth: 15, time: '08:30' },
      { ...emptyForm(), mode: 'every' as const, everyN: 3, everyUnit: 'day' as const },
    ]
    for (const f of forms) {
      const { kind, spec } = composeSpec(f)
      expect(formFromSchedule(kind, spec)).toMatchObject({ mode: f.mode })
    }
  })
})

describe('草稿', () => {
  it('新建草稿带一个**开箱可存**的排期（每天 9:00），工作目录跟当前会话', () => {
    const d = emptyDraft('D:\\work\\a')
    expect(d.cwd).toBe('D:\\work\\a')
    expect(d.kind).toBe('cron')
    expect(d.spec).toBe('0 9 * * *')
    expect(d.enabled).toBe(true)
    expect(emptyDraft(null).cwd).toBe('')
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
  })

  it('缺项逐条点名，只有空白也算空', () => {
    const bad = emptyDraft(null)
    expect(draftProblems(bad)).toEqual(['标题不能为空', '请选择工作目录', '任务指令不能为空'])
    expect(draftProblems({ ...bad, title: 't', cwd: 'D:\\w', prompt: 'p' })).toEqual([])
    expect(draftProblems({ ...bad, title: '  ', cwd: 'D:\\w', prompt: '\n' })).toEqual([
      '标题不能为空',
      '任务指令不能为空',
    ])
  })

  it('排期为空时按种类给不同说法', () => {
    const base = { ...emptyDraft('D:\\w'), title: 't', prompt: 'p', spec: ' ' }
    expect(draftProblems({ ...base, kind: 'cron' })).toContain('排期不能为空')
    expect(draftProblems({ ...base, kind: 'interval' })).toContain('间隔秒数不能为空')
  })
})

describe('读数格式化', () => {
  it('fmtSeconds 取最大两个单位', () => {
    expect(fmtSeconds(30)).toBe('30 秒')
    expect(fmtSeconds(90)).toBe('1 分 30 秒')
    expect(fmtSeconds(3600)).toBe('1 小时')
    expect(fmtSeconds(5400)).toBe('1 小时 30 分')
    expect(fmtSeconds(90_000)).toBe('1 天 1 小时')
    expect(fmtSeconds(0)).toBe('—')
    expect(fmtSeconds(Number.NaN)).toBe('—')
  })

  it('fmtLocal / fmtShortLocal 读不到都给 —（不回落成 0）', () => {
    expect(fmtLocal(undefined)).toBe('—')
    expect(fmtLocal(0)).toBe('—')
    expect(fmtLocal(1_800_000_000)).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/)
    // 短格式带星期，年份不显示（未来三次并排时年份没有信息量）
    expect(fmtShortLocal(1_800_000_000)).toMatch(/^\d{1,2}\/\d{1,2} 周[日一二三四五六] \d{2}:\d{2}$/)
  })

  it('fmtCountdown 用调用方给的 now（不在函数里读时钟）', () => {
    const next = 1_800_000_000
    expect(fmtCountdown(next, next - 3600)).toBe('还有 1 小时')
    expect(fmtCountdown(next, next + 1)).toBe('已到点（等下一轮检查）')
    expect(fmtCountdown(undefined, next)).toBe('—')
  })

  it('列表摘要说人话（不再把 cron 原样丢给用户）', () => {
    expect(specSummary('cron', '0 9 * * *')).toBe('每天 09:00')
    expect(specSummary('cron', '30 9 * * 1-5')).toBe('工作日 09:30')
    expect(specSummary('cron', '5 18 * * 5')).toBe('每周五 18:05')
    expect(specSummary('cron', '0 0 1 * *')).toBe('每月 1 日 00:00')
    expect(specSummary('interval', '7200')).toBe('每 2 小时')
    // 手写表达式仍原样给出——它没有被识别成预设，也不该被编一个说法
    expect(specSummary('cron', '*/15 8-10 * * 1,3')).toBe('cron */15 8-10 * * 1,3')
  })

  it('「没跑过」不能画成成功', () => {
    expect(lastRunTone(undefined)).toBe('dim')
    expect(lastRunTone('done')).toBe('ok')
    expect(lastRunTone('error')).toBe('err')
    expect(lastRunTone('running')).toBe('warn')
    expect(lastRunTone('weird')).toBe('dim')
  })

  it('下拉选项与标签只有一处定义', () => {
    expect(kindLabel('cron')).toBe('cron')
    expect(kindLabel('interval')).toBe('间隔')
    expect(MODE_OPTIONS.map((o) => o.value)).toEqual([
      'daily',
      'weekdays',
      'weekly',
      'monthly',
      'every',
      'custom',
    ])
    expect(WEEKDAY_LABELS).toHaveLength(7)
    expect(EVERY_UNITS.map((u) => u.value)).toEqual(['minute', 'hour', 'day'])
  })
})
