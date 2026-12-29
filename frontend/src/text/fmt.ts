/** 格式化与 diff：都是纯函数，边界都在这里收口。 */

export function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let v = n
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v < 10 && i > 0 ? v.toFixed(1) : Math.round(v)} ${units[i]}`
}

export function fmtTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0'
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}b`
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}m`
  if (n >= 1_000) return `${Math.round(n / 1000)}k`
  return String(n)
}

export function fmtClock(iso: string): string {
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
}

export function fmtWhen(iso: string): string {
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  const now = Date.now()
  const diff = now - d.getTime()
  if (diff < 60_000) return '刚刚'
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`
  if (d.toDateString() === new Date(now).toDateString()) return fmtClock(iso)
  const md = `${d.getMonth() + 1}-${String(d.getDate()).padStart(2, '0')}`
  return d.getFullYear() === new Date(now).getFullYear() ? md : `${d.getFullYear()}-${md}`
}

const pad2 = (n: number) => String(n).padStart(2, '0')

/**
 * Unix 秒 → 「今天 09:00 / 明天 09:00 / 12-16 09:00」。
 *
 * 定时任务的到点时刻是**服务端算好的 Unix 秒**（`next_run_at`），不是 ISO 串，
 * 也不是「几分钟后」这种相对量：用户判断 cron 写没写对，靠的是具体钟点。
 */
