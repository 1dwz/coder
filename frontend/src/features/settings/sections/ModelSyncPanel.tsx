/**
 * 「自动同步」面板：周期同步间隔 + 已忽略的模型 + 上游读数一览。
 *
 * # 为什么单独一个文件
 *
 * `Models.tsx` 已经贴着 1200 行棘轮（`frontend/gates/fileSize.test.mjs`）。这里装的是
 * 一组**独立关心点**：调度参数、忽略清单、上游读数对照——它们与「模型库列表的编辑」
 * 不共用任何状态。切分只搬位置，语义一行未改。
 *
 * # 三块各修一个真实缺陷
 *
 * 1. **间隔**：此前同步只能靠手动点按钮，新模型不会自己出现。间隔是**即时落盘**的
 *    （与设置页其它项同一纪律），后端下一轮就读到，无需重启。
 * 2. **已忽略**：自动同步会把网关新增的模型并进来，而用户删掉的那些**必须被记住**
 *    （否则每轮都加回来）。这份清单**由服务端看差集维护**，前端只读回显 + 提供「全部恢复」。
 * 3. **上游读数**：用户把 `deepseek-v4.1-flash` 的窗口从 1M 改成 400k 是合法决定，
 *    同步永远不覆盖它——但「上游现在报多少」必须还能看见，否则上游偷偷升到 2M 也没人知道。
 *
 * # 为什么不在前端算「上游变了」
 *
 * `modelDrift` 只比较 `ModelCfg.synced`（**服务端写的事实**）与生效值，是**纯读时投影**。
 * 前端不落任何「已看过」标记：那种写死的标记会随下一次同步变成过期事实，
 * 而用户看到的是「明明变了，界面说没变」。
 */
import { useMemo } from 'react'

import type { Settings, SettingsPatch } from '@/api/types'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Field } from '@/ui'
import { Grid, Section, errText } from '@/features/settings/ui'
import {
  SYNC_INTERVAL_CHOICES,
  applyUpstream,
  fmtTokens,
  modelDrift,
  settingsTabInfo,
} from '@/features/settings/settingsModel'

