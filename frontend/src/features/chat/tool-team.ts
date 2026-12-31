/**
 * 队友六件套工具卡的视图规划（`request_teammate` / `assign_task` / `wait_teammate` /
 * `get_teammate_transcript` / `list_teammates` / `dismiss_teammate`）。
 *
 * 纯函数：不含 JSX、不碰 DOM、不读时间、不抛错。结果形状来自后端
 * `crates/app/src/engine/subagent/`（只读确认，不另立契约）：
 * - `request` / `assign` / `dismiss` 的回执带 `teammate`（`name` / `session_id` / `role` /
 *   `status` / `run_id`；`request` 另带 `can_spawn`），`assign` 忙时带 `busy`，插话带 `inserted`；
 * - `wait` 的 `teammate` 恰好四键（`name` / `session_id` / `run_id` / `status`），
 *   等任意一个超时给 `teammates` 数组（`running` / `waited_secs`）；
 * - `transcript` 给 `output` 全文 + `lines` / `truncated`；
 * - `list` 的载荷**没有** `ok` / `output` 信封键（只有 `{ teammates, active, limits }`），
 *   信封解析会把它当纯文本——这里自己再解一层，绝不把整串 JSON 当正文展示。
 *
 * 未知 / 缺失字段一律降级：取不到就留空，空值不进读数也不画；参数 / 结果不是对象时退回文本。
 */
import { asRecord, asString } from '../../text/fmt'
import type { ToolEnvelope, ToolResultInput, ViewBase } from './tool-result'

export type TeamAction = 'request' | 'assign' | 'wait' | 'transcript' | 'list' | 'dismiss' | 'unknown'

/** 一个队友的显示读数（后端没给的字段留空串）。 */
export type TeamMemberView = {
  name: string
  role: string
  status: string
  sessionId: string
  runId: string
  summary: string
}

/** 键值读数一行（标签 + 值）。 */
export type TeamField = { label: string; value: string }

export type TeamView = ViewBase & {
  kind: 'team'
  action: TeamAction
  /** 主对象队友；`wait_teammate` 等任意一个超时时可能是多个。 */
  members: TeamMemberView[]
  /** 参数 / 回执里的键值读数（空值不列入）。 */
  fields: TeamField[]
  /** 状态提示（等待超时、插话、已删除、被截断……）。 */
  notes: string[]
  /** 结果正文（结论全文 / 过程读数 / 回执文案）；空串不画。 */
  output: string
  /** 折叠行右侧的一句话摘要。 */
  headline: string
}

const ACTION_OF: Record<string, TeamAction> = {
  request_teammate: 'request',
  assign_task: 'assign',
  wait_teammate: 'wait',
  get_teammate_transcript: 'transcript',
  list_teammates: 'list',
  dismiss_teammate: 'dismiss',
}

/** 运行状态的中文说法（后端 `runs.status` 的取值集合）；未知值原样显示。 */
const STATUS_LABEL: Record<string, string> = {
  pending: '排队中',
  running: '运行中',
  done: '已完成',
  error: '失败',
  cancelled: '已取消',
  interrupted: '已中断',
  unknown: '未知',
}

export function teamStatusLabel(status: string): string {
  if (!status) return ''
  return STATUS_LABEL[status] ?? status
}

function str(v: unknown): string {
  if (typeof v === 'string') return v.trim()
  if (typeof v === 'number' && Number.isFinite(v)) return String(v)
  return ''
}

/** 数字或数字串（模型常把秒数写成字符串）→ 文本；其余返回空串。 */
function numStr(v: unknown): string {
  if (typeof v === 'number' && Number.isFinite(v)) return String(v)
  if (typeof v === 'string' && v.trim() && Number.isFinite(Number(v))) return v.trim()
  return ''
}

/** 布尔参数（与后端 ool_arg 同口径：只认小写 true / 1 / yes）。 */
function flag(v: unknown): boolean {
  if (typeof v === 'boolean') return v
  if (typeof v === 'string') return ['true', '1', 'yes'].includes(v.trim())
  return false
}

function joined(values: string[]): string {
  return values.filter(Boolean).join('、')
}

function memberOf(raw: unknown): TeamMemberView {
  const r = asRecord(raw)
  return {
    name: str(r.name) || str(r.title),
    role: str(r.role),
    status: str(r.status),
    sessionId: str(r.session_id) || str(r.sessionId),
    runId: str(r.run_id) || str(r.runId),
    summary: str(r.summary),
  }
}

function blankMember(): TeamMemberView {
  return { name: '', role: '', status: '', sessionId: '', runId: '', summary: '' }
}

