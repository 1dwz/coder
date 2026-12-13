import { useState } from 'react'

import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Row } from '@/ui'
import { LoadError, Loading, Section } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/** 把导出文本落成下载文件。非浏览器环境（测试）没有 `createObjectURL` 时静默跳过。 */
function downloadText(filename: string, text: string) {
  if (typeof URL.createObjectURL !== 'function') return false
  const url = URL.createObjectURL(new Blob([text], { type: 'text/yaml;charset=utf-8' }))
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.style.display = 'none'
  document.body.appendChild(a)
  a.click()
  a.remove()
  // 立刻 revoke 会让部分浏览器拿到空文件；一秒钟足够下载开始。
  setTimeout(() => URL.revokeObjectURL(url), 1000)
  return true
}

/**
 * 「角色」分区：选**新会话**用哪个角色，并说明每个角色是什么、来自哪个文件。
 *
 * 角色 = 一份 Markdown，整份替换 system 的 `role` 段。内置默认 `coder` 随二进制走；
 * 其余的放在 `<数据目录>/Agents/`，一个 `.md` 一个角色，文件名即 id。
 *
 * 清单一律由后端回答（`GET /api/agents`）：加一份 md 不需要改前端。
 *
 * # 它改的是「新会话的默认值」
 *
 * 会话一旦发出第一条消息就锁定角色：system 是请求的第一个 token，历史里那些轮次是在
 * 另一个身份下产生的。换角色要新建会话。**角色是身份的唯一来源**。
 */
