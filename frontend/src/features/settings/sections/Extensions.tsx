/** 设置 → 扩展：MCP server 与原生插件（开关立刻生效）。 */
import { useState } from 'react'
import type { ReactNode } from 'react'

import { api } from '../../../api/client'
import { Hooks } from './Hooks'
import { describeError, usePoll } from '../../../state/hooks'
import type { McpServerRow, PluginRow } from '../../../api/types'
import { Badge, Button, Spinner, Toggle } from '../../../components/kit'

function statusTone(status?: string): 'ok' | 'warn' | 'err' | 'dim' {
  if (status === 'connected') return 'ok'
  if (status === 'failed') return 'err'
  if (status === 'connecting') return 'warn'
  return 'dim'
}

function ServerLine({
  s,
  onAct,
  children,
}: {
  s: McpServerRow
  onAct: (fn: () => Promise<unknown>) => void
  children?: ReactNode
}) {
  const tools = s.tools ?? []
  return (
    <div className="set__row">
      <div className="set__rowmain">
        <div className="set__rowtitle">{s.name}</div>
        <div className="set__rowhint">
          {tools.length ? `${tools.length} 个工具` : '没有工具'}
          {s.source ? ` · ${s.source}` : ''}
          {s.transport ? ` · ${s.transport}` : ''}
          {s.whenUse ? ` · ${s.whenUse}` : ''}
          {s.error ? ` · ${s.error}` : ''}
        </div>
      </div>
      <Badge tone={statusTone(s.status)}>{s.status ?? '未知'}</Badge>
      {children}
      <Toggle
        label={`启用 ${s.name}`}
        checked={s.enabled !== false}
        onChange={(v) => onAct(() => api.mcpAction(s.name, 'enabled', v))}
      />
      <Button size="sm" tone="ghost" onClick={() => onAct(() => api.mcpAction(s.name, 'reconnect'))}>
        重连
      </Button>
      <Button size="sm" tone="ghost" onClick={() => onAct(() => api.mcpAction(s.name, 'stop'))}>
        停止
      </Button>
    </div>
  )
}

/** 插件一行：与 MCP 共用同一套状态字，但字段集合不同（url / has_instructions）。 */
function PluginLine({
  p,
  act,
}: {
  p: PluginRow
  act: (fn: () => Promise<unknown>) => Promise<void>
}) {
  const tools = p.tools ?? []
  return (
    <div className="set__row">
      <div className="set__rowmain">
        <div className="set__rowtitle">{p.name}</div>
        <div className="set__rowhint">
          {p.url ?? '—'}
          {tools.length ? ` · ${tools.length} 个工具` : ' · 没有工具'}
          {p.has_instructions ? ' · 带说明' : ''}
          {p.error ? ` · ${p.error}` : ''}
        </div>
      </div>
      <Badge tone={statusTone(p.status)}>{p.status ?? '未知'}</Badge>
      <Toggle
        label={`启用 ${p.name}`}
        checked={p.enabled !== false}
        onChange={(v) => void act(() => api.pluginAction(p.name, 'enabled', v))}
      />
      <Button size="sm" tone="ghost" onClick={() => void act(() => api.pluginAction(p.name, 'reconnect'))}>
        重连
      </Button>
      <Button size="sm" tone="ghost" onClick={() => void act(() => api.pluginAction(p.name, 'stop'))}>
        停止
      </Button>
    </div>
  )
}

export function Extensions({ sessionId }: { sessionId: string | null }) {
  const mcp = usePoll(() => api.mcpServers(), [], 4000)
  const plugins = usePoll(() => api.plugins(), [], 4000)
  const [err, setErr] = useState<string | null>(null)
  const mcpRows = mcp.data?.servers ?? []
  const pluginRows = plugins.data?.servers ?? []

  const act = async (fn: () => Promise<unknown>) => {
    setErr(null)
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
        {mcp.error ? (
          <>
            <p className="notice notice--err">读取 MCP server 失败：{mcp.error}</p>
            <Button size="sm" tone="ghost" onClick={mcp.reload}>
              重新读取
            </Button>
          </>
        ) : !mcp.data ? (
          <Spinner label="读取 MCP" />
        ) : (
          <>
            {mcpRows.length === 0 ? <p className="set__rowhint">没有配置 MCP server</p> : null}
            {mcpRows.map((s) => (
              <ServerLine key={s.name} s={s} onAct={(fn) => void act(fn)} />
            ))}
            {mcp.data.config_path ? (
              <p className="set__rowhint mono">配置：{mcp.data.config_path}</p>
            ) : null}
          </>
        )}
        <div style={{ marginTop: 12 }}>
          <Button size="sm" onClick={() => void act(() => api.mcpReload())}>
            重新加载全部
          </Button>
        </div>
      </section>

      <section className="set__section">
        <h3>插件</h3>
        <p>原生动态库插件（与服务端同进程）。</p>
        {plugins.error ? (
          <>
            <p className="notice notice--err">读取插件失败：{plugins.error}</p>
            <Button size="sm" tone="ghost" onClick={plugins.reload}>
              重新读取
            </Button>
          </>
        ) : !plugins.data ? (
          <Spinner label="读取插件" />
        ) : (
          <>
            {pluginRows.length === 0 ? <p className="set__rowhint">没有安装插件</p> : null}
            {pluginRows.map((s) => (
              <PluginLine key={s.name} p={s} act={act} />
            ))}
            {plugins.data.config_path ? (
              <p className="set__rowhint mono">配置：{plugins.data.config_path}</p>
            ) : null}
          </>
        )}
      </section>

      <Hooks sessionId={sessionId} />
    </>
  )
}