function argsRecord(args: unknown): Record<string, unknown> {
  if (typeof args === 'string') {
    const t = args.trim()
    if (t.startsWith('{')) {
      try {
        return asRecord(JSON.parse(t))
      } catch {
        // 参数不是合法 JSON：按空对象处理，后面只用结果与文本兜底。
      }
    }
    return {}
  }
  return asRecord(args)
}

/** 结果里的 JSON 对象：信封解析认不出（`list_teammates` 没有 `ok` / `output` 键）时自己再解一层。 */
function recordOf(input: ToolResultInput, env: ToolEnvelope): Record<string, unknown> {
  if (env.record) return env.record
  const raw = typeof input.result === 'string' ? input.result.trim() : ''
  if (raw.startsWith('{')) {
    try {
      return asRecord(JSON.parse(raw))
    } catch {
      // 截断 / 损坏的 JSON：交给下面按纯文本兜底。
    }
  }
  return {}
}

function baseOf(input: ToolResultInput, env: ToolEnvelope): ViewBase {
  const base: ViewBase = { running: input.status === 'running' }
  if (env.ok !== undefined) base.ok = env.ok
  if (env.durationMs !== undefined) base.durationMs = env.durationMs
  else if (typeof input.elapsedMs === 'number' && Number.isFinite(input.elapsedMs)) base.durationMs = input.elapsedMs
  if (env.stored) base.stored = env.stored
  if (env.error) base.error = env.error
  return base
}

