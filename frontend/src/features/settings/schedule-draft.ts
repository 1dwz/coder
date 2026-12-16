/**
 * 定时任务的「计划任务式」排期：间隔 ⇄ 分段，全部是纯函数（可单测、可被门禁直接跑）。
 *
 * 后端只认两样东西（`crates/app/src/engine/schedule/mod.rs`）：
 * - `kind: interval` + `spec: 秒数`（60 秒 – 366 天）
 * - `kind: cron` + `spec: 5 字段表达式`（`crates/app/src/engine/schedule/cron.rs`）
 *
 * 界面上的「每 10 分钟」与「每天 10:00 / 12:00 / 15:00，周一至周五」都只是这两种形式的
 * 两种说法。映射只有这一份实现：写成两处就会出现「界面上看到 10:00、实际跑 9:00」。
 *
 * # 时间点为什么会变成「笛卡尔积」
 *
 * cron 的分与时是两个独立字段：`30,0 10,12 * * *` 表示「10 点与 12 点各自的 :00 和 :30」，
 * 共 4 个时刻——而不是「10:30 与 12:00」。这是 cron 的语义，不是本仓的取舍，所以
 * [`expandTimes`] 把它显式算出来交给界面展示并给出提醒，而不是假装两个时间点就两个时刻。
 */

/** cron 周字段的编号（0 = 周日）；界面顺序是「一 … 六、日」。 */
export const WEEKDAYS: readonly { value: number; label: string }[] = [
  { value: 1, label: '一' },
  { value: 2, label: '二' },
  { value: 3, label: '三' },
  { value: 4, label: '四' },
  { value: 5, label: '五' },
  { value: 6, label: '六' },
  { value: 0, label: '日' },
]

export const ALL_DAYS: number[] = [1, 2, 3, 4, 5, 6, 0]

/** 间隔模式的上限：与后端 `MAX_INTERVAL_SECS`（366 天）一致。 */
export const MAX_INTERVAL_SECS = 366 * 24 * 3600
/** 间隔模式的下限：与后端 `MIN_INTERVAL_SECS` 一致。 */
export const MIN_INTERVAL_SECS = 60

export type IntervalUnit = 'minute' | 'hour'
export type ScheduleKind = 'interval' | 'cron'

const pad2 = (n: number) => String(n).padStart(2, '0')

/** 周字段按「周一在前、周日在后」排序（与界面顺序一致，避免 0 排在第一个）。 */
const dayOrder = (d: number) => (d === 0 ? 7 : d)

/** 把 `HH:MM` 读成 [时, 分]；非法返回 null。 */
export function parseTime(text: string): [number, number] | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(text.trim())
  if (!m) return null
  const h = Number(m[1])
  const min = Number(m[2])
  if (h < 0 || h > 23 || min < 0 || min > 59) return null
  return [h, min]
}

/** 时间点列表 → 去重后按时间升序的 `HH:MM`。 */
export function normalizeTimes(times: string[]): string[] {
  const ok = times.map(parseTime).filter((t): t is [number, number] => t !== null)
  const uniq = [...new Set(ok.map(([h, m]) => `${pad2(h)}:${pad2(m)}`))]
  return uniq.sort()
}

/**
 * 时间点列表 → cron 的「分 时」两段。
 *
 * 返回分开的分与时：两个字段各自独立是 cron 的语义，界面必须能提前把
 * 它们展开后的实际时刻告诉用户（见 [`expandTimes`]）。
 */
export function minuteHourFields(times: string[]): { minutes: number[]; hours: number[] } {
  const parsed = times.map(parseTime).filter((t): t is [number, number] => t !== null)
  const minutes = [...new Set(parsed.map(([, m]) => m))].sort((a, b) => a - b)
  const hours = [...new Set(parsed.map(([h]) => h))].sort((a, b) => a - b)
  return { minutes, hours }
}

/** 时间点列表 + 星期 → 5 字段 cron 表达式（星期全选时写 `*`）。 */
export function cronFromTimes(times: string[], days: number[]): string {
  const { minutes, hours } = minuteHourFields(times)
  const mins = minutes.length ? minutes.join(',') : '0'
  const hrs = hours.length ? hours.join(',') : '9'
  const dow = days.length >= 7 ? '*' : [...new Set(days)].sort((a, b) => dayOrder(a) - dayOrder(b)).join(',') || '*'
  return `${mins} ${hrs} * * ${dow}`
}

/** cron 的两个字段实际会命中的时刻（笛卡尔积），按时间升序。 */
export function expandTimes(times: string[]): string[] {
  const { minutes, hours } = minuteHourFields(times)
  const out: string[] = []
  for (const h of hours) for (const m of minutes) out.push(`${pad2(h)}:${pad2(m)}`)
  return out.sort()
}

/**
 * cron 表达式 → 时间点 + 星期；只认**界面自己生成的那种形状**
 * （`分 时 * * 周`，分与时是纯枚举）。
 *
 * 别的写法（`0 9 1 * *`、步长、区间、用 `7` 表示周日…）一律返回 `null`：
 * 界面据此显示原始表达式而不是猜一个「看起来差不多」的时刻表。
 */
