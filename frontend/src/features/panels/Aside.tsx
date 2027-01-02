/** 右栏：待办 / 队友 / 后台任务 / Git / 运行时读数。全部是服务端读数，客户端只投影。 */
import { useState } from 'react'

import { api } from '../../api/client'
import { fmtAt, fmtBytes, fmtDuration } from '../../text/fmt'
import { describeError, usePoll } from '../../state/hooks'
import type { GitView, SessionRow, SubagentRow, TaskRow } from '../../api/types'
import {
  CONFIRM_MS,
  canDelete,
  canStop,
  confirmStep,
  deleteLabel,
  expandedSummary,
  statusLabel,
  statusTone,
  summaryFirstLine,
} from './teammate-row'

const MARK: Record<string, string> = {
  pending: '○',
  in_progress: '◐',
  completed: '✓',
}

const REASON_LABEL: Record<string, string> = {
  db_probe_failed: '数据库探针失败',
  integrity_check_failed: '完整性校验未通过',
  resident_stalled: '常驻任务停摆',
}

function reasonLabel(code: string): string {
  const label = REASON_LABEL[code]
  return label ? `${code}（${label}）` : code
}

function LoadError({
  label,
  error,
  onRetry,
}: {
  label: string
  error: string
  onRetry: () => void
}) {
  return (
    <>
      <p className="notice notice--err">
        {label}失败：{error}
      </p>
      <button type="button" className="btn btn--ghost btn--sm" onClick={onRetry}>
        重新读取
      </button>
    </>
  )
}

/** 命令只显示首行：多行命令在 140px 宽的卡片里会把整块顶长。 */
export function firstLine(s: string, max = 90): string {
  const line = (s ?? '').split('\n')[0] ?? ''
  return line.length > max ? `${line.slice(0, max)}…` : line
}

