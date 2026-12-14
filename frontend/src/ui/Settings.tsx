/** 设置弹窗：通用 / 模型 / 角色 / 扩展 / 定时 / 运行。 */
import { useEffect, useState } from 'react'

import { api } from '../lib/api'
import { fmtBytes, fmtWhen, pickArray } from '../lib/fmt'
import { describeError, usePoll } from '../lib/hooks'
import type { AgentRow, McpServer, ModelCfg, ScheduleRow, Settings as SettingsDto } from '../lib/types'
import { Badge, Button, Field, IconButton, Segmented, Spinner, Toggle } from './kit'
import type { SettingsTab } from './Settings.types'

export type { SettingsTab }

const TABS = [
  ['general', '通用'],
  ['models', '模型'],
  ['agents', '角色'],
  ['ext', '扩展'],
  ['schedules', '定时'],
  ['runtime', '运行'],
] as const

export function Settings({
  tab,
  onTab,
  theme,
  onTheme,
  density,
  onDensity,
  fontScale,
  onFontScale,
  onClose,
}: {
  tab: SettingsTab
  onTab: (t: SettingsTab) => void
  theme: string
  onTheme: (t: string) => void
  density: string
  onDensity: (d: string) => void
  fontScale: number
  onFontScale: (v: number) => void
  onClose: () => void
}) {
  return (
    <div className="set">
      <nav className="set__nav" aria-label="设置分区">
        {TABS.map(([k, label]) => (
          <button
            key={k}
            type="button"
            className={`set__navitem${tab === k ? ' set__navitem--on' : ''}`}
            onClick={() => onTab(k)}
            aria-current={tab === k}
          >
            {label}
          </button>
        ))}
      </nav>
      <div className="set__body">
        {tab === 'general' ? (
          <General theme={theme} onTheme={onTheme} density={density} onDensity={onDensity} fontScale={fontScale} onFontScale={onFontScale} />
        ) : null}
        {tab === 'models' ? <Models /> : null}
        {tab === 'agents' ? <Agents /> : null}
        {tab === 'ext' ? <Extensions /> : null}
        {tab === 'schedules' ? <Schedules onClose={onClose} /> : null}
        {tab === 'runtime' ? <Runtime /> : null}
      </div>
    </div>
  )
}

function General({
  theme,
  onTheme,
  density,
  onDensity,
  fontScale,
  onFontScale,
}: {
  theme: string
  onTheme: (v: string) => void
  density: string
  onDensity: (v: string) => void
  fontScale: number
  onFontScale: (v: number) => void
}) {
  const { data } = usePoll(() => api.settings(), [], 0)
  return (
    <>
      <h3 className="set__h2">外观</h3>
      <p className="set__desc">这些偏好只存在本机浏览器，不写服务端设置。</p>
      <section className="set__section">
        <div className="set__grid">
          <Field label="主题">
            <Segmented
              ariaLabel="主题"
              value={theme}
              onChange={onTheme}
              options={[
                { value: 'dark', label: '深色' },
                { value: 'light', label: '浅色' },
                { value: 'night', label: '夜间' },
              ]}
            />
          </Field>
          <Field label="工具行密度">
            <Segmented
              ariaLabel="工具行密度"
              value={density}
              onChange={onDensity}
              options={[
                { value: 'compact', label: '紧凑' },
                { value: 'comfortable', label: '舒适' },
                { value: 'loose', label: '宽松' },
              ]}
            />
          </Field>
          <Field label={`正文字号 ${Math.round(fontScale * 100)}%`}>
            <input
              type="range"
              min={0.9}
              max={1.25}
              step={0.05}
              value={fontScale}
              onChange={(e) => onFontScale(Number(e.target.value))}
            />
          </Field>
        </div>
      </section>

      <h3 className="set__h2">局域网访问</h3>
      <p className="set__desc">同一网段的设备可以直接打开下面的地址；口令由服务端生成。</p>
      <section className="set__section">
        {data?.lan_enabled ? (
          <div className="list">
            {(data.lan_urls ?? []).map((u) => (
              <div key={u} className="list__row">
                <span className="mono" style={{ fontFamily: 'var(--font-mono)' }}>
                  {u}
                </span>
              </div>
            ))}
            <div className="list__row">
              <span>口令</span>
              <b style={{ fontFamily: 'var(--font-mono)' }}>{data.lan_token || '（未设置）'}</b>
            </div>
          </div>
        ) : (
          <p className="set__rowhint">局域网访问未开启（只监听本机回环）</p>
        )}
      </section>
    </>
  )
}

