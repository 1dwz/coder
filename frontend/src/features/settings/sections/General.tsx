/** 设置 → 通用：外观（本机） + 服务端行为参数（提问超时 / 持久目标 / 技能目录 / 局域网）。 */
import { useEffect, useState } from 'react'

import { api } from '../../../api/client'
import { copyText } from '../../../text/clipboard'
import { describeError, usePoll } from '../../../state/hooks'
import type { Settings, SettingsPatch } from '../../../api/types'
import { Badge, Button, Field, Segmented, Spinner, Toggle } from '../../../components/kit'
import { ThemePicker } from './ThemePicker'

const ASK_MIN = 10
const ASK_MAX = 86400
const GOAL_TOKEN_BUDGET_DEFAULT = 30_000_000
const GOAL_TOKEN_BUDGET_MAX = 300_000_000
const GOAL_MAX_TURNS_MAX = 10_000
const GOAL_MAX_ACTIVE_MINUTES_MAX = 10_080

function clampNum(raw: string, min: number, max: number): number | undefined {
  const t = raw.trim()
  if (!t) return undefined
  const n = Number(t)
  if (!Number.isFinite(n)) return undefined
  return Math.min(max, Math.max(min, Math.trunc(n)))
}

export function General({
  theme,
  onTheme,
  density,
  onDensity,
  fontScale,
  onFontScale,
}: {
  theme: string
  onTheme: (v: string) => void
  density: string
  onDensity: (v: string) => void
  fontScale: number
  onFontScale: (v: number) => void
}) {
  const { data, error, reload } = usePoll(() => api.settings(), [], 0)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const say = (text: string) => {
    setNotice(text)
    window.setTimeout(() => setNotice(null), 3000)
  }

  const save = async (patch: SettingsPatch, label: string): Promise<boolean> => {
    setBusy(true)
    setErr(null)
    try {
      await api.saveSettings(patch)
      reload()
      say(`${label}已保存`)
      return true
    } catch (e) {
      setErr(describeError(e))
      return false
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <h3 className="set__h2">外观</h3>
      <p className="set__desc">这些偏好只存在本机浏览器，不写服务端设置。</p>
      <section className="set__section">
        <div className="set__grid">
          <Field label="主题">
            <ThemePicker value={theme} onChange={onTheme} />
          </Field>
          <Field label="工具行密度">
            <Segmented
              ariaLabel="工具行密度"
              value={density}
              onChange={onDensity}
              options={[
                { value: 'compact', label: '紧凑' },
                { value: 'comfortable', label: '舒适' },
                { value: 'loose', label: '宽松' },
              ]}
            />
          </Field>
          <Field label={`正文字号 ${Math.round(fontScale * 100)}%`}>
            <input
              type="range"
              min={0.9}
              max={1.25}
              step={0.05}
              value={fontScale}
              onChange={(e) => onFontScale(Number(e.target.value))}
            />
          </Field>
        </div>
      </section>

      <h3 className="set__h2">行为与网络</h3>
      <p className="set__desc">以下设置写回服务端，改动立即生效。</p>
      {error ? (
        <>
          <p className="notice notice--err">读取设置失败：{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : !data ? (
        <Spinner label="读取设置" />
      ) : (
        <>
          {err ? <p className="notice notice--err">{err}</p> : null}
          {notice ? <p className="notice">{notice}</p> : null}
          <AskSection settings={data} save={save} busy={busy} />
          <GoalSection settings={data} save={save} busy={busy} />
          <SkillsDirSection settings={data} save={save} busy={busy} />
          <LanSection settings={data} save={save} busy={busy} reload={reload} say={say} setErr={setErr} />
        </>
      )}
    </>
  )
}

type SaveFn = (patch: SettingsPatch, label: string) => Promise<boolean>

function AskSection({ settings, save, busy }: { settings: Settings; save: SaveFn; busy: boolean }) {
  const [text, setText] = useState(String(settings.ask_timeout_secs ?? ''))
  const commit = () => {
    const v = clampNum(text, ASK_MIN, ASK_MAX)
    if (v === undefined || v === settings.ask_timeout_secs) return
    void save({ ask_timeout_secs: v }, '提问超时').then((ok) => {
      if (ok) setText(String(v))
    })
  }
  return (
    <section className="set__section">
      <h3>提问</h3>
      <p>ask_user_question 的等待上限。超时即作废本次提问，由模型按自己的判断继续。</p>
      <div className="set__grid">
        <Field label="普通对话：提问超时（秒）" hint={`范围 ${ASK_MIN}–${ASK_MAX}`}>
          <input
            type="number"
            min={ASK_MIN}
            max={ASK_MAX}
            value={text}
            disabled={busy}
            onChange={(e) => setText(e.target.value)}
            onBlur={commit}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return
              if (e.key === 'Enter') e.currentTarget.blur()
            }}
          />
        </Field>
      </div>
    </section>
  )
}

function NumField({
  label,
  hint,
  value,
  min,
  max,
  busy,
  onSave,
}: {
  label: string
  hint: string
  value: number
  min: number
  max: number
  busy: boolean
  onSave: (v: number) => Promise<boolean>
}) {
  const [text, setText] = useState(String(value))
  useEffect(() => {
    setText(String(value))
  }, [value])
  const commit = () => {
    const v = clampNum(text, min, max)
    if (v === undefined) {
      setText(String(value))
      return
    }
    if (v === value) return
    void onSave(v).then((ok) => {
      if (!ok) setText(String(value))
    })
  }
  return (
    <Field label={label} hint={hint}>
      <input
        type="number"
        min={min}
        max={max}
        value={text}
        disabled={busy}
        onChange={(e) => setText(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return
          if (e.key === 'Enter') e.currentTarget.blur()
        }}
      />
    </Field>
  )
}

function GoalSection({ settings, save, busy }: { settings: Settings; save: SaveFn; busy: boolean }) {
  const on = settings.goal_enabled !== false
  const modelProposed = settings.goal_model_proposed === 'disabled' ? 'disabled' : 'alwaysAsk'
  return (
    <section className="set__section">
      <h3>持久目标（/goal）</h3>
      <p>每个目标轮结束后由校验模型判定是否达成；未达成则自动续跑，直到完成、暂停或触到预算/轮次/时长上限。</p>
      <div className="set__row">
        <div className="set__rowmain">
          <div className="set__rowtitle">启用 /goal 持久目标</div>
          <div className="set__rowhint">关闭后模型不再获得目标工具，/goal 的设置与恢复命令会被拒绝。</div>
        </div>
        <Toggle
          label="启用 /goal 持久目标"
          checked={on}
          onChange={(v) => void save({ goal_enabled: v }, '持久目标开关')}
        />
      </div>
      <div className="set__grid">
        <NumField
          label="单个目标 token 预算"
          hint={`默认 ${GOAL_TOKEN_BUDGET_DEFAULT}；0 或 -1 = 无上限；上限 ${GOAL_TOKEN_BUDGET_MAX}`}
          value={settings.goal_token_budget ?? GOAL_TOKEN_BUDGET_DEFAULT}
          min={-1}
          max={GOAL_TOKEN_BUDGET_MAX}
          busy={busy}
          onSave={(v) => save({ goal_token_budget: v }, '目标 token 预算')}
        />
        <NumField
          label="单个目标最大轮次"
          hint={`0 或 -1 = 无上限；上限 ${GOAL_MAX_TURNS_MAX}`}
          value={settings.goal_max_turns ?? 0}
          min={-1}
          max={GOAL_MAX_TURNS_MAX}
          busy={busy}
          onSave={(v) => save({ goal_max_turns: v }, '目标最大轮次')}
        />
        <NumField
          label="单个目标最大活跃时长（分钟）"
          hint={`0 或 -1 = 无上限；上限 ${GOAL_MAX_ACTIVE_MINUTES_MAX}`}
          value={settings.goal_max_active_minutes ?? 0}
          min={-1}
          max={GOAL_MAX_ACTIVE_MINUTES_MAX}
          busy={busy}
          onSave={(v) => save({ goal_max_active_minutes: v }, '目标最大活跃时长')}
        />
        <Field
          label="模型可提议目标（propose_goal）"
          hint="alwaysAsk = 每次询问确认；disabled = 禁用模型提议"
        >
          <select
            value={modelProposed}
            disabled={busy}
            onChange={(e) => {
              const next = e.target.value === 'disabled' ? 'disabled' : 'alwaysAsk'
              if (next !== modelProposed) void save({ goal_model_proposed: next }, '模型提议目标')
            }}
          >
            <option value="alwaysAsk">每次询问（alwaysAsk）</option>
            <option value="disabled">禁用（disabled）</option>
          </select>
        </Field>
      </div>
    </section>
  )
}

function SkillsDirSection({ settings, save, busy }: { settings: Settings; save: SaveFn; busy: boolean }) {
  const [text, setText] = useState(settings.skills_dir ?? '')
  const [browseErr, setBrowseErr] = useState<string | null>(null)
  const current = settings.skills_dir ?? ''
  const commit = () => {
    const next = text.trim()
    if (next === current) return
    void save({ skills_dir: next }, '技能目录')
  }
  const browse = async () => {
    setBrowseErr(null)
    try {
      const r = await api.pickWorkspace()
      if (!r.cwd) return
      setText(r.cwd)
      await save({ skills_dir: r.cwd.trim() }, '技能目录')
    } catch (e) {
      setBrowseErr(describeError(e))
    }
  }
  return (
    <section className="set__section">
      <h3>全局技能目录</h3>
      <p>
        这里设的是全局技能目录（SKILL.md）。各工作区自己的 .coder/skills 不受它影响，且优先于它。留空使用默认（数据目录下的 skills）。
      </p>
      {browseErr ? (
        <p className="notice notice--err">选择目录失败：{browseErr}</p>
      ) : null}
      <div className="set__grid">
        <Field label="目录" hint="改完立即生效：下一次会话的首轮上下文按新目录列出技能">
          <div style={{ display: 'flex', gap: 8 }}>
            <input
              type="text"
              value={text}
              disabled={busy}
              placeholder={current || '（使用默认目录）'}
              onChange={(e) => setText(e.target.value)}
              onBlur={commit}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return
                if (e.key === 'Enter') e.currentTarget.blur()
              }}
              style={{ flex: 1, minWidth: 0 }}
            />
            <Button size="sm" tone="ghost" onClick={() => void browse()} disabled={busy}>
              浏览…
            </Button>
          </div>
        </Field>
      </div>
      <div className="set__actions">
        <Button
          size="sm"
          tone="ghost"
          onClick={() => setText(current)}
          disabled={text === current}
        >
          还原
        </Button>
        <span className="set__rowhint">实际生效：{current || '（默认目录）'}</span>
      </div>
    </section>
  )
}

