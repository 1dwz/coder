import { beforeEach, describe, expect, it, vi } from 'vitest'

const { playCue, readSoundEnabled } = vi.hoisted(() => ({
  playCue: vi.fn((_cue: string, _opts?: { enabled: boolean }) => true),
  readSoundEnabled: vi.fn(() => true),
}))

vi.mock('@/app/sound', () => ({
  CUE: { DONE: 'done', ASK: 'ask' },
  playCue,
  readSoundEnabled,
}))

import { playDoneCue } from './runCue'

beforeEach(() => {
  playCue.mockClear()
  readSoundEnabled.mockReturnValue(true)
})

describe('playDoneCue：按 run 去重', () => {
  it('同一条 run 只响一次（终态可能经多条路径到达）', () => {
    expect(playDoneCue('run-dedupe')).toBe(true)
    expect(playDoneCue('run-dedupe')).toBe(false)
    expect(playCue).toHaveBeenCalledTimes(1)
    expect(playCue.mock.calls[0]![0]).toBe('done')
  })

  it('换了 run 重新响', () => {
    playDoneCue('run-a')
    expect(playDoneCue('run-b')).toBe(true)
    expect(playCue).toHaveBeenCalledTimes(2)
  })

  it('开关关闭时把 enabled=false 传给 playCue（响不响由 playCue 决定）', () => {
    readSoundEnabled.mockReturnValue(false)
    playDoneCue('run-muted')
    expect(playCue).toHaveBeenCalledWith('done', { enabled: false })
  })
})
