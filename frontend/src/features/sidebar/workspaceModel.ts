import type { WorkspaceName } from '@/api/client'
import type { SessionRow } from '@/api/types'

/**
 * 工作区的**纯视图模型**：分组（侧栏）与「最近工作区」（新建会话弹窗）共用同一份判据。
 *
 * 为什么单独成文件而不是留在 `Sidebar.tsx`：新建会话弹窗也要按工作区列出候选，而它
 * import `Sidebar.tsx` 会形成循环（`Sidebar` → `NewSessionDialog` → `Sidebar`）。更要紧的
 * 是**判据必须只有一份**：弹窗曾自己按 cwd 去重、直接显示原始路径，于是同一个目录在侧栏
 * 里叫 `rust/coder`、在弹窗里叫 `D:\MyFiles\workspace\rust\coder`——两处对「这是哪个工作区」
 * 给出不同答案，用户在弹窗里得逐字比对六条长路径才敢点。
 *
 * 纯函数、无 React、无 IO：Vitest 直接跑，不需要渲染。
 */

export type WorkspaceGroup = {
  /** 归组用的规范化路径（正反斜杠统一、去尾斜杠、小写） */
  key: string
  /** 代表性原始 cwd（用于置顶请求；后端同样会归一） */
  cwd: string
  label: string
  exists: boolean
  pinned: boolean
  sessions: SessionRow[]
}

