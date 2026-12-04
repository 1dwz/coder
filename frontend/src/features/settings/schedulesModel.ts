import type { ScheduleDraft, ScheduleKind, ScheduledTask } from '@/api/types'

/**
 * 「定时」分区的**纯逻辑**（零 React、零 DOM）：草稿构造、预设 ↔ cron 的互转、
 * 客户端预检、读数格式化。
 *
 * # 为什么界面不让人手写 cron
 *
 * cron 是运维语法，不是用户语言。让人填 `0 9 * * 1-5` 的代价不是「难记」，而是
 * **写错了也看不出来**：`0 9 * * 5` 与 `0 9 * * 1-5` 只差几个字符，前者每周五跑一次、
 * 后者工作日每天跑——两者都能保存成功。所以这里把「什么时候跑」翻成六个预设
 * （每天 / 工作日 / 每周某天 / 每月某日 / 每隔 N / 自定义），预设由**纯函数**生成
 * cron；手写只留给确实需要的人。
 *
 * # 判据分工
 *
 * - **服务端**是排期的权威（语法校验、下一次时刻）：本文件生成的 spec 仍要经过
 *   `POST /api/schedules/preview` 才显示「下次什么时候跑」，界面**不**在这里算下一次。
 *   两份实现分叉的表现是「界面说明天 9 点、实际今晚就跑」——那种错没有任何东西会报。
 * - 本文件只做两件服务端做不了的事：① 把预设翻成 spec（纯字符串拼接，可单测）；
 *   ② 把纪元秒格式化成**本地时间**（浏览器才知道用户时区）。
 */

// ---------------------------------------------------------------------------
// 预设排期 → spec
// ---------------------------------------------------------------------------

/** 「什么时候跑」的预设。`custom` 是逃生口（原样填 cron 或秒数）。 */
export type ScheduleMode = 'daily' | 'weekdays' | 'weekly' | 'monthly' | 'every' | 'custom'

/** `every` 的单位（秒数换算的唯一实现见 `UNIT_SECS`）。 */
export type EveryUnit = 'minute' | 'hour' | 'day'

const UNIT_SECS: Record<EveryUnit, number> = { minute: 60, hour: 3600, day: 86400 }

/** 表单里的排期状态（与 `ScheduleDraft` 分开：草稿只带最终的 kind/spec）。 */
export type ScheduleForm = {
  mode: ScheduleMode
  /** `HH:mm`（浏览器 `type="time"` 的形态）；取不到时按 09:00 处理 */
  time: string
  /** 0-6，0 = 周日（`weekly` 用） */
  weekday: number
  /** 1-31（`monthly` 用） */
  dayOfMonth: number
  /** `every` 用：数量 */
  everyN: number
  everyUnit: EveryUnit
  /** `custom` 用：原样提交的种类与表达式 */
  kind: ScheduleKind
  spec: string
}

/** 预设的中文名（下拉与列表摘要共用一处，避免两处各写一份）。 */
export const MODE_OPTIONS: readonly { value: ScheduleMode; label: string }[] = [
  { value: 'daily', label: '每天' },
  { value: 'weekdays', label: '每个工作日（周一至周五）' },
  { value: 'weekly', label: '每周' },
  { value: 'monthly', label: '每月' },
  { value: 'every', label: '每隔一段时间' },
  { value: 'custom', label: '自定义（直接写 cron / 秒数）' },
]

/** 星期的中文名（0 = 周日，与 cron 一致）。 */
export const WEEKDAY_LABELS: readonly string[] = ['周日', '周一', '周二', '周三', '周四', '周五', '周六']

export const EVERY_UNITS: readonly { value: EveryUnit; label: string }[] = [
  { value: 'minute', label: '分钟' },
  { value: 'hour', label: '小时' },
  { value: 'day', label: '天' },
]

/** `custom` 模式下「排期种类」下拉的选项（只有两种，别处不要各写一份）。 */
export const KIND_FIELD_OPTIONS: readonly { value: ScheduleKind; label: string }[] = [
  { value: 'cron', label: 'cron 表达式（分 时 日 月 周）' },
  { value: 'interval', label: '间隔秒数' },
]

/** 默认表单：**每天 09:00**（最常用的一种，且一眼能看懂，不用先学语法）。 */
export function emptyForm(): ScheduleForm {
  return {
    mode: 'daily',
    time: '09:00',
    weekday: 1,
    dayOfMonth: 1,
    everyN: 1,
    everyUnit: 'hour',
    kind: 'cron',
    spec: '',
  }
}

/** `HH:mm` → `[时, 分]`；解析不出来按 09:00（`type="time"` 被清空时会发生）。 */
export function splitTime(time: string): [number, number] {
  const m = /^(\d{1,2}):(\d{2})$/.exec(String(time ?? '').trim())
  if (!m) return [9, 0]
  const h = Math.max(0, Math.min(23, Number(m[1])))
  const mi = Math.max(0, Math.min(59, Number(m[2])))
  return [h, mi]
}

