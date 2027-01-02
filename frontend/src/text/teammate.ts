/**
 * 队友运行状态的中文标签与颜色档：右栏队友行与工具卡共用这一份映射。
 * 纯函数：不碰 DOM、不读时间、不抛错；未知值原样显示。
 */

const STATUS_LABEL: Record<string, string> = {
  pending: '排队中',
  running: '运行中',
  done: '已完成',
  error: '失败',
  cancelled: '已取消',
  interrupted: '已中断',
  unknown: '未知',
}

/** 后端 `runs.status` 的中文说法；空串返回 ''（调用方决定降级文案）。 */
export function teamStatusLabel(status: string | null | undefined): string {
  const s = (status ?? '').trim()
  if (!s) return ''
  return STATUS_LABEL[s] ?? s
}

/** 状态对应的颜色档（未知状态用中性色 plain，不抛错）。 */
export type StatusTone = 'run' | 'ok' | 'err' | 'warn' | 'plain'

const STATUS_TONE: Record<string, StatusTone> = {
  pending: 'run',
  running: 'run',
  done: 'ok',
  error: 'err',
  interrupted: 'err',
  cancelled: 'warn',
  unknown: 'plain',
}

export function teamStatusTone(status: string | null | undefined): StatusTone {
  const s = (status ?? '').trim()
  return STATUS_TONE[s] ?? 'plain'
}
