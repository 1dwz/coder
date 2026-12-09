import { useMemo, useState } from 'react'

import type { McpServerRow, PluginRow } from '@/api/client'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useMcpServers, usePlugins } from '@/state/query'
import { Badge, Button, Field, Modal, Row } from '@/ui'
import { LoadError, Loading, Section, errText } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/**
 * 「集成」分区：MCP server 与 HTTP 插件。
 *
 * ## 两条纪律（都是「静默失效」的解药）
 *
 * 1. **改完必须同时刷状态与工具清单**：`useSettingsActions().mcpOp` / `pluginOp`
 *    已经把这五件事绑在一起（`mcp` / `plugins` / `tools` / `health` 缓存）。组件这一层
 *    只管调那一支，**不要**在这里再各写一遍失效逻辑——旧树就是在 6 个 handler 里
 *    各写一遍，然后其中 3 处漏了刷工具清单，症状是模型突然说「我没有这个工具」。
 * 2. **读不到 ≠ 未配置**：清单读取失败时显式说「读取失败」，绝不渲染成
 *    「未配置 MCP server」——后者是把故障伪装成事实。
 *
 * 状态的取值口径：后端给 `idle` / `connecting` / `connected` / `failed`，
 * `enabled=false` 是**另一个维度**（禁用的 server 可能是 connected 状态的历史残留，
 * 也可能从没连过）。两件事必须分开显示，否则「已禁用」与「连接失败」会混成一个红点。
 */
export function IntegrationsSection({ cwd }: { cwd: string | null }) {
  return (
    <>
      <McpSection cwd={cwd} />
      <PluginSection />
    </>
  )
}

/** 后端状态 → 徽标。`enabled=false` 在这里**不参与**判断（它是另一个维度）。 */
function stateBadge(status: string) {
  if (status === 'connected') return <Badge tone="ok">已连接</Badge>
  if (status === 'failed') return <Badge tone="err">连接失败</Badge>
  if (status === 'connecting') return <Badge tone="warn">连接中</Badge>
  return <Badge tone="dim">未连接</Badge>
}


// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

function McpSection({ cwd }: { cwd: string | null }) {
  // 必带 cwd：项目级 `.coder/mcp.json` 属于**某个工作区**（与规则/记忆同口径）。
  // 不带时后端只列全局层，于是「项目里配的 server 在界面上凭空不存在」。
  const { data, isLoading, error, refetch } = useMcpServers(cwd)
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const [busy, setBusy] = useState<string | null>(null)
  const [reloading, setReloading] = useState(false)

  const op = async (name: string, what: 'reconnect' | 'stop' | 'enable' | 'disable') => {
    setBusy(`${name}:${what}`)
    try {
      await actions.mcpOp(name, what, cwd)
      const label = { reconnect: '已重连', stop: '已断开', enable: '已启用', disable: '已禁用' }[what]
      notifyInfo(`${name} ${label}`)
    } catch (e) {
      notifyError(e, `${name} 操作失败`)
    } finally {
      setBusy(null)
    }
  }

  const reload = async () => {
    setReloading(true)
    try {
      await actions.mcpReload(cwd)
      notifyInfo('MCP 配置已重载')
    } catch (e) {
      notifyError(e, '重载 MCP 配置失败')
    } finally {
      setReloading(false)
    }
  }

  return (
    <Section
      ico={settingsTabInfo('integrations').ico}
      title="MCP 服务器"
      desc="外部 MCP server 的连接状态与工具注入。配置写在 mcp.json（全局 + 项目级）。"
      actions={
        <Button size="sm" disabled={reloading} onClick={() => void reload()}>
          {reloading ? '重载中…' : '重载配置'}
        </Button>
      }
    >
      {isLoading ? (
        <Loading what="MCP 清单" />
      ) : error ? (
        <LoadError what="MCP 清单" error={errText(error)} onRetry={() => void refetch()} />
      ) : (data?.servers.length ?? 0) === 0 ? (
        <p className="f-set__hint">
          没有配置 MCP server。
          <br />
          全局配置：<code>{data?.config_path ?? '（未知路径）'}</code>
          <br />
          项目级：<code>{data?.project_config_path ?? '（当前没有打开的工作区，只读全局层）'}</code>
        </p>
      ) : (
        <>
          <p className="f-set__hint">
            全局：<code>{data?.config_path ?? '（未知路径）'}</code>
            <br />
            本工作区：<code>{data?.project_config_path ?? '（当前没有打开的工作区，只列全局层）'}</code>
          </p>
          <ul className="f-set__cards">
            {(data?.servers ?? []).map((s) => (
              <McpCard
                key={`${s.name}@${s.configRoot ?? ''}`}
                s={s}
                busy={busy}
                op={op}
              />
            ))}
          </ul>
        </>
      )}
    </Section>
  )
}

