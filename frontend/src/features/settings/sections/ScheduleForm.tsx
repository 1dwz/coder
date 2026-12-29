/**
 * 新建计划任务表单：字段 / 排期控件 / 预览 / 创建（从 Schedules 切出）。
 *
 * 与拆分前唯一的可见差异：表单自己的错误（预览/创建失败）由容器顶部移到本组件内展示，
 * 仍渲染在 `{form ? …}` 之外，所以关闭表单后发生的失败也有一条出口。
 */
import { useEffect, useRef, useState } from 'react'

import { api } from '../../../api/client'
import { fmtAt } from '../../../text/fmt'
import type { SchedulePreview, ScheduleRow } from '../../../api/types'
import { Button, Field, Segmented } from '../../../components/kit'
import {
  ALL_DAYS,
  WEEKDAYS,
  cronFromTimes,
  daysLabel,
  expandTimes,
  intervalInput,
  intervalSeconds,
  normalizeTimes,
  parseTime,
  timesFromCron,
  validateForm,
  type IntervalUnit,
} from '../schedule-draft'

type Form = {
  title: string
  cwd: string
  prompt: string
  kind: 'interval' | 'cron'
  amount: number
  unit: IntervalUnit
  times: string[]
  days: number[]
  timeInput: string
  advanced: boolean
  rawSpec: string
}

function blank(cwd: string | null): Form {
  return {
    title: '',
    cwd: cwd ?? '',
    prompt: '',
    kind: 'interval',
    amount: 10,
    unit: 'minute',
    times: ['09:00'],
    days: [...ALL_DAYS],
    timeInput: '09:00',
    advanced: false,
    rawSpec: '',
  }
}

/** 表单 → 后端要的 `(kind, spec)`。只有这一份换算。 */
function draftOf(f: Form): { kind: string; spec: string } {
  if (f.kind === 'interval') return { kind: 'interval', spec: String(intervalSeconds(f.amount, f.unit)) }
  return { kind: 'cron', spec: f.advanced ? f.rawSpec.trim() : cronFromTimes(f.times, f.days) }
}

/** 已有排期 → 表单草稿：间隔按小时/分钟回填，能读懂的 cron 回填到控件，读不懂的原样走高级框。 */
function formFromRow(row: ScheduleRow): Form {
  const base = blank(row.cwd)
  if (row.kind === 'interval') {
    const secs = Number(row.spec)
    const iv = intervalInput(Number.isFinite(secs) ? secs : 600)
    return { ...base, title: row.title, prompt: row.prompt, kind: 'interval', amount: iv.amount, unit: iv.unit }
  }
  const parsed = timesFromCron(row.spec)
  if (!parsed) {
    return {
      ...base,
      title: row.title,
      prompt: row.prompt,
      kind: 'cron',
      advanced: true,
      rawSpec: row.spec,
    }
  }
  return {
    ...base,
    title: row.title,
    prompt: row.prompt,
    kind: 'cron',
    times: parsed.times,
    days: parsed.days,
    timeInput: parsed.times[0] ?? '09:00',
    rawSpec: row.spec,
  }
}

