/**
 * 右栏「队友」块一行的纯函数投影：状态中文标签 / 颜色档、可执行动作判据、
 * 二次点击确认与结论摘要折叠。只吃 SubagentRow 的字段，不碰 DOM、网络与时间。
 */
import type { SubagentRow } from '../../api/types'
import { teamStatusLabel, teamStatusTone, type StatusTone } from '../../text/teammate'

/** 状态徽标的中文标签；缺状态时显示「未知」，不让徽标空着。 */
export function statusLabel(row: Pick<SubagentRow, 'status'>): string {
  return teamStatusLabel(row.status) || '未知'
}

export function statusTone(row: Pick<SubagentRow, 'status'>): StatusTone {
  return teamStatusTone(row.status)
}

/** 停止按钮：进行中（pending / running）且后端给了 run_id 才可取消——没有 run_id 就不知道停谁。 */
export function canStop(row: Pick<SubagentRow, 'status' | 'run_id'>): boolean {
  const s = (row.status ?? '').trim()
  const runId = (row.run_id ?? '').trim()
  return (s === 'pending' || s === 'running') && runId !== ''
}

/** 删除按钮：有 session_id 才可删（不可恢复，界面要二次确认）。 */
export function canDelete(row: Pick<SubagentRow, 'session_id'>): boolean {
  return (row.session_id ?? '').trim() !== ''
}

/** 二次点击确认的停留窗口（毫秒），与 Sidebar 删除会话同口径。 */
export const CONFIRM_MS = 3000

/**
 * 二次点击确认：第一次点只上膛（armed = id、不执行），3 秒内再点同一行才 fire。
 * 点别的行会把上膛位置挪过去（而不是直接触发）。
 */
export function confirmStep(armed: string | null, id: string): { armed: string | null; fire: boolean } {
  if (armed === id) return { armed: null, fire: true }
  return { armed: id, fire: false }
}

/** 删除按钮文案：上膛后变「确认删除？」，否则「删除」。 */
export function deleteLabel(armed: string | null, id: string): string {
  return armed === id ? '确认删除？' : '删除'
}

/** 列表里只显示摘要首行（超过 max 截断加省略号）；空摘要返回 ''。 */
export function summaryFirstLine(summary: string | null | undefined, max = 80): string {
  const line =
    (summary ?? '')
      .split(/\r?\n/)
      .map((s) => s.trim())
      .find((s) => s !== '') ?? ''
  return line.length > max ? `${line.slice(0, max)}…` : line
}

/** 终态行可展开的完整摘要；运行中（pending / running）或空摘要返回 ''（不显示展开控件）。 */
export function expandedSummary(row: Pick<SubagentRow, 'status' | 'summary'>): string {
  const summary = (row.summary ?? '').trim()
  if (!summary) return ''
  const s = (row.status ?? '').trim()
  if (s === 'pending' || s === 'running') return ''
  return summary
}