/**
 * 预设 → `{kind, spec}`。
 *
 * 六个分支各自只拼一种固定形状的 cron，所以拼出来的东西**一定**是合法的
 * （服务端仍会校验一次）；反过来说，任何不是这几种形状的 spec 都会在
 * [`formFromSchedule`] 里回落成 `custom`，不猜。
 */
export function composeSpec(form: ScheduleForm): { kind: ScheduleKind; spec: string } {
  const [h, m] = splitTime(form.time)
  switch (form.mode) {
    case 'daily':
      return { kind: 'cron', spec: `${m} ${h} * * *` }
    case 'weekdays':
      return { kind: 'cron', spec: `${m} ${h} * * 1-5` }
    case 'weekly':
      return { kind: 'cron', spec: `${m} ${h} * * ${clampInt(form.weekday, 0, 6)}` }
    case 'monthly':
      return { kind: 'cron', spec: `${m} ${h} ${clampInt(form.dayOfMonth, 1, 28)} * *` }
    case 'every': {
      const secs = clampInt(form.everyN, 1, 100000) * UNIT_SECS[form.everyUnit]
      // 低于 60 秒的间隔服务端会拒（`MIN_INTERVAL_SECS`）：这里就抬到 60，
      // 免得用户填 1 分钟以下时先看到一次「超出范围」的红字。
      return { kind: 'interval', spec: String(Math.max(60, secs)) }
    }
    case 'custom':
      return { kind: form.kind, spec: form.spec.trim() }
  }
}

function clampInt(v: number, lo: number, hi: number): number {
  const n = Math.trunc(Number(v))
  if (!Number.isFinite(n)) return lo
  return Math.max(lo, Math.min(hi, n))
}

/**
 * 已有的任务 → 表单（编辑时回填）。
 *
 * 只认**本文件自己会生成**的那几种形状（以及规整的间隔秒数）；其余一律进 `custom`
 * 并把原文带进去——用户手写的表达式必须原样可见，不能被界面「解释」成别的东西。
 */
export function formFromSchedule(kind: ScheduleKind, spec: string): ScheduleForm {
  const form = emptyForm()
  const raw = String(spec ?? '').trim()
  if (kind === 'interval') {
    const secs = Number(raw)
    if (Number.isFinite(secs) && secs > 0) {
      if (secs % UNIT_SECS.day === 0) {
        return { ...form, mode: 'every', everyN: secs / UNIT_SECS.day, everyUnit: 'day' }
      }
      if (secs % UNIT_SECS.hour === 0) {
        return { ...form, mode: 'every', everyN: secs / UNIT_SECS.hour, everyUnit: 'hour' }
      }
      if (secs % UNIT_SECS.minute === 0) {
        return { ...form, mode: 'every', everyN: secs / UNIT_SECS.minute, everyUnit: 'minute' }
      }
    }
    return { ...form, mode: 'custom', kind: 'interval', spec: raw }
  }
  const f = raw.split(/\s+/)
  if (f.length === 5) {
    const min = f[0] ?? ''
    const hour = f[1] ?? ''
    const dom = f[2] ?? ''
    const mon = f[3] ?? ''
    const dow = f[4] ?? ''
    const isNum = (s: string) => /^\d{1,2}$/.test(s)
    // 分钟与小时都必须是单值：区间/步长写法的语义用户没在界面上选过，进 custom
    if (isNum(min) && isNum(hour)) {
      const time = `${String(Number(hour)).padStart(2, '0')}:${String(Number(min)).padStart(2, '0')}`
      if (dom === '*' && mon === '*' && dow === '*') return { ...form, mode: 'daily', time }
      if (dom === '*' && mon === '*' && dow === '1-5') return { ...form, mode: 'weekdays', time }
      if (dom === '*' && mon === '*' && /^\d$/.test(dow)) {
        return { ...form, mode: 'weekly', time, weekday: clampInt(Number(dow), 0, 6) }
      }
      if (isNum(dom) && mon === '*' && dow === '*') {
        return { ...form, mode: 'monthly', time, dayOfMonth: clampInt(Number(dom), 1, 31) }
      }
    }
  }
  return { ...form, mode: 'custom', kind: 'cron', spec: raw }
}

// ---------------------------------------------------------------------------
// 草稿
// ---------------------------------------------------------------------------

/** 新建时的空草稿：工作目录默认跟当前会话（没有会话就留空，逼用户选）。 */
export function emptyDraft(cwd: string | null): ScheduleDraft {
  const { kind, spec } = composeSpec(emptyForm())
  return { title: '', cwd: cwd ?? '', prompt: '', kind, spec, enabled: true }
}

/** 编辑时用现有行回填（只取可编辑字段——服务端算的那些一个字都不带回去）。 */
export function draftFromTask(t: ScheduledTask): ScheduleDraft {
  return {
    title: t.title,
    cwd: t.cwd,
    prompt: t.prompt,
    kind: t.kind,
    spec: t.spec,
    enabled: t.enabled,
  }
}

