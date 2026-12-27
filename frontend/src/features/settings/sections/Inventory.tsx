/**
 * 设置 → 能力：工具清单 + 规则清单（都只读，服务端是唯一作者）。
 *
 * 为什么需要：这两份清单决定「模型这轮能做什么」与「它被哪些要求约束」，此前只能靠
 * 手写 HTTP 请求才看得到。界面只**投影**服务端下发的 `group` / `apply` / `layer`，
 * 不在前端重算工具分组或生效档位——那是第二份判据。
 */
import { useMemo, useState } from 'react'

import { api } from '../../../api/client'
import { fmtBytes } from '../../../text/fmt'
import { usePoll } from '../../../state/hooks'
import type { RuleRow, ToolRow } from '../../../api/types'
import { Badge, Button, Field, Spinner } from '../../../components/kit'
import { DynamicTools } from './DynamicTools'
import { Skills } from './Skills'

const APPLY_LABEL: Record<string, string> = {
  always: '总是注入',
  globs: '按文件',
  description: '按需',
  manual: '手动',
}

function matches(row: ToolRow, needle: string): boolean {
  if (!needle) return true
  const s = needle.toLowerCase()
  return row.name.toLowerCase().includes(s) || (row.description ?? '').toLowerCase().includes(s)
}

export function Inventory({ sessionId }: { sessionId: string | null }) {
  const [needle, setNeedle] = useState('')
  const tools = usePoll(() => api.tools(sessionId), [sessionId], 0)
  const rules = usePoll(
    async () => (sessionId ? await api.rules(sessionId) : null),
    [sessionId],
    0,
    Boolean(sessionId),
  )

  const groups = useMemo(() => {
    const all = [...(tools.data?.tools ?? [])]
    const byGroup = new Map<string, ToolRow[]>()
    for (const t of all) {
      const key = t.group ?? '未分组'
      const arr = byGroup.get(key) ?? []
      arr.push(t)
      byGroup.set(key, arr)
    }
    return [...byGroup.entries()]
      .map(([name, rows]) => [name, rows.filter((r) => matches(r, needle)).sort((a, b) => a.name.localeCompare(b.name))] as const)
      .filter(([, rows]) => rows.length > 0)
  }, [tools.data, needle])

  const mcpTools = (tools.data?.mcp_tools ?? []).filter((r) => matches(r, needle))
  const pluginTools = (tools.data?.plugin_tools ?? []).filter((r) => matches(r, needle))
  const ruleRows: RuleRow[] = (rules.data?.rules ?? []).filter((r) =>
    needle ? r.name.toLowerCase().includes(needle.toLowerCase()) : true,
  )
  const builtinCount = (tools.data?.tools ?? []).length

  if (!tools.data && !tools.error) return <Spinner label="读取清单" />

  return (
    <>
      <h3 className="set__h2">能力</h3>
      <p className="set__desc">
        工具与规则都由服务端下发；这里只读。{sessionId ? '' : '未打开会话时看不到项目层（MCP / 工作区规则）。'}
      </p>
      {tools.error ? (
        <>
          <p className="notice notice--err">{tools.error}</p>
          <Button size="sm" onClick={tools.reload}>
            重新读取
          </Button>
        </>
      ) : null}
      <section className="set__section">
        <Field label="过滤（工具名 / 说明 / 规则名）">
          <input type="text" value={needle} onChange={(e) => setNeedle(e.target.value)} placeholder="例如 edit / mcp / 前端" />
        </Field>
      </section>

      {!tools.error ? (
        <section className="set__section">
          <h3>工具</h3>
          <p>
            内置 {builtinCount} 个 · MCP {tools.data?.mcp_tools?.length ?? 0} 个 · 插件{' '}
            {tools.data?.plugin_tools?.length ?? 0} 个
          </p>
          {groups.length === 0 ? <p className="set__rowhint">没有匹配的内置工具</p> : null}
          {groups.map(([name, rows]) => (
            <div key={name} className="invg">
              <div className="invg__head">
                <span className="invg__name">{name}</span>
                <span className="card__meta">{rows.length}</span>
              </div>
              {rows.map((t) => (
                <details className="inv" key={t.name}>
                  <summary>
                    <span className="mono inv__title">{t.name}</span>
                    {t.dynamic ? <Badge tone="accent">动态</Badge> : null}
                  </summary>
                  <p className="inv__body">{t.description || '（没有说明）'}</p>
                </details>
              ))}
            </div>
          ))}

          {mcpTools.length > 0 ? (
            <div className="invg">
              <div className="invg__head">
                <span className="invg__name">MCP</span>
                <span className="card__meta">{mcpTools.length}</span>
              </div>
              {mcpTools.map((t) => (
                <details className="inv" key={t.name}>
                  <summary>
                    <span className="mono inv__title">{t.name}</span>
                  </summary>
                  <p className="inv__body">{t.description || '（没有说明）'}</p>
                </details>
              ))}
            </div>
          ) : null}

          {pluginTools.length > 0 ? (
            <div className="invg">
              <div className="invg__head">
                <span className="invg__name">插件</span>
                <span className="card__meta">{pluginTools.length}</span>
              </div>
              {pluginTools.map((t) => (
                <details className="inv" key={t.name}>
                  <summary>
                    <span className="mono inv__title">{t.name}</span>
                  </summary>
                  <p className="inv__body">{t.description || '（没有说明）'}</p>
                </details>
              ))}
            </div>
          ) : null}
        </section>
      ) : null}

      <section className="set__section">
        <h3>规则</h3>
        <p>
          {sessionId
            ? `工作区 ${rules.data?.cwd ?? ''} 生效的规则（含全局层）`
            : '打开一条会话后才能列出规则——规则是按工作区生效的'}
        </p>
        {rules.error ? <p className="notice notice--err">{rules.error}</p> : null}
        {!rules.error && rules.data && ruleRows.length === 0 ? <p className="set__rowhint">没有规则</p> : null}
        {!rules.error && ruleRows.map((r) => (
          <details className="inv" key={r.source}>
            <summary>
              <span className="inv__title">{r.name}</span>
              <Badge tone={r.alwaysApply ? 'accent' : 'dim'}>{APPLY_LABEL[r.apply] ?? r.apply}</Badge>
              <span className="card__meta">
                {r.layer} · {fmtBytes(r.bytes)}
                {r.globs.length ? ` · ${r.globs.join(' ')}` : ''}
              </span>
            </summary>
            {r.description ? <p className="inv__body">{r.description}</p> : null}
            <pre className="inv__preview">{r.preview}</pre>
            <p className="inv__body mono">{r.source}</p>
          </details>
        ))}
      </section>

      <Skills sessionId={sessionId} />

      <DynamicTools
        dynamic={tools.data?.dynamic_tools ?? []}
        onChanged={tools.reload}
      />
    </>
  )
}