export function Aside({
  session,
  onPickSession,
}: {
  session: SessionRow | null
  onPickSession: (id: string) => void
}) {
  const sid = session?.id ?? ''
  const todos = usePoll(
    async () => (sid ? await api.todos(sid) : null),
    [sid],
    5000,
    Boolean(sid),
  )
  const subs = usePoll(
    async () => (sid ? await api.subagents(sid) : null),
    [sid],
    5000,
    Boolean(sid),
  )
  // 后台任务只活在**本次进程**里（`durable:false`），但右栏只展示**当前会话名下**的任务：
  // 全局清单保留在设置页「运行 → 后台任务」（不带 session_id）。
  const tasks = usePoll(
    async () => (sid ? await api.tasks('running', 10, sid) : null),
    [sid],
    4000,
    Boolean(sid),
  )
  const git = usePoll(async () => (sid ? await api.git(sid) : null), [sid], 8000, Boolean(sid))
  const health = usePoll(() => api.health(), [], 6000)

  const [killErr, setKillErr] = useState<string | null>(null)
  const [killing, setKilling] = useState<string | null>(null)
  const [subsErr, setSubsErr] = useState<string | null>(null)
  const [subsActing, setSubsActing] = useState<string | null>(null)
  const [confirmDel, setConfirmDel] = useState<string | null>(null)

  const todoList = todos.data?.todos?.todos ?? []
  const done = todoList.filter((t) => t.status === 'completed').length
  const stale = todos.data?.todos ? todos.data.active === false : false
  const subsList: SubagentRow[] = subs.data?.teammates ?? []
  const running: TaskRow[] = tasks.data?.tasks ?? []
  const g: GitView | null = git.data ?? null
  const h = health.data

  const gitHeadline = git.error
    ? '—'
    : !g
      ? '—'
      : g.ok === false
        ? '读取失败'
        : g.repo === false
          ? '非仓库'
          : (g.branch ?? '—')
  const gitCounts = g?.counts
  const gitFiles = g?.files ?? []

  const kill = async (id: string) => {
    setKilling(id)
    setKillErr(null)
    try {
      await api.cancelTask(id)
      tasks.reload()
    } catch (e) {
      setKillErr(describeError(e))
    } finally {
      setKilling(null)
    }
  }

  const stopTeammate = async (s: SubagentRow) => {
    const runId = (s.run_id ?? '').trim()
    if (!canStop(s) || !runId || subsActing === s.session_id) return
    setSubsActing(s.session_id)
    setSubsErr(null)
    try {
      await api.cancel(runId)
      // 不本地改 status：服务器权威，重拉名册看真实终态。
      subs.reload()
    } catch (e) {
      setSubsErr(describeError(e))
    } finally {
      setSubsActing(null)
    }
  }

  const deleteTeammate = async (s: SubagentRow) => {
    if (!canDelete(s) || subsActing === s.session_id) return
    const step = confirmStep(confirmDel, s.session_id)
    setConfirmDel(step.armed)
    if (!step.fire) {
      window.setTimeout(() => setConfirmDel((c) => (c === s.session_id ? null : c)), CONFIRM_MS)
      return
    }
    setSubsActing(s.session_id)
    setSubsErr(null)
    try {
      await api.deleteSession(s.session_id)
      subs.reload()
    } catch (e) {
      setSubsErr(describeError(e))
    } finally {
      setSubsActing(null)
    }
  }

  return (
    <aside className="aside" aria-label="会话读数">
      <section className="card">
        <div className="card__head">
          <span className="card__title">待办</span>
          <span className="card__meta">
            {todos.error ? '—' : todoList.length ? `${done}/${todoList.length}` : '—'}
          </span>
        </div>
        {!sid ? (
          <p className="set__rowhint">未选择会话</p>
        ) : todos.error ? (
          <LoadError label="读取待办" error={todos.error} onRetry={todos.reload} />
        ) : !todos.data ? (
          <p className="skel" role="status" aria-label="读取中" />
        ) : (
          <>
            {stale ? <p className="set__rowhint">上次任务留下的清单</p> : null}
            {todoList.length === 0 ? (
              <p className="set__rowhint">没有待办清单</p>
            ) : (
              <ul className="list">
                {todoList.map((t, i) => (
                  <li
                    key={t.id ?? i}
                    className={`todo${t.status === 'completed' ? ' todo--done' : t.status === 'in_progress' ? ' todo--doing' : ''}`}
                  >
                    <span className="todo__mark">{MARK[t.status] ?? '○'}</span>
                    <span>{t.content}</span>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">队友</span>
          <span className="card__meta">
            {subs.error ? '—' : subsList.length ? `${subs.data?.active ?? 0}/${subsList.length}` : '—'}
          </span>
        </div>
        {subsErr ? <p className="notice notice--err">{subsErr}</p> : null}
        {!sid ? (
          <p className="set__rowhint">未选择会话</p>
        ) : subs.error ? (
          <LoadError label="读取队友" error={subs.error} onRetry={subs.reload} />
        ) : !subs.data ? (
          <p className="skel" role="status" aria-label="读取中" />
        ) : subsList.length === 0 ? (
          <p className="set__rowhint">没有派出的队友</p>
        ) : (
          <ul className="list">
            {subsList.map((s) => {
              const full = expandedSummary(s)
              const busy = subsActing === s.session_id
              // 失败原因只在 status=error 的行上显示；截到小字一行（完整原因在 tooltip，
              // 也不把 4000 字原文铺进右栏）。非失败行即使残留 error 也不显示。
              const err = (s.error ?? '').trim()
              return (
                <li key={s.session_id} className="teamrow">
                  <div className="teamrow__head">
                    <button
                      type="button"
                      className="linkbtn"
                      onClick={() => onPickSession(s.session_id)}
                      title={s.role ?? undefined}
                    >
                      {s.name || s.session_id}
                    </button>
                    <span className={`badge teamrow__state teamrow__state--${statusTone(s)}`}>
                      {statusLabel(s)}
                    </span>
                  </div>
                  <div className="teamrow__actions">
                    {canStop(s) ? (
                      <button
                        type="button"
                        className="btn btn--ghost btn--sm"
                        disabled={busy}
                        onClick={() => void stopTeammate(s)}
                      >
                        {busy ? '停止中' : '停止'}
                      </button>
                    ) : null}
                    {canDelete(s) ? (
                      <button
                        type="button"
                        className="btn btn--ghost btn--sm"
                        disabled={busy}
                        onClick={() => void deleteTeammate(s)}
                      >
                        {deleteLabel(confirmDel, s.session_id)}
                      </button>
                    ) : null}
                  </div>
                  {s.status === 'error' && err ? (
                    <p
                      className="teamrow__details teamrow__summary"
                      title={err.length > 600 ? `${err.slice(0, 600)}…` : err}
                    >
                      {firstLine(err, 160)}
                    </p>
                  ) : null}
                  {full ? (
                    <details className="teamrow__details">
                      <summary>{summaryFirstLine(full)}</summary>
                      <p className="teamrow__summary">{full}</p>
                    </details>
                  ) : null}
                </li>
              )
            })}
          </ul>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">后台任务（本会话）</span>
          <span className="card__meta">
            {tasks.error ? '—' : tasks.data ? `${tasks.data.stats.running}/${tasks.data.stats.total}` : '—'}
          </span>
        </div>
        {killErr ? <p className="notice notice--err">{killErr}</p> : null}
        {!sid ? (
          <p className="set__rowhint">未选择会话</p>
        ) : tasks.error ? (
          <LoadError label="读取后台任务" error={tasks.error} onRetry={tasks.reload} />
        ) : !tasks.data ? (
          <p className="skel" role="status" aria-label="读取中" />
        ) : running.length === 0 ? (
          <p className="set__rowhint">本会话没有在跑的后台命令</p>
        ) : (
          <ul className="list">
            {running.map((t) => (
              <li key={t.id} className="taskrow">
                <span className="taskrow__cmd mono" title={t.command}>
                  {firstLine(t.command)}
                </span>
                <span className="taskrow__meta">{fmtDuration(t.duration_ms)}</span>
                <button
                  type="button"
                  className="btn btn--ghost btn--sm"
                  disabled={killing === t.id}
                  onClick={() => void kill(t.id)}
                >
                  {killing === t.id ? '终止中' : '终止'}
                </button>
              </li>
            ))}
          </ul>
        )}
        {!tasks.error && tasks.data && !tasks.data.durable ? (
          <p className="set__rowhint">只含本会话、本次进程启动以来的任务（全局清单见设置 → 运行）</p>
        ) : null}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">Git</span>
          <span className="card__meta">{gitHeadline}</span>
        </div>
        {!sid ? (
          <p className="set__rowhint">未选择会话</p>
        ) : git.error ? (
          <LoadError label="读取工作区状态" error={git.error} onRetry={git.reload} />
        ) : !g ? (
          <p className="skel" role="status" aria-label="读取中" />
        ) : g.ok === false ? (
          <LoadError label="读取 Git 状态" error={g.error ?? '后端未给出原因'} onRetry={git.reload} />
        ) : g.repo === false ? (
          <p className="set__rowhint">{g.reason ?? '这个工作区不在 git 仓库里'}</p>
        ) : (
          <>
            <p className="set__rowhint">
              {!gitCounts
                ? '后端未给出改动计数'
                : gitCounts.changed > 0
                  ? `${gitCounts.changed} 个改动（已暂存 ${gitCounts.staged} · 未暂存 ${gitCounts.unstaged} · 未跟踪 ${gitCounts.untracked}${gitCounts.conflicted ? ` · 冲突 ${gitCounts.conflicted}` : ''}）`
                  : '工作区干净'}
              {typeof g.out_of_scope === 'number' && g.out_of_scope > 0
                ? ` · 工作区外还有 ${g.out_of_scope} 条未计入`
                : ''}
              {typeof g.more === 'number' && g.more > 0 ? ` · 还有 ${g.more} 条未列出` : ''}
            </p>
            <ul className="list" style={{ marginTop: 8 }}>
              {gitFiles.slice(0, 12).map((c) => (
                <li key={c.path} className="gitrow">
                  <span className="gitrow__xy">{`${c.x}${c.y}`.replaceAll('.', '·')}</span>
                  <span className="gitrow__path" title={c.path}>
                    {c.path}
                  </span>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">运行</span>
          <span className="card__meta">
            {health.error
              ? '读取失败'
              : h
                ? h.status === 'ok'
                  ? `up ${Math.round(h.uptime_secs / 60)}m`
                  : '已降级'
                : '—'}
          </span>
        </div>
        {health.error ? (
          <LoadError label="读取运行时" error={health.error} onRetry={health.reload} />
        ) : !h ? (
          <p className="skel" role="status" aria-label="读取中" />
        ) : (
          <>
            {h.status !== 'ok' ? (
              <p className="notice notice--err">
                已降级（{h.status}）：
                {(h.degraded_because ?? []).length
                  ? (h.degraded_because ?? []).map(reasonLabel).join('；')
                  : '后端未给出原因码'}
              </p>
            ) : null}
            <dl className="kv">
              <dt>连接</dt>
              <dd>{h.status === 'ok' ? '正常' : h.status === 'degraded' ? '已降级' : h.status}</dd>
              <dt>运行中</dt>
              <dd>
                {h.runs.active_entries} · 排队 {h.runs.queued_total ?? '—'}
              </dd>
              <dt>MCP</dt>
              <dd>
                {h.mcp.connected}/{h.mcp.total} 已连
                {h.mcp.failed > 0 ? ` · ${h.mcp.failed} 失败` : ''}
              </dd>
              <dt>插件</dt>
              <dd>
                {h.plugins.connected}/{h.plugins.total}
                {h.plugins.failed > 0 ? ` · ${h.plugins.failed} 失败` : ''}
              </dd>
              <dt>库</dt>
              <dd className="mono">
                {fmtBytes(h.db.main_bytes)} ·{' '}
                {h.db.schema_version === null ? 'schema 未知' : `v${h.db.schema_version}`}
              </dd>
              <dt>内存</dt>
              <dd className="mono">{h.rss_bytes === null ? '不可测' : fmtBytes(h.rss_bytes)}</dd>
              <dt>构建</dt>
              <dd className="mono">{h.frontend_build ?? h.version}</dd>
              <dt>启动</dt>
              <dd className="mono">
                {h.uptime_secs > 0 ? fmtAt(Math.round(Date.now() / 1000) - h.uptime_secs) : '—'}
              </dd>
            </dl>
            {(h.mcp.failed_detail ?? []).map((f, i) => (
              <p className="notice notice--warn" key={`mcp-${f.name}-${i}`}>
                MCP {f.name}
                {f.kind ? `（${f.kind}）` : ''}：{f.error}
              </p>
            ))}
            {(h.plugins.failed_detail ?? []).map((f, i) => (
              <p className="notice notice--warn" key={`plugin-${f.name}-${i}`}>
                插件 {f.name}：{f.error}
              </p>
            ))}
          </>
        )}
      </section>
    </aside>
  )
}
