/**
 * 设置 → 模型：**列表**视图（名称 / 默认 / 上游 id / 端点 / 窗口），编辑在弹窗里（`ModelForm`）。
 *
 * 为什么不再逐条展开表单：模型库通常是「发现本机网关」一次导入四五十条，展开后一屏放不下
 * 两条，找默认模型、改一个字段都要长滚动。
 *
 * 三件事都在**行内直接生效**（行内按钮 → `PUT /api/settings` → 重新拉取，不设「保存」按钮）：
 * - 设为默认：只发 `llm_active`，服务端立刻写库；写空串会被后端忽略，所以未命名的条目不给点。
 * - 编辑 / 新增：整份 `llm_models` 提交，服务端保留默认模型（只要它还在列表里）。
 * - 删除：整份 `llm_models` + `model_sync_removed`（显式声明「我删了这条」——差集分不清删除与
 *   改名，不传会把自动同步来的模型下次又加回来）。
 */
import { useState } from 'react'

import { api } from '../../../api/client'
import { describeError, usePoll } from '../../../state/hooks'
import type { ModelCfg, SettingsPatch } from '../../../api/types'
import { Badge, Button, IconButton, Spinner } from '../../../components/kit'
import { fmtTokens } from '../../../text/fmt'
import { ModelForm } from './ModelForm'
import { ModelSync } from './ModelSync'

const PURPOSE_LABEL: Record<string, string> = {
  chat: '主对话',
  title: '会话标题',
  polish: '指令优化',
  locate: '代码定位',
}

function blankModel(): ModelCfg {
  return {
    name: '',
    base_url: '',
    api_key: '',
    model: '',
    context_window: 0,
    max_tokens: 0,
    vision: false,
    thinking_level: '',
    thinking_map: '',
    thinking_format: 'auto',
    effort_mode: 'auto',
  }
}