export function ModelSyncPanel({
  settings,
  onSaved,
  busy,
  onBusy,
}: {
  settings: Settings
  /** 成功提示走分区同一条通道（与其它动作一致）。 */
  onSaved: (msg: string) => void
  /** 正在保存别的改动时禁用：`llm_models` 是整份覆盖，并发两次会互相盖掉。 */
  busy: boolean
  onBusy: (busy: boolean) => void
}) {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)

  const save = async (patch: SettingsPatch, msg: string) => {
    onBusy(true)
    try {
      await actions.save(patch)
      onSaved(msg)
    } catch (e) {
      // 不吞错也不内联：操作失败一律走全局提示条（error 常驻到人点 ✕）。
      notifyError(e, `同步设置保存失败：${errText(e)}`)
    } finally {
      onBusy(false)
    }
  }

  /**
   * 与上游读数不一致的条目（只算**同步过的**）。
   *
   * `drifted` 为空的两种情况要分开说：没有同步过的条目（`synced` 缺席）与全部一致——
   * 混成一句「没有差异」会让「这台网关一次都没同步过」看起来像「都很一致」。
   */
  const drift = useMemo(
    () =>
      settings.llm_models
        .map((m) => ({ m, d: modelDrift(m) }))
        .filter((x) => x.d.length > 0),
    [settings.llm_models],
  )
  const syncedCount = settings.llm_models.filter((m) => m.synced).length
  const ignored = settings.model_sync_ignored ?? []
  const interval = settings.model_sync_interval_secs ?? 0

  /** 把**所有**有差异的条目一次性套成上游值（一次 PUT，避免逐条落盘的中间态）。 */
  const adoptAll = async () => {
    if (drift.length === 0) return
    const next = settings.llm_models.map((m) => (modelDrift(m).length > 0 ? applyUpstream(m) : m))
    await save(
      { llm_models: next },
      `已按上游读数更新 ${drift.length} 个模型的参数（其余字段未动）`,
    )
  }

  /**
   * 「全部恢复」= 清空忽略清单 + **立刻同步一次**，是一个动作。
   *
   * 只清清单的话，界面上什么都不变：模型仍是那几条（恢复后新增的那些要等下一轮周期
   * 同步才会出现，缺省 30 分钟；用户看到的是「点了恢复，一个都没回来」）。
   * 这是用户意图（「把它们都同步回来」），服务端无从推导——所以两次写必须都在：
   * 清清单（`PUT`）之后紧接一次发现（`POST`），后者走服务端同一条 `apply_discovery`。
   */
  const restoreIgnored = async () => {
    if (ignored.length === 0) return
    onBusy(true)
    try {
      await actions.save({ model_sync_ignored: [] })
      const r = await actions.discoverLocalModels()
      onSaved(
        r.added > 0
          ? `已恢复 ${ignored.length} 个忽略项，并同步回 ${r.added} 个模型`
          : `已清空 ${ignored.length} 个忽略项；网关当前没有可同步回来的新模型`,
      )
    } catch (e) {
      notifyError(e, `恢复忽略项失败：${errText(e)}`)
    } finally {
      onBusy(false)
    }
  }

  return (
    <Section
      ico={settingsTabInfo('models').ico}
      title="自动同步"
      desc="按间隔读取网关的 /models：新模型补进来，上游读数刷到每条的上限基线；已配置的参数一个都不改。"
      actions={
        <Button
          size="sm"
          tone="ghost"
          disabled={busy || drift.length === 0}
          title={
            drift.length === 0
              ? '没有与上游读数不一致的条目'
              : `把这 ${drift.length} 个模型的上游读数套上去（只动上下文窗口 / 最大输出 / 视觉）`
          }
          onClick={() => void adoptAll()}
        >
          全部按上游（{drift.length}）
        </Button>
      }
    >
      <Grid min="240px">
        <Field
          label="同步间隔"
          id="sync-interval"
          hint="改完立即生效（下一次 tick 读取）。关闭后仍可手动点「同步本机网关」"
          control={
            <select
              className="u-input f-set__select"
              id="sync-interval"
              value={String(interval)}
              disabled={busy}
              onChange={(e) => {
                const secs = Number(e.target.value)
                void save({ model_sync_interval_secs: secs }, `同步间隔已设为 ${labelOf(secs)}`)
              }}
            >
              {SYNC_INTERVAL_CHOICES.map((c) => (
                <option key={c.secs} value={c.secs}>
                  {c.label}
                </option>
              ))}
              {/* 后端允许 300..=86400 的任意值（手改库/接口），不在档位里也要如实显示 */}
              {!SYNC_INTERVAL_CHOICES.some((c) => c.secs === interval) ? (
                <option value={interval}>{labelOf(interval)}</option>
              ) : null}
            </select>
          }
        />
        <Field
          label="同步状态"
          id="sync-state"
          hint="「已同步」= 这条记录着上游读数；手工添加的条目不会进同步清单，除非网关也报它"
          control={
            <div className="f-set__inline">
              <Badge tone={syncedCount > 0 ? 'ok' : 'dim'}>已同步 {syncedCount}</Badge>
              <Badge tone={ignored.length > 0 ? 'warn' : 'dim'}>已忽略 {ignored.length}</Badge>
              {drift.length > 0 ? <Badge tone="warn">与上游不一致 {drift.length}</Badge> : null}
            </div>
          }
        />
      </Grid>

      {drift.length > 0 ? (
        <ul className="f-set__models">
          {drift.map(({ m, d }) => (
            <li key={`drift-${m.name}`} className="f-set__model">
              <div className="f-set__model-main">
                <span className="f-set__model-name" title={m.name}>
                  {m.name}
                </span>
                <span className="f-set__spacer" />
                <Button
                  size="sm"
                  tone="ghost"
                  disabled={busy}
                  title="把这个模型的上游读数套上去（只动上下文窗口 / 最大输出 / 视觉）"
                  onClick={() =>
                    void save(
                      { llm_models: settings.llm_models.map((x) => (x.name === m.name ? applyUpstream(x) : x)) },
                      `已按上游读数更新 ${m.name}`,
                    )
                  }
                >
                  按上游
                </Button>
              </div>
              <p className="f-set__model-sub">
                {d.map((x) => (
                  <span key={x.field} className="f-set__dim">
                    {x.label} 本地 {fmt(x.local)} / 上游 {fmt(x.upstream)}
                    {'  '}
                  </span>
                ))}
              </p>
            </li>
          ))}
        </ul>
      ) : syncedCount > 0 ? (
        <p className="f-set__hint">已同步的 {syncedCount} 条与上游读数一致。</p>
      ) : (
        <p className="f-set__hint">
          还没有任何条目带上游读数：点右上「同步本机网关」读一次，之后每隔设定间隔自动刷新。
        </p>
      )}

      {ignored.length > 0 ? (
        <p className="f-set__hint">
          你删掉的 {ignored.length} 个模型已记为「不要再同步回来」；把这个 id 重新加回模型列表也会自动解除。
          <Button
            size="sm"
            tone="ghost"
            disabled={busy}
            onClick={() => void restoreIgnored()}
            title="清空忽略清单并立刻同步一次：网关仍在上游提供、且带元数据的条目会回到模型列表"
          >
            全部恢复
          </Button>
        </p>
      ) : null}
    </Section>
  )
}

/** 间隔的可读文案（档位之外的值也给一句人话）。 */
function labelOf(secs: number): string {
  if (secs <= 0) return '关闭（只手动同步）'
  if (secs % 3600 === 0) return `每 ${secs / 3600} 小时`
  if (secs % 60 === 0) return `每 ${secs / 60} 分钟`
  return `每 ${secs} 秒`
}

/** 布尔与数字的统一展示（`vision` 在差异列表里也要能读）。 */
function fmt(v: number | boolean): string {
  if (typeof v === 'boolean') return v ? '支持' : '不支持'
  return fmtTokens(v)
}
