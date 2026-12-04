import { useMemo, useState } from 'react'

import type { ScheduleDraft, ScheduleKind, ScheduledTask } from '@/api/types'
import { navigate } from '@/app/routes'
import { useScheduleActions, useSessionActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useSchedules } from '@/state/query'
import { Badge, Button, Field, Row } from '@/ui'
import { Section, LoadError, Loading, Toggle, errText } from '@/features/settings/ui'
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
} from '@/features/settings/schedulesModel'

/**
 * 「定时」分区：把「工作目录 + 指令 + 排期」变成到点自动开跑的任务。
 *
 * # 为什么它不自己执行任务
 *
 * 到点触发发生在**服务端**（`boot.rs` 起的那条常驻循环），与这个界面开不开着毫无关系
 * ——关掉浏览器、切走会话、甚至刷新页面，该跑的都照跑。所以这里只做两件事：
 * 增删改配置、看读数。**没有任何前端定时器**：那会让「关了浏览器就不跑了」
 * 成为一件看起来正常的事。
 *
 * # 读数的口径
 *
 * - 「下次触发」与「还有多久」都来自服务端的 `next_run_at`（纪元秒）；倒计时是同一份
 *   读数换算的，不在本地递减（本地递减会与重新拉取打架，切换页面回来还会跳）。
 * - 「最近一次」读的是 `runs` 表的投影：状态徽标、失败原因都在那里，
 *   所以它永远与任务历史一致。
 *
 * # 三种「没跑成」必须分开显示
 *
 * ① `last_error` = 触发本身失败（会话建不出来 / 排期无法解析）；
 * ② `last_skip_reason` = 到点了但上一次还在跑（**正常现象**，不是故障）；
 * ③ `last_run_status=error` = 任务跑起来了但执行失败。
 * 混成一句「失败」会让用户去改一个根本没错的排期。
 */
