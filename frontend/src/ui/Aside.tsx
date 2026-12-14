/** 右栏：待办 / 队友（子代理）/ Git / 运行时读数。全部是服务端读数，客户端只投影。 */
import { api } from '../lib/api'
import { fmtBytes, pickArray } from '../lib/fmt'
import { usePoll } from '../lib/hooks'
import type { GitView, SessionRow, SubagentRow, TodoItem } from '../lib/types'

const MARK: Record<string, string> = {
  pending: '○',
  in_progress: '◐',
  completed: '✓',
  cancelled: '✕',
}

export function Aside({ session, onPickSession }: { session: SessionRow | null; onPickSession: (id: string) => void }) {
  const sid = session?.id ?? ''
  const todos = usePoll(
    async () => (sid ? pickArray<TodoItem>(await api.todos(sid)) : []),
    [sid],
    5000,
    Boolean(sid),
  )
  const subs = usePoll(
    async () => (sid ? pickArray<SubagentRow>(await api.subagents(sid)) : []),
    [sid],
    5000,
    Boolean(sid),
  )
  const git = usePoll(async () => (sid ? await api.git(sid) : null), [sid], 8000, Boolean(sid))
  const health = usePoll(() => api.health(), [], 6000)

  const todoList: TodoItem[] = todos.data ?? []
  const done = todoList.filter((t) => t.status === 'completed').length
  const subsList: SubagentRow[] = subs.data ?? []
  const g: GitView | null = git.data ?? null
  const h = health.data

  return (
    <aside className="aside" aria-label="会话读数">
      <section className="card">
        <div className="card__head">
          <span className="card__title">待办</span>
          <span className="card__meta">
            {todoList.length ? `${done}/${todoList.length}` : '—'}
          </span>
        </div>
        {todoList.length === 0 ? (
          <p className="set__rowhint">没有待办清单</p>
        ) : (
          <ul className="list">
            {todoList.map((t, i) => (
              <li
                key={t.id ?? i}
                className={`todo${t.status === 'completed' ? ' todo--done' : t.status === 'in_progress' ? ' todo--doing' : ''}`}
              >
                <span className="todo__mark">{MARK[t.status ?? ''] ?? '○'}</span>
                <span>{String(t.content ?? t.text ?? '')}</span>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">队友</span>
          <span className="card__meta">{subsList.length || '—'}</span>
        </div>
        {subsList.length === 0 ? (
          <p className="set__rowhint">没有派出的队友</p>
        ) : (
          <ul className="list">
            {subsList.map((s, i) => (
              <li key={s.id ?? i} className="list__row">
                <b
                  style={{ cursor: s.id ? 'pointer' : undefined }}
                  onClick={() => s.id && onPickSession(s.id)}
                  title={s.summary ?? ''}
                >
                  {s.title ?? s.name ?? s.id}
                </b>
                <span className="app__grow" />
                <span className="badge">{s.status ?? ''}</span>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">Git</span>
          <span className="card__meta">{g?.branch ?? '—'}</span>
        </div>
        {!g ? (
          <p className="set__rowhint">读不到工作区状态</p>
        ) : (
          <>
            <p className="set__rowhint">{g.clean ? '工作区干净' : `${g.changes?.length ?? 0} 个改动`}</p>
            <ul className="list" style={{ marginTop: 8 }}>
              {(g.changes ?? []).slice(0, 12).map((c, i) => (
                <li key={i} className="gitrow">
                  <span className="gitrow__xy">{c.xy ?? ''}</span>
                  <span className="gitrow__path">{c.path ?? ''}</span>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>

      <section className="card">
        <div className="card__head">
          <span className="card__title">运行</span>
          <span className="card__meta">{h ? `up ${Math.round(h.uptime_secs / 60)}m` : '—'}</span>
        </div>
        {!h ? (
          <p className="set__rowhint">读不到运行时读数</p>
        ) : (
          <dl className="kv">
            <dt>连接</dt>
            <dd>{h.status === 'ok' ? '正常' : h.status}</dd>
            <dt>运行中</dt>
            <dd>{h.runs.active_entries} · 排队 {h.runs.queued_total}</dd>
            <dt>MCP</dt>
            <dd>
              {h.mcp.connected}/{h.mcp.total} 已连
            </dd>
            <dt>插件</dt>
            <dd>
              {h.plugins.connected}/{h.plugins.total}
            </dd>
            <dt>库</dt>
            <dd className="mono">{fmtBytes(h.db.main_bytes)} · v{h.db.schema_version}</dd>
            <dt>内存</dt>
            <dd className="mono">{fmtBytes(h.rss_bytes)}</dd>
            <dt>构建</dt>
            <dd className="mono">{h.frontend_build ?? h.version}</dd>
          </dl>
        )}
      </section>
    </aside>
  )
}