function McpCard({
  s,
  busy,
  op,
}: {
  s: McpServerRow
  busy: string | null
  op: (name: string, what: 'reconnect' | 'stop' | 'enable' | 'disable') => Promise<void>
}) {
  const [openTools, setOpenTools] = useState(false)
  const toolCount = s.tools?.length ?? 0
  return (
    <li className={`f-set__card${s.enabled ? '' : ' f-set__card--off'}`}>
      <div className="f-set__card-head">
        <span className="f-set__strong">{s.name}</span>
        {stateBadge(s.status)}
        {s.enabled ? null : <Badge tone="dim">已禁用</Badge>}
        <span className="f-set__spacer" />
        <Button
          size="sm"
          tone="ghost"
          disabled={busy !== null || !s.enabled}
          title="断开后立即重新连接（会重新拉一次 tools/list）"
          onClick={() => void op(s.name, 'reconnect')}
        >
          {busy === `${s.name}:reconnect` ? '重连中…' : '重连'}
        </Button>
        <Button
          size="sm"
          tone="ghost"
          disabled={busy !== null || !s.enabled || s.status !== 'connected'}
          title="断开：它的工具会从 agent 循环移除，直到重连或重启"
          onClick={() => void op(s.name, 'stop')}
        >
          断开
        </Button>
        <Button
          size="sm"
          tone={s.enabled ? 'ghost' : 'default'}
          disabled={busy !== null}
          title={s.enabled ? '禁用后不再连接，工具也不再下发' : '启用并立即连接'}
          onClick={() => void op(s.name, s.enabled ? 'disable' : 'enable')}
        >
          {busy === `${s.name}:enable` || busy === `${s.name}:disable` ? '…' : s.enabled ? '禁用' : '启用'}
        </Button>
      </div>
      {/*
        管道信息单独一行（`.f-set__card-meta`）：传输 / 生命周期 / 配置来源。

        为什么拆出来：它们与上面四个动作按钮同排时，换行点随名字长短变化，
        390px 实测同一列表里两张卡的动作一个落在第 2 行左端、一个落在右端。
        拆开后第一行恒为「名字 + 状态 + 动作」，用户靠位置就能找到按钮。
      */}
      <div className="f-set__card-meta">
        <Badge tone="dim">{s.transport === 'http' ? 'HTTP' : 'stdio'}</Badge>
        {s.lifecycle === 'lazy' ? <Badge tone="warn">按需加载</Badge> : null}
        {s.source ? <span>{s.source}</span> : null}
        {s.configRoot ? <span title={`来自工作区 ${s.configRoot} 的 .coder/mcp.json`}>项目根：{s.configRoot}</span> : null}
      </div>
      {s.whenUse ? (
        <p className="f-set__card-hint">
          <span className="f-set__dim">提示：</span>
          {s.whenUse}
        </p>
      ) : null}
      {s.error ? <p className="f-set__err">{s.error}</p> : null}
      {toolCount > 0 ? (
        <>
          <button type="button" className="f-set__fold-head" aria-expanded={openTools} onClick={() => setOpenTools((v) => !v)}>
            <span className="f-set__fold-chev" aria-hidden="true">
              {openTools ? '▾' : '▸'}
            </span>
            <span>{toolCount} 个工具</span>
          </button>
          {openTools ? (
            <ul className="f-set__tools">
              {(s.tools ?? []).map((t) => (
                <li key={t}>
                  <code>{t}</code>
                </li>
              ))}
            </ul>
          ) : null}
        </>
      ) : null}
    </li>
  )
}

// ---------------------------------------------------------------------------
// 插件
// ---------------------------------------------------------------------------