function Models() {
  const [models, setModels] = useState<ModelCfg[] | null>(null)
  const [active, setActive] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)

  useEffect(() => {
    void api
      .settings()
      .then((s) => {
        setModels(s.llm_models ?? [])
        setActive(s.llm_active ?? '')
      })
      .catch((e) => setErr(describeError(e)))
  }, [])

  const patch = (i: number, k: keyof ModelCfg, v: string | number | boolean) => {
    setModels((prev) => (prev ? prev.map((m, j) => (j === i ? { ...m, [k]: v } : m)) : prev))
  }

  const save = async () => {
    if (!models) return
    setErr(null)
    try {
      await api.saveSettings({ llm_models: models, llm_active: active } as Partial<SettingsDto>)
      setSaved(true)
      window.setTimeout(() => setSaved(false), 2000)
    } catch (e) {
      setErr(describeError(e))
    }
  }

  if (!models) return <Spinner label="读取模型" />

  return (
    <>
      <h3 className="set__h2">模型</h3>
      <p className="set__desc">模型列表是进程级设置；会话可以在输入区的模型按钮上单独覆盖。</p>
      {err ? <p className="notice notice--err">{err}</p> : null}
      <section className="set__section">
        {models.length === 0 ? <p className="set__rowhint">还没有配置模型</p> : null}
        {models.map((m, i) => (
          <div className="modelrow" key={i}>
            <div className="modelrow__name">
              <input
                type="radio"
                name="llm-active"
                checked={active === m.name}
                onChange={() => setActive(m.name)}
                aria-label={`把 ${m.name} 设为默认模型`}
              />
              <b>{m.name || '（未命名）'}</b>
            </div>
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', color: 'var(--text-faint)' }}>
              {m.model || m.base_url}
            </span>
            <IconButton
              title="删除这条模型"
              danger
              onClick={() => setModels(models.filter((_, j) => j !== i))}
            >
              ✕
            </IconButton>
            <div className="set__grid" style={{ gridColumn: '1 / -1' }}>
              <Field label="名称">
                <input type="text" value={m.name} onChange={(e) => patch(i, 'name', e.target.value)} />
              </Field>
              <Field label="上游模型 id">
                <input type="text" value={m.model} onChange={(e) => patch(i, 'model', e.target.value)} />
              </Field>
              <Field label="Base URL">
                <input type="text" value={m.base_url} onChange={(e) => patch(i, 'base_url', e.target.value)} />
              </Field>
              <Field label="API Key">
                <input
                  type="password"
                  value={m.api_key}
                  placeholder="sk-…"
                  onChange={(e) => patch(i, 'api_key', e.target.value)}
                />
              </Field>
              <Field label="上下文窗口（tokens，0=不限制）">
                <input
                  type="number"
                  value={m.context_window}
                  onChange={(e) => patch(i, 'context_window', Number(e.target.value) || 0)}
                />
              </Field>
              <Field label="最大输出 tokens（0=不传）">
                <input
                  type="number"
                  value={m.max_tokens}
                  onChange={(e) => patch(i, 'max_tokens', Number(e.target.value) || 0)}
                />
              </Field>
            </div>
          </div>
        ))}
        <div style={{ display: 'flex', gap: 8, marginTop: 14 }}>
          <Button
            onClick={() =>
              setModels([
                ...models,
                {
                  name: '',
                  base_url: '',
                  api_key: '',
                  model: '',
                  context_window: 0,
                  max_tokens: 0,
                  vision: false,
                  thinking_level: '',
                },
              ])
            }
          >
            ＋ 添加模型
          </Button>
          <span className="app__grow" />
          <Button tone="primary" onClick={() => void save()}>
            {saved ? '已保存' : '保存'}
          </Button>
        </div>
      </section>
    </>
  )
}

function Agents() {
  const { data, error, reload } = usePoll(() => api.agents(), [], 0)
  const rows: AgentRow[] = pickArray<AgentRow>(data)
  const [err, setErr] = useState<string | null>(null)
  return (
    <>
      <h3 className="set__h2">角色</h3>
      <p className="set__desc">角色决定 system 的 role 段；切换后下一轮任务生效。</p>
      {error || err ? <p className="notice notice--err">{error ?? err}</p> : null}
      <section className="set__section">
        {rows.length === 0 ? <p className="set__rowhint">没有可用的角色</p> : null}
        {rows.map((a) => (
          <div className="set__row" key={a.id}>
            <div className="set__rowmain">
              <div className="set__rowtitle">{a.name ?? a.id}</div>
              <div className="set__rowhint">{String(a.description ?? a.when_to_use ?? '')}</div>
            </div>
            {a.builtin ? <Badge>内置</Badge> : null}
            <Button
              size="sm"
              tone="ghost"
              onClick={async () => {
                try {
                  await api.selectAgent(a.id)
                  reload()
                } catch (e) {
                  setErr(describeError(e))
                }
              }}
            >
              选用
            </Button>
          </div>
        ))}
      </section>
    </>
  )
}