function LanSection({
  settings,
  save,
  busy,
  reload,
  say,
  setErr,
}: {
  settings: Settings
  save: SaveFn
  busy: boolean
  reload: () => void
  say: (text: string) => void
  setErr: (msg: string | null) => void
}) {
  const [copied, setCopied] = useState(false)
  const [rotating, setRotating] = useState(false)

  const copy = async () => {
    if (await copyText(settings.lan_token)) {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
      say('已复制访问口令')
    } else {
      say('浏览器不允许自动复制，请手动选中口令复制')
    }
  }

  const rotate = async () => {
    setRotating(true)
    setErr(null)
    try {
      const r = await api.rotateAuth()
      reload()
      say('口令已轮换：其它设备需用新口令重新登录')
      if (await copyText(r.token)) {
        setCopied(true)
        window.setTimeout(() => setCopied(false), 2000)
      }
    } catch (e) {
      setErr(`口令轮换失败：${describeError(e)}`)
    } finally {
      setRotating(false)
    }
  }

  return (
    <section className="set__section">
      <h3>局域网访问</h3>
      <p>开启后服务监听 0.0.0.0，同网段设备可用下面的地址访问。改动立即生效，无需重启。</p>
      <div className="set__row">
        <div className="set__rowmain">
          <div className="set__rowtitle">允许局域网访问</div>
          <div className="set__rowhint">关闭时只监听本机回环；开启会同步 Windows 防火墙入站规则。</div>
        </div>
        <Toggle
          label="允许局域网访问"
          checked={settings.lan_enabled}
          onChange={(v) => void save({ lan_enabled: v }, '局域网访问')}
        />
      </div>
      {settings.lan_enabled ? (
        <div className="set__row">
          <div className="set__rowmain">
            <div className="set__rowtitle">要求访问口令</div>
            <div className="set__rowhint">
              关闭后同网段设备无需口令即可访问（等价于把本机命令行交给它们）。仅在你明确接受该风险时关闭。
            </div>
          </div>
          <Toggle
            label="要求访问口令"
            checked={settings.lan_auth_enabled}
            onChange={(v) => void save({ lan_auth_enabled: v }, '局域网访问鉴权')}
          />
        </div>
      ) : null}
      {settings.lan_enabled ? (
        <div className="list">
          {(settings.lan_urls ?? []).length > 0 ? (
            (settings.lan_urls ?? []).map((u) => (
              <div key={u} className="list__row">
                <span className="mono">{u}</span>
              </div>
            ))
          ) : (
            <div className="list__row">
              <span className="set__rowhint">没有探测到可用的局域网地址（网卡未连接或没有默认路由）</span>
            </div>
          )}
          {settings.lan_auth_enabled ? (
            <div className="list__row">
              <span>口令</span>
              <b className="mono">{settings.lan_token || '（未设置）'}</b>
              <span className="app__grow" />
              {settings.lan_token ? (
                <Button size="sm" tone="ghost" onClick={() => void copy()} disabled={busy}>
                  {copied ? '已复制' : '复制'}
                </Button>
              ) : null}
              <Button size="sm" tone="ghost" onClick={() => void rotate()} disabled={busy || rotating}>
                {rotating ? '轮换中…' : '重新生成'}
              </Button>
            </div>
          ) : null}
        </div>
      ) : (
        <p className="set__rowhint">局域网访问未开启（只监听本机回环）</p>
      )}
      {settings.lan_enabled && !settings.lan_auth_enabled ? (
        <p className="notice notice--warn">
          局域网访问鉴权已关闭：同网段任何设备无需口令即可访问，并可通过任务执行命令操作本机。
        </p>
      ) : null}
      {settings.lan_enabled && settings.lan_auth_enabled ? (
        <p className="notice notice--warn">
          重新生成口令会让其它已登录设备下线（它们的 Cookie 是旧值）；本机不受影响。
        </p>
      ) : null}
      {settings.lan_enabled && settings.lan_auth_enabled ? (
        <Badge tone="dim">口令用于手机 / 其它设备访问</Badge>
      ) : null}
    </section>
  )
}