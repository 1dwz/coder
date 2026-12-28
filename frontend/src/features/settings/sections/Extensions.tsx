/** 设置 → 扩展：MCP server 与原生插件（开关立刻生效；插件支持新增/编辑/删除/重载）。 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { Hooks } from './Hooks'
import { TavilyKeys } from './TavilyKeys'
import { describeError, usePoll } from '../../../state/hooks'
import type { McpServerRow, PluginRow } from '../../../api/types'
import type { PluginUpsertBody } from '../../../api/types.extra'
import { Badge, Button, Spinner, Toggle } from '../../../components/kit'
import { PluginForm, emptyPlugin, pluginDraftFrom, type PluginDraft } from './PluginForm'

function statusTone(status?: string): 'ok' | 'warn' | 'err' | 'dim' {
  if (status === 'connected') return 'ok'
  if (status === 'failed') return 'err'
  if (status === 'connecting') return 'warn'
  return 'dim'
}

function ServerLine({
  s,
  onAct,
}: {
  s: McpServerRow
  onAct: (fn: () => Promise<unknown>) => void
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
      <Toggle
        label={`启用 ${s.name}`}
        checked={s.enabled !== false}
        onChange={(v) => onAct(() => api.mcpAction(s.name, 'enabled', v, s.configRoot ?? null))}
      />
      <Button size="sm" tone="ghost" onClick={() => onAct(() => api.mcpAction(s.name, 'reconnect', undefined, s.configRoot ?? null))}>
        重连
      </Button>
      <Button size="sm" tone="ghost" onClick={() => onAct(() => api.mcpAction(s.name, 'stop', undefined, s.configRoot ?? null))}>
        停止
      </Button>
    </div>
  )
}

/** 插件一行：与 MCP 共用同一套状态字，但字段集合不同（url / has_instructions）。 */
function PluginLine({
  p,
  busy,
  confirming,
  act,
  onEdit,
  onDelete,
}: {
  p: PluginRow
  busy: boolean
  confirming: boolean
  act: (fn: () => Promise<unknown>) => Promise<void>
  onEdit: () => void
  onDelete: () => void
}) {
  const tools = p.tools ?? []
  return (
    <div className="set__row" style={{ flexWrap: 'wrap' }}>
      <div className="set__rowmain">
        <div className="set__rowtitle">{p.name}</div>
        <div className="set__rowhint">
          {p.url ?? '—'}
          {tools.length ? ` · ${tools.length} 个工具` : ' · 没有工具'}
          {p.has_instructions ? ' · 带说明' : ''}
          {p.vars_keys?.length ? ` · 变量：${p.vars_keys.join('、')}` : ''}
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
      <Button size="sm" tone="ghost" onClick={onEdit} disabled={busy}>
        编辑
      </Button>
      <Button size="sm" tone={confirming ? 'danger' : 'ghost'} onClick={onDelete} disabled={busy}>
        {confirming ? '确认删除' : '删除'}
      </Button>
    </div>
  )
}

