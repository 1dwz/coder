/** 设置 → 模型：同步本机网关 / 周期同步 / 上游读数对照 / 忽略清单。 */
import { useMemo, useState } from 'react'

import { api } from '../../../api/client'
import { describeError } from '../../../state/hooks'
import { fmtTokens } from '../../../text/fmt'
import type { ModelCfg, Settings, SettingsPatch } from '../../../api/types'
import { Badge, Button, Field } from '../../../components/kit'

const SYNC_INTERVALS: { secs: number; label: string }[] = [
  { secs: 0, label: '关闭（只手动同步）' },
  { secs: 300, label: '每 5 分钟' },
  { secs: 1800, label: '每 30 分钟' },
  { secs: 3600, label: '每 1 小时' },
  { secs: 21600, label: '每 6 小时' },
]

function intervalLabel(secs: number): string {
  if (secs <= 0) return '关闭（只手动同步）'
  if (secs % 3600 === 0) return `每 ${secs / 3600} 小时`
  if (secs % 60 === 0) return `每 ${secs / 60} 分钟`
  return `每 ${secs} 秒`
}

type Drift = { field: string; label: string; local: number | boolean; upstream: number | boolean }

/** 与上游基线不一致的字段（只看上游报过且有值的字段）。 */
function modelDrift(m: ModelCfg): Drift[] {
  const up = m.synced
  if (!up) return []
  const out: Drift[] = []
  const ctx = Number(up.context_window ?? 0)
  if (ctx > 0 && ctx !== Number(m.context_window ?? 0)) {
    out.push({ field: 'context_window', label: '上下文窗口', local: Number(m.context_window ?? 0), upstream: ctx })
  }
  const max = Number(up.max_tokens ?? 0)
  if (max > 0 && max !== Number(m.max_tokens ?? 0)) {
    out.push({ field: 'max_tokens', label: '最大输出', local: Number(m.max_tokens ?? 0), upstream: max })
  }
  if (typeof up.vision === 'boolean' && up.vision !== Boolean(m.vision)) {
    out.push({ field: 'vision', label: '视觉输入', local: Boolean(m.vision), upstream: up.vision })
  }
  return out
}

function applyUpstream(m: ModelCfg): ModelCfg {
  const up = m.synced
  if (!up) return m
  return {
    ...m,
    context_window: Number(up.context_window ?? m.context_window ?? 0),
    max_tokens: Number(up.max_tokens ?? m.max_tokens ?? 0),
    vision: typeof up.vision === 'boolean' ? up.vision : Boolean(m.vision),
  }
}

function fmtVal(v: number | boolean): string {
  return typeof v === 'boolean' ? (v ? '支持' : '不支持') : fmtTokens(v)
}