export function teamPlan(input: ToolResultInput, env: ToolEnvelope): TeamView {
  const action = ACTION_OF[input.view ?? input.tool] ?? 'unknown'
  const a = argsRecord(input.args)
  const r = recordOf(input, env)
  const argName = str(a.teammate) || str(a.name)
  const argTask = str(a.task)

  const members: TeamMemberView[] = []
  const fields: TeamField[] = []
  const notes: string[] = []
  const pushField = (label: string, value: string) => {
    if (value) fields.push({ label, value })
  }

  const one = r.teammate
  if (one !== undefined && one !== null) {
    const m = memberOf(one)
    if (m.name || m.sessionId || m.role || m.status) members.push(m)
  }
  if (Array.isArray(r.teammates)) {
    for (const item of r.teammates) {
      const m = memberOf(item)
      if (m.name || m.sessionId || m.role || m.status) members.push(m)
    }
  }
  // wait_teammate 的 `any` / `*` 是通配符（省略也等价），不是队友名——别为它造一张队友行。
  const waitWildcard = action === 'wait' && (!argName || argName === 'any' || argName === '*')
  // 进行中 / 报错时结果里没有 teammate：用参数里的对象兜底，卡片仍说清在等谁、派给谁。
  if (members.length === 0 && argName && !waitWildcard) {
    const fallback = blankMember()
    fallback.name = argName
    if (action === 'request') fallback.role = str(a.role)
    members.push(fallback)
  }

  const names = joined(members.map((m) => m.name || m.sessionId))
  const statuses = joined(members.map((m) => teamStatusLabel(m.status)))
  const first = members[0]
  let output = env.output
  let headline = ''

  switch (action) {
    case 'request': {
      const role = first?.role || str(a.role) || 'coder'
      pushField('角色', role)
      pushField('队友', names)
      pushField('任务', argTask)
      pushField('状态', statuses)
      pushField('会话', first?.sessionId ?? '')
      pushField('任务 id', first?.runId ?? '')
      // 折叠行左侧已显示 target（`toolTitle` 取 `name` 优先、其次 `role`）：
      // 这里的摘要只补它没说的那一段，不重复同一个词。
      if (str(a.name)) headline = role
      else if (str(a.role)) headline = names
      else headline = names ? joined([names, role]) : `角色 ${role}`
      break
    }
    case 'assign': {
      // 是否真的插话成功只认回执的 `inserted === true`（`ok:false / inserted:false` 时不能
      // 还推「插话已生效」——那会把一次失败说成成功）；`status === 'running'` 才是等待结果。
      const wantInsert = flag(a.insert)
      const inserted = r.inserted === true
      const pendingInsert = wantInsert && input.status === 'running'
      pushField('队友', names || argName)
      pushField('角色', first?.role ?? '')
      pushField('状态', statuses)
      pushField('任务', argTask)
      pushField('任务 id', first?.runId ?? '')
      if (inserted)
        notes.push(
          '插话：并进它正在跑的那一轮，下一个轮次边界生效（不打断正在生成的模型输出；队友若正阻塞在 background_wait / wait_teammate 的等待里，会立即结束那次等待）',
        )
      else if (wantInsert && r.inserted === false) notes.push('插话未生效：后端没有把这段话写进队友当前轮（原因见下方错误）')
      else if (pendingInsert) notes.push('插话：等待后端结果…')
      if (r.busy === true) notes.push('队友正在跑（busy）：先 wait_teammate 收结论，或等这一轮结束后再派')
      headline = joined([inserted ? '插话' : pendingInsert ? '插话中' : '', statuses])
      break
    }
    case 'wait': {
      pushField('队友', names || (waitWildcard ? '任意一个' : argName))
      pushField('状态', statuses)
      const waited = numStr(r.waited_secs)
      pushField('已等', waited ? `${waited} 秒` : '')
      const limit = numStr(a.timeout_secs)
      pushField('等待上限', limit ? `${limit} 秒` : '')
      if (typeof r.has_result === 'boolean') pushField('有结论', r.has_result ? '有' : '无')
      const interrupted = r.interrupted === true
      if (interrupted)
        notes.push(
          '等待被打断（不是失败）：用户运行中插入的消息结束了这次等待，队友还在跑——先处理插入的消息，之后可再等或等它自动回注',
        )
      else if (r.running === true) notes.push('等待超时不是失败：它还在跑，可以先做别的，稍后再等或等它自动回注')
      if (r.already_delivered === true) notes.push('这份结论此前已交付过一次（默认只回一行摘要；full=true 可重读全文，不计新交付）')
      else if (r.delivered === true) notes.push('本次交付（exactly-once）')
      headline = joined([
        waitWildcard ? names || '任意队友' : '',
        interrupted ? '被打断 · 仍在跑' : r.running === true ? '仍在跑' : statuses,
        typeof r.has_result === 'boolean' ? (r.has_result ? '有结论' : '无结论') : '',
      ])
      break
    }
    case 'transcript': {
      const lines = numStr(r.lines)
      pushField('队友', names || argName)
      pushField('状态', statuses)
      pushField('任务 id', first?.runId || str(a.run_id))
      pushField('行数', lines)
      const wanted = numStr(a.max_lines)
      pushField('最多行数', wanted)
      if (r.truncated === true) notes.push('还有更早的行没给出（从头部截断了）')
      headline = joined([statuses, lines ? `${lines} 行` : ''])
      break
    }
    case 'list': {
      const active = numStr(r.active)
      const limits = asRecord(r.limits)
      const maxT = numStr(limits.max_teammates)
      const maxA = numStr(limits.max_active)
      if (active) {
        notes.push(
          joined([`在跑 ${active} 个`, maxT ? `名册上限 ${maxT} 个` : '', maxA ? `同时在跑上限 ${maxA} 个` : '']),
        )
      }
      if (flag(a.include_summary)) notes.push('摘要给了全文（include_summary=true）')
      if (Array.isArray(r.teammates)) {
        if (members.length === 0) notes.push('名册是空的：这个会话还没有申请过队友')
        output = ''
      } else {
        // 不是名册形状（报错文本 / 旧数据）：把原文当正文，绝不丢内容。
        output = env.hasEnvelope ? env.output : typeof input.result === 'string' ? input.result.trim() : ''
      }
      headline =
        Array.isArray(r.teammates) || r.active !== undefined
          ? joined([`${members.length} 个队友`, active ? `${active} 个在跑` : ''])
          : ''
      break
    }
    case 'dismiss': {
      pushField('队友', names || argName)
      pushField('角色', first?.role ?? '')
      if (first?.status) pushField('状态', teamStatusLabel(first.status))
      if (flag(a.force)) notes.push('force：先停止再删除')
      if (r.busy === true) notes.push('队友正在跑（busy）：先 wait_teammate，或 force=true 先停止再删除')
      if (r.deleted === true) notes.push('已删除（不可恢复）')
      if (r.has_result === true) notes.push('带回了删前最后一份结论')
      else if (r.has_result === false) notes.push('它没有留下可带回的结论')
      if (!output) output = str(r.last_result)
      headline = joined([r.deleted === true ? '已删除' : r.busy === true ? '正在跑' : ''])
      break
    }
    case 'unknown': {
      // 兜底：未知动作不猜结构，把参数摊成键值 + 原文，保证不丢信息。
      for (const [k, v] of Object.entries(a)) pushField(k, typeof v === 'string' ? v.trim() : asString(v))
      if (!output && typeof input.result === 'string') output = input.result.trim()
      break
    }
  }

  return {
    ...baseOf(input, env),
    kind: 'team',
    action,
    members,
    fields,
    notes,
    output,
    headline,
  }
}
