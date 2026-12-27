/** 设置 → 能力 → 动态工具：`POST/DELETE /api/tools` 的管理面（只增删动态注册条目）。 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { describeError } from '../../../state/hooks'
import { Badge, Button, Field } from '../../../components/kit'

export function DynamicTools({
  dynamic,
  onChanged,
}: {
  /** 当前动态注册工具名（`/api/tools` 的 `dynamic_tools`）。 */
  dynamic: string[]
  onChanged: () => void
}) {
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [params, setParams] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<string | null>(null)

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3000)
  }

  const add = async () => {
    const n = name.trim()
    if (!n) {
      setErr('工具名不能为空')
      return
    }
    let parameters: unknown = undefined
    if (params.trim()) {
      try {
        parameters = JSON.parse(params)
      } catch {
        setErr('参数必须是合法 JSON（JSON Schema，根须为 type=object）')
        return
      }
      if (
        !parameters ||
        typeof parameters !== 'object' ||
        Array.isArray(parameters) ||
        (parameters as Record<string, unknown>).type !== 'object'
      ) {
        setErr('parameters 必须是 type=object 的 JSON Schema')
        return
      }
    }
    setBusy('add')
    setErr(null)
    try {
      await api.addTool({ name: n, description: description.trim(), parameters })
      setName('')
      setDescription('')
      setParams('')
      onChanged()
      say(`已注册动态工具：${n}`)
    } catch (e) {
      setErr(`注册失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const remove = async (n: string) => {
    if (confirm !== n) {
      setConfirm(n)
      window.setTimeout(() => setConfirm((c) => (c === n ? null : c)), 3000)
      return
    }
    setConfirm(null)
    setBusy(`del:${n}`)
    setErr(null)
    try {
      await api.removeTool(n)
      onChanged()
      say(`已注销动态工具：${n}`)
    } catch (e) {
      setErr(`注销失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  return (
    <section className="set__section">
      <h3>动态工具</h3>
      <p>
        运行期注册的工具（没有执行体，模型调用会得到明确的 stub 回执）；内置 / MCP / 插件工具不能经这里删除。
      </p>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {notice ? <p className="notice">{notice}</p> : null}
      {dynamic.length === 0 ? (
        <p className="set__rowhint">当前没有动态注册的工具</p>
      ) : (
        <div className="list">
          {dynamic.map((n) => (
            <div className="list__row" key={n}>
              <span className="mono">{n}</span>
              <Badge tone="accent">动态</Badge>
              <span className="app__grow" />
              <Button
                size="sm"
                tone={confirm === n ? 'danger' : 'ghost'}
                disabled={busy === `del:${n}`}
                onClick={() => void remove(n)}
              >
                {confirm === n ? '确认注销' : '注销'}
              </Button>
            </div>
          ))}
        </div>
      )}
      <div className="set__grid" style={{ marginTop: 12 }}>
        <Field label="工具名">
          <input type="text" value={name} onChange={(e) => setName(e.target.value)} placeholder="如 my_dynamic_tool" />
        </Field>
        <Field label="说明">
          <input type="text" value={description} onChange={(e) => setDescription(e.target.value)} placeholder="给模型的用途说明" />
        </Field>
      </div>
      <Field label="参数 Schema（JSON，可选）" hint="省略时给空对象根；根须为 type=object">
        <textarea
          rows={3}
          value={params}
          spellCheck={false}
          onChange={(e) => setParams(e.target.value)}
          placeholder='{"type":"object","properties":{}}'
        />
      </Field>
      <div className="set__actions">
        <Button size="sm" onClick={() => void add()} disabled={busy === 'add'}>
          {busy === 'add' ? '注册中…' : '注册动态工具'}
        </Button>
      </div>
    </section>
  )
}