type PluginDraft = {
  name: string
  url: string
  enabled: boolean
  /** 已有变量的键名（值不回传：只用于让用户知道「这些键已存在」） */
  vars_keys: string[]
  /** 本次要写入的变量（键 → 值）。空值 = 不改已有键 */
  vars: Record<string, string>
  /** 本次要删掉的变量键（值留空不会删——这是后端的显式语义） */
  remove_vars: string[]
  /** 编辑既有插件时的原名（改名时靠它定位） */
  original_name?: string
}

function emptyPlugin(): PluginDraft {
  return { name: '', url: '', enabled: true, vars_keys: [], vars: {}, remove_vars: [] }
}

function PluginSection() {
  const { data, isLoading, error, refetch } = usePlugins()
  const actions = useSettingsActions()
  const notify = useNotice((s) => s.notify)
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const [busy, setBusy] = useState<string | null>(null)
  const [reloading, setReloading] = useState(false)
  const [editor, setEditor] = useState<PluginDraft | null>(null)
  const [confirmDel, setConfirmDel] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)

  const servers = useMemo(() => data?.servers ?? [], [data])

  const op = async (name: string, what: 'reconnect' | 'stop' | 'enable' | 'disable') => {
    setBusy(`${name}:${what}`)
    try {
      await actions.pluginOp(name, what)
      const label = { reconnect: '已重连', stop: '已断开', enable: '已启用', disable: '已禁用' }[what]
      notifyInfo(`${name} ${label}`)
    } catch (e) {
      notifyError(e, `${name} 操作失败`)
    } finally {
      setBusy(null)
    }
  }

  const reload = async () => {
    setReloading(true)
    try {
      await actions.pluginReload()
      notifyInfo('插件配置已重载')
    } catch (e) {
      notifyError(e, '重载插件配置失败')
    } finally {
      setReloading(false)
    }
  }

  const del = async (name: string) => {
    if (confirmDel !== name) {
      setConfirmDel(name)
      return
    }
    setConfirmDel(null)
    setBusy(`${name}:delete`)
    try {
      await actions.pluginRemove(name)
      notifyInfo(`已删除插件 ${name}`)
      // 删掉的正是正在编辑的那个时，必须一并关掉表单：
      // 否则表单里留着已不存在的定义，点保存会 404 或把它重建出来。
      if (editor?.original_name === name) setEditor(null)
      await refetch()
    } catch (e) {
      notifyError(e, `删除插件 ${name} 失败`)
    } finally {
      setBusy(null)
    }
  }

  const saveEditor = async () => {
    if (!editor) return
    if (!editor.name.trim()) {
      notify('插件名不能为空（它也是工具命名空间的一部分：ex__<插件名>__<工具名>）')
      return
    }
    if (!/^https?:\/\//i.test(editor.url.trim())) {
      notify('插件地址必须是 http:// 或 https:// 开头（后端会直接去握手）')
      return
    }
    setSaving(true)
    try {
      await actions.pluginSave({
        name: editor.name.trim(),
        url: editor.url.trim(),
        enabled: editor.enabled,
        vars: filterEmpty(editor.vars),
        original_name: editor.original_name,
        remove_vars: editor.remove_vars,
      })
      notifyInfo(editor.original_name ? `已保存插件 ${editor.name}` : `已添加插件 ${editor.name}`)
      setEditor(null)
      await refetch()
    } catch (e) {
      notifyError(e, '保存插件失败')
    } finally {
      setSaving(false)
    }
  }

  return (
    <Section
      ico={settingsTabInfo('integrations').ico}
      title="工具插件"
      desc="HTTP 插件：一个 URL 提供 manifest，声明自己的工具与变量。写回 plugins.json。"
      actions={
        <>
          <Button size="sm" disabled={reloading} onClick={() => void reload()}>
            {reloading ? '重载中…' : '重载配置'}
          </Button>
          <Button size="sm" onClick={() => setEditor(emptyPlugin())}>
            ＋ 添加插件
          </Button>
        </>
      }
    >
      {isLoading ? (
        <Loading what="插件清单" />
      ) : error ? (
        <LoadError what="插件清单" error={errText(error)} onRetry={() => void refetch()} />
      ) : servers.length === 0 ? (
        <p className="f-set__hint">没有配置插件。点右上「＋ 添加插件」需要先跑起来一个实现 PLUGIN-API 的服务。</p>
      ) : (
        <ul className="f-set__cards">
          {servers.map((p) => (
            <PluginCard
              key={p.name}
              p={p}
              busy={busy}
              confirming={confirmDel === p.name}
              op={op}
              onEdit={() =>
                setEditor({
                  name: p.name,
                  url: p.url ?? '',
                  enabled: p.enabled,
                  vars_keys: p.vars_keys ?? [],
                  vars: {},
                  remove_vars: [],
                  original_name: p.name,
                })
              }
              onDelete={() => void del(p.name)}
            />
          ))}
        </ul>
      )}

      <Modal
        open={editor !== null}
        title={editor?.original_name ? `编辑插件 · ${editor.original_name}` : '添加插件'}
        onClose={() => setEditor(null)}
        size="md"
        footer={
          <>
            <Button onClick={() => setEditor(null)}>取消</Button>
            <Button tone="primary" disabled={saving} onClick={() => void saveEditor()}>
              {saving ? '保存中…' : editor?.original_name ? '保存' : '添加'}
            </Button>
          </>
        }
      >
        {editor ? <PluginEditor draft={editor} setDraft={setEditor} /> : null}
      </Modal>
    </Section>
  )
}

