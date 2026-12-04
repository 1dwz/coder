import type { ScheduleDraft, ScheduleKind, ScheduledTask } from '@/api/types'

/**
 * 「定时」分区的**纯逻辑**（零 React、零 DOM）：草稿构造、客户端预检、读数格式化。
 *
 * 判据分工要清楚，否则两处各写一份会分叉：
 * - **服务端**是权威（cron 语法、路径是否存在、上限、`next_run_at` 的算法）。
 * - 本文件只做两件服务端做不了的事：① 把「明显缺东西」的提交按钮先挡住（省一次往返，
 *   而不是拦掉服务端的校验）；② 把纪元秒格式化成**本地时间**（浏览器才知道用户的时区）。
 *
 * 所以 `draftProblems` 里**不允许**出现 cron 语法判断——那等于第二份实现，而两份实现
 * 对同一条表达式给出不同结论时，用户看到的是「前端说能存、点了却 400」。
 */

/** 新建时的空草稿：工作目录默认跟当前会话（没有会话就留空，逼用户选）。 */
export function emptyDraft(cwd: string | null): ScheduleDraft {
  return {
    title: '',
    cwd: cwd ?? '',
    prompt: '',
    kind: 'cron',
    spec: '0 9 * * 1-5',
    enabled: true,
  }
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
 * 客户端预检：只判「一定不可能成立」的三项，返回可读原因（空数组 = 可以提交）。
 *
 * 语气与后端保持一致（同一件事两处不说两句不同的话）；后端仍会再判一遍并给出更细的
 * 原因（路径不存在、cron 段数不对），这里拦的不过是一次注定失败的往返。
 */
export function draftProblems(d: ScheduleDraft): string[] {
  const out: string[] = []
  if (!d.title.trim()) out.push('标题不能为空')
  if (!d.cwd.trim()) out.push('请选择工作目录')
  if (!d.prompt.trim()) out.push('任务指令不能为空')
  if (!d.spec.trim()) out.push(d.kind === 'cron' ? 'cron 表达式不能为空' : '间隔秒数不能为空')
  return out
}

const KIND_LABEL: Record<ScheduleKind, string> = {
  cron: 'cron',
  interval: '间隔',
}

/** 排期的一句话描述（种类 + 人类可读的间隔；cron 原样给出表达式）。 */
export function specSummary(kind: ScheduleKind, spec: string): string {
  if (kind === 'interval') {
    const secs = Number(spec)
    return Number.isFinite(secs) && secs > 0 ? `每 ${fmtSeconds(secs)}` : '间隔未填'
  }
  return `cron ${spec.trim()}`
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
  return KIND_LABEL[kind as ScheduleKind] ?? kind
}

/**
 * 最近一次 run 的观感档位（徽标色）。
 *
 * `undefined`（还没有跑过 / run 已被回收）必须是 `dim` + 文案 `—`，不能画成成功：
 * 「没跑过」与「跑成功了」在界面上长得一样时，用户会以为定时任务在正常工作。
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

/** `kind` 下拉的选项（只有两种排期，别的地方不要各写一份）。 */
export const KIND_OPTIONS: readonly { value: ScheduleKind; label: string }[] = [
  { value: 'cron', label: 'cron 表达式（分 时 日 月 周）' },
  { value: 'interval', label: '固定间隔（秒）' },
]

/** 排期输入框的占位与提示（按种类切换，避免把 cron 的写法提示给间隔用户）。 */
export function specPlaceholder(kind: ScheduleKind): string {
  return kind === 'cron' ? '0 9 * * 1-5' : '3600'
}

/** 排期输入的说明文字（这是**唯一**告诉用户语法的地方，所以写全一点）。 */
export function specHint(kind: ScheduleKind): string {
  if (kind !== 'cron') return '间隔秒数，最少 60 秒；3600 = 每小时，86400 = 每天。'
  return (
    '5 段：分(0-59) 时(0-23) 日(1-31) 月(1-12) 周(0-6，0 与 7 都是周日)。' +
    '支持 * 、a-b、*/n、a-b/n 与逗号枚举；日与周都限定时取「或」。按本机时区解释。'
  )
}
