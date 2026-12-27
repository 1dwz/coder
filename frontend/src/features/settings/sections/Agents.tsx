/**
 * 设置 → 角色：一角色一份 Markdown（内置池 + `<数据目录>/Agents/*`）。
 *
 * `选用` 只切**当前会话**（后端拿到 `session_id` 就走会话绑定）。会话一旦开始过，
 * 角色就锁定——后端回 409 并说明原因，界面把这句话原样显示，不自己编判据。
 * 没有打开会话时这里的「设为默认」改的是**新会话的默认角色**（不带 `session_id`）。
 * 另外支持：正文预览、导出 YAML、导入 Zoo-Code customModes、删除外部角色。
 *
 * 「能不能选 / 当前是谁 / 受限徽标」的判据与输入区弹层共用 `features/chat/role-menu.ts` 一份。
 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { describeError, usePoll } from '../../../state/hooks'
import { capsLabel, effectiveId, isEntry, roleHint } from '../../chat/role-menu'
import { Badge, Button, Field, Spinner } from '../../../components/kit'

function downloadText(filename: string, text: string): boolean {
  if (typeof URL.createObjectURL !== 'function') return false
  const url = URL.createObjectURL(new Blob([text], { type: 'text/yaml;charset=utf-8' }))
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.style.display = 'none'
  document.body.appendChild(a)
  a.click()
  a.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  return true
}

export function Agents({ sessionId }: { sessionId: string | null }) {
  const { data, error, reload } = usePoll(() => api.agents(sessionId), [sessionId], 0)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [peek, setPeek] = useState<{ id: string; body: string } | null>(null)
  const [importOpen, setImportOpen] = useState(false)
  const [yamlText, setYamlText] = useState('')
  const [overwrite, setOverwrite] = useState(false)
  const [importMsg, setImportMsg] = useState<string | null>(null)
  const [pendingDelete, setPendingDelete] = useState<string | null>(null)

  const rows = data?.agents ?? []
  const locked = data?.locked === true
  const current = effectiveId(data, sessionId)

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3500)
  }

  const pick = async (id: string) => {
    setBusy(id)
    setErr(null)
    try {
      await api.selectAgent(id, sessionId)
      reload()
    } catch (e) {
      setErr(describeError(e))
      // 409（会话已开口）等权威判定：重拉一次让锁定提示回到服务端读数。
      reload()
    } finally {
      setBusy(null)
    }
  }

  /** 改全局默认（新会话的起步身份）：不带 session_id，与「选用」是两条互不影响的写入。 */
  const pickDefault = async (id: string) => {
    setBusy(`default:${id}`)
    setErr(null)
    try {
      await api.selectAgent(id, null)
      reload()
      say(`已把新会话的默认角色设为 ${id}`)
    } catch (e) {
      setErr(`设置默认角色失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const openPeek = async (id: string) => {
    if (peek?.id === id) {
      setPeek(null)
      return
    }
    setPeek({ id, body: '读取中…' })
    try {
      const b = await api.agentBody(id)
      setPeek({ id, body: b.body })
    } catch (e) {
      setPeek({ id, body: `读取失败：${describeError(e)}` })
    }
  }

  const doExport = async (id: string) => {
    setBusy(`export:${id}`)
    setErr(null)
    try {
      const r = await api.exportAgent(id)
      if (downloadText(r.filename, r.yaml)) {
        say(`已导出 ${r.filename}`)
      } else {
        setPeek({ id, body: r.yaml })
        say('当前环境不能下载文件，已在正文里展开 YAML')
      }
    } catch (e) {
      setErr(`导出角色失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const doImport = async () => {
    if (!yamlText.trim()) {
      setImportMsg('先粘贴一份 Zoo-Code customModes YAML。')
      return
    }
    setBusy('import')
    setImportMsg(null)
    try {
      const r = await api.importAgents(yamlText, overwrite)
      const text = `已导入 ${r.imported.length} 个新角色${r.overwritten.length ? `，覆盖 ${r.overwritten.length} 个` : ''}。`
      setImportMsg(text)
      setYamlText('')
      setOverwrite(false)
      reload()
      say(text)
    } catch (e) {
      setImportMsg(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const doDelete = async (id: string) => {
    if (pendingDelete !== id) {
      setPendingDelete(id)
      window.setTimeout(() => setPendingDelete((p) => (p === id ? null : p)), 3000)
      return
    }
    setPendingDelete(null)
    setBusy(`del:${id}`)
    setErr(null)
    try {
      await api.deleteAgent(id)
      reload()
      say(`已删除角色 ${id}`)
    } catch (e) {
      setErr(`删除角色失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  if (!data && !error) return <Spinner label="读取角色" />

  return (
    <>
      <div className="set__row" style={{ borderTop: 0, paddingTop: 0, alignItems: 'flex-start' }}>
        <div className="set__rowmain">
          <h3 className="set__h2">角色</h3>
          <p className="set__desc" style={{ marginBottom: 0 }}>
            角色决定 system 的 role 段。
            {sessionId
              ? '「选用」只影响当前会话；「设为默认」影响以后新建的会话。'
              : '没有打开会话：这里只能改新会话的默认角色；要换某条会话的角色，先打开它。'}
          </p>
        </div>
        <Button
          size="sm"
          tone={importOpen ? 'primary' : 'ghost'}
          onClick={() => {
            setImportOpen((v) => !v)
            setImportMsg(null)
          }}
        >
          导入 YAML
        </Button>
        <Button size="sm" tone="ghost" onClick={reload}>
          刷新
        </Button>
      </div>
      {error ? (
        <>
          <p className="notice notice--err">{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : err ? (
        <p className="notice notice--err">{err}</p>
      ) : notice ? (
        <p className="notice">{notice}</p>
      ) : null}
      {!error && locked ? (
        <p className="notice notice--warn">
          本会话已开始（角色：{data?.session_selected ?? data?.selected}），不能切换；换角色请新建会话。
        </p>
      ) : null}

      {importOpen ? (
        <section className="set__section">
          <h3>导入角色 YAML</h3>
          <p>
            粘贴 Zoo-Code 导出的 customModes YAML（一个文件可含多个模式）。每个模式写成独立的
            Agents/&lt;slug&gt;.yaml；内置 id 与已存在的同名角色需勾选覆盖。
          </p>
          <Field label="YAML">
            <textarea
              rows={8}
              value={yamlText}
              spellCheck={false}
              aria-label="Zoo-Code 模式 YAML"
              placeholder={'customModes:\n  - slug: docs-writer\n    name: Docs Writer\n    description: 只改文档\n    roleDefinition: |-\n      ...'}
              onChange={(e) => {
                setYamlText(e.target.value)
                setImportMsg(null)
              }}
            />
          </Field>
          <div className="set__actions" style={{ marginTop: 12 }}>
            <label className="modelcheck" style={{ marginTop: 0 }}>
              <input
                type="checkbox"
                checked={overwrite}
                onChange={(e) => setOverwrite(e.target.checked)}
              />
              <span>覆盖同名外部角色</span>
            </label>
            <span className="app__grow" />
            <Button size="sm" tone="primary" disabled={busy === 'import'} onClick={() => void doImport()}>
              {busy === 'import' ? '导入中…' : '导入'}
            </Button>
            <Button size="sm" tone="ghost" onClick={() => setImportOpen(false)}>
              收起
            </Button>
          </div>
          {importMsg ? (
            <p className="notice" role="status">
              {importMsg}
            </p>
          ) : null}
        </section>
      ) : null}

      <section className="set__section">
        {!error && data && rows.length === 0 ? <p className="set__rowhint">没有可用的角色</p> : null}
        {!error && rows.map((a) => {
          const on = current === a.id
          const cap = capsLabel(a)
          const entry = isEntry(a)
          return (
            <div className="set__row" key={a.id} style={{ flexWrap: 'wrap' }}>
              <div className="set__rowmain">
                <div className="set__rowtitle">
                  {a.name || a.id}
                  {a.default ? ' · 默认' : ''}
                </div>
                <div className="set__rowhint">{roleHint(a)}</div>
                {a.source ? <div className="set__rowhint mono">来源：{a.source}</div> : null}
              </div>
              {a.builtin ? <Badge>内置</Badge> : <Badge tone="ok">外部</Badge>}
              {cap ? <Badge tone="warn">{cap}</Badge> : null}
              {entry ? null : <Badge tone="dim">仅派发</Badge>}
              {a.dispatchable === false ? <Badge tone="dim">不可派发</Badge> : null}
              <Button size="sm" tone="ghost" disabled={busy === `export:${a.id}`} onClick={() => void doExport(a.id)}>
                导出
              </Button>
              <Button size="sm" tone="ghost" onClick={() => void openPeek(a.id)}>
                {peek?.id === a.id ? '收起正文' : '看正文'}
              </Button>
              {a.builtin ? null : (
                <Button
                  size="sm"
                  tone={pendingDelete === a.id ? 'danger' : 'ghost'}
                  disabled={busy === `del:${a.id}`}
                  title={pendingDelete === a.id ? '再点一次确认删除' : '删除这个外部角色'}
                  onClick={() => void doDelete(a.id)}
                >
                  {pendingDelete === a.id ? '确认删除' : '删除'}
                </Button>
              )}
              {on ? (
                <Badge tone="ok">{sessionId ? '本会话当前' : '默认'}</Badge>
              ) : (
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={!entry || locked || busy === a.id || !sessionId}
                  title={
                    !entry
                      ? '专业角色只能由 request_teammate 派发指定'
                      : !sessionId
                        ? '先打开一条会话'
                        : locked
                          ? '本会话角色已锁定'
                          : undefined
                  }
                  onClick={() => void pick(a.id)}
                >
                  {busy === a.id ? '切换中' : '选用'}
                </Button>
              )}
              {/* 全局默认：不带 session_id 的 select，改的是以后新建会话的起步身份。 */}
              {entry && !a.default ? (
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={busy === `default:${a.id}`}
                  title="设为新会话的默认角色（不影响已有会话）"
                  onClick={() => void pickDefault(a.id)}
                >
                  {busy === `default:${a.id}` ? '写入中' : '设为默认'}
                </Button>
              ) : null}
              {peek?.id === a.id ? (
                <pre className="inv__preview" style={{ flexBasis: '100%', maxHeight: '32vh', overflow: 'auto' }}>
                  {peek.body}
                </pre>
              ) : null}
            </div>
          )
        })}
      </section>
      {!error && data?.root ? <p className="set__rowhint mono">角色目录：{data.root}</p> : null}
    </>
  )
}