function PluginCard({
  p,
  busy,
  confirming,
  op,
  onEdit,
  onDelete,
}: {
  p: PluginRow
  busy: string | null
  confirming: boolean
  op: (name: string, what: 'reconnect' | 'stop' | 'enable' | 'disable') => Promise<void>
  onEdit: () => void
  onDelete: () => void
}) {
  const [openTools, setOpenTools] = useState(false)
  const toolCount = p.tools?.length ?? 0
  return (
    <li className={`f-set__card${p.enabled ? '' : ' f-set__card--off'}`}>
      <div className="f-set__card-head">
        <span className="f-set__strong">{p.name}</span>
        {stateBadge(p.status)}
        {p.enabled ? null : <Badge tone="dim">已禁用</Badge>}
        <span className="f-set__spacer" />
        <Button
          size="sm"
          tone="ghost"
          disabled={busy !== null || !p.enabled}
          title="断开后立即重新连接"
          onClick={() => void op(p.name, 'reconnect')}
        >
          {busy === `${p.name}:reconnect` ? '重连中…' : '重连'}
        </Button>
        <Button
          size="sm"
          tone="ghost"
          disabled={busy !== null || !p.enabled || p.status !== 'connected'}
          title="断开：它的工具会从 agent 循环移除"
          onClick={() => void op(p.name, 'stop')}
        >
          断开
        </Button>
        <Button
          size="sm"
          tone="ghost"
          disabled={busy !== null}
          title={p.enabled ? '禁用后不再连接' : '启用并立即连接'}
          onClick={() => void op(p.name, p.enabled ? 'disable' : 'enable')}
        >
          {busy === `${p.name}:enable` || busy === `${p.name}:disable` ? '…' : p.enabled ? '禁用' : '启用'}
        </Button>
        <Button size="sm" tone="ghost" onClick={onEdit}>
          编辑
        </Button>
        <Button
          size="sm"
          tone={confirming ? 'danger' : 'ghost'}
          disabled={busy !== null}
          title={confirming ? '再点一次确认删除（会从 plugins.json 里移除）' : '删除这个插件'}
          onClick={onDelete}
        >
          {confirming ? '确认删除' : '删除'}
        </Button>
      </div>
      {/* 地址是管道信息，与 MCP 卡同一个位置：第一行名字+状态+动作，第二行原样铺开 */}
      <div className="f-set__card-meta">
        <span className="f-set__url" title={p.url}>
          {p.url ?? '（无地址）'}
        </span>
      </div>
      {p.error ? <p className="f-set__err">{p.error}</p> : null}
      {(p.vars_keys?.length ?? 0) > 0 ? (
        <p className="f-set__card-hint">
          <span className="f-set__dim">变量：</span>
          {p.vars_keys?.join('、')}（值不回显）
        </p>
      ) : null}
      {toolCount > 0 ? (
        <>
          <button type="button" className="f-set__fold-head" aria-expanded={openTools} onClick={() => setOpenTools((v) => !v)}>
            <span className="f-set__fold-chev" aria-hidden="true">
              {openTools ? '▾' : '▸'}
            </span>
            <span>{toolCount} 个工具</span>
          </button>
          {openTools ? (
            <ul className="f-set__tools">
              {(p.tools ?? []).map((t) => (
                <li key={t}>
                  <code>{t}</code>
                </li>
              ))}
            </ul>
          ) : null}
        </>
      ) : null}
    </li>
  )
}

