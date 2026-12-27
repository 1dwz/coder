/** 插件新增/编辑弹窗（设置 → 扩展）：写回 plugins.json。 */
import { useState } from 'react'

import type { PluginUpsertBody } from '../../../api/types.extra'
import { Button, Field, Modal } from '../../../components/kit'

export type PluginDraft = {
  name: string
  url: string
  enabled: boolean
  vars_keys: string[]
  vars: Record<string, string>
  remove_vars: string[]
  original_name?: string
}

export function emptyPlugin(): PluginDraft {
  return { name: '', url: '', enabled: true, vars_keys: [], vars: {}, remove_vars: [] }
}

export function pluginDraftFrom(p: {
  name: string
  url?: string
  enabled?: boolean
  vars_keys?: string[]
}): PluginDraft {
  return {
    name: p.name,
    url: p.url ?? '',
    enabled: p.enabled !== false,
    vars_keys: p.vars_keys ?? [],
    vars: {},
    remove_vars: [],
    original_name: p.name,
  }
}

/** 空值不提交：留空 = 不改已有键（后端显式语义）。 */
export function submitBody(draft: PluginDraft): PluginUpsertBody {
  const vars: Record<string, string> = {}
  for (const [k, v] of Object.entries(draft.vars)) {
    if (v !== '') vars[k] = v
  }
  return {
    name: draft.name.trim(),
    url: draft.url.trim(),
    enabled: draft.enabled,
    vars,
    ...(draft.original_name ? { original_name: draft.original_name } : {}),
    ...(draft.remove_vars.length > 0 ? { remove_vars: draft.remove_vars } : {}),
  }
}

export function PluginForm({
  initial,
  busy,
  err,
  onCancel,
  onSubmit,
}: {
  initial: PluginDraft
  busy: boolean
  err: string | null
  onCancel: () => void
  onSubmit: (body: ReturnType<typeof submitBody>) => void
}) {
  const [draft, setDraft] = useState<PluginDraft>(initial)
  const [newKey, setNewKey] = useState('')
  const [local, setLocal] = useState<string | null>(null)
  const removed = new Set(draft.remove_vars)
  const editing = Boolean(draft.original_name)

  const submit = () => {
    if (!draft.name.trim()) {
      setLocal('插件名不能为空（它也是工具命名空间的一部分：ex__<插件名>__<工具名>）')
      return
    }
    if (!/^https?:\/\//i.test(draft.url.trim())) {
      setLocal('插件地址必须是 http:// 或 https:// 开头')
      return
    }
    setLocal(null)
    onSubmit(submitBody(draft))
  }

  return (
    <Modal
      title={editing ? `编辑插件 · ${draft.original_name}` : '添加插件'}
      onClose={onCancel}
      footer={
        <>
          <Button tone="ghost" onClick={onCancel} disabled={busy}>
            取消
          </Button>
          <Button tone="primary" onClick={submit} disabled={busy}>
            {busy ? '保存中…' : editing ? '保存' : '添加'}
          </Button>
        </>
      }
    >
      {local ? <p className="notice notice--err">{local}</p> : null}
      {err ? <p className="notice notice--err">保存失败：{err}</p> : null}
      <div className="set__grid">
        <Field label="插件名" hint="会进工具命名空间：ex__<插件名>__<工具名>">
          <input
            type="text"
            value={draft.name}
            placeholder="my-plugin"
            onChange={(e) => setDraft({ ...draft, name: e.target.value })}
          />
        </Field>
        <Field label="地址" hint="插件服务的根 URL；后端从这里取 manifest（见 docs/PLUGIN-API.md）">
          <input
            type="text"
            value={draft.url}
            placeholder="http://127.0.0.1:8790"
            onChange={(e) => setDraft({ ...draft, url: e.target.value })}
          />
        </Field>
      </div>
      <label className="modelcheck">
        <input
          type="checkbox"
          checked={draft.enabled}
          onChange={(e) => setDraft({ ...draft, enabled: e.target.checked })}
        />
        <span>启用这个插件</span>
      </label>

      <div className="modelform__group" style={{ marginTop: 14 }}>
        <span className="modelform__grouphead">变量（值不回显；留空 = 不改，要清空需显式删除）</span>
        {draft.vars_keys.length === 0 ? <p className="set__rowhint">还没有变量</p> : null}
        {draft.vars_keys.map((k) => (
          <div className="set__row" key={k}>
            <span className="mono" style={{ flex: '0 0 auto' }}>{k}</span>
            <input
              className="wspick__current"
              style={{ flex: 1, minWidth: 0 }}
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
          </div>
        ))}
        <div className="set__actions" style={{ marginTop: 8 }}>
          <input
            className="wspick__current"
            style={{ flex: 1, minWidth: 0 }}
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
        </div>
      </div>
    </Modal>
  )
}