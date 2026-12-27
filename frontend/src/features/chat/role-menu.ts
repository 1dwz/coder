/**
 * 角色切换的**纯判据**（输入区弹层与设置页共用一份，`gates/role-menu.test.mjs` 直接 import）。
 *
 * 为什么单独一个文件：这几条判断错了都是静默的——界面照常渲染，只是「当前角色」指错人、
 * 或者把一个只能派发的专业角色列成可选项（点下去后端 400）。所以判据只住这里一份，
 * 组件只负责摆放。
 *
 * 三条口径都来自后端，不在前端另立一套：
 * - **能不能选** = `entry`（`prompt::roles::selectable_id` 只收入口角色；`reviewer` /
 *   `researcher` 只能由 `request_teammate(role=…)` 进入）。`selectable` 是同一个事实的旧字段名。
 * - **当前是谁** = 带会话时读 `session_selected`（会话绑定），否则读 `selected`（全局默认）。
 *   两者都由服务端算（`config::session_roles::effective`），前端不拿 `default` 标记猜——
 *   那个标记说的是「全局默认」，在会话里可能与实际生效的角色不是同一个。
 * - **锁没锁** = 服务端的 `locked`（库里有没有 user 消息）。前端不按「有没有历史行」自己判。
 */
import type { AgentRow, AgentsView } from '../../api/types'

/** 入口角色（能在新建会话 / 默认角色里选）。两个字段是同一个事实，缺省按可选处理。 */
export function isEntry(a: AgentRow): boolean {
  return (a.entry ?? a.selectable) !== false
}

/** 本视图下实际生效的角色 id：有会话取会话绑定，没有取全局默认。读数缺失返回空串（不编一个）。 */
export function effectiveId(view: AgentsView | null | undefined, sessionId: string | null): string {
  if (!view) return ''
  const v = sessionId ? view.session_selected : view.selected
  return typeof v === 'string' ? v : ''
}

/** 角色的显示名：`name` 为空才回落 id（后端 name 缺省取文件名，正常不为空）。 */
export function roleLabel(a: AgentRow): string {
  return a.name?.trim() || a.id
}

/** 一行说明：优先 `description`（选型提示），没有才用完整的 `when_to_use`。 */
export function roleHint(a: AgentRow): string {
  return (a.description?.trim() || a.when_to_use?.trim() || '').replace(/\s+/g, ' ')
}

/**
 * 能力受限徽标（只报「比不限制少了什么」，不重复罗列全部能力组）。
 *
 * `groups_declared=false` 才是「不限制」；显式 `groups: []` 是「没有工作区工具」——
 * 只看数组为空会把后者误读成不限制（后端 `ToolPolicy` 就是靠这个键区分的）。
 */
export function capsLabel(a: AgentRow): string | null {
  if (a.groups_declared && (a.groups ?? []).length === 0) return '无工作区工具'
  if (a.allowed_mcp_servers && a.allowed_mcp_servers.length === 0) return '无 MCP'
  return null
}

/** 弹层里可选的角色：只留入口角色，保持后端给的顺序（按 id 排序，逐字节稳定）。 */
export function selectableRows(view: AgentsView | null | undefined): AgentRow[] {
  return (view?.agents ?? []).filter(isEntry)
}

/**
 * 不可选的原因（`null` = 可以点）。锁定优先于「已经是当前角色」：锁住的会话里连当前项
 * 也不该给出「点了会怎样」的暗示。
 */
export function pickBlockReason(
  a: AgentRow,
  ctx: { sessionId: string | null; locked: boolean; current: string },
): string | null {
  if (!isEntry(a)) return '只能由派发指定（request_teammate）'
  if (!ctx.sessionId) return '先打开一条会话'
  if (ctx.locked) return '本会话已开始，角色已锁定；换角色请新建会话'
  if (a.id === ctx.current) return '当前角色'
  return null
}

/** chip 上那一句读数：角色名 + 锁定标记。读数还没到就如实说「读取中」，不显示一个假身份。 */
export function roleSummary(
  view: AgentsView | null | undefined,
  sessionId: string | null,
  error: string | null,
): string {
  if (error && !view) return '读取失败'
  if (!view) return '读取中…'
  const id = effectiveId(view, sessionId)
  const row = view.agents.find((a) => a.id === id)
  const name = row ? roleLabel(row) : id || '未知'
  return sessionId && view.locked ? `${name} · 已锁定` : name
}