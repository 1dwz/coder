/**
 * 模型编辑弹窗（设置 → 模型）：新增与编辑共用同一份表单。
 *
 * 只做「把一条草稿改完整」这件事；写库、默认模型回落、同步记账都归后端（服务端是权威），
 * 保存成功与否由调用方通过 `err` / 关闭弹窗来表达。
 */
import { useState } from 'react'

import type { ModelCfg } from '../../../api/types'
import { Button, Field, Modal } from '../../../components/kit'

export function ModelForm({
  title,
  initial,
  taken,
  busy,
  err,
  onCancel,
  onSubmit,
}: {
  title: string
  /** 初始草稿：编辑时是原对象（保留未声明的后端字段），新增时是空白条目。 */
  initial: ModelCfg
  /** 其它模型的名称（不含正在编辑的这一条）——名称是引用键，不能重名。 */
  taken: string[]
  busy: boolean
  /** 保存失败时由调用方回传的服务端文案。 */
  err: string | null
  onCancel: () => void
  onSubmit: (m: ModelCfg) => void
}) {
  const [d, setD] = useState<ModelCfg>(initial)
  const [local, setLocal] = useState<string | null>(null)

  const set = (k: keyof ModelCfg, v: string | number | boolean) => {
    setD((prev) => ({ ...prev, [k]: v }))
  }

  const submit = () => {
    const name = d.name.trim()
    if (!name) {
      setLocal('请填写名称')
      return
    }
    if (taken.includes(name)) {
      setLocal(`名称「${name}」已被占用（名称是默认模型与用途绑定的引用键）`)
      return
    }
    setLocal(null)
    onSubmit({ ...d, name, base_url: d.base_url.trim(), model: d.model.trim() })
  }

  return (
    <Modal
      title={title}
      onClose={onCancel}
      footer={
        <>
          <Button tone="ghost" onClick={onCancel} disabled={busy}>
            取消
          </Button>
          <Button tone="primary" onClick={submit} disabled={busy}>
            {busy ? '保存中' : '保存'}
          </Button>
        </>
      }
    >
      {local ? <p className="notice notice--err">{local}</p> : null}
      {err ? <p className="notice notice--err">保存失败：{err}</p> : null}
      <div className="set__grid">
        <Field label="名称" hint="显示名，也是默认模型 / 用途绑定引用的键">
          <input
            type="text"
            value={d.name}
            onChange={(e) => set('name', e.target.value)}
            placeholder="如：DeepSeek V4.1 Flash"
          />
        </Field>
        <Field label="上游模型 id">
          <input
            type="text"
            value={d.model}
            onChange={(e) => set('model', e.target.value)}
            placeholder="发给上游的 model 字段"
          />
        </Field>
        <Field label="Base URL">
          <input
            type="text"
            value={d.base_url}
            onChange={(e) => set('base_url', e.target.value)}
            placeholder="https://…/v1"
          />
        </Field>
        <Field label="API Key">
          <input
            type="password"
            value={d.api_key}
            placeholder="sk-…"
            onChange={(e) => set('api_key', e.target.value)}
          />
        </Field>
        <Field label="上下文窗口（tokens，0=不限制）">
          <input
            type="number"
            min={0}
            value={d.context_window}
            onChange={(e) => set('context_window', Number(e.target.value) || 0)}
          />
        </Field>
        <Field label="最大输出 tokens（0=不传）">
          <input
            type="number"
            min={0}
            value={d.max_tokens}
            onChange={(e) => set('max_tokens', Number(e.target.value) || 0)}
          />
        </Field>
      </div>
      <label className="modelcheck">
        <input
          type="checkbox"
          checked={d.vision}
          onChange={(e) => set('vision', e.target.checked)}
        />
        <span>支持图片输入（vision）</span>
      </label>
    </Modal>
  )
}