export function ScheduleForm({
  cwd,
  onCreated,
  editing,
  onEditingDone,
  onRegisterCommit,
}: {
  cwd: string | null
  onCreated: (message: string) => void
  /** 编辑已有排期时传它：表单直接以已保存值为初值，提交走 PATCH。 */
  editing?: ScheduleRow | null
  onEditingDone?: () => void
  /** 把「保存当前草稿」的入口交给设置弹窗底部的「完成」（关闭设置时自动保存脏编辑）。 */
  onRegisterCommit?: (fn: (() => Promise<boolean>) | null) => void
}) {
  const [form, setForm] = useState<Form | null>(() => (editing ? formFromRow(editing) : null))
  const [preview, setPreview] = useState<SchedulePreview | null>(null)
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  const isEdit = Boolean(editing)
  // 打开时的初始值：用于判断「用户是否真的改过」，避免「完成」时把没改动的表单也 PATCH 一遍。
  const initial = useRef<Form | null>(form)
  // 最新草稿的读数。注册给「完成」的提交入口只挂一次（依赖表里没有 form），
  // 在它里面直接读 `form` 会永远读到挂载那一刻的初值 → 「改了指令却说不脏」→
  // 点「完成」直接关掉丢修改（操作者 2026-12-28 复现：一次 PATCH 都没发出去）。
  const formRef = useRef<Form | null>(form)
  formRef.current = form
  const saveRef = useRef<() => Promise<boolean>>(async () => true)

  const fail = (e: unknown) =>
    setErr(e instanceof Error ? e.message : String(e))

  const set = (p: Partial<Form>) => {
    setForm((f) => (f ? { ...f, ...p } : f))
    setPreview(null)
  }

  /**
   * 多选类改动（时间点 / 星期）一律从**更新器参数**上算，不用渲染作用域的 `form`：
   * 同一帧里连点两下时，闭包里的旧值会让第二次点击把第一次的结果覆盖一半。
   */
  const update = (fn: (f: Form) => Partial<Form>) => {
    setForm((f) => (f ? { ...f, ...fn(f) } : f))
    setPreview(null)
  }

  const doPreview = async () => {
    if (!form) return
    const { kind, spec } = draftOf(form)
    setErr(null)
    try {
      setPreview(await api.previewSchedule(kind, spec))
    } catch (e) {
      fail(e)
    }
  }

  /**
   * 提交草稿（新建 / 保存共用）。返回 `true` = 已保存或本来就不需要保存（设置弹窗可关闭）；
   * `false` = 校验 / 请求失败，错误已显示在表单内，设置弹窗不得关闭。
   */
  const save = async (): Promise<boolean> => {
    if (!form) return true
    const { kind, spec } = draftOf(form)
    const problem = validateForm({
      title: form.title,
      cwd: form.cwd,
      prompt: form.prompt,
      kind: form.kind,
      secs: intervalSeconds(form.amount, form.unit),
      times: form.times,
      days: form.days,
      advanced: form.advanced,
      rawSpec: form.rawSpec,
    })
    if (problem) {
      setErr(problem)
      return false
    }
    setBusy(true)
    setErr(null)
    try {
      const draft = {
        title: form.title.trim(),
        cwd: form.cwd.trim(),
        prompt: form.prompt.trim(),
        kind,
        spec,
      }
      const row = editing ? await api.updateSchedule(editing.id, draft) : await api.createSchedule(draft)
      setForm(null)
      setPreview(null)
      if (editing) {
        onCreated(
          row.next_run_at > 0
            ? `已保存：${row.title}，下次 ${fmtAt(row.next_run_at)}`
            : `已保存：${row.title}`,
        )
        onEditingDone?.()
      } else {
        onCreated(`已新建：${row.title}，下次 ${fmtAt(row.next_run_at)}`)
      }
      return true
    } catch (e) {
      fail(e)
      return false
    } finally {
      setBusy(false)
    }
  }
  saveRef.current = save

  // 设置弹窗底部「完成」/ Esc / 点遮罩关闭前，先问当前编辑表单是否要保存脏改动：
  // 改了指令却只点「完成」时以前直接关掉丢修改（操作者 2026-12 报的「再次打开发现没变动」）。
  // 脏检查必须读 `formRef.current`（每次渲染刷新）——effect 的依赖表里没有 form，
  // 闭包里的 `form` 永远是挂载时的初值，那样比出来的「没改动」恒为真。
  useEffect(() => {
    if (!isEdit || !onRegisterCommit) return
    onRegisterCommit(async () => {
      const cur = formRef.current
      if (!cur) return true
      const dirty = JSON.stringify(cur) !== JSON.stringify(initial.current)
      if (!dirty) return true
      return saveRef.current()
    })
    return () => onRegisterCommit(null)
  }, [isEdit, onRegisterCommit])

  const draft = form ? draftOf(form) : null
  const expanded = form && form.kind === 'cron' && !form.advanced ? expandTimes(form.times) : []
  const crossProduct = expanded.length > new Set(normalizeTimes(form?.times ?? [])).size

  return (
    <>
      {/* 错误提示放在 `{form ? …}` **之外**：表单已关（点了取消）而异步请求随后失败时，
          错误仍需有一条渲染出口。放在分支内会被静默吞掉（拆分前它写在容器顶部的 `err` 里，
          取消后仍可见——这是本文件唯一与拆分前不同的地方：显示位置从“顶部一条”移到
          “表单区上沿一条”，可见性不变。 */}
      {err ? <p className="notice notice--err">{err}</p> : null}
      {form ? (
        <section className="set__section">
          <h3>{isEdit ? '编辑计划任务' : '新建计划任务'}</h3>
          <p>标题同时用作每次触发新建会话的标题（{'定时 · <标题>'}）；工作目录必须是绝对路径。</p>
          <div className="set__grid">
            <Field label="标题">
              <input type="text" value={form.title} onChange={(e) => set({ title: e.target.value })} />
            </Field>
            <Field label="工作目录">
              <input
                type="text"
                value={form.cwd}
                onChange={(e) => set({ cwd: e.target.value })}
                placeholder="D:\\work"
              />
            </Field>
          </div>
          <Field label="指令（到点发给模型的那一条）">
            <textarea
              rows={3}
              value={form.prompt}
              onChange={(e) => set({ prompt: e.target.value })}
              placeholder="例如：跑一遍门禁，把红项列出来并修到全绿"
            />
          </Field>

          <Field label="排期方式">
            <Segmented
              ariaLabel="排期方式"
              value={form.kind}
              onChange={(v) => set({ kind: v })}
              options={[
                { value: 'interval', label: '间隔' },
                { value: 'cron', label: '定时' },
              ]}
            />
          </Field>

          {form.kind === 'interval' ? (
            <div className="sched__line">
              <span className="sched__label">每</span>
              <input
                type="number"
                min={1}
                className="sched__num"
                value={form.amount}
                onChange={(e) => set({ amount: Number(e.target.value) || 0 })}
                aria-label="间隔数量"
              />
              <Segmented
                ariaLabel="间隔单位"
                value={form.unit}
                onChange={(v) => set({ unit: v })}
                options={[
                  { value: 'minute', label: '分钟' },
                  { value: 'hour', label: '小时' },
                ]}
              />
              <span className="sched__label">跑一次</span>
            </div>
          ) : (
            <>
              <div className="sched__block">
                <div className="sched__head">
                  <span className="sched__label">时间点</span>
                  <span className="set__rowhint">一天的哪几个时刻</span>
                </div>
                {form.advanced ? (
                  <input
                    type="text"
                    className="mono"
                    value={form.rawSpec}
                    onChange={(e) => set({ rawSpec: e.target.value })}
                    placeholder="0 9 * * 1-5"
                  />
                ) : (
                  <>
                    <div className="chips">
                      {normalizeTimes(form.times).map((t) => (
                        <span className="chip chip--on" key={t}>
                          {t}
                          <button
                            type="button"
                            className="chip__x"
                            aria-label={`删除时间点 ${t}`}
                            onClick={() => update((f) => ({ times: f.times.filter((x) => x !== t) }))}
                          >
                            ✕
                          </button>
                        </span>
                      ))}
                      {form.times.length === 0 ? <span className="set__rowhint">还没加时间点</span> : null}
                    </div>
                    <div className="sched__line">
                      <input
                        type="time"
                        value={form.timeInput}
                        aria-label="要添加的时间点"
                        onChange={(e) => set({ timeInput: e.target.value })}
                      />
                      <Button
                        size="sm"
                        disabled={!parseTime(form.timeInput) || form.times.includes(form.timeInput)}
                        onClick={() =>
                          update((f) => ({ times: [...f.times, f.timeInput], timeInput: f.timeInput }))
                        }
                      >
                        ＋ 添加时间
                      </Button>
                    </div>
                  </>
                )}
              </div>

              <div className="sched__block">
                <div className="sched__head">
                  <span className="sched__label">星期</span>
                  <Button
                    size="sm"
                    tone="ghost"
                    onClick={() => update((f) => ({ days: f.days.length >= 7 ? [1, 2, 3, 4, 5] : [...ALL_DAYS] }))}
                  >
                    {form.days.length >= 7 ? '只工作日' : '每天'}
                  </Button>
                </div>
                <div className="chips">
                  {WEEKDAYS.map((w) => (
                    <button
                      type="button"
                      key={w.value}
                      className={`chip${form.days.includes(w.value) ? ' chip--on' : ''}`}
                      aria-pressed={form.days.includes(w.value)}
                      onClick={() =>
                        update((f) => ({
                          days: f.days.includes(w.value)
                            ? f.days.filter((d) => d !== w.value)
                            : [...f.days, w.value],
                        }))
                      }
                    >
                      周{w.label}
                    </button>
                  ))}
                </div>
              </div>

              {crossProduct ? (
                <p className="notice notice--warn">
                  这几个时间点的「分」不一样，cron 的分与时是两个独立字段，实际会跑：
                  {expanded.join(' · ')}。想只跑这几个时刻，请把它们的分钟改成同一个值。
                </p>
              ) : null}
              <button type="button" className="linkbtn sched__adv" onClick={() => set({ advanced: !form.advanced })}>
                {form.advanced ? '← 回到时间点选择' : '高级：直接写 cron'}
              </button>
            </>
          )}

          <div className="sched__summary">
            <div className="set__rowhint">
              实际排期：
              {form.kind === 'interval'
                ? `每 ${form.amount} ${form.unit === 'hour' ? '小时' : '分钟'}`
                : form.advanced
                  ? form.rawSpec || '（空）'
                  : `${daysLabel(form.days)} ${expanded.join(' · ') || '（还没加时间点）'}`}
            </div>
            {draft && !form.advanced ? (
              <div className="set__rowhint mono">
                {draft.kind} {draft.spec}
              </div>
            ) : null}
          </div>
          <div className="sched__preview">
            <Button size="sm" onClick={() => void doPreview()} disabled={!draft?.spec}>
              预览什么时候跑
            </Button>
            {preview ? (
              preview.valid ? (
                <span className="set__rowhint">
                  接下来三次：{(preview.next_runs ?? []).map((n) => fmtAt(n)).join(' · ')}
                </span>
              ) : (
                <span className="sched__bad">{preview.message}</span>
              )
            ) : (
              <span className="set__rowhint">保存前先看一眼：cron 写错的唯一提示就是它</span>
            )}
          </div>

          <div className="sched__actions">
            <Button tone="primary" disabled={busy} onClick={() => void save()}>
              {busy ? (isEdit ? '保存中…' : '创建中…') : isEdit ? '保存' : '创建'}
            </Button>
            <Button
              tone="ghost"
              onClick={() => {
                setForm(null)
                setPreview(null)
                setErr(null)
                if (isEdit) onEditingDone?.()
              }}
            >
              取消
            </Button>
          </div>
        </section>
      ) : isEdit ? null : (
        <Button
          onClick={() => {
            setErr(null)
            setForm(blank(cwd))
          }}
        >
          ＋ 新建计划任务
        </Button>
      )}
    </>
  )
}
