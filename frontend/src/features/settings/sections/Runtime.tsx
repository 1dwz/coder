/** 设置 → 运行：健康读数、常驻循环、全局任务历史、全部后台任务（只读 + 终止）。 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { fmtBytes } from '../../../text/fmt'
import { describeError, usePoll } from '../../../state/hooks'
import type { TaskRow } from '../../../api/types'
import { Badge, Button, Spinner } from '../../../components/kit'

const REASON_LABEL: Record<string, string> = {
  db_probe_failed: '数据库探针失败',
  integrity_check_failed: '完整性校验未通过',
  resident_stalled: '常驻任务停摆',
}

function reasonLabel(code: string): string {
  const label = REASON_LABEL[code]
  return label ? `${code}（${label}）` : code
}

export function Runtime({
  sessionId,
  onOpenSession,
}: {
  sessionId: string | null
  onOpenSession: (id: string) => void
}) {
  const { data, error, reload } = usePoll(() => api.health(), [], 4000)
  if (error) {
    return (
      <>
        <h3 className="set__h2">运行</h3>
        <p className="set__desc">服务端进程的现场读数（只读）。</p>
        <p className="notice notice--err">读取运行时失败：{error}</p>
        <div style={{ marginTop: 10 }}>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </div>
      </>
    )
  }
  if (!data) return <Spinner label="读取运行时" />
  const degraded = data.status !== 'ok'
  const reasons = data.degraded_because ?? []
  const mcpFailures = data.mcp.failed_detail ?? []
  const pluginFailures = data.plugins.failed_detail ?? []
  return (
    <>
      <h3 className="set__h2">运行</h3>
      <p className="set__desc">服务端进程的现场读数（只读）。</p>
      {degraded ? (
        <p className="notice notice--err">
          已降级（{data.status}）：
          {reasons.length ? reasons.map(reasonLabel).join('；') : '后端未给出原因码'}
        </p>
      ) : null}
      <section className="set__section">
        <dl className="kv">
          <dt>状态</dt>
          <dd>
            {data.status === 'ok' ? <Badge tone="ok">正常</Badge> : <Badge tone="err">已降级</Badge>}{' '}
            <span className="mono">{data.status}</span>
          </dd>
          <dt>版本</dt>
          <dd className="mono">{data.version}</dd>
          <dt>前端构建</dt>
          <dd className="mono">{data.frontend_build ?? '—'}</dd>
          <dt>运行时长</dt>
          <dd>{Math.round(data.uptime_secs / 60)} 分钟</dd>
          <dt>内存</dt>
          <dd className="mono">{data.rss_bytes === null ? '不可测' : fmtBytes(data.rss_bytes)}</dd>
          <dt>数据库</dt>
          <dd className="mono">
            {fmtBytes(data.db.main_bytes)} · schema{' '}
            {data.db.schema_version === null ? '未知' : `v${data.db.schema_version}`} ·{' '}
            {data.db.integrity_ok === null
              ? '尚未校验'
              : data.db.integrity_ok
                ? '校验通过'
                : '校验失败'}
          </dd>
          <dt>消息</dt>
          <dd>
            {data.messages.total ?? '—'} 条 · 图片{' '}
            {data.messages.images_bytes === null ? '—' : fmtBytes(data.messages.images_bytes)}
          </dd>
          <dt>任务</dt>
          <dd>
            活跃 {data.runs.active_entries} · 排队 {data.runs.queued_total ?? '—'} · 后台{' '}
            {data.tasks.running}
          </dd>
        </dl>
      </section>
      {mcpFailures.length > 0 || pluginFailures.length > 0 ? (
        <section className="set__section">
          <h3>失败明细</h3>
          {mcpFailures.map((f, i) => (
            <p className="notice notice--warn" key={`mcp-${f.name}-${i}`}>
              MCP {f.name}
              {f.kind ? `（${f.kind}）` : ''}：{f.error}
            </p>
          ))}
          {pluginFailures.map((f, i) => (
            <p className="notice notice--warn" key={`plugin-${f.name}-${i}`}>
              插件 {f.name}：{f.error}
            </p>
          ))}
        </section>
      ) : null}
      <section className="set__section">
        <h3>常驻任务</h3>
        <p>
          每个常驻循环的最近一次心跳（共 {data.residents.total} 个
          {data.residents.omitted > 0 ? `，另有 ${data.residents.omitted} 个未列出` : ''}）。
        </p>
        <ul className="list">
          {data.residents.list.map((r) => (
            <li
              className="list__row"
              key={r.name}
              title={r.last_failure ?? r.last_panic ?? undefined}
            >
              <b>{r.name}</b>
              {r.failed_rounds > 0 ? (
                <span className="set__failcount">{r.failed_rounds} 轮失败</span>
              ) : null}
              {r.panics > 0 ? <span className="set__failcount">{r.panics} 次 panic</span> : null}
              <span className="app__grow" />
              <span>{r.age_secs}s 前</span>
              {r.stalled ? <Badge tone="err">卡住</Badge> : <Badge tone="ok">正常</Badge>}
            </li>
          ))}
        </ul>
        {data.residents.list
          .filter((r) => r.stalled && (r.last_failure || r.last_panic))
          .map((r) => (
            <p className="notice notice--warn" key={`stalled-${r.name}`}>
              {r.name} 停摆：{r.last_failure ?? r.last_panic}
            </p>
          ))}
      </section>
      <RunsSection sessionId={sessionId} onOpenSession={onOpenSession} />
      <BackgroundTasks />
    </>
  )
}

const TERMINAL = new Set(['done', 'error', 'cancelled', 'interrupted'])

function runTone(status: string): 'ok' | 'warn' | 'err' | 'dim' {
  if (status === 'error' || status === 'interrupted') return 'err'
  if (status === 'running' || status === 'pending') return 'warn'
  if (TERMINAL.has(status)) return 'dim'
  return 'ok'
}

function RunsSection({
  sessionId,
  onOpenSession,
}: {
  sessionId: string | null
  onOpenSession: (id: string) => void
}) {
  const [scope, setScope] = useState<'session' | 'all'>(sessionId ? 'session' : 'all')
  const [status, setStatus] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const { data, error, reload } = usePoll(
    () =>
      api.runs({
        sessionId: scope === 'session' && sessionId ? sessionId : null,
        status: status || undefined,
        limit: 50,
      }),
    [scope, status, sessionId],
    6000,
  )

  const act = async (id: string, fn: () => Promise<unknown>, label: string) => {
    setBusy(id + label)
    setErr(null)
    try {
      await fn()
      reload()
    } catch (e) {
      setErr(`${label}失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  return (
    <section className="set__section">
      <div className="set__row" style={{ borderTop: 0, paddingTop: 0, flexWrap: 'wrap' }}>
        <div className="set__rowmain">
          <h3>任务历史</h3>
          <p>全局任务列表（按创建时间倒序，最多 50 条）；终态任务可重试，活跃任务可取消。</p>
        </div>
        <select
          className="modelhead__select"
          aria-label="任务范围"
          value={scope}
          onChange={(e) => setScope(e.target.value as 'session' | 'all')}
        >
          <option value="session" disabled={!sessionId}>
            当前会话
          </option>
          <option value="all">全部会话</option>
        </select>
        <select
          className="modelhead__select"
          aria-label="任务状态过滤"
          value={status}
          onChange={(e) => setStatus(e.target.value)}
        >
          <option value="">全部状态</option>
          <option value="pending,running">进行中 / 排队</option>
          <option value="error,interrupted">失败 / 中断</option>
          <option value="done">已完成</option>
          <option value="cancelled">已取消</option>
        </select>
        <Button size="sm" tone="ghost" onClick={reload}>
          刷新
        </Button>
      </div>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {error ? (
        <>
          <p className="notice notice--err">读取任务历史失败：{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : !data ? (
        <Spinner label="读取任务历史" />
      ) : (
        <>
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', marginBottom: 8 }}>
            <Badge>活跃 run {data.stats.active}</Badge>
            <Badge>排队 {data.stats.queued ?? '—'}</Badge>
            <Badge>活跃 entry {data.stats.active_entries}</Badge>
          </div>
          {data.runs.length === 0 ? (
            <p className="set__rowhint">没有任务记录</p>
          ) : (
            <div className="list">
              {data.runs.map((r) => {
                const active = r.status === 'pending' || r.status === 'running'
                return (
                  <div key={r.id} className="list__row" style={{ flexWrap: 'wrap' }}>
                    <Badge tone={runTone(r.status)}>{r.status}</Badge>
                    <button
                      type="button"
                      className="linkbtn"
                      title={`打开会话 ${r.session_id}`}
                      onClick={() => onOpenSession(r.session_id)}
                    >
                      {r.user_content.trim().slice(0, 60) || r.id.slice(0, 8)}
                    </button>
                    <span className="set__rowhint mono">{r.created_at.replace('T', ' ').slice(0, 16)}</span>
                    {r.error ? <span className="notice notice--err" style={{ padding: '2px 6px' }}>{r.error.slice(0, 120)}</span> : null}
                    <span className="app__grow" />
                    {active ? (
                      <Button
                        size="sm"
                        tone="ghost"
                        disabled={busy === r.id + '取消'}
                        onClick={() => void act(r.id, () => api.cancel(r.id), '取消')}
                      >
                        取消
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        tone="ghost"
                        disabled={busy === r.id + '重试'}
                        onClick={() => void act(r.id, () => api.retryRun(r.id), '重试')}
                      >
                        重试
                      </Button>
                    )}
                  </div>
                )
              })}
            </div>
          )}
        </>
      )}
    </section>
  )
}

function BackgroundTasks() {
  const { data, error, reload } = usePoll(() => api.tasks(undefined, 30), [], 5000)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [open, setOpen] = useState<Record<string, boolean>>({})

  const kill = async (t: TaskRow) => {
    setBusy(t.id)
    setErr(null)
    try {
      await api.cancelTask(t.id)
      reload()
    } catch (e) {
      setErr(`终止后台任务失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  return (
    <section className="set__section">
      <div className="set__row" style={{ borderTop: 0, paddingTop: 0 }}>
        <div className="set__rowmain">
          <h3>后台任务</h3>
          <p>
            background_run 启动的 shell 进程（本次进程启动以来；重启即清空）。终止会结束整个进程树。
          </p>
        </div>
        <Button size="sm" tone="ghost" onClick={reload}>
          刷新
        </Button>
      </div>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {error ? (
        <>
          <p className="notice notice--err">读取后台任务失败：{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : !data ? (
        <Spinner label="读取后台任务" />
      ) : data.tasks.length === 0 ? (
        <p className="set__rowhint">当前没有后台任务</p>
      ) : (
        <div className="list">
          {data.tasks.map((t) => {
            const expanded = open[t.id] === true
            const hasTail = Boolean(t.stdout_tail?.trim() || t.stderr_tail?.trim())
            return (
              <div key={t.id} className="list__row" style={{ flexWrap: 'wrap' }}>
                <Badge tone={t.status === 'running' ? 'warn' : t.status === 'failed' ? 'err' : 'dim'}>
                  {t.status}
                </Badge>
                <span className="mono" style={{ overflowWrap: 'anywhere', maxWidth: '100%' }} title={t.command}>
                  {t.command}
                </span>
                <span className="set__rowhint">
                  {t.duration_ms > 0 ? `${(t.duration_ms / 1000).toFixed(1)}s` : ''}
                  {t.exit_code !== null && t.exit_code !== undefined ? ` · 退出码 ${t.exit_code}` : ''}
                  {t.output_truncated ? ' · 输出已截断' : ''}
                </span>
                <span className="app__grow" />
                {hasTail ? (
                  <Button
                    size="sm"
                    tone="ghost"
                    onClick={() => setOpen((o) => ({ ...o, [t.id]: !o[t.id] }))}
                  >
                    {expanded ? '收起输出' : '查看输出'}
                  </Button>
                ) : null}
                {t.status === 'running' ? (
                  <Button
                    size="sm"
                    tone="ghost"
                    disabled={busy === t.id}
                    onClick={() => void kill(t)}
                  >
                    {busy === t.id ? '终止中…' : '终止'}
                  </Button>
                ) : null}
                {expanded ? (
                  <pre className="inv__preview" style={{ flexBasis: '100%', maxHeight: '24vh', overflow: 'auto' }}>
                    {t.stdout_tail?.trim() || '（无标准输出）'}
                    {t.stderr_tail?.trim() ? `\n[stderr]\n${t.stderr_tail}` : ''}
                  </pre>
                ) : null}
              </div>
            )
          })}
        </div>
      )}
    </section>
  )
}