/** 与后端 `paths::normalize_workspace_path` 同规则：`/`→`\`、去尾斜杠、小写。 */
export function normalizeWorkspace(p: string): string {
  return String(p || '')
    .replace(/\//g, '\\')
    .replace(/\\+$/, '')
    .toLowerCase()
}

function splitPath(p: string): string[] {
  return p.split(/[\\/]+/).filter(Boolean)
}

/** 会话的最后活动时刻（毫秒）；解析不了按 0，**不**静默当成「刚刚」（那会污染排序）。 */
function sessionTime(s: SessionRow): number {
  const t = Date.parse(s.updated_at)
  return Number.isFinite(t) ? t : 0
}

/**
 * 行尾时间：今天只显示 HH:MM，今年显示 MM-DD，跨年显示 YYYY-MM-DD。
 * 目的不是「好看」，是让同名会话（旧库里三个 coder）能被区分。
 */
export function shortTime(iso: string, now: number = Date.now()): string {
  const t = Date.parse(iso)
  if (!Number.isFinite(t)) return ''
  const d = new Date(t)
  const n = new Date(now)
  const pad = (x: number) => String(x).padStart(2, '0')
  if (d.getFullYear() === n.getFullYear() && d.getMonth() === n.getMonth() && d.getDate() === n.getDate()) {
    return `${pad(d.getHours())}:${pad(d.getMinutes())}`
  }
  if (d.getFullYear() === n.getFullYear()) return `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
}

/**
 * 按工作区分组（置顶组在前，其余按显示名排序），同名目录补最短可区分后缀。
 *
 * `names` 接受 API 的 `[{cwd,name}]`（当前后端形状）或旧的对象映射，两种都按归一后的 key 查。
 */
export function groupByWorkspace(
  rows: SessionRow[],
  names: WorkspaceName[] | Record<string, string> | undefined,
  pins: string[] = [],
): WorkspaceGroup[] {
  const alias = new Map<string, string>()
  if (Array.isArray(names)) {
    for (const n of names) {
      if (n?.cwd && n.name) alias.set(normalizeWorkspace(n.cwd), n.name)
    }
  } else if (names) {
    for (const [cwd, name] of Object.entries(names)) {
      if (name) alias.set(normalizeWorkspace(cwd), name)
    }
  }

  type Bucket = { key: string; cwd: string; rows: SessionRow[] }
  const buckets = new Map<string, Bucket>()
  for (const r of rows) {
    // **子代理会话不进侧栏**：它们由父会话右栏的「子代理」块呈现（那里可以点开）。
    // 列表本身仍带回它们——否则点开子代理会话时，cwd 与「会话是否还在」的读数会退化
    // 成「会话不存在」（把一条真会话说成不存在）。所以过滤只发生在**呈现**这一层，
    // 数据层不做取舍（见 `.coder/rules/服务器权威.md`）。
    if (r.parent_session_id) continue
    const key = normalizeWorkspace(r.cwd)
    if (!key) continue
    const b = buckets.get(key) ?? { key, cwd: r.cwd, rows: [] }
    b.rows.push(r)
    buckets.set(key, b)
  }
  const pinKeys: string[] = []
  for (const p of pins) {
    const key = normalizeWorkspace(p)
    if (!key) continue
    pinKeys.push(key)
    if (!buckets.has(key)) buckets.set(key, { key, cwd: p, rows: [] })
  }
  const pinSet = new Set(pinKeys)

  const entries = [...buckets.values()]
  const labels = new Map<string, string>()
  for (const b of entries) {
    const aliased = alias.get(b.key)
    if (aliased) {
      labels.set(b.key, aliased)
      continue
    }
    const parts = splitPath(b.cwd)
    let depth = 1
    const base = parts[parts.length - 1] ?? b.cwd
    for (const other of entries) {
      if (other.key === b.key) continue
      const oparts = splitPath(other.cwd)
      if ((oparts[oparts.length - 1] ?? '') !== base) continue
      let d = 2
      while (
        d <= Math.max(parts.length, oparts.length) &&
        (parts[parts.length - d] ?? '') === (oparts[oparts.length - d] ?? '')
      ) {
        d++
      }
      depth = Math.max(depth, d)
    }
    labels.set(b.key, parts.slice(-depth).join('/') || b.cwd)
  }

  const pinOrder = new Map(pinKeys.map((k, i) => [k, i]))
  return entries
    .map((b) => ({
      key: b.key,
      cwd: b.cwd,
      label: labels.get(b.key) ?? b.cwd,
      // 无会话的置顶工作区无法判断目录是否还在：不冒充「已删除」
      exists: b.rows.length === 0 ? true : b.rows.some((s) => s.cwd_exists),
      pinned: pinSet.has(b.key),
      sessions: b.rows.slice().sort((a, z) => sessionTime(z) - sessionTime(a)),
    }))
    .sort((a, z) => {
      if (a.pinned !== z.pinned) return a.pinned ? -1 : 1
      if (a.pinned && z.pinned) return (pinOrder.get(a.key) ?? 0) - (pinOrder.get(z.key) ?? 0)
      return a.label.localeCompare(z.label)
    })
}

/**
 * 「最近工作区」的一行：弹窗列表要显示的全部读数。
 *
 * 与 `WorkspaceGroup` 的差别只有两点，都是弹窗需要的：`count`（这个工作区里已有多少会话）
 * 与 `lastUsed`（**最近一次用过**的 ISO 时间，用来排序与显示）。置顶但无会话的工作区
 * `lastUsed` 为空串——它没有「最近使用」，如实留空而不是拿置顶时间凑。
 */
type RecentWorkspace = {
  key: string
  cwd: string
  label: string
  exists: boolean
  pinned: boolean
  count: number
  lastUsed: string
}

/**
 * 取最近用过的若干工作区（含置顶但无会话的），按最近使用倒序。
 *
 * 排序键取**组内最新会话的 `updated_at`**（`groupByWorkspace` 已按时间倒序排列，
 * `sessions[0]` 就是它）。无会话的组排最后：它们的「最近使用」无从谈起，不该压过
 * 用户当下真正在用的目录——置顶只用一个 ★ 标出来，不抢排序。
 *
 * `limit` 的取值不是「重要数字」，而是「弹窗高度不随历史增长」的上界：超出部分仍可
 * 通过输入路径或「浏览…」到达，列表不必无限长。
 */
export function recentWorkspaces(groups: WorkspaceGroup[], limit = 8): RecentWorkspace[] {
  const sorted = groups
    .map((g) => ({
      key: g.key,
      cwd: g.cwd,
      label: g.label,
      exists: g.exists,
      pinned: g.pinned,
      count: g.sessions.length,
      lastUsed: g.sessions[0]?.updated_at ?? '',
    }))
    .sort((a, z) => {
      const ta = Date.parse(a.lastUsed)
      const tz = Date.parse(z.lastUsed)
      const va = Number.isFinite(ta) ? ta : 0
      const vz = Number.isFinite(tz) ? tz : 0
      if (va !== vz) return vz - va
      // 时间相同（或都没有）时按名字定序：否则每次重渲染顺序可能抖动
      return a.label.localeCompare(z.label)
    })
  return sorted.slice(0, Math.max(0, limit))
}