export function ModelSync({
  settings,
  onSaved,
  busy,
  onBusy,
}: {
  settings: Settings
  onSaved: (patch: SettingsPatch, message: string) => Promise<boolean>
  busy: boolean
  onBusy: (busy: boolean) => void
}) {
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [discovering, setDiscovering] = useState(false)

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 4000)
  }

  const drift = useMemo(
    () =>
      (settings.llm_models ?? [])
        .map((m) => ({ m, d: modelDrift(m) }))
        .filter((x) => x.d.length > 0),
    [settings.llm_models],
  )
  const syncedCount = (settings.llm_models ?? []).filter((m) => m.synced).length
  const ignored = settings.model_sync_ignored ?? []
  const interval = settings.model_sync_interval_secs ?? 0

  const discover = async () => {
    setDiscovering(true)
    setErr(null)
    onBusy(true)
    try {
      const r = await api.discoverLocal()
      const skipped = r.skipped.length
      say(
        r.added > 0
          ? `已从 ${r.endpoint} 同步 ${r.usable} 个模型，新增 ${r.added} 个（本机网关）${skipped ? `（跳过 ${skipped} 个占位项）` : ''}`
          : `本机网关的 ${r.usable} 个模型都已在列表中${skipped ? `（跳过 ${skipped} 个占位项）` : ''}`,
      )
      // 发现直接落库：重拉设置由调用方负责
      await onSaved({}, '')
    } catch (e) {
      setErr(`同步本机网关失败：${describeError(e)}`)
    } finally {
      setDiscovering(false)
      onBusy(false)
    }
  }

  const restoreIgnored = async () => {
    if (ignored.length === 0) return
    setErr(null)
    onBusy(true)
    try {
      await api.saveSettings({ model_sync_ignored: [] })
      const r = await api.discoverLocal()
      say(
        r.added > 0
          ? `已恢复 ${ignored.length} 个忽略项，并同步回 ${r.added} 个模型`
          : `已清空 ${ignored.length} 个忽略项；网关当前没有可同步回来的新模型`,
      )
      await onSaved({}, '')
    } catch (e) {
      setErr(`恢复忽略项失败：${describeError(e)}`)
    } finally {
      onBusy(false)
    }
  }

  const adoptAll = async () => {
    if (drift.length === 0) return
    const next = (settings.llm_models ?? []).map((m) => (modelDrift(m).length > 0 ? applyUpstream(m) : m))
    await onSaved({ llm_models: next }, `已按上游读数更新 ${drift.length} 个模型的参数`)
  }

  return (
    <section className="set__section">
      <div className="set__row" style={{ borderTop: 0, paddingTop: 0 }}>
        <div className="set__rowmain">
          <h3>自动同步</h3>
          <p>
            按间隔读取网关的 /models：新模型补进来，上游读数刷到每条的上限基线；已配置的参数一个都不改。
          </p>
        </div>
        <Button size="sm" disabled={busy || discovering} onClick={() => void discover()}>
          {discovering ? '同步中…' : '同步本机网关'}
        </Button>
        <Button
          size="sm"
          tone="ghost"
          disabled={busy || drift.length === 0}
          title={drift.length === 0 ? '没有与上游读数不一致的条目' : '把这几个模型的上游读数套上去（只动窗口 / 输出 / 视觉）'}
          onClick={() => void adoptAll()}
        >
          全部按上游（{drift.length}）
        </Button>
      </div>
      {err ? <p className="notice notice--err">{err}</p> : null}
      {notice ? <p className="notice">{notice}</p> : null}
      <div className="set__grid">
        <Field label="同步间隔" hint="改完立即生效；关闭后仍可手动点「同步本机网关」">
          <select
            value={String(interval)}
            disabled={busy}
            onChange={(e) => void onSaved({ model_sync_interval_secs: Number(e.target.value) }, `同步间隔已设为 ${intervalLabel(Number(e.target.value))}`)}
          >
            {SYNC_INTERVALS.map((c) => (
              <option key={c.secs} value={c.secs}>
                {c.label}
              </option>
            ))}
            {!SYNC_INTERVALS.some((c) => c.secs === interval) ? (
              <option value={interval}>{intervalLabel(interval)}</option>
            ) : null}
          </select>
        </Field>
        <Field label="同步状态" hint="「已同步」= 这条记录着上游读数基线">
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
            <Badge tone={syncedCount > 0 ? 'ok' : 'dim'}>已同步 {syncedCount}</Badge>
            <Badge tone={ignored.length > 0 ? 'warn' : 'dim'}>已忽略 {ignored.length}</Badge>
            {drift.length > 0 ? <Badge tone="warn">与上游不一致 {drift.length}</Badge> : null}
          </div>
        </Field>
      </div>

      {drift.length > 0 ? (
        <div className="list" style={{ marginTop: 10 }}>
          {drift.map(({ m, d }) => (
            <div key={m.name} className="list__row" style={{ flexWrap: 'wrap' }}>
              <b>{m.name}</b>
              <span className="set__rowhint">
                {d.map((x) => `${x.label} 本地 ${fmtVal(x.local)} / 上游 ${fmtVal(x.upstream)}`).join(' · ')}
              </span>
              <span className="app__grow" />
              <Button
                size="sm"
                tone="ghost"
                disabled={busy}
                onClick={() =>
                  void onSaved(
                    {
                      llm_models: (settings.llm_models ?? []).map((x) =>
                        x.name === m.name ? applyUpstream(x) : x,
                      ),
                    },
                    `已按上游读数更新 ${m.name}`,
                  )
                }
              >
                按上游
              </Button>
            </div>
          ))}
        </div>
      ) : syncedCount > 0 ? (
        <p className="set__rowhint">已同步的 {syncedCount} 条与上游读数一致。</p>
      ) : (
        <p className="set__rowhint">还没有带上游读数的条目：点「同步本机网关」读一次，之后按间隔自动刷新。</p>
      )}

      {ignored.length > 0 ? (
        <div className="set__row" style={{ marginTop: 8 }}>
          <div className="set__rowmain">
            <div className="set__rowhint">
              你删掉的 {ignored.length} 个模型已记为「不要再同步回来」；把 id 重新加回列表也会自动解除。
            </div>
          </div>
          <Button size="sm" tone="ghost" disabled={busy} onClick={() => void restoreIgnored()}>
            全部恢复
          </Button>
        </div>
      ) : null}
    </section>
  )
}