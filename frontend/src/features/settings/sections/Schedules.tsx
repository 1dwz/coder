import { useEffect, useMemo, useState } from 'react'

import type { ScheduleDraft, ScheduledTask } from '@/api/types'
import { navigate } from '@/app/routes'
import { useScheduleActions, useSessionActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useSchedulePreview, useSchedules } from '@/state/query'
import { Badge, Button, Field, Row } from '@/ui'
import {
  Grid,
  Section,
  LoadError,
  Loading,
  SelectField,
  Toggle,
  errText,
} from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'
import {
  EVERY_UNITS,
  KIND_FIELD_OPTIONS,
  MODE_OPTIONS,
  type ScheduleForm,
  WEEKDAY_LABELS,
  composeSpec,
  draftFromTask,
  emptyDraft,
  emptyForm,
  fmtCountdown,
  fmtLocal,
  fmtShortLocal,
  formFromSchedule,
  lastRunTone,
  missingFields,
  splitTime,
  specSummary,
} from '@/features/settings/schedulesModel'

/**
 * 「定时」分区：到点按「工作目录 + 指令 + 排期」自动开跑。
 *
 * # 五条体验判据（第一版按操作者反馈重做过一次，下面是重做后的口径）
 *
 * 1. **不让人写 cron**。排期入口是六个预设（每天 / 工作日 / 每周某天 / 每月某日 /
 *    每隔 N / 自定义），手写只是逃生口。理由不是「难记」，而是 cron **写错也能保存成功**：
 *    `0 9 * * 5` 与 `0 9 * * 1-5` 只差几个字符，一个每周五、一个工作日每天。
 * 2. **默认只让人填三件事**。标题 / 工作目录 / 指令是每个人都要填的；排期有合理默认
 *    （每天 09:00）且以**一行摘要**呈现，点「修改排期」才展开控件——否则表单 7 项、
 *    首屏就要滚动，而大多数人根本不需要改排期。
 * 3. **写的时候就知道会什么时候跑**。「下次」由服务端算（同一个 cron 判据），
 *    输入停顿 300ms 刷新；非法排期把服务端那句原因显示出来。
 * 4. **按钮不假灰**。第一版缺项时把「创建」置灰，旁边一行小字列三个原因——用户点不动
 *    也不知道差什么。现在按钮始终可点：点了缺项就**在对应字段下面标红**并把焦点移过去。
 * 5. **读得懂当前状态**。列表两行排版：「是什么 / 什么时候跑」+「现在怎样」，
 *    三类「没跑成」（触发失败 / 到点被跳过 / 执行失败）分开展示。
 *
 * # 它自己不做任何执行
 *
 * 触发发生在服务端常驻循环里（关掉浏览器照跑）。这里**没有定时器**：
 * 有的话「关了页面就不跑」会变成一件看起来正常的事。
 */
