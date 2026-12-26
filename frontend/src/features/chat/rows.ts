/** 消息 → 渲染行（纯函数，可单测）。一轮 = 两次用户发言之间。 */
import type { Msg } from '../../api/types'

export type Row =
  | { kind: 'user'; m: Msg; key: string; head: boolean; pending?: boolean }
  | { kind: 'inserted'; m: Msg; key: string; head: boolean; pending?: boolean }
  | { kind: 'assistant'; m: Msg; key: string; head: boolean }
  | { kind: 'tools'; items: Msg[]; key: string }
  | { kind: 'notice'; m: Msg; key: string; label: string; turnHead: boolean; pending?: boolean }
  | { kind: 'ckpt'; m: Msg; key: string; turnHead: boolean }

export type TurnInfo = { calls: number }

const NOTICE_LABEL: Record<string, string> = {
  input: '运行中插入',
  context: '工作区上下文',
  background_task: '后台回注',
  subagent_result: '子代理交付',
  goal_continuation: '目标续跑',
  goal_objective: '目标更新',
  goal_resumed: '目标恢复',
  goal_notice: '目标提示',
}

function isTurnStart(m: Msg): boolean {
  if (m.role === 'user') return true
  if (m.role === 'summary') return true
  return m.role !== 'assistant' && m.role !== 'tool'
}

/**
 * 把消息阵列投影成渲染行。
 *
 * `turnCalls`：每一轮（用户发言之间）的工具调用条数——轮首那行「N 次调用」的数据源。
 * 只统计**能数准**的条数；耗时不可得（`messages` 表只有 `created_at`），所以不编。
 */
export function buildRows(msgs: Msg[]): { rows: Row[]; calls: Map<string, TurnInfo> } {
  const rows: Row[] = []
  const calls = new Map<string, TurnInfo>()
  let pendingTools: Msg[] = []
  let turnKey: string | null = null
  let sawAssistantInTurn = false

  const flushTools = () => {
    if (pendingTools.length === 0) return
    rows.push({ kind: 'tools', items: pendingTools, key: `t-${pendingTools[0]!.id}` })
    if (turnKey) {
      const info = calls.get(turnKey) ?? { calls: 0 }
      info.calls += pendingTools.length
      calls.set(turnKey, info)
    }
    pendingTools = []
  }

  for (const m of msgs) {
    if (m.role === 'system') continue
    if (m.role === 'tool') {
      pendingTools.push(m)
      continue
    }
    flushTools()

    const key = `m-${m.id}`
    if (m.role === 'user') {
      const kind = m.kind ?? ''
      const pending = m.pending === true
      const inserted = kind === 'input'
      const notice = kind === 'context' || kind === 'goal_continuation' || kind === 'goal_objective' || kind === 'goal_resumed' || kind === 'goal_notice' || kind === 'background_task' || kind === 'subagent_result'
      turnKey = key
      sawAssistantInTurn = false
      calls.set(key, { calls: 0 })
      if (notice) {
        rows.push({ kind: 'notice', m, key, label: NOTICE_LABEL[kind] ?? '上下文', turnHead: true, pending })
      } else if (inserted) {
        rows.push({ kind: 'inserted', m, key, head: true, pending })
      } else {
        rows.push({ kind: 'user', m, key, head: true, pending })
      }
      continue
    }

    if (m.role === 'summary') {
      turnKey = key
      sawAssistantInTurn = false
      calls.set(key, { calls: 0 })
      rows.push({ kind: 'ckpt', m, key, turnHead: true })
      continue
    }

    if (m.role === 'assistant') {
      const hasText = Boolean(m.content && m.content.trim())
      const hasReasoning = Boolean(m.reasoning && m.reasoning.trim())
      if (!hasText && !hasReasoning) continue
      const head = !sawAssistantInTurn
      sawAssistantInTurn = true
      rows.push({ kind: 'assistant', m, key, head })
      continue
    }

    // 其它角色（含旧库里的 notice 形态）一律按回注处理
    if (isTurnStart(m)) {
      turnKey = key
      rows.push({ kind: 'notice', m, key, label: NOTICE_LABEL[m.kind ?? ''] ?? '提示', turnHead: true })
    }
  }
  flushTools()
  return { rows, calls }
}
