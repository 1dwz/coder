/**
 * 设置 → 定时：计划任务式的排期控件（间隔 / 定时）。
 *
 * 界面只说两件事：**每隔多久**，或**哪些天的哪几个时刻**。表达式由
 * `features/settings/schedule-draft.ts` 生成（纯函数、有门禁），排期是否成立由服务端
 * `POST /api/schedules/preview` 回答——前端不另写一份 cron 解析。
 *
 * 新建表单在 `ScheduleForm`（本文件只留列表与行操作）。
 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { fmtAt, fmtRelative } from '../../../text/fmt'
import { usePoll } from '../../../state/hooks'
import type { ScheduleRow } from '../../../api/types'
import { describeSpec } from '../schedule-draft'
import { Badge, Button, IconButton } from '../../../components/kit'
import { ScheduleForm } from './ScheduleForm'

export function Schedules({
  sessionId,
  cwd,
  onOpenSession,
  registerCommit,
}: {
  sessionId: string | null
  cwd: string | null
  onOpenSession: (id: string) => void
  registerCommit?: (fn: (() => Promise<boolean>) | null) => void
}) {
  const { data, error, reload } = usePoll(() => api.schedules(), [], 8000)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [confirmId, setConfirmId] = useState<string | null>(null)
  const [editing, setEditing] = useState<ScheduleRow | null>(null)

  const rows = data?.tasks ?? []
  const limit = data?.limit ?? 0

  const fail = (e: unknown) =>
    setErr(e instanceof Error ? e.message : String(e))
  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3000)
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

  return (
    <>
      <h3 className="set__h2">定时任务</h3>
      <p className="set__desc">
        两种排期：间隔（每 N 分钟）或定时（每周几的哪几个时刻）。每次触发都会新建一条会话并跑一轮普通任务；
        停机期间不补跑。当前 {data ? `${rows.length}/${limit}` : '—'} 条。
        {sessionId ? '表单的工作目录默认取当前会话。' : '先打开一条会话，新建时就能自动带上工作目录。'}
      </p>
      {error ? (
        <>
          <p className="notice notice--err">{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : err ? (
        <p className="notice notice--err">{err}</p>
      ) : null}
      {notice ? <p className="notice">{notice}</p> : null}

      <section className="set__section">
        {!error && data && rows.length === 0 ? <p className="set__rowhint">还没有计划任务</p> : null}
        {!error && rows.map((s) => (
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
                  title="编辑标题 / 工作目录 / 指令 / 排期"
                  onClick={() => setEditing(s)}
                >
                  编辑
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

      {editing ? (
        <ScheduleForm
          key={editing.id}
          cwd={cwd}
          editing={editing}
          onRegisterCommit={registerCommit}
          onCreated={(m) => {
            reload()
            say(m)
          }}
          onEditingDone={() => setEditing(null)}
        />
      ) : null}
      {editing ? null : (
        <ScheduleForm
          cwd={cwd}
          onCreated={(m) => {
            // 与拆分前 `reload(); …; say(...)` 同序：先刷新列表，再给回执。
            reload()
            say(m)
          }}
        />
      )}
    </>
  )
}
