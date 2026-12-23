/** 设置 → 运行：服务端进程现场读数 + 常驻循环心跳（只读）。 */
import { api } from '../../../api/client'
import { fmtBytes } from '../../../text/fmt'
import { usePoll } from '../../../state/hooks'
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

export function Runtime() {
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
              {r.failed_rounds > 0 ? <span>{r.failed_rounds} 轮失败</span> : null}
              {r.panics > 0 ? <span>{r.panics} 次 panic</span> : null}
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
    </>
  )
}
