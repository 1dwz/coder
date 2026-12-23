/**
 * 设置 → 角色：一角色一份 Markdown（内置池 + `<数据目录>/Agents/*`）。
 *
 * `选用` 只切**当前会话**（后端拿到 `session_id` 就走会话绑定）。会话一旦开始过，
 * 角色就锁定——后端回 409 并说明原因，界面把这句话原样显示，不自己编判据。
 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { describeError, usePoll } from '../../../state/hooks'
import type { AgentRow } from '../../../api/types'
import { Badge, Button, Spinner } from '../../../components/kit'

function capsLabel(a: AgentRow): string | null {
  if (a.groups_declared && (a.groups ?? []).length === 0) return '无工作区工具'
  if (a.allowed_mcp_servers && a.allowed_mcp_servers.length === 0) return '无 MCP'
  return null
}

export function Agents({ sessionId }: { sessionId: string | null }) {
  const { data, error, reload } = usePoll(() => api.agents(sessionId), [sessionId], 0)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const rows = data?.agents ?? []
  const locked = data?.locked === true

  const pick = async (id: string) => {
    setBusy(id)
    setErr(null)
    try {
      await api.selectAgent(id, sessionId)
      reload()
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  if (!data && !error) return <Spinner label="读取角色" />

  return (
    <>
      <h3 className="set__h2">角色</h3>
      <p className="set__desc">
        角色决定 system 的 role 段。{sessionId ? '切换只影响当前会话。' : '先打开一条会话，再在这里选定角色。'}
      </p>
      {error ? (
        <>
          <p className="notice notice--err">{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : err ? (
        <p className="notice notice--err">{err}</p>
      ) : null}
      {!error && locked ? (
        <p className="notice notice--warn">
          本会话已开始（角色：{data?.session_selected ?? data?.selected}），不能切换；换角色请新建会话。
        </p>
      ) : null}
      <section className="set__section">
        {!error && data && rows.length === 0 ? <p className="set__rowhint">没有可用的角色</p> : null}
        {!error && rows.map((a) => {
          const on = (sessionId ? data?.session_selected : data?.selected) === a.id
          const cap = capsLabel(a)
          return (
            <div className="set__row" key={a.id}>
              <div className="set__rowmain">
                <div className="set__rowtitle">
                  {a.name || a.id}
                  {a.default ? ' · 默认' : ''}
                </div>
                <div className="set__rowhint">{a.description ?? a.when_to_use ?? ''}</div>
              </div>
              {a.builtin ? <Badge>内置</Badge> : null}
              {cap ? <Badge tone="warn">{cap}</Badge> : null}
              {a.dispatchable === false ? <Badge tone="dim">不可派发</Badge> : null}
              {on ? (
                <Badge tone="ok">当前</Badge>
              ) : (
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={locked || busy === a.id || !sessionId}
                  title={!sessionId ? '先打开一条会话' : locked ? '本会话角色已锁定' : undefined}
                  onClick={() => void pick(a.id)}
                >
                  {busy === a.id ? '切换中' : '选用'}
                </Button>
              )}
            </div>
          )
        })}
      </section>
      {!error && data?.root ? <p className="set__rowhint mono">角色目录：{data.root}</p> : null}
    </>
  )
}