export function SchedulesSection({ cwd }: { cwd: string | null }) {
  const { data, isLoading, error, refetch } = useSchedules()
  const actions = useScheduleActions()
  const sessions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)

  /** `null` = 表单收起；非 null 时是正在编辑的草稿。 */
  const [draft, setDraft] = useState<ScheduleDraft | null>(null)
  /** 排期表单（预设 + 各自的控件），与草稿分开：它比草稿多几个只用于编辑的字段。 */
  const [form, setForm] = useState<ScheduleForm>(emptyForm())
  /** 排期控件是否展开（默认收起：大多数人只用默认的「每天 09:00」）。 */
  const [showWhen, setShowWhen] = useState(false)
  /** 用户点过「创建/保存」没有——决定要不要开始标红缺项（一打开就一片红很吓人）。 */
  const [tried, setTried] = useState(false)
  /** 正在编辑的行 id（`null` = 新建）。 */
  const [editingId, setEditingId] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [busy, setBusy] = useState<string | null>(null)
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null)
  const nowSecs = Math.floor(Date.now() / 1000)

  const tasks = data?.tasks ?? []
  const used = tasks.length
  const limit = data?.limit ?? 0

  // 预设 → spec 是纯函数（可单测）；草稿里的 kind/spec 始终跟着表单走，
  // 这样「保存」提交的一定是**屏幕上显示的那条排期**。
  const composed = useMemo(() => composeSpec(form), [form])
  useEffect(() => {
    setDraft((d) => (d ? { ...d, kind: composed.kind, spec: composed.spec } : d))
  }, [composed.kind, composed.spec])

  /**
   * 预览用的排期：**输入停顿 300ms** 才问服务端。
   *
   * 不防抖的话，手写 cron 的每个人都会让服务端按字符被问十几次，其中九次是
   * 「语法不全」的噪声，界面会闪一片红。
   */
  const [debounced, setDebounced] = useState(composed)
  useEffect(() => {
    const t = setTimeout(() => setDebounced(composed), 300)
    return () => clearTimeout(t)
  }, [composed.kind, composed.spec])
  const preview = useSchedulePreview(debounced.kind, debounced.spec, draft !== null)
  const nextRuns = preview.data?.valid ? (preview.data.next_runs ?? []) : []
  const previewProblem = preview.data && !preview.data.valid ? (preview.data.message ?? '排期不合法') : null

  /** 字段级缺项（只在 `tried` 之后标红）。判据与提交前的最后一道检查同源。 */
  const missing = draft
    ? missingFields(draft)
    : { title: false, cwd: false, prompt: false }

  const startCreate = () => {
    setEditingId(null)
    setTried(false)
    setShowWhen(false)
    setForm(emptyForm())
    setDraft({ ...emptyDraft(cwd), ...composeSpec(emptyForm()) })
  }

  const startEdit = (t: ScheduledTask) => {
    setEditingId(t.id)
    setTried(false)
    // 编辑时展开排期：点了「编辑」的人多半就是想改它
    setShowWhen(true)
    setForm(formFromSchedule(t.kind, t.spec))
    setDraft(draftFromTask(t))
  }

  const cancel = () => {
    setDraft(null)
    setEditingId(null)
    setTried(false)
    setShowWhen(false)
    setConfirmDelete(null)
  }

  const save = async () => {
    if (!draft) return
    const firstMissing = missing.title
      ? 'sched-title'
      : missing.cwd
        ? 'sched-cwd'
        : missing.prompt
          ? 'sched-prompt'
          : null
    if (firstMissing) {
      // 不把按钮置灰（灰按钮没有任何反馈路径）：点了才标红，并把焦点送到第一个缺项
      setTried(true)
      document.getElementById(firstMissing)?.focus()
      return
    }
    setSaving(true)
    try {
      if (editingId) {
        await actions.update(editingId, draft)
        notifyInfo('已保存定时任务')
      } else {
        await actions.create(draft)
        notifyInfo('已创建定时任务')
      }
      cancel()
    } catch (e) {
      // 走全局提示通道（设置分区里不得内联报错：那是「操作失败」，不是字段级错误）。
      // 服务端的 400 文案本身可执行（「工作目录不存在」「cron 需要 5 段」），原样展示。
      notifyError(e, '保存定时任务失败')
    } finally {
      setSaving(false)
    }
  }

  const toggle = async (t: ScheduledTask) => {
    setBusy(t.id)
    try {
      await actions.update(t.id, { enabled: !t.enabled })
      notifyInfo(t.enabled ? `已停用「${t.title}」` : `已启用「${t.title}」`)
    } catch (e) {
      notifyError(e, '切换启用状态失败')
    } finally {
      setBusy(null)
    }
  }

  const runNow = async (t: ScheduledTask) => {
    setBusy(t.id)
    try {
      const r = await actions.runNow(t.id)
      notifyInfo(`已启动「${t.title}」（任务 ${r.run_id.slice(0, 12)}…）`)
    } catch (e) {
      // 409 = 上一次还在跑：**不是故障**，按 info 说清楚（文案来自后端，足够具体）。
      // 其余失败（500 / 网络）是操作失败，走 error 级常驻提示。
      const status = (e as { status?: number }).status
      if (status === 409) notifyInfo(errText(e))
      else notifyError(e, '启动定时任务失败')
    } finally {
      setBusy(null)
    }
  }

  const remove = async (t: ScheduledTask) => {
    if (confirmDelete !== t.id) {
      setConfirmDelete(t.id)
      return
    }
    setConfirmDelete(null)
    setBusy(t.id)
    try {
      await actions.remove(t.id)
      notifyInfo(`已删除「${t.title}」`)
    } catch (e) {
      notifyError(e, '删除定时任务失败')
    } finally {
      setBusy(null)
    }
  }

  return (
    <Section
      ico={settingsTabInfo('schedules').ico}
      title="定时任务"
      desc="到点自动开一轮普通任务；触发在服务端，关掉浏览器照跑。"
      actions={
        <Row wrap>
          <Badge tone={limit > 0 && used >= limit ? 'warn' : 'dim'}>
            已用 {used}/{limit || '—'}
          </Badge>
          <Button size="sm" tone="ghost" onClick={() => void refetch()}>
            刷新
          </Button>
          <Button size="sm" tone="primary" onClick={startCreate} disabled={draft !== null}>
            新建
          </Button>
        </Row>
      }
    >
      {isLoading ? (
        <Loading what="定时任务" />
      ) : error ? (
        <LoadError what="定时任务" error={errText(error)} onRetry={() => void refetch()} />
      ) : (
        <>
          {draft ? (
            <div className="f-set__sched-form">
              <Field
                label="标题"
                id="sched-title"
                // 标题同时也是会话标题，这一点不写出来没人知道
                hint="会话列表里显示成「定时 · 标题」。"
                error={tried && missing.title ? '标题不能为空' : undefined}
                control={
                  <input
                    className="u-input"
                    id="sched-title"
                    value={draft.title}
                    placeholder="每日构建巡检"
                    aria-invalid={tried && missing.title ? true : undefined}
                    onChange={(e) => setDraft({ ...draft, title: e.target.value })}
                  />
                }
              />
              <Field
                label="工作目录"
                id="sched-cwd"
                hint="任务的会话 cwd：规则 / 记忆 / 技能 / 项目级 MCP 都按它解析。必须是已存在的绝对路径。"
                error={tried && missing.cwd ? '请填写工作目录（可点右上「选择…」）' : undefined}
                labelAside={
                  <Button
                    size="sm"
                    tone="ghost"
                    onClick={async () => {
                      try {
                        const picked = await sessions.pickWorkspace()
                        if (picked) setDraft({ ...draft, cwd: picked })
                      } catch (e) {
                        notifyError(e, '选择目录失败')
                      }
                    }}
                  >
                    选择…
                  </Button>
                }
                control={
                  <input
                    className="u-input"
                    id="sched-cwd"
                    value={draft.cwd}
                    placeholder="D:\\work\\my-project"
                    aria-invalid={tried && missing.cwd ? true : undefined}
                    onChange={(e) => setDraft({ ...draft, cwd: e.target.value })}
                  />
                }
              />

              {/* ---- 排期：默认一行摘要，点开才展开控件 ---- */}
              <div className="f-set__sched-when-row">
                <div className="f-set__sched-when-summary">
                  <span className="f-set__sched-when-label">什么时候跑</span>
                  <strong className="f-set__sched-when-value">
                    {previewProblem ? '排期不合法' : specSummary(composed.kind, composed.spec)}
                  </strong>
                  {!previewProblem && nextRuns[0] ? (
                    <span className="f-set__dim">
                      下次 {fmtShortLocal(nextRuns[0])}（{fmtCountdown(nextRuns[0], nowSecs)}）
                    </span>
                  ) : null}
                </div>
                <Button
                  size="sm"
                  tone="ghost"
                  aria-expanded={showWhen}
                  onClick={() => setShowWhen((v) => !v)}
                >
                  {showWhen ? '收起' : '修改排期'}
                </Button>
              </div>
              {previewProblem ? (
                <span className="f-set__err" role="status" aria-live="polite">
                  排期不合法：{previewProblem}
                </span>
              ) : null}

              {showWhen ? (
                <div className="f-set__sched-when-panel">
                  <SelectField
                    label="重复方式"
                    id="sched-mode"
                    value={form.mode}
                    options={MODE_OPTIONS}
                    onChange={(mode) => setForm({ ...form, mode })}
                  />

                  {form.mode === 'daily' || form.mode === 'weekdays' ? (
                    <TimeField
                      id={`sched-time-${form.mode}`}
                      value={form.time}
                      onChange={(time) => setForm({ ...form, time })}
                      label={form.mode === 'daily' ? '几点' : '几点（周一至周五）'}
                    />
                  ) : null}

                  {form.mode === 'weekly' ? (
                    <Grid cols={2}>
                      <SelectField
                        label="星期几"
                        id="sched-weekday"
                        value={String(form.weekday)}
                        options={WEEKDAY_LABELS.map((label, i) => ({ value: String(i), label }))}
                        onChange={(v) => setForm({ ...form, weekday: Number(v) })}
                      />
                      <TimeField
                        id="sched-time-weekly"
                        value={form.time}
                        onChange={(time) => setForm({ ...form, time })}
                      />
                    </Grid>
                  ) : null}

                  {form.mode === 'monthly' ? (
                    <Grid cols={2}>
                      <SelectField
                        label="每月几号"
                        id="sched-dom"
                        // 只到 28：29/30/31 在某些月份永不触发，用户看不出为什么
                        options={Array.from({ length: 28 }, (_, i) => ({
                          value: String(i + 1),
                          label: `${i + 1} 日`,
                        }))}
                        value={String(Math.min(form.dayOfMonth, 28))}
                        onChange={(v) => setForm({ ...form, dayOfMonth: Number(v) })}
                      />
                      <TimeField
                        id="sched-time-monthly"
                        value={form.time}
                        onChange={(time) => setForm({ ...form, time })}
                      />
                    </Grid>
                  ) : null}

                  {form.mode === 'every' ? (
                    <Grid cols={2}>
                      <Field
                        label="每隔"
                        id="sched-every-n"
                        hint="最少 1 分钟。服务端每 20 秒检查一次。"
                        control={
                          <input
                            className="u-input"
                            id="sched-every-n"
                            inputMode="numeric"
                            value={String(form.everyN)}
                            onChange={(e) => {
                              const digits = e.target.value.replace(/[^\d]/g, '')
                              setForm({ ...form, everyN: digits === '' ? 1 : Number(digits) })
                            }}
                          />
                        }
                      />
                      <SelectField
                        label="单位"
                        id="sched-every-unit"
                        value={form.everyUnit}
                        options={EVERY_UNITS}
                        onChange={(everyUnit) => setForm({ ...form, everyUnit })}
                      />
                    </Grid>
                  ) : null}

                  {form.mode === 'custom' ? (
                    <div className="f-set__sched-when-panel">
                      <SelectField
                        label="排期种类"
                        id="sched-kind"
                        value={form.kind}
                        options={KIND_FIELD_OPTIONS}
                        onChange={(kind) => setForm({ ...form, kind })}
                      />
                      <Field
                        label={form.kind === 'cron' ? 'cron 表达式' : '间隔（秒）'}
                        id="sched-spec"
                        hint={
                          form.kind === 'cron'
                            ? '分 时 日 月 周（本机时区）。支持 *、a-b、*/n、a-b/n 与逗号枚举；日与周都限定时取「或」。'
                            : '秒数，最少 60。'
                        }
                        control={
                          <input
                            className="u-input"
                            id="sched-spec"
                            value={form.spec}
                            placeholder={form.kind === 'cron' ? '0 9 * * 1-5' : '3600'}
                            onChange={(e) => setForm({ ...form, spec: e.target.value })}
                          />
                        }
                      />
                    </div>
                  ) : null}

                  {!previewProblem && nextRuns.length > 0 ? (
                    <span className="f-set__dim" role="status" aria-live="polite">
                      接下来：{fmtShortLocal(nextRuns[0]!)}
                      {nextRuns[1] ? ` · ${fmtShortLocal(nextRuns[1])}` : ''}
                      {nextRuns[2] ? ` · ${fmtShortLocal(nextRuns[2])}` : ''}
                    </span>
                  ) : null}
                </div>
              ) : null}

              <Field
                label="任务指令"
                id="sched-prompt"
                hint="每次到点都当作一条新的用户消息提交给 agent。写清「做什么 + 什么算做完」。"
                error={tried && missing.prompt ? '任务指令不能为空' : undefined}
                control={
                  <textarea
                    className="u-input f-set__sched-prompt"
                    id="sched-prompt"
                    rows={3}
                    value={draft.prompt}
                    aria-invalid={tried && missing.prompt ? true : undefined}
                    placeholder="例：看一遍最近一次构建日志，把失败的步骤与原因列出来；没有失败就只回一行「构建正常」。"
                    onChange={(e) => setDraft({ ...draft, prompt: e.target.value })}
                  />
                }
              />

              {/* 按钮与「启用」同一行：省掉一整行的垂直空间，扫描路径也更短 */}
              <Row wrap between>
                <Row wrap>
                  <Button tone="primary" onClick={() => void save()} disabled={saving}>
                    {saving ? '保存中…' : editingId ? '保存修改' : '创建'}
                  </Button>
                  <Button tone="ghost" onClick={cancel} disabled={saving}>
                    取消
                  </Button>
                </Row>
                <Toggle
                  label="启用"
                  id="sched-enabled"
                  hint="停用后到点不触发，配置保留（下次启用从「现在」重新排期）。"
                  checked={draft.enabled}
                  onChange={(v) => setDraft({ ...draft, enabled: v })}
                />
              </Row>
            </div>
          ) : null}

          {tasks.length === 0 ? (
            <p className="f-set__hint">
              还没有定时任务。新建一条之后，即使关掉浏览器，服务端也会在到点时自动开跑。
            </p>
          ) : (
            <ul className="f-set__list">
              {tasks.map((t) => (
                <li key={t.id} className="f-set__sched-item">
                  <div className="f-set__sched-line">
                    <Badge tone={t.enabled ? 'ok' : 'dim'}>{t.enabled ? '启用' : '停用'}</Badge>
                    <strong className="f-set__sched-title">{t.title}</strong>
                    <span className="f-set__sched-when-text">
                      {t.enabled ? (
                        <span className="f-set__dim">
                          下次 {fmtLocal(t.next_run_at)}（{fmtCountdown(t.next_run_at, nowSecs)}）
                        </span>
                      ) : (
                        <span className="f-set__dim">已停用，不会触发</span>
                      )}
                    </span>
                  </div>
                  <div className="f-set__sched-line">
                    <span className="f-set__dim">{specSummary(t.kind, t.spec)}</span>
                    <code className="f-set__mono-clip" title={t.cwd}>
                      {t.cwd}
                    </code>
                    <span className="f-set__dim">已跑 {t.run_count} 次</span>
                    {t.last_run_status ? (
                      <span className="f-set__dim">
                        最近一次：
                        <Badge tone={lastRunTone(t.last_run_status)}>{t.last_run_status}</Badge>
                        {t.last_run_at ? ` ${fmtLocal(t.last_run_at)}` : ''}
                      </span>
                    ) : (
                      <span className="f-set__dim">还没触发过</span>
                    )}
                  </div>
                  {t.last_run_error ? (
                    <div className="f-set__sched-line">
                      <span className="f-set__err">执行失败：{t.last_run_error.slice(0, 160)}</span>
                    </div>
                  ) : null}
                  {t.last_error ? (
                    <div className="f-set__sched-line">
                      <span className="f-set__err">触发失败：{t.last_error}</span>
                    </div>
                  ) : null}
                  {t.last_skip_reason ? (
                    <div className="f-set__sched-line">
                      <span className="f-set__dim">
                        上次到点被跳过（{t.last_skip_at ? fmtLocal(t.last_skip_at) : '时间未知'}）：
                        {t.last_skip_reason}
                      </span>
                    </div>
                  ) : null}
                  <div className="f-set__sched-line f-set__sched-actions">
                    <Button size="sm" tone="ghost" disabled={busy === t.id} onClick={() => void runNow(t)}>
                      {busy === t.id ? '启动中…' : '立即运行'}
                    </Button>
                    <Button size="sm" tone="ghost" disabled={busy === t.id} onClick={() => void toggle(t)}>
                      {t.enabled ? '停用' : '启用'}
                    </Button>
                    <Button size="sm" tone="ghost" disabled={draft !== null} onClick={() => startEdit(t)}>
                      编辑
                    </Button>
                    {t.session_id ? (
                      <Button
                        size="sm"
                        tone="ghost"
                        onClick={() => navigate({ view: 'thread', sessionId: t.session_id! })}
                      >
                        打开会话
                      </Button>
                    ) : null}
                    <span className="f-set__spacer" />
                    <Button
                      size="sm"
                      tone={confirmDelete === t.id ? 'danger' : 'ghost'}
                      disabled={busy === t.id}
                      onClick={() => void remove(t)}
                    >
                      {confirmDelete === t.id ? '确认删除' : '删除'}
                    </Button>
                  </div>
                </li>
              ))}
            </ul>
          )}
          <p className="f-set__hint">
            上一次还在跑时会<strong>跳过</strong>本次而不是排队；停机期间错过的时刻不补跑。
          </p>
        </>
      )}
    </Section>
  )
}

/** 时间选择（原生 `type="time"`：键盘可用、移动端有原生选择器，不让用户手打冒号）。 */
function TimeField({
  id,
  label = '几点',
  value,
  onChange,
}: {
  id: string
  label?: string
  value: string
  onChange: (v: string) => void
}) {
  const [h, m] = splitTime(value)
  return (
    <Field
      label={label}
      id={id}
      hint="本机时区。"
      control={
        <input
          className="u-input f-set__sched-time"
          id={id}
          type="time"
          value={`${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}`}
          onChange={(e) => onChange(e.target.value)}
        />
      }
    />
  )
}
