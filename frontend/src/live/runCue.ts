import { CUE, playCue, readSoundEnabled } from '@/app/sound'

/**
 * 播放完成音，按 run 去重。
 *
 * 终态可能经多条路径到达（事件流、慢速自愈、切回时的 `/status` 探测），同一条 run
 * 只该响一次。只记最近一条，内存有界。
 */
let lastCuedRunId: string | null = null

export function playDoneCue(runId: string): boolean {
  if (lastCuedRunId === runId) return false
  lastCuedRunId = runId
  return playCue(CUE.DONE, { enabled: readSoundEnabled() })
}