export function timesFromCron(spec: string): { times: string[]; days: number[] } | null {
  const m = /^([\d,]+)\s+([\d,]+)\s+\*\s+\*\s+(\*|[\d,]+)$/.exec(spec.trim())
  if (!m) return null
  const nums = (text: string) => text.split(',').map((x) => Number(x))
  const minutes = nums(m[1]!)
  const hours = nums(m[2]!)
  if (minutes.some((n) => !Number.isInteger(n) || n < 0 || n > 59)) return null
  if (hours.some((n) => !Number.isInteger(n) || n < 0 || n > 23)) return null
  const days = m[3] === '*' ? [...ALL_DAYS] : nums(m[3]!)
  if (days.some((n) => !Number.isInteger(n) || n < 0 || n > 6)) return null
  const times: string[] = []
  for (const h of hours) for (const mi of minutes) times.push(`${pad2(h)}:${pad2(mi)}`)
  return { times: times.sort(), days }
}

/** 间隔 → 后端要的秒数（分钟 / 小时两种输入单位）。 */
export function intervalSeconds(amount: number, unit: IntervalUnit): number {
  const n = Math.round(Number.isFinite(amount) ? amount : 0)
  return unit === 'hour' ? n * 3600 : n * 60
}

/** 秒数 → 间隔输入框的值（能被小时整除就用小时，否则用分钟）。 */
export function intervalInput(secs: number): { amount: number; unit: IntervalUnit } {
  if (secs >= 3600 && secs % 3600 === 0) return { amount: secs / 3600, unit: 'hour' }
  return { amount: Math.max(1, Math.round(secs / 60)), unit: 'minute' }
}

/** 星期的中文说法（全选 / 工作日 / 周末 / 连续区间 各有一个短说法）。 */
export function daysLabel(days: number[]): string {
  const set = new Set(days)
  if (set.size >= 7) return '每天'
  if (set.size === 5 && [1, 2, 3, 4, 5].every((d) => set.has(d))) return '周一至周五'
  if (set.size === 2 && set.has(6) && set.has(0)) return '周六、周日'
  const sorted = [...set].sort((a, b) => dayOrder(a) - dayOrder(b))
  const label = (d: number) => `周${WEEKDAYS.find((w) => w.value === d)?.label ?? d}`
  if (sorted.length === 1) return label(sorted[0]!)
  // 连续区间写成「周一至周五」：六个枚举字读起来比一个区间难扫。
  const contiguous = sorted.every((d, i) => i === 0 || dayOrder(d) === dayOrder(sorted[i - 1]!) + 1)
  if (contiguous) return `${label(sorted[0]!)}至${label(sorted[sorted.length - 1]!)}`
  return sorted.map(label).join('、')
}

/** 秒数的人话（`每 10 分钟` / `每 2 小时` / `每 90 秒`）。 */
export function intervalLabel(secs: number): string {
  if (secs >= 3600 && secs % 3600 === 0) return `每 ${secs / 3600} 小时`
  if (secs >= 60 && secs % 60 === 0) return `每 ${secs / 60} 分钟`
  return `每 ${secs} 秒`
}

/**
 * 一条定时任务的人话说明（列表行用）。
 *
 * 解不出来的原始 cron 原样显示——显示一份猜出来的「时刻表」比显示表达式更糟。
 */
export function describeSpec(kind: string, spec: string): string {
  if (kind === 'interval') {
    const secs = Number(spec)
    return Number.isFinite(secs) && secs > 0 ? intervalLabel(secs) : spec
  }
  const parsed = timesFromCron(spec)
  if (!parsed) return spec
  return `${daysLabel(parsed.days)} ${parsed.times.join(' · ')}`
}

/** 保存前的自检：返回第一条问题，`null` = 可以提交。 */
export function validateForm(args: {
  title: string
  cwd: string
  prompt: string
  kind: ScheduleKind
  /** 间隔模式的秒数 */
  secs: number
  /** 定时模式的时间点（`HH:MM`） */
  times: string[]
  /** 定时模式的星期 */
  days: number[]
  /** 定时模式里选了「直接写 cron」：此时时间点/星期不参与，改看 `rawSpec` */
  advanced?: boolean
  rawSpec?: string
}): string | null {
  if (!args.title.trim()) return '标题不能为空'
  if (!args.cwd.trim()) return '工作目录不能为空（必须是绝对路径）'
  if (!args.prompt.trim()) return '指令不能为空'
  if (args.kind === 'interval') {
    if (!Number.isFinite(args.secs) || args.secs < MIN_INTERVAL_SECS) return '间隔至少 1 分钟'
    if (args.secs > MAX_INTERVAL_SECS) return '间隔不能超过 366 天'
    return null
  }
  if (args.advanced) return (args.rawSpec ?? '').trim() ? null : 'cron 表达式不能为空'
  const times = normalizeTimes(args.times)
  if (times.length === 0) return '至少加一个时间点'
  if (args.days.length === 0) return '至少选一个星期'
  return null
}