/**
 * 插件编辑器。
 *
 * 变量区的三条语义（照后端的显式约定，别「简化」）：
 * - **值留空 = 不改已有键**（不是「清空」）；
 * - **要清空必须显式删**（`remove_vars`）——负值留空不会删除是后端刻意的；
 * - **已有键的键名可见、值不回传**（防 token 泄漏），所以「改了没有」只能由人决定。
 */
function PluginEditor({
  draft,
  setDraft,
}: {
  draft: PluginDraft
  setDraft: (d: PluginDraft) => void
}) {
  const [newKey, setNewKey] = useState('')
  const removed = new Set(draft.remove_vars)
  return (
    <>
      <Field
        label="插件名"
        id="plug-name"
        hint="会进工具命名空间：ex__<插件名>__<工具名>。改名后旧名下的工具会消失。"
        control={
          <input
            className="u-input"
            id="plug-name"
            value={draft.name}
            placeholder="my-plugin"
            onChange={(e) => setDraft({ ...draft, name: e.target.value })}
          />
        }
      />
      <Field
        label="地址"
        id="plug-url"
        hint="插件服务的根 URL；后端从这里取 manifest（见 docs/PLUGIN-API.md）"
        control={
          <input
            className="u-input"
            id="plug-url"
            value={draft.url}
            placeholder="http://127.0.0.1:8790"
            onChange={(e) => setDraft({ ...draft, url: e.target.value })}
          />
        }
      />
      <Field
        label="启用"
        id="plug-enabled"
        hint="禁用后不再连接，其工具也不下发"
        control={
          <label className="f-set__check">
            <input
              id="plug-enabled"
              type="checkbox"
              checked={draft.enabled}
              onChange={(e) => setDraft({ ...draft, enabled: e.target.checked })}
            />
            <span>启用这个插件</span>
          </label>
        }
      />

      <div className="f-set__vars">
        <span className="f-set__toggle-label">变量</span>
        <p className="f-set__hint">
          已有变量的<strong>值不回显</strong>。留空表示不改；要清空某个键必须点它右边的「删除」。
        </p>
        {draft.vars_keys.length === 0 ? <p className="f-set__hint">还没有变量。</p> : null}
        <ul className="f-set__list">
          {draft.vars_keys.map((k) => (
            <li key={k} className="f-set__row">
              <code className="f-set__var-key">{k}</code>
              <input
                className="u-input f-set__var-input"
                aria-label={`变量 ${k} 的新值`}
                placeholder={removed.has(k) ? '（将删除）' : '留空 = 不改'}
                disabled={removed.has(k)}
                value={draft.vars[k] ?? ''}
                onChange={(e) => setDraft({ ...draft, vars: { ...draft.vars, [k]: e.target.value } })}
              />
              <Button
                size="sm"
                tone={removed.has(k) ? 'danger' : 'ghost'}
                onClick={() =>
                  setDraft({
                    ...draft,
                    remove_vars: removed.has(k)
                      ? draft.remove_vars.filter((x) => x !== k)
                      : [...draft.remove_vars, k],
                  })
                }
              >
                {removed.has(k) ? '取消删除' : '删除'}
              </Button>
            </li>
          ))}
        </ul>
        <Row>
          <input
            className="u-input f-set__var-key-new"
            aria-label="新变量名"
            placeholder="新变量名"
            value={newKey}
            onChange={(e) => setNewKey(e.target.value.replace(/[^A-Za-z0-9_.-]/g, ''))}
          />
          <Button
            size="sm"
            disabled={!newKey || draft.vars_keys.includes(newKey)}
            onClick={() => {
              setDraft({
                ...draft,
                vars_keys: [...draft.vars_keys, newKey],
                vars: { ...draft.vars, [newKey]: '' },
              })
              setNewKey('')
            }}
          >
            添加变量
          </Button>
        </Row>
      </div>
    </>
  )
}

/** 空值不提交：留空 = 不改已有键（后端的显式语义，不能自己改成「清空」）。 */
function filterEmpty(vars: Record<string, string>): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(vars)) {
    if (v !== '') out[k] = v
  }
  return out
}