export function fmtAt(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return '—'
  const d = new Date(secs * 1000)
  const hm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`
  const today = new Date()
  const sameDay = (a: Date, b: Date) => a.toDateString() === b.toDateString()
  if (sameDay(d, today)) return `今天 ${hm}`
  if (sameDay(d, new Date(today.getTime() + 86_400_000))) return `明天 ${hm}`
  const md = `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`
  return d.getFullYear() === today.getFullYear() ? `${md} ${hm}` : `${d.getFullYear()}-${md} ${hm}`
}

/** Unix 秒 → 「3 小时后 / 5 分钟前」（到点时刻的远近，与 `fmtAt` 搭配读）。 */
export function fmtRelative(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return ''
  const diff = secs * 1000 - Date.now()
  const abs = Math.abs(diff)
  const after = diff >= 0
  if (abs < 60_000) return after ? '即将' : '刚刚'
  const mins = Math.round(abs / 60_000)
  if (mins < 60) return after ? `${mins} 分钟后` : `${mins} 分钟前`
  const hours = Math.round(abs / 3_600_000)
  if (hours < 24) return after ? `${hours} 小时后` : `${hours} 小时前`
  const days = Math.round(abs / 86_400_000)
  return after ? `${days} 天后` : `${days} 天前`
}

/** 毫秒 → `840ms` / `3.2s` / `12s` / `1m30s` / `2h5m`（服务端已算好 `duration_ms`，不自己相减）。 */
export function fmtDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0s'
  if (ms < 1000) return `${Math.round(ms)}ms`
  const s = ms / 1000
  if (s < 10) return `${s.toFixed(1)}s`
  if (s < 60) return `${Math.round(s)}s`
  const m = Math.floor(s / 60)
  const rest = Math.round(s % 60)
  if (m < 60) return rest ? `${m}m${rest}s` : `${m}m`
  const h = Math.floor(m / 60)
  return m % 60 ? `${h}h${m % 60}m` : `${h}h`
}

export function shortPath(p: string, keep = 3): string {
  const parts = p.replace(/\\/g, '/').split('/').filter(Boolean)
  if (parts.length <= keep) return parts.join('/')
  return `…/${parts.slice(-keep).join('/')}`
}

export function baseName(p: string): string {
  const parts = p.replace(/\\/g, '/').split('/').filter(Boolean)
  return parts[parts.length - 1] ?? p
}

export function dirName(p: string): string {
  const parts = p.replace(/\\/g, '/').split('/')
  return parts.slice(0, -1).join('/')
}

/** 一行 diff。`k` = add / del / ctx。 */
export type DiffRow = { k: 'add' | 'del' | 'ctx'; no: number; text: string }

/**
 * 行级 diff（LCS）。先剥掉公共前后缀——真实编辑通常只改中间几行，
 * 剥前缀把 O(n·m) 的矩阵压到几行，短片段对比长文件时才不会卡。
 */
export function diffLines(before: string, after: string): DiffRow[] {
  const a = before.split('\n')
  const b = after.split('\n')
  let start = 0
  while (start < a.length && start < b.length && a[start] === b[start]) start++
  let endA = a.length
  let endB = b.length
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--
    endB--
  }
  const midA = a.slice(start, endA)
  const midB = b.slice(start, endB)
  const n = midA.length
  const m = midB.length
  const rows: DiffRow[] = []
  for (let i = 0; i < start; i++) rows.push({ k: 'ctx', no: i + 1, text: a[i]! })
  if (n * m > 400_000) {
    // 过大就不做 LCS（避免卡死界面）：整段按删/增并列
    for (let i = 0; i < n; i++) rows.push({ k: 'del', no: start + i + 1, text: midA[i]! })
    for (let j = 0; j < m; j++) rows.push({ k: 'add', no: start + j + 1, text: midB[j]! })
  } else {
    const dp: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0))
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        dp[i]![j] = midA[i] === midB[j] ? dp[i + 1]![j + 1]! + 1 : Math.max(dp[i + 1]![j]!, dp[i]![j + 1]!)
      }
    }
    let i = 0
    let j = 0
    while (i < n && j < m) {
      if (midA[i] === midB[j]) {
        rows.push({ k: 'ctx', no: start + i + 1, text: midA[i]! })
        i++
        j++
      } else if (dp[i + 1]![j]! >= dp[i]![j + 1]!) {
        rows.push({ k: 'del', no: start + i + 1, text: midA[i]! })
        i++
      } else {
        rows.push({ k: 'add', no: start + j + 1, text: midB[j]! })
        j++
      }
    }
    for (; i < n; i++) rows.push({ k: 'del', no: start + i + 1, text: midA[i]! })
    for (; j < m; j++) rows.push({ k: 'add', no: start + j + 1, text: midB[j]! })
  }
  for (let k = endA; k < a.length; k++) rows.push({ k: 'ctx', no: k + 1, text: a[k]! })
  return rows
}

export function diffStats(rows: DiffRow[]): { add: number; del: number } {
  let add = 0
  let del = 0
  for (const r of rows) {
    if (r.k === 'add') add++
    else if (r.k === 'del') del++
  }
  return { add, del }
}

/** 把未知值安全地读成对象（模型产出的任意 JSON）。 */
export function asRecord(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {}
}

/**
 * 从任意信封里取出数组。
 *
 * 后端几个读数的信封形状不同（`/todos` 把工具输出原样包在 `todos` 里，于是可能是
 * `{todos:{todos:[…]}}`；`/subagents` 可能直接是数组）。前端**只做投影**：
 * 猜错就会 `filter is not a function` 整个页面白屏，所以这里做一层收敛。
 */
export function pickArray<T>(v: unknown, depth = 0): T[] {
  if (Array.isArray(v)) return v as T[]
  if (!v || typeof v !== 'object' || depth > 3) return []
  const obj = v as Record<string, unknown>
  for (const key of ['todos', 'subagents', 'servers', 'schedules', 'agents', 'items', 'list', 'skills', 'files', 'commands', 'queue']) {
    if (key in obj) {
      const got = pickArray<T>(obj[key], depth + 1)
      if (got.length > 0) return got
    }
  }
  for (const val of Object.values(obj)) {
    if (Array.isArray(val)) return val as T[]
  }
  return []
}

export function asString(v: unknown): string {
  if (typeof v === 'string') return v
  if (v === null || v === undefined) return ''
  try {
    return JSON.stringify(v, null, 2)
  } catch {
    return String(v)
  }
}