export function Models() {
  const { data, error: loadErr, reload } = usePoll(() => api.settings(), [], 0)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [formErr, setFormErr] = useState<string | null>(null)
  /** `index === models.length` 表示新增；草稿只在弹窗里改，保存才提交。 */
  const [edit, setEdit] = useState<{ index: number; draft: ModelCfg } | null>(null)
  const [confirm, setConfirm] = useState<number | null>(null)
  const [syncing, setSyncing] = useState(false)

  const models = data?.llm_models ?? []
  const active = data?.llm_active ?? ''
  const activeRow = models.find((m) => m.name === active)
  const thinking = data?.thinking ?? { levels: [], formats: [], effort_modes: [], degraded: [] }
  const globalThinking = data?.thinking_level ?? ''
  const purposes = data?.model_purposes ?? []
  const references = data?.model_references ?? {}

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 2500)
  }

  const setDefault = async (name: string) => {
    setBusy(`default:${name}`)
    setErr(null)
    try {
      await api.saveSettings({ llm_active: name })
      reload()
      say(`默认模型已设为 ${name}`)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const setGlobalThinking = async (level: string) => {
    setBusy('thinking')
    setErr(null)
    try {
      await api.saveSettings({ thinking_level: level })
      reload()
      say(level ? `全局默认思考等级 → ${level}` : '已清除全局默认思考等级')
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const submitEdit = async (m: ModelCfg) => {
    if (!edit) return
    const isNew = edit.index >= models.length
    const before = models[edit.index]
    const next = isNew ? [...models, m] : models.map((x, j) => (j === edit.index ? m : x))
    const body: SettingsPatch = { llm_models: next }
    // 改了默认模型的名字时要显式带上新名：否则服务端按「旧名已不在列表里」把默认回落到列表首项。
    if (!isNew && before && before.name === active && m.name !== before.name) {
      body.llm_active = m.name
    }
    setBusy('edit')
    setFormErr(null)
    try {
      await api.saveSettings(body)
      setEdit(null)
      reload()
      say(isNew ? `已添加 ${m.name}` : '已保存')
    } catch (e) {
      setFormErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const setPurpose = async (
    kind: 'llm_title_model' | 'llm_polish_model' | 'llm_locate_model',
    model: string,
  ) => {
    setBusy(`purpose:${kind}`)
    setErr(null)
    try {
      await api.saveSettings(
        kind === 'llm_title_model'
          ? { llm_title_model: model }
          : kind === 'llm_polish_model'
            ? { llm_polish_model: model }
            : { llm_locate_model: model },
      )
      reload()
      say(model ? `已绑定 ${PURPOSE_LABEL[kind] ?? kind} → ${model}` : `已清除 ${PURPOSE_LABEL[kind] ?? kind} 的绑定`)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  const syncSaved = async (patch: SettingsPatch, text: string): Promise<boolean> => {
    setBusy('sync')
    setErr(null)
    try {
      if (Object.keys(patch).length > 0) await api.saveSettings(patch)
      reload()
      if (text) say(text)
      return true
    } catch (e) {
      setErr(describeError(e))
      return false
    } finally {
      setBusy(null)
    }
  }

  const remove = async (m: ModelCfg, i: number) => {
    const next = models.filter((_, j) => j !== i)
    setBusy('del')
    setErr(null)
    try {
      await api.saveSettings({
        llm_models: next,
        model_sync_removed: [{ base_url: m.base_url, model: m.model }],
      })
      setConfirm(null)
      reload()
      say(`已删除 ${m.name || '（未命名）'}`)
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(null)
    }
  }

  if (!data && !loadErr) return <Spinner label="读取模型" />

  return (
    <>
      <h3 className="set__h2">模型</h3>
      <p className="set__desc">
        模型列表是进程级设置；会话可以在输入区的模型按钮上单独覆盖。默认模型用于所有「跟随默认」的用途。
      </p>
      {loadErr ? (
        <>
          <p className="notice notice--err">读取模型设置失败：{loadErr}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : err ? (
        <p className="notice notice--err">{err}</p>
      ) : notice ? (
        <p className="notice">{notice}</p>
      ) : null}

      {loadErr && !data ? null : (
        <section className="set__section">
          <div className="modelhead">
            <span className="modelhead__label">当前默认模型</span>
            {active ? <span className="modelhead__name">{active}</span> : <Badge tone="warn">未设置</Badge>}
            {active && !activeRow ? <Badge tone="warn">不在列表中，会回落到首个可用模型</Badge> : null}
            <span className="app__grow" />
            <span className="set__rowhint">共 {models.length} 条</span>
          </div>

          <div className="modelhead">
            <span className="modelhead__label">全局默认思考等级</span>
            <select
              className="modelhead__select"
              aria-label="全局默认思考等级"
              value={globalThinking}
              disabled={busy === 'thinking'}
              onChange={(e) => void setGlobalThinking(e.target.value)}
            >
              <option value="">未指定（不发送思考参数）</option>
              {thinking.levels.map((l) => (
                <option key={l} value={l}>
                  {l}
                </option>
              ))}
            </select>
            <span className="set__rowhint">模型自身未单独指定时生效</span>
          </div>

          <div className="set__section" style={{ border: 0, padding: 0, margin: '4px 0 14px' }}>
            <h3 style={{ marginBottom: 8 }}>用途绑定</h3>
            {purposes.length === 0 ? (
              <p className="set__rowhint">后端未下发用途解析结果</p>
            ) : (
              purposes.map((p) => {
                const key =
                  p.kind === 'title'
                    ? 'llm_title_model'
                    : p.kind === 'polish'
                      ? 'llm_polish_model'
                      : p.kind === 'locate'
                        ? 'llm_locate_model'
                        : null
                return (
                  <div key={p.kind} className="modelrow" style={{ borderTop: '1px solid var(--line)' }}>
                    <div className="modelrow__main">
                      <div className="modelrow__title">
                        <b>{PURPOSE_LABEL[p.kind] ?? p.kind}</b>
                        {p.kind === 'chat' ? <Badge tone="dim">由默认模型决定</Badge> : null}
                        {p.problems && p.problems.length > 0 ? <Badge tone="warn">绑定失效</Badge> : null}
                      </div>
                      <div className="modelrow__meta">
                        实际生效：{p.effective || '（无可用模型）'}
                        {p.source ? ` · 来源 ${p.source}` : ''}
                        {p.problems && p.problems.length > 0 ? ` · ${p.problems.join('；')}` : ''}
                      </div>
                    </div>
                    {key ? (
                      <select
                        className="modelhead__select"
                        aria-label={`${PURPOSE_LABEL[p.kind] ?? p.kind} 模型绑定`}
                        value={p.bound}
                        disabled={busy === `purpose:${key}`}
                        onChange={(e) => void setPurpose(key, e.target.value)}
                      >
                        {/* 代码定位没有「跟随默认模型」：未绑定就是没有可用模型（Purpose::Locate 只有自己一层）。 */}
                        <option value="">
                          {p.kind === 'locate' ? '未绑定（不启用）' : '跟随默认模型'}
                        </option>
                        {models.map((m) => (
                          <option key={m.name} value={m.name}>
                            {m.name}
                          </option>
                        ))}
                        {p.bound && !models.some((m) => m.name === p.bound) ? (
                          <option value={p.bound}>{p.bound}（已失效）</option>
                        ) : null}
                      </select>
                    ) : null}
                  </div>
                )
              })
            )}
          </div>

          <ModelSync
            settings={data!}
            onSaved={syncSaved}
            busy={busy !== null || syncing}
            onBusy={setSyncing}
          />

          {models.length === 0 ? <p className="set__rowhint">还没有配置模型</p> : null}
          {models.map((m, i) => {
            const isActive = !!active && m.name === active
            const meta = [
              m.model || '（未填上游 id）',
              m.base_url || '（未填 Base URL）',
              m.context_window > 0 ? `窗口 ${fmtTokens(m.context_window)}` : '',
              m.max_tokens > 0 ? `输出 ${fmtTokens(m.max_tokens)}` : '',
            ]
              .filter(Boolean)
              .join(' · ')
            return (
              <div className="modelrow" key={`${i}:${m.name}`}>
                <div className="modelrow__main">
                  <div className="modelrow__title">
                    <b title={m.name}>{m.name || '（未命名）'}</b>
                    {isActive ? <Badge tone="ok">默认</Badge> : null}
                    {m.vision ? <Badge>视觉</Badge> : null}
                    {m.thinking_level ? <Badge>思考 {m.thinking_level}</Badge> : null}
                    {thinking.degraded.includes(m.model) || thinking.degraded.includes(m.name) ? (
                      <Badge tone="warn">思考降级</Badge>
                    ) : null}
                    {m.source ? <Badge>自动同步</Badge> : null}
                  </div>
                  <div className="modelrow__meta mono" title={meta}>
                    {meta}
                  </div>
                  {references[m.name] && references[m.name]!.length > 0 ? (
                    <div className="modelrow__meta" title={`被引用：${references[m.name]!.join('、')}`}>
                      被引用：{references[m.name]!.join('、')}
                    </div>
                  ) : null}
                </div>
                {confirm === i ? (
                  <div className="modelrow__acts">
                    <Button
                      size="sm"
                      tone="danger"
                      disabled={busy === 'del'}
                      onClick={() => void remove(m, i)}
                    >
                      确认删除
                    </Button>
                    <Button size="sm" tone="ghost" onClick={() => setConfirm(null)}>
                      取消
                    </Button>
                  </div>
                ) : (
                  <div className="modelrow__acts">
                    {isActive ? null : (
                      <Button
                        size="sm"
                        tone="ghost"
                        disabled={busy === `default:${m.name}` || !m.name}
                        title={m.name ? `把 ${m.name} 设为默认模型` : '先给这条模型起个名字'}
                        onClick={() => void setDefault(m.name)}
                      >
                        {busy === `default:${m.name}` ? '切换中' : '设为默认'}
                      </Button>
                    )}
                    <Button
                      size="sm"
                      tone="ghost"
                      title="编辑这条模型的配置"
                      onClick={() => {
                        setErr(null)
                        setFormErr(null)
                        setEdit({ index: i, draft: { ...m } })
                      }}
                    >
                      编辑
                    </Button>
                    <IconButton title="删除这条模型" danger onClick={() => setConfirm(i)}>
                      ✕
                    </IconButton>
                  </div>
                )}
              </div>
            )
          })}

          <div className="set__actions">
            <Button
              onClick={() => {
                setErr(null)
                setFormErr(null)
                setEdit({ index: models.length, draft: blankModel() })
              }}
            >
              ＋ 添加模型
            </Button>
          </div>
        </section>
      )}

      {edit && data ? (
        <ModelForm
          title={edit.index >= models.length ? '添加模型' : '编辑模型'}
          initial={edit.draft}
          taken={models.filter((_, j) => j !== edit.index).map((m) => m.name)}
          busy={busy === 'edit'}
          err={formErr}
          thinking={thinking}
          globalThinkingLevel={globalThinking}
          onCancel={() => {
            setEdit(null)
            setFormErr(null)
          }}
          onSubmit={(m) => void submitEdit(m)}
        />
      ) : null}
    </>
  )
}