export function Extensions({ sessionId, cwd }: { sessionId: string | null; cwd: string | null }) {
  const mcp = usePoll(() => api.mcpServers(cwd), [cwd], 4000)
  const plugins = usePoll(() => api.plugins(), [], 4000)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [editor, setEditor] = useState<PluginDraft | null>(null)
  const [formErr, setFormErr] = useState<string | null>(null)
  const [confirmDel, setConfirmDel] = useState<string | null>(null)
  const mcpRows = mcp.data?.servers ?? []
  const pluginRows = plugins.data?.servers ?? []

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3000)
  }

  const act = async (label: string, fn: () => Promise<unknown>) => {
    setErr(null)
    setBusy(label)
    try {
      await fn()
      mcp.reload()
      plugins.reload()
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const reloadPlugins = async () => {
    setErr(null)
    setBusy('plugin-reload')
    try {
      const r = await api.pluginReload()
      plugins.reload()
      say(`插件配置已重载${r.added?.length ? `（新增 ${r.added.length}）` : ''}`)
    } catch (e) {
      setErr(`重载插件配置失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const savePlugin = async (body: PluginUpsertBody) => {
    setFormErr(null)
    setBusy('plugin-save')
    try {
      await api.pluginUpsert(body)
      plugins.reload()
      const editing = Boolean(editor?.original_name)
      setEditor(null)
      say(editing ? `已保存插件 ${body.name}` : `已添加插件 ${body.name}`)
    } catch (e) {
      setFormErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const removePlugin = async (name: string) => {
    if (confirmDel !== name) {
      setConfirmDel(name)
      window.setTimeout(() => setConfirmDel((c) => (c === name ? null : c)), 3000)
      return
    }
    setConfirmDel(null)
    setErr(null)
    setBusy(`plugin-del:${name}`)
    try {
      await api.pluginRemove(name)
      plugins.reload()
      if (editor?.original_name === name) setEditor(null)
      say(`已删除插件 ${name}`)
    } catch (e) {
      setErr(`删除插件 ${name} 失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  return (
    <>
      <h3 className="set__h2">扩展</h3>
      <p className="set__desc">MCP server 与插件由服务端管理；这里的开关会立刻生效。</p>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {notice ? <p className="notice">{notice}</p> : null}

      <section className="set__section">
        <h3>MCP</h3>
        <p>server 的工具会按名字下发到当前会话；项目级配置按当前会话工作区解析。</p>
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
              <ServerLine key={`${s.name}@${s.configRoot ?? ''}`} s={s} onAct={(fn) => void act(`mcp:${s.name}`, fn)} />
            ))}
            {mcp.data.config_path ? (
              <p className="set__rowhint mono">全局配置：{mcp.data.config_path}</p>
            ) : null}
            {mcp.data.project_config_path ? (
              <p className="set__rowhint mono">项目配置：{mcp.data.project_config_path}</p>
            ) : null}
          </>
        )}
        <div style={{ marginTop: 12 }}>
          <Button size="sm" disabled={busy === 'mcp-reload'} onClick={() => void act('mcp-reload', () => api.mcpReload(cwd))}>
            重新加载全部
          </Button>
        </div>
      </section>

      <section className="set__section">
        <div className="set__row" style={{ borderTop: 0, paddingTop: 0, flexWrap: 'wrap' }}>
          <div className="set__rowmain">
            <h3>插件</h3>
            <p>原生动态库插件（与服务端同进程）；配置写回 plugins.json。</p>
          </div>
          <Button size="sm" disabled={busy === 'plugin-reload'} onClick={() => void reloadPlugins()}>
            重新加载全部
          </Button>
          <Button
            size="sm"
            onClick={() => {
              setFormErr(null)
              setEditor(emptyPlugin())
            }}
          >
            ＋ 添加插件
          </Button>
        </div>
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
            {pluginRows.map((p) => (
              <PluginLine
                key={p.name}
                p={p}
                busy={busy !== null}
                confirming={confirmDel === p.name}
                act={(fn) => act(`plugin:${p.name}`, fn)}
                onEdit={() => {
                  setFormErr(null)
                  setEditor(pluginDraftFrom(p))
                }}
                onDelete={() => void removePlugin(p.name)}
              />
            ))}
            {plugins.data.config_path ? (
              <p className="set__rowhint mono">配置：{plugins.data.config_path}</p>
            ) : null}
          </>
        )}
      </section>

      <TavilyKeys />

      <Hooks sessionId={sessionId} />

      {editor ? (
        <PluginForm
          initial={editor}
          busy={busy === 'plugin-save'}
          err={formErr}
          onCancel={() => {
            setEditor(null)
            setFormErr(null)
          }}
          onSubmit={(body) => void savePlugin(body)}
        />
      ) : null}
    </>
  )
}