export function RoleSection() {
  const { data, isLoading, error, refetch } = useAgents()
  const actions = useAgentActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const [saving, setSaving] = useState<string | null>(null)
  const [peek, setPeek] = useState<string | null>(null)
  const [peekBody, setPeekBody] = useState<string>('')
  const [importOpen, setImportOpen] = useState(false)
  const [yamlText, setYamlText] = useState('')
  const [overwrite, setOverwrite] = useState(false)
  const [importing, setImporting] = useState(false)
  const [importMsg, setImportMsg] = useState('')
  const [pendingDelete, setPendingDelete] = useState<string | null>(null)

  async function commit(id: string) {
    if (saving) return
    setSaving(id)
    try {
      await actions.select(id)
    } catch (e) {
      notifyError(`切换角色失败：${describeError(e)}`)
    } finally {
      setSaving(null)
    }
  }

  async function openPeek(id: string) {
    if (peek === id) {
      setPeek(null)
      return
    }
    setPeek(id)
    setPeekBody('读取中…')
    try {
      const b = await actions.body(id)
      setPeekBody(b.body)
    } catch (e) {
      setPeekBody(`读取失败：${describeError(e)}`)
    }
  }

  async function doImport() {
    if (!yamlText.trim()) {
      setImportMsg('先粘贴一份 Zoo-Code `customModes` YAML。')
      return
    }
    setImporting(true)
    setImportMsg('')
    try {
      const r = await actions.importYaml(yamlText, overwrite)
      const created = r.imported.length
      const replaced = r.overwritten.length
      const text = `已导入 ${created} 个新角色${replaced ? `，覆盖 ${replaced} 个` : ''}。`
      setImportMsg(text)
      setYamlText('')
      setOverwrite(false)
      notifyInfo(text)
    } catch (e) {
      setImportMsg(describeError(e))
    } finally {
      setImporting(false)
    }
  }

  async function doExport(id: string) {
    if (saving) return
    setSaving(id)
    try {
      const r = await actions.exportYaml(id)
      if (downloadText(r.filename, r.yaml)) {
        notifyInfo(`已导出 ${r.filename}`)
      } else {
        setPeek(id)
        setPeekBody(r.yaml)
        notifyInfo('当前环境不能下载文件，已在正文里展开 YAML，可手动复制。')
      }
    } catch (e) {
      notifyError(`导出角色失败：${describeError(e)}`)
    } finally {
      setSaving(null)
    }
  }

  async function doDelete(id: string) {
    if (saving) return
    if (pendingDelete !== id) {
      setPendingDelete(id)
      return
    }
    setSaving(id)
    try {
      await actions.remove(id)
      setPendingDelete(null)
      notifyInfo(`已删除角色 ${id}`)
    } catch (e) {
      notifyError(`删除角色失败：${describeError(e)}`)
    } finally {
      setSaving(null)
    }
  }

  if (isLoading) {
    return (
      <Section
        ico={settingsTabInfo('role').ico}
        title="角色"
        desc="主代理现在是谁。"
      >
        <Loading what="角色" />
      </Section>
    )
  }
  if (error) {
    return (
      <Section
        ico={settingsTabInfo('role').ico}
        title="角色"
        desc="主代理现在是谁。"
      >
        <LoadError what="角色" error={describeError(error)} onRetry={() => void refetch()} />
      </Section>
    )
  }

  const agents = data?.agents ?? []
  const selected = data?.selected ?? 'coder'

  return (
    <Section
      ico={settingsTabInfo('role').ico}
      title="角色"
      desc="新会话用哪个角色。角色是一份 Markdown，整份替换 system 的 role 段。"
      actions={
        <Row>
          <Button
            size="sm"
            tone={importOpen ? 'primary' : 'ghost'}
            onClick={() => {
              setImportOpen((v) => !v)
              setImportMsg('')
            }}
          >
            导入 YAML
          </Button>
          <Button size="sm" tone="ghost" onClick={() => void refetch()}>
            刷新
          </Button>
        </Row>
      }
    >
      <p className="f-set__hint">
        角色放在 <code>{data?.root ?? '（数据目录）/Agents'}</code>：一个 <code>.md</code> 一个角色，
        文件名即 id；<code>.yaml</code> / <code>.yml</code> 直接吃 Zoo-Code 的{' '}
        <code>customModes</code> 导出格式。顶部 frontmatter 的 <code>name</code> /{' '}
        <code>description</code> 只影响展示，<code>groups</code> 决定工作区能力，正文整份替换身份。
      </p>
      <p className="f-set__hint">
        角色是<strong>会话级</strong>的：发出第一条消息后锁定。想让已有对话换角色，请新建会话。
        换身份只有这一条路。
      </p>
      {importOpen ? (
        <div className="f-set__role-import">
          <p className="f-set__hint">
            粘贴 Zoo-Code 导出的 <code>customModes</code> YAML（一个文件可含多个模式）。
            每个模式会写成独立的 <code>Agents/&lt;slug&gt;.yaml</code>；内置 id、保留别名与
            已存在的同名角色会被拒绝。
          </p>
          <textarea
            aria-label="Zoo-Code 模式 YAML"
            className="f-set__role-import-text"
            rows={10}
            spellCheck={false}
            value={yamlText}
            onChange={(e) => {
              setYamlText(e.target.value)
              setImportMsg('')
            }}
            placeholder={'customModes:\n  - slug: docs-writer\n    name: Docs Writer\n    description: 只改文档\n    roleDefinition: |-\n      ...\n    groups:\n      - read\n      - edit\n    allowedMcpServers:\n      - github'}
          />
          <Row wrap>
            <label className="f-set__role-import-overwrite">
              <input
                type="checkbox"
                checked={overwrite}
                onChange={(e) => setOverwrite(e.target.checked)}
              />{' '}
              覆盖同名外部角色
            </label>
            <Button size="sm" tone="primary" disabled={importing} onClick={() => void doImport()}>
              {importing ? '导入中…' : '导入'}
            </Button>
            <Button
              size="sm"
              tone="ghost"
              disabled={importing}
              onClick={() => {
                setImportOpen(false)
                setImportMsg('')
              }}
            >
              收起
            </Button>
          </Row>
          {importMsg ? (
            <p className="f-set__role-import-msg" role="status">
              {importMsg}
            </p>
          ) : null}
        </div>
      ) : null}
      {agents.length === 0 ? <p className="f-set__hint">没有可选角色（后端未返回清单）。</p> : null}
      {agents.map((a) => {
        const active = selected === a.id
        return (
          <div key={a.id} className={`f-set__role${active ? ' f-set__role--active' : ''}`}>
            <Row wrap>
              {a.selectable ? (
                <Button
                  size="sm"
                  tone={active ? 'primary' : 'ghost'}
                  aria-busy={saving === a.id}
                  disabled={saving !== null && saving !== a.id}
                  onClick={() => void commit(a.id)}
                >
                  {active ? '✓ ' : ''}
                  {a.name}
                </Button>
              ) : (
                <span className="f-set__role-desc">{a.name}</span>
              )}
              <code>{a.id}</code>
              {a.builtin ? <Badge tone="dim">内置</Badge> : <Badge tone="ok">外部</Badge>}
              {a.default ? <Badge tone="dim">默认</Badge> : null}
              {a.selectable ? null : <Badge tone="dim">子代理专用</Badge>}
              {a.dispatchable === false ? <Badge tone="warn">不可派发</Badge> : null}
              {(a.groups ?? []).map((g) => (
                <Badge key={g} tone="dim">
                  {g}
                </Badge>
              ))}
              {a.groups_declared && (a.groups?.length ?? 0) === 0 ? (
                <Badge tone="warn" title="Zoo-Code groups: []：没有工作区工具，只剩结单/待办/队友">
                  无工作区工具
                </Badge>
              ) : null}
              {Array.isArray(a.allowed_mcp_servers) ? (
                <Badge
                  tone={a.allowed_mcp_servers.length === 0 ? 'warn' : 'dim'}
                  title={
                    a.allowed_mcp_servers.length === 0
                      ? 'allowedMcpServers: []：一个 MCP server 都不允许'
                      : `allowedMcpServers: ${a.allowed_mcp_servers.join(', ')}`
                  }
                >
                  {a.allowed_mcp_servers.length === 0
                    ? '无 MCP'
                    : `MCP: ${a.allowed_mcp_servers.join(', ')}`}
                </Badge>
              ) : null}
              {(a.file_restrictions ?? []).map((r, i) => (
                <Badge
                  key={`${r.group}-${i}`}
                  tone="warn"
                  title={`${r.description || '受限编辑'}：/${r.regex}/`}
                >
                  编辑受限
                </Badge>
              ))}
              <Button
                size="sm"
                tone="ghost"
                disabled={saving !== null && saving !== a.id}
                onClick={() => void doExport(a.id)}
              >
                导出
              </Button>
              <Button size="sm" tone="ghost" onClick={() => void openPeek(a.id)}>
                {peek === a.id ? '收起正文' : '看正文'}
              </Button>
              {a.builtin ? null : (
                <Button
                  size="sm"
                  tone={pendingDelete === a.id ? 'danger' : 'ghost'}
                  disabled={saving !== null && saving !== a.id}
                  title={
                    pendingDelete === a.id
                      ? '再点一次确认删除；删除后不可恢复'
                      : '删除这个外部角色文件'
                  }
                  onClick={() => void doDelete(a.id)}
                >
                  {pendingDelete === a.id ? '确认删除' : '删除'}
                </Button>
              )}
            </Row>
            {/*
              说明用 `f-set__role-desc`（11.5px / `--text-dim`）而不是 `f-set__hint`：
              它是这一行的**内容**（「这个角色是什么人」），不是脚注；
              而来源路径才是脚注，继续用 `f-set__dim`。
            */}
            <p className="f-set__role-desc" title={a.when_to_use || a.description}>
              {a.description || '（没有说明）'}
            </p>
            {a.source ? (
              <p className="f-set__dim f-set__role-src">
                来源：<code>{a.source}</code>
              </p>
            ) : null}
            {peek === a.id ? <pre className="f-set__pre">{peekBody}</pre> : null}
          </div>
        )
      })}
    </Section>
  )
}
