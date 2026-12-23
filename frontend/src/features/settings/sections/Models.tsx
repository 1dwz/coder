/** 设置 → 模型：进程级模型列表（名字 / 上游 id / 端点 / key / 窗口 / 输出上限）。 */
import { useCallback, useEffect, useState } from 'react'

import { api } from '../../../api/client'
import { describeError } from '../../../state/hooks'
import type { ModelCfg, Settings as SettingsDto } from '../../../api/types'
import { Button, Field, IconButton, Spinner } from '../../../components/kit'

export function Models() {
  const [models, setModels] = useState<ModelCfg[] | null>(null)
  const [active, setActive] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)

  const load = useCallback(() => {
    setErr(null)
    setModels(null)
    void api
      .settings()
      .then((s) => {
        setModels(s.llm_models ?? [])
        setActive(s.llm_active ?? '')
      })
      .catch((e) => setErr(describeError(e)))
  }, [])

  useEffect(() => {
    load()
  }, [load])

  const patch = (i: number, k: keyof ModelCfg, v: string | number | boolean) => {
    setModels((prev) => (prev ? prev.map((m, j) => (j === i ? { ...m, [k]: v } : m)) : prev))
  }

  const save = async () => {
    if (!models) return
    setErr(null)
    try {
      await api.saveSettings({ llm_models: models, llm_active: active } as Partial<SettingsDto>)
      setSaved(true)
      window.setTimeout(() => setSaved(false), 2000)
    } catch (e) {
      setErr(describeError(e))
    }
  }

  if (!models) {
    if (err) {
      return (
        <>
          <h3 className="set__h2">模型</h3>
          <p className="set__desc">模型列表是进程级设置；会话可以在输入区的模型按钮上单独覆盖。</p>
          <p className="notice notice--err">读取模型设置失败：{err}</p>
          <Button size="sm" onClick={load}>
            重新读取
          </Button>
        </>
      )
    }
    return <Spinner label="读取模型" />
  }

  return (
    <>
      <h3 className="set__h2">模型</h3>
      <p className="set__desc">模型列表是进程级设置；会话可以在输入区的模型按钮上单独覆盖。</p>
      {err ? <p className="notice notice--err">{err}</p> : null}
      <section className="set__section">
        {models.length === 0 ? <p className="set__rowhint">还没有配置模型</p> : null}
        {models.map((m, i) => (
          <div className="modelrow" key={i}>
            <div className="modelrow__name">
              <input
                type="radio"
                name="llm-active"
                checked={active === m.name}
                onChange={() => setActive(m.name)}
                aria-label={`把 ${m.name} 设为默认模型`}
              />
              <b>{m.name || '（未命名）'}</b>
            </div>
            <span className="mono" style={{ fontSize: 'var(--fs-xs)', color: 'var(--text-faint)' }}>
              {m.model || m.base_url}
            </span>
            <IconButton
              title="删除这条模型"
              danger
              onClick={() => setModels(models.filter((_, j) => j !== i))}
            >
              ✕
            </IconButton>
            <div className="set__grid" style={{ gridColumn: '1 / -1' }}>
              <Field label="名称">
                <input type="text" value={m.name} onChange={(e) => patch(i, 'name', e.target.value)} />
              </Field>
              <Field label="上游模型 id">
                <input type="text" value={m.model} onChange={(e) => patch(i, 'model', e.target.value)} />
              </Field>
              <Field label="Base URL">
                <input
                  type="text"
                  value={m.base_url}
                  onChange={(e) => patch(i, 'base_url', e.target.value)}
                />
              </Field>
              <Field label="API Key">
                <input
                  type="password"
                  value={m.api_key}
                  placeholder="sk-…"
                  onChange={(e) => patch(i, 'api_key', e.target.value)}
                />
              </Field>
              <Field label="上下文窗口（tokens，0=不限制）">
                <input
                  type="number"
                  value={m.context_window}
                  onChange={(e) => patch(i, 'context_window', Number(e.target.value) || 0)}
                />
              </Field>
              <Field label="最大输出 tokens（0=不传）">
                <input
                  type="number"
                  value={m.max_tokens}
                  onChange={(e) => patch(i, 'max_tokens', Number(e.target.value) || 0)}
                />
              </Field>
            </div>
          </div>
        ))}
        <div style={{ display: 'flex', gap: 8, marginTop: 14 }}>
          <Button
            onClick={() =>
              setModels([
                ...models,
                {
                  name: '',
                  base_url: '',
                  api_key: '',
                  model: '',
                  context_window: 0,
                  max_tokens: 0,
                  vision: false,
                  thinking_level: '',
                },
              ])
            }
          >
            ＋ 添加模型
          </Button>
          <span className="app__grow" />
          <Button tone="primary" onClick={() => void save()}>
            {saved ? '已保存' : '保存'}
          </Button>
        </div>
      </section>
    </>
  )
}
