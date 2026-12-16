/** 设置 → 运行：服务端进程现场读数 + 常驻循环心跳（只读）。 */
import { api } from '../../../api/client'
import { fmtBytes } from '../../../text/fmt'
import { usePoll } from '../../../state/hooks'
import { Badge, Spinner } from '../../../components/kit'

export function Runtime() {
  const { data } = usePoll(() => api.health(), [], 4000)
  if (!data) return <Spinner label="读取运行时" />
  return (
    <>
      <h3 className="set__h2">运行</h3>
      <p className="set__desc">服务端进程的现场读数（只读）。</p>
      <section className="set__section">
        <dl className="kv">
          <dt>状态</dt>
          <dd>{data.status}</dd>
          <dt>版本</dt>
          <dd className="mono">{data.version}</dd>
          <dt>前端构建</dt>
          <dd className="mono">{data.frontend_build ?? '—'}</dd>
          <dt>运行时长</dt>
          <dd>{Math.round(data.uptime_secs / 60)} 分钟</dd>
          <dt>内存</dt>
          <dd className="mono">{fmtBytes(data.rss_bytes)}</dd>
          <dt>数据库</dt>
          <dd className="mono">
            {fmtBytes(data.db.main_bytes)} · schema v{data.db.schema_version} ·{' '}
            {data.db.integrity_ok ? '校验通过' : '校验失败'}
          </dd>
          <dt>消息</dt>
          <dd>
            {data.messages.total} 条 · 图片 {fmtBytes(data.messages.images_bytes)}
          </dd>
          <dt>任务</dt>
          <dd>
            活跃 {data.runs.active_entries} · 排队 {data.runs.queued_total} · 后台 {data.tasks.running}
          </dd>
        </dl>
      </section>
      <section className="set__section">
        <h3>常驻任务</h3>
        <p>每个常驻循环的最近一次心跳。</p>
        <ul className="list">
          {data.residents.list.map((r) => (
            <li className="list__row" key={r.name}>
              <b>{r.name}</b>
              <span className="app__grow" />
              <span>{r.age_secs}s 前</span>
              {r.stalled ? <Badge tone="err">卡住</Badge> : <Badge tone="ok">正常</Badge>}
            </li>
          ))}
        </ul>
      </section>
    </>
  )
}
