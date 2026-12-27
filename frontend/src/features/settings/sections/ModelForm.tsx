/**
 * 模型编辑弹窗（设置 → 模型）：新增与编辑共用同一份表单。
 *
 * 只做「把一条草稿改完整」这件事；写库、默认模型回落、同步记账都归后端（服务端是权威），
 * 保存成功与否由调用方通过 `err` / 关闭弹窗来表达。
 *
 * 思考相关字段有四层（都落在同一条 `ModelCfg` 上）：
 * - `thinking_level`：这个模型默认用哪一档（空 = 跟随全局默认）；
 * - `thinking_map`：白名单 + `等级=上游取值`（空 = 未声明 = 默认 off..high）；
 * - `thinking_format`：发给上游的字段写法（`auto` = 按地址/模型探测）；
 * - `effort_mode`：是否发 `reasoning_effort`（`auto` = 探测）。
 * 可选项由后端 `/api/settings` 的 `thinking` 下发，前端不硬编码等级/格式表。
 */
import { useState } from 'react'

import type { ModelCfg, ThinkingOptions } from '../../../api/types'
import { Button, Field, Modal } from '../../../components/kit'

export function ModelForm({
  title,
  initial,
  taken,
  busy,
  err,
  thinking,
  globalThinkingLevel,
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
  /** 后端下发的思考可选项（等级/格式/effort 三态/已降级模型）。 */
  thinking: ThinkingOptions
  /** 当前全局默认思考等级（空串 = 未指定）。 */
  globalThinkingLevel: string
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
    onSubmit({
      ...d,
      name,
      base_url: d.base_url.trim(),
      model: d.model.trim(),
      thinking_map: d.thinking_map.trim(),
      thinking_format: d.thinking_format || 'auto',
      effort_mode: d.effort_mode || 'auto',
    })
  }

  const degraded =
    thinking.degraded.includes(d.model) || thinking.degraded.includes(d.name)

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

        <div className="modelform__group">
          <span className="modelform__grouphead">思考配置（可选）</span>
          <div className="set__grid">
            <Field
              label="思考等级"
              hint={`不指定 = 跟随全局默认（${globalThinkingLevel || '未设置'}）`}
            >
              <select
                value={d.thinking_level}
                onChange={(e) => set('thinking_level', e.target.value)}
              >
                <option value="">跟随全局默认</option>
                {thinking.levels.map((l) => (
                  <option key={l} value={l}>
                    {l}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              label="思考参数格式"
              hint="auto = 按 Base URL 与模型 id 探测上游写法"
            >
              <select
                value={d.thinking_format || 'auto'}
                onChange={(e) => set('thinking_format', e.target.value)}
              >
                {thinking.formats.map((f) => (
                  <option key={f} value={f}>
                    {f}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              label="reasoning_effort 发送策略"
              hint="auto = 按上游探测；on 总是发送；off 从不发送"
            >
              <select
                value={d.effort_mode || 'auto'}
                onChange={(e) => set('effort_mode', e.target.value)}
              >
                {thinking.effort_modes.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              label="支持的思考等级（thinking_map）"
              hint="留空 = 默认支持除 xhigh/max 外的全部；非空即白名单，如 off=none,low,high,max"
            >
              <input
                type="text"
                value={d.thinking_map}
                onChange={(e) => set('thinking_map', e.target.value)}
                placeholder="off=none,low,high,max"
                spellCheck={false}
              />
            </Field>
          </div>
          {degraded ? (
            <p className="notice notice--warn">
              该模型最近一次带思考参数的请求被上游拒绝，已自动降级为不发送。保存本表单后会重新尝试。
            </p>
          ) : null}
        </div>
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