export function SchedulesSection({ cwd }: { cwd: string | null }) {
  const { data, isLoading, error, refetch } = useSchedules()
  const actions = useScheduleActions()
  const sessions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)

  /** `null` = 表单收起；非 null 时是正在编辑的草稿。 */
  const [draft, setDraft] = useState<ScheduleDraft | null>(null)
  /** 正在编辑的行 id（`null` = 新建）。 */
  const [editingId, setEditingId] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [busy, setBusy] = useState<string | null>(null)
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null)
  /** 页面上「还有多久」的基准时刻：随每次渲染刷新，但**只在渲染期取一次**。 */
  const nowSecs = Math.floor(Date.now() / 1000)

  const tasks = data?.tasks ?? []
  const used = tasks.length
  const limit = data?.limit ?? 0
  const problems = useMemo(() => (draft ? draftProblems(draft) : []), [draft])

  const startCreate = () => {
    setEditingId(null)
    setDraft(emptyDraft(cwd))
  }

  const startEdit = (t: ScheduledTask) => {
    setEditingId(t.id)
    setDraft(draftFromTask(t))
  }

  const cancel = () => {
    setDraft(null)
    setEditingId(null)
  }

  const save = async () => {
    if (!draft) return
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
      title="定时任务"
      desc="到点按「工作目录 + 指令」自动开一轮普通任务。触发在服务端，关掉浏览器照跑。"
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
                hint="它同时是该任务专属会话的标题（会话列表里显示成「定时 · 标题」）。"
                control={
                  <input
                    className="u-input"
                    id="sched-title"
                    value={draft.title}
                    placeholder="每日构建巡检"
                    onChange={(e) => setDraft({ ...draft, title: e.target.value })}
                  />
                }
              />
              <Field
                label="工作目录"
                id="sched-cwd"
                hint="任务的会话 cwd：规则 / 记忆 / 技能 / 项目级 MCP 都按它解析。必须是已存在的绝对路径。"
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
                    onChange={(e) => setDraft({ ...draft, cwd: e.target.value })}
                  />
                }
              />
              <Field
                label="排期种类"
                id="sched-kind"
                control={
                  <select
                    className="u-input"
                    id="sched-kind"
                    value={draft.kind}
                    onChange={(e) => {
                      const kind = e.target.value as ScheduleKind
                      // 换种类时把排期换成该种类的合理默认值：保留 cron 字符串当间隔秒数
                      // 会被服务端拒绝（「需要整数秒数」），而用户此时并没有写错什么。
                      setDraft({
                        ...draft,
                        kind,
                        spec: kind === 'cron' ? '0 9 * * 1-5' : '3600',
                      })
                    }}
                  >
                    {KIND_OPTIONS.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                }
              />
              <Field
                label={draft.kind === 'cron' ? 'cron 表达式' : '间隔'}
                id="sched-spec"
                hint={
                  draft.kind === 'cron'
                    ? '分 时 日 月 周（本机时区）。支持 * 、a-b、*/n、a-b/n 与逗号枚举；日与周都限定时取「或」。'
                    : '秒数，最少 60；3600 = 每小时，86400 = 每天。'
                }
                suffix={draft.kind === 'cron' ? undefined : '秒'}
                control={
                  <input
                    className="u-input"
                    id="sched-spec"
                    value={draft.spec}
                    placeholder={draft.kind === 'cron' ? '0 9 * * 1-5' : '3600'}
                    onChange={(e) => setDraft({ ...draft, spec: e.target.value })}
                  />
                }
              />
              <Field
                label="任务指令"
                id="sched-prompt"
                hint="每次到点都会把它当作一条新的用户消息提交给 agent。写清「做什么 + 什么算做完」。"
                control={
                  <textarea
                    className="u-input f-set__sched-prompt"
                    id="sched-prompt"
                    rows={3}
                    value={draft.prompt}
                    placeholder="检查最近一次构建的日志，把失败的步骤与原因列出来；没有失败就只回一行「构建正常」。"
                    onChange={(e) => setDraft({ ...draft, prompt: e.target.value })}
                  />
                }
              />
              <Toggle
                label="启用"
                id="sched-enabled"
                hint="停用后到点不会触发，配置保留（下次启用从「现在」重新排期）。"
                checked={draft.enabled}
                onChange={(v) => setDraft({ ...draft, enabled: v })}
              />
              <Row wrap>
                <Button tone="primary" onClick={() => void save()} disabled={saving || problems.length > 0}>
                  {saving ? '保存中…' : editingId ? '保存修改' : '创建'}
                </Button>
                <Button tone="ghost" onClick={cancel} disabled={saving}>
                  取消
                </Button>
                {problems.length > 0 ? (
                  <span className="f-set__hint">{problems.join(' · ')}</span>
                ) : null}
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
                <li key={t.id} className="f-set__row f-set__row--wrap">
                  <Badge tone={t.enabled ? 'ok' : 'dim'}>{t.enabled ? '启用' : '停用'}</Badge>
                  <strong className="f-set__sched-title">{t.title}</strong>
                  <span className="f-set__dim">
                    {kindLabel(t.kind)} · {t.kind === 'interval' ? `每 ${fmtSeconds(Number(t.spec))}` : t.spec}
                  </span>
                  <code className="f-set__mono-clip" title={t.cwd}>
                    {t.cwd}
                  </code>
                  <span className="f-set__dim">
                    {t.enabled
                      ? `下次 ${fmtLocal(t.next_run_at)}（${fmtCountdown(t.next_run_at, nowSecs)}）`
                      : '已停用，不会触发'}
                    {' · 已跑 '}
                    {t.run_count} 次
                  </span>
                  {t.last_run_status ? (
                    <span className="f-set__dim">
                      最近一次：
                      <Badge tone={lastRunTone(t.last_run_status)}>{t.last_run_status}</Badge>
                      {t.last_run_at ? ` ${fmtLocal(t.last_run_at)}` : ''}
                    </span>
                  ) : (
                    <span className="f-set__dim">最近一次：—（还没触发过）</span>
                  )}
                  {t.last_run_error ? (
                    <span className="f-set__err">执行失败：{t.last_run_error.slice(0, 160)}</span>
                  ) : null}
                  {t.last_error ? <span className="f-set__err">触发失败：{t.last_error}</span> : null}
                  {t.last_skip_reason ? (
                    <span className="f-set__dim">
                      上次到点被跳过（{t.last_skip_at ? fmtLocal(t.last_skip_at) : '时间未知'}）：
                      {t.last_skip_reason}
                    </span>
                  ) : null}
                  <span className="f-set__spacer" />
                  {t.session_id ? (
                    <Button size="sm" tone="ghost" onClick={() => navigate({ view: 'thread', sessionId: t.session_id! })}>
                      打开会话
                    </Button>
                  ) : null}
                  <Button size="sm" tone="ghost" disabled={busy === t.id} onClick={() => void runNow(t)}>
                    {busy === t.id ? '启动中…' : '立即运行'}
                  </Button>
                  <Button size="sm" tone="ghost" disabled={busy === t.id} onClick={() => void toggle(t)}>
                    {t.enabled ? '停用' : '启用'}
                  </Button>
                  <Button size="sm" tone="ghost" disabled={draft !== null} onClick={() => startEdit(t)}>
                    编辑
                  </Button>
                  <Button
                    size="sm"
                    tone={confirmDelete === t.id ? 'danger' : 'ghost'}
                    disabled={busy === t.id}
                    onClick={() => void remove(t)}
                  >
                    {confirmDelete === t.id ? '确认删除' : '删除'}
                  </Button>
                </li>
              ))}
            </ul>
          )}
          <p className="f-set__hint">
            触发时的任务与手工提交的完全一样（同一套事件、终态、恢复）。上一次还在跑时会
            <strong>跳过</strong>
            本次而不是排队；停机期间错过的时刻不补跑——重启后从「现在」重算下一次。
          </p>
        </>
      )}
    </Section>
  )
}
