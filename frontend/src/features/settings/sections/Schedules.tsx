/**
 * 设置 → 定时：计划任务式的排期控件（间隔 / 定时）。
 *
 * 界面只说两件事：**每隔多久**，或**哪些天的哪几个时刻**。表达式由
 * `features/settings/schedule-draft.ts` 生成（纯函数、有门禁），排期是否成立由服务端
 * `POST /api/schedules/preview` 回答——前端不另写一份 cron 解析。
 *
 * 字段名按后端 `ScheduledTask` 来：`title` / `prompt` / `kind` / `spec`，时间是 Unix 秒。
 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { fmtAt, fmtRelative } from '../../../text/fmt'
import { usePoll } from '../../../state/hooks'
import {
  ALL_DAYS,
  WEEKDAYS,
  cronFromTimes,
  daysLabel,
  describeSpec,
  expandTimes,
  intervalSeconds,
  normalizeTimes,
  parseTime,
  validateForm,
  type IntervalUnit,
} from '../schedule-draft'
import type { SchedulePreview } from '../../../api/types'
import { Badge, Button, Field, IconButton, Segmented } from '../../../components/kit'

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

export function Schedules({
  sessionId,
  cwd,
  onOpenSession,
}: {
  sessionId: string | null
  cwd: string | null
  onOpenSession: (id: string) => void
}) {
  const { data, error, reload } = usePoll(() => api.schedules(), [], 8000)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [confirmId, setConfirmId] = useState<string | null>(null)
  const [form, setForm] = useState<Form | null>(null)
  const [preview, setPreview] = useState<SchedulePreview | null>(null)

  const rows = data?.tasks ?? []
  const limit = data?.limit ?? 0

  const fail = (e: unknown) =>
    setErr(e instanceof Error ? e.message : String(e))
  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3000)
  }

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

  const act = async (id: string, fn: () => Promise<unknown>, done: string) => {
    setBusyId(id)
    setErr(null)
    try {
      await fn()
      reload()
      say(done)
    } catch (e) {
      fail(e)
    } finally {
      setBusyId(null)
      setConfirmId(null)
    }
  }

  const runNow = async (id: string) => {
    setBusyId(id)
    setErr(null)
    try {
      const r = await api.runSchedule(id)
      reload()
      if (r.session_id) onOpenSession(r.session_id)
      else say('已启动')
    } catch (e) {
      fail(e)
    } finally {
      setBusyId(null)
    }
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

  const create = async () => {
    if (!form) return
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
      return
    }
    setBusyId('new')
    setErr(null)
    try {
      const row = await api.createSchedule({
        title: form.title.trim(),
        cwd: form.cwd.trim(),
        prompt: form.prompt.trim(),
        kind,
        spec,
      })
      reload()
      setForm(null)
      setPreview(null)
      say(`已新建：${row.title}，下次 ${fmtAt(row.next_run_at)}`)
    } catch (e) {
      fail(e)
    } finally {
      setBusyId(null)
    }
  }

  const draft = form ? draftOf(form) : null
  const expanded = form && form.kind === 'cron' && !form.advanced ? expandTimes(form.times) : []
  const crossProduct = expanded.length > new Set(normalizeTimes(form?.times ?? [])).size

  return (
    <>
      <h3 className="set__h2">定时任务</h3>
      <p className="set__desc">
        两种排期：间隔（每 N 分钟）或定时（每周几的哪几个时刻）。到点会新建一条会话并跑一轮普通任务；
        停机期间不补跑。当前 {rows.length}/{limit} 条。
        {sessionId ? '表单的工作目录默认取当前会话。' : '先打开一条会话，新建时就能自动带上工作目录。'}
      </p>
      {error || err ? <p className="notice notice--err">{error ?? err}</p> : null}
      {notice ? <p className="notice">{notice}</p> : null}

      <section className="set__section">
        {rows.length === 0 ? <p className="set__rowhint">还没有计划任务</p> : null}
        {rows.map((s) => (
          <div className="set__row" key={s.id}>
            <div className="set__rowmain">
              <div className="set__rowtitle">
                {s.title}
                {s.enabled ? null : <Badge>已停用</Badge>}
                {s.last_run_status === 'error' ? <Badge tone="err">上次失败</Badge> : null}
                {s.last_skip_reason ? <Badge tone="warn">上次跳过</Badge> : null}
              </div>
              <div className="set__rowhint" title={`${s.kind} ${s.spec}`}>
                {describeSpec(s.kind, s.spec)}
                {s.enabled ? ` · 下次 ${fmtAt(s.next_run_at)}（${fmtRelative(s.next_run_at)}）` : ' · 不排期'}
                {` · 已跑 ${s.run_count} 次`}
                {s.last_skip_reason ? ` · ${s.last_skip_reason}` : ''}
                {s.last_error ? ` · ${s.last_error}` : ''}
              </div>
              <div className="set__rowhint mono">{s.cwd}</div>
            </div>
            {confirmId === s.id ? (
              <>
                <Button
                  size="sm"
                  tone="danger"
                  onClick={() => void act(s.id, () => api.deleteSchedule(s.id), '已删除')}
                >
                  确认删除
                </Button>
                <Button size="sm" tone="ghost" onClick={() => setConfirmId(null)}>
                  取消
                </Button>
              </>
            ) : (
              <>
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={busyId === s.id}
                  title="现在就跑一次（不推进排期）"
                  onClick={() => void runNow(s.id)}
                >
                  立即运行
                </Button>
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={busyId === s.id}
                  onClick={() =>
                    void act(
                      s.id,
                      () => api.updateSchedule(s.id, { enabled: !s.enabled }),
                      s.enabled ? '已停用' : '已启用',
                    )
                  }
                >
                  {s.enabled ? '停用' : '启用'}
                </Button>
                <IconButton title="删除这条计划任务" danger onClick={() => setConfirmId(s.id)}>
                  ✕
                </IconButton>
              </>
            )}
          </div>
        ))}
      </section>

      {form ? (
        <section className="set__section">
          <h3>新建计划任务</h3>
          <p>标题同时是该任务专属会话的标题；工作目录必须是绝对路径。</p>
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
            <Button tone="primary" disabled={busyId === 'new'} onClick={() => void create()}>
              {busyId === 'new' ? '创建中…' : '创建'}
            </Button>
            <Button
              tone="ghost"
              onClick={() => {
                setForm(null)
                setPreview(null)
                setErr(null)
              }}
            >
              取消
            </Button>
          </div>
        </section>
      ) : (
        <Button onClick={() => setForm(blank(cwd))}>＋ 新建计划任务</Button>
      )}
    </>
  )
}