/**
 * 客户端预检：只判「一定不可能成立」的几项，返回可读原因（空数组 = 可以提交）。
 *
 * **不含 cron 语法**：那是服务端的判据。这里拦的不过是一次注定失败的往返，
 * 用户看到的更细原因（哪一段写错了、下次什么时候跑）一律来自服务端预览。
 */
export function draftProblems(d: ScheduleDraft): string[] {
  const out: string[] = []
  if (!d.title.trim()) out.push('标题不能为空')
  if (!d.cwd.trim()) out.push('请选择工作目录')
  if (!d.prompt.trim()) out.push('任务指令不能为空')
  if (!d.spec.trim()) out.push(d.kind === 'cron' ? '排期不能为空' : '间隔秒数不能为空')
  return out
}

// ---------------------------------------------------------------------------
// 读数格式化
// ---------------------------------------------------------------------------

/** 排期的一句话描述（列表行用；cron 原样给表达式，间隔给人话）。 */
export function specSummary(kind: ScheduleKind, spec: string): string {
  const form = formFromSchedule(kind, spec)
  const time = form.time
  switch (form.mode) {
    case 'daily':
      return `每天 ${time}`
    case 'weekdays':
      return `工作日 ${time}`
    case 'weekly':
      return `每${WEEKDAY_LABELS[form.weekday]} ${time}`
    case 'monthly':
      return `每月 ${form.dayOfMonth} 日 ${time}`
    case 'every':
      return `每 ${fmtSeconds(form.everyN * UNIT_SECS[form.everyUnit])}`
    case 'custom':
      return kind === 'interval' ? `每 ${fmtSeconds(Number(spec))}` : `cron ${spec.trim()}`
  }
}

/** 秒数 → 中文时长（取最大两个单位，够读就行）。 */
export function fmtSeconds(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return '—'
  const d = Math.floor(secs / 86400)
  const h = Math.floor((secs % 86400) / 3600)
  const m = Math.floor((secs % 3600) / 60)
  const s = Math.floor(secs % 60)
  if (d > 0) return h > 0 ? `${d} 天 ${h} 小时` : `${d} 天`
  if (h > 0) return m > 0 ? `${h} 小时 ${m} 分` : `${h} 小时`
  if (m > 0) return s > 0 ? `${m} 分 ${s} 秒` : `${m} 分`
  return `${s} 秒`
}

/**
 * 纪元秒 → 本地时间 `YYYY-MM-DD HH:mm`；取不到返回 `—`（**不**回落成 0 或空串）。
 *
 * 为什么不用 `toLocaleString`：它在不同浏览器/语言环境下给出格式不同的字符串
 * （`2026/3/10 09:00` vs `3/10/2026, 9:00 AM`），而这一列要与旁边的「还有 X」对齐读。
 */
export function fmtLocal(secs: number | undefined | null): string {
  if (typeof secs !== 'number' || !Number.isFinite(secs) || secs <= 0) return '—'
  const d = new Date(secs * 1000)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

/** 纪元秒 → 只给「日 时:分」（未来三次预览太挤，年份没有信息量）。 */
export function fmtShortLocal(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return '—'
  const d = new Date(secs * 1000)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getMonth() + 1}/${d.getDate()} ${WEEKDAY_LABELS[d.getDay()]} ${p(d.getHours())}:${p(d.getMinutes())}`
}

/**
 * 距某个纪元秒还有多久的一句话。
 *
 * `nowSecs` 由调用方给（组件每次渲染取一次当前时间），**不在这里读时钟**：
 * 纯函数才能被测试钉住，而「同一屏里两行用了不同的 now」会让倒计时看起来互相矛盾。
 */
export function fmtCountdown(secs: number | undefined | null, nowSecs: number): string {
  if (typeof secs !== 'number' || !Number.isFinite(secs) || secs <= 0) return '—'
  const diff = secs - nowSecs
  if (diff <= 0) return '已到点（等下一轮检查）'
  return `还有 ${fmtSeconds(diff)}`
}

/** 种类的中文名（下拉与列表徽标共用一处）。 */
export function kindLabel(kind: string): string {
  return kind === 'interval' ? '间隔' : 'cron'
}

/**
 * 最近一次 run 的观感档位（徽标色）。
 *
 * `undefined`（还没有跑过 / run 已被回收）必须是 `dim`：**「没跑过」与「跑成功了」
 * 在界面上长得一样时，用户会以为定时任务在正常工作**。
 */
export function lastRunTone(status: string | undefined): 'ok' | 'warn' | 'err' | 'dim' {
  switch (status) {
    case 'running':
    case 'retrying':
      return 'warn'
    case 'done':
      return 'ok'
    case 'error':
    case 'interrupted':
      return 'err'
    case 'cancelled':
    case 'pending':
      return 'dim'
    default:
      return 'dim'
  }
}

/** 「每隔」输入框的说明（这是唯一告诉用户下限的地方）。 */
export function everyHint(): string {
  return '最少 1 分钟；服务端到点检查每 20 秒一轮，所以实际触发误差在 20 秒以内。'
}