function Extensions() {
  const mcp = usePoll(() => api.mcpServers(), [], 4000)
  const plugins = usePoll(() => api.plugins(), [], 4000)
  const [err, setErr] = useState<string | null>(null)
  const mcpRows: McpServer[] = pickArray<McpServer>(mcp.data)
  const pluginRows: McpServer[] = pickArray<McpServer>(plugins.data)

  const act = async (fn: () => Promise<unknown>) => {
    try {
      await fn()
      mcp.reload()
      plugins.reload()
    } catch (e) {
      setErr(describeError(e))
    }
  }

  return (
    <>
      <h3 className="set__h2">扩展</h3>
      <p className="set__desc">MCP server 与插件由服务端管理；这里的开关会立刻生效。</p>
      {err ? <p className="notice notice--err">{err}</p> : null}

      <section className="set__section">
        <h3>MCP</h3>
        <p>server 的工具会按名字下发到当前会话。</p>
        {mcpRows.length === 0 ? <p className="set__rowhint">没有配置 MCP server</p> : null}
        {mcpRows.map((s) => (
          <div className="set__row" key={s.name}>
            <div className="set__rowmain">
              <div className="set__rowtitle">{s.name}</div>
              <div className="set__rowhint">
                {s.status ?? (s.connected ? '已连接' : '未连接')}
                {typeof s.tools === 'number' ? ` · ${s.tools} 个工具` : ''}
                {s.error ? ` · ${s.error}` : ''}
              </div>
            </div>
            <Toggle
              label={`启用 ${s.name}`}
              checked={s.enabled !== false}
              onChange={(v) => void act(() => api.mcpAction(s.name, 'enabled', v))}
            />
            <Button size="sm" tone="ghost" onClick={() => void act(() => api.mcpAction(s.name, 'reconnect'))}>
              重连
            </Button>
            <Button size="sm" tone="ghost" onClick={() => void act(() => api.mcpAction(s.name, 'stop'))}>
              停止
            </Button>
          </div>
        ))}
        <div style={{ marginTop: 12 }}>
          <Button size="sm" onClick={() => void act(() => api.mcpReload())}>
            重新加载全部
          </Button>
        </div>
      </section>

      <section className="set__section">
        <h3>插件</h3>
        <p>原生动态库插件（与服务端同进程）。</p>
        {pluginRows.length === 0 ? <p className="set__rowhint">没有安装插件</p> : null}
        {pluginRows.map((s) => (
          <div className="set__row" key={s.name}>
            <div className="set__rowmain">
              <div className="set__rowtitle">{s.name}</div>
              <div className="set__rowhint">{s.status ?? (s.connected ? '已连接' : '未连接')}</div>
            </div>
            <Toggle
              label={`启用 ${s.name}`}
              checked={s.enabled !== false}
              onChange={(v) => void act(() => api.pluginAction(s.name, 'enabled', v))}
            />
            <Button size="sm" tone="ghost" onClick={() => void act(() => api.pluginAction(s.name, 'reconnect'))}>
              重连
            </Button>
          </div>
        ))}
      </section>
    </>
  )
}

function Schedules({ onClose }: { onClose: () => void }) {
  const { data, error, reload } = usePoll(() => api.schedules(), [], 8000)
  const rows: ScheduleRow[] = pickArray<ScheduleRow>(data)
  const [err, setErr] = useState<string | null>(null)
  return (
    <>
      <h3 className="set__h2">定时任务</h3>
      <p className="set__desc">到点会新建一条会话并跑一轮普通任务；停机期间不补跑。</p>
      {error || err ? <p className="notice notice--err">{error ?? err}</p> : null}
      <section className="set__section">
        {rows.length === 0 ? <p className="set__rowhint">还没有定时任务</p> : null}
        {rows.map((s) => (
          <div className="set__row" key={s.id}>
            <div className="set__rowmain">
              <div className="set__rowtitle">{s.instruction}</div>
              <div className="set__rowhint">
                {s.cron ?? ''} · {s.enabled ? `下次 ${s.next_run ? fmtWhen(s.next_run) : '待定'}` : '已停用'} ·{' '}
                {s.cwd}
              </div>
            </div>
            <Button
              size="sm"
              tone="ghost"
              onClick={async () => {
                try {
                  await api.runSchedule(s.id)
                  onClose()
                } catch (e) {
                  setErr(describeError(e))
                }
              }}
            >
              立即运行
            </Button>
            <IconButton
              title="删除这条定时任务"
              danger
              onClick={async () => {
                try {
                  await api.deleteSchedule(s.id)
                  reload()
                } catch (e) {
                  setErr(describeError(e))
                }
              }}
            >
              ✕
            </IconButton>
          </div>
        ))}
      </section>
    </>
  )
}

function Runtime() {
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
          <dd>{data.messages.total} 条 · 图片 {fmtBytes(data.messages.images_bytes)}</dd>
          <dt>任务</dt>
          <dd>
            活跃 {data.runs.active_entries} · 排队 {data.runs.queued_total} · 工具 {data.tasks.running}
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
