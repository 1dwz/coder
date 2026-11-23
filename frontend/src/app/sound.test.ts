import { readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import {
  CUE,
  CUE_DURATION_SECS,
  CUE_GAIN,
  CUES,
  cueDuration,
  MIN_GAP_MS,
  SOUND_STORAGE_KEY,
  shouldPlay,
  soundEnabled,
} from './sound'

// vitest 以 `frontend/` 为根运行（package.json 的测试脚本在 frontend 下）
const ROOT = process.cwd()

/** 记录每次 play 时的音量：解锁用 0、正常播放用 CUE_GAIN，靠它区分。 */
class FakeAudio {
  src: string
  volume = 1
  preload = ''
  currentTime = 0
  plays: number[] = []
  play = vi.fn(() => {
    this.plays.push(this.volume)
    return Promise.resolve()
  })
  pause = vi.fn()
  constructor(src: string) {
    this.src = src
  }
}

let created: FakeAudio[] = []

function stubAudio(): void {
  created = []
  // 代码用的是 `window.Audio`；happy-dom 里 window 就是 globalThis
  vi.stubGlobal('Audio', function AudioStub(src: string) {
    const el = new FakeAudio(src)
    created.push(el)
    return el
  })
}

beforeEach(() => {
  localStorage.clear()
  stubAudio()
  vi.resetModules()
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

/** 重新加载模块：模块内有播放节流与「复用元素」的长期状态。 */
async function fresh() {
  return await import('./sound')
}

describe('开关默认值与持久化', () => {
  it('缺省/脏数据都算开启，只有显式 0 算关闭', () => {
    expect(soundEnabled(null)).toBe(true)
    expect(soundEnabled(undefined)).toBe(true)
    expect(soundEnabled('')).toBe(true)
    expect(soundEnabled('1')).toBe(true)
    expect(soundEnabled('true')).toBe(true)
    expect(soundEnabled('0')).toBe(false)
  })

  it('开启时移除键（缺省=开），关闭时写 0', async () => {
    const s = await fresh()
    localStorage.setItem(SOUND_STORAGE_KEY, '0')
    expect(s.readSoundEnabled()).toBe(false)
    s.writeSoundEnabled(true)
    expect(localStorage.getItem(SOUND_STORAGE_KEY)).toBeNull()
    expect(s.readSoundEnabled()).toBe(true)
    s.writeSoundEnabled(false)
    expect(localStorage.getItem(SOUND_STORAGE_KEY)).toBe('0')
    expect(s.readSoundEnabled()).toBe(false)
  })

  it('存储不可用时写入不抛错，且本次会话仍按内存值生效', async () => {
    const s = await fresh()
    const orig = Storage.prototype.setItem
    Storage.prototype.setItem = () => {
      throw new Error('blocked')
    }
    try {
      expect(() => s.writeSoundEnabled(false)).not.toThrow()
      expect(s.readSoundEnabled()).toBe(false)
    } finally {
      Storage.prototype.setItem = orig
    }
  })

  it('readSoundEnabled 在缺省时为开启', async () => {
    const s = await fresh()
    expect(s.readSoundEnabled()).toBe(true)
  })
})

describe('shouldPlay：纯判据', () => {
  it('开关关闭不播', () => {
    expect(shouldPlay({ cue: CUE.DONE, enabled: false, now: 1000 })).toBe(false)
  })

  it('未知音效不播', () => {
    expect(shouldPlay({ cue: 'nope' as never, enabled: true, now: 1000 })).toBe(
      false,
    )
  })

  it('节流窗口内不播，到 MIN_GAP_MS 才放行', () => {
    const lastAt = 1000
    expect(
      shouldPlay({
        cue: CUE.DONE,
        enabled: true,
        now: lastAt + MIN_GAP_MS - 1,
        lastAt,
      }),
    ).toBe(false)
    expect(
      shouldPlay({
        cue: CUE.DONE,
        enabled: true,
        now: lastAt + MIN_GAP_MS,
        lastAt,
      }),
    ).toBe(true)
  })

  it('从未播放过时立即放行', () => {
    expect(shouldPlay({ cue: CUE.ASK, enabled: true, now: 1 })).toBe(true)
  })
})

describe('素材与时长', () => {
  it('两个音源都是站点根下的 mp3（不得回退合成音）', () => {
    expect(CUES[CUE.DONE]).toBe('/cue-done.mp3')
    expect(CUES[CUE.ASK]).toBe('/cue-ask.mp3')
  })

  it('素材文件真实存在且 >1KB（被误删/截断时静态断言兜不住）', () => {
    for (const rel of Object.values(CUES)) {
      const p = join(ROOT, 'public', rel.replace(/^\//, ''))
      const st = statSync(p)
      expect(st.size).toBeGreaterThan(1024)
      const head = readFileSync(p).subarray(0, 3).toString('latin1')
      expect(head).toBe('ID3')
    }
  })

  it('音量不得退回听不见的 0.18', () => {
    expect(CUE_GAIN).toBeGreaterThanOrEqual(0.5)
  })

  it('声明时长与素材裁剪值一致，未知音效为 0', () => {
    expect(CUE_DURATION_SECS[CUE.DONE]).toBe(1.4)
    expect(CUE_DURATION_SECS[CUE.ASK]).toBe(0.8)
    expect(cueDuration(CUE.DONE)).toBe(1.4)
    expect(cueDuration('nope' as never)).toBe(0)
  })
})

describe('播放副作用', () => {
  it('开关关闭时完全不创建音频元素', async () => {
    const s = await fresh()
    expect(s.playCue(s.CUE.DONE, { enabled: false, now: 1 })).toBe(false)
    expect(created).toHaveLength(0)
  })

  it('播放：currentTime 归零、音量置为 CUE_GAIN', async () => {
    const s = await fresh()
    expect(s.playCue(s.CUE.DONE, { enabled: true, now: 1 })).toBe(true)
    expect(created).toHaveLength(1)
    const el = created[0]!
    expect(el.src).toBe('/cue-done.mp3')
    expect(el.currentTime).toBe(0)
    expect(el.volume).toBe(s.CUE_GAIN)
    expect(el.play).toHaveBeenCalledTimes(1)
  })

  it('同一音效在节流窗口内不重复播，超出窗口后重播', async () => {
    const s = await fresh()
    expect(s.playCue(s.CUE.DONE, { enabled: true, now: 1000 })).toBe(true)
    expect(s.playCue(s.CUE.DONE, { enabled: true, now: 1100 })).toBe(false)
    expect(s.playCue(s.CUE.DONE, { enabled: true, now: 1250 })).toBe(true)
    expect(created[0]!.play).toHaveBeenCalledTimes(2)
  })

  it('节流是全局的：提问与完成相邻出现也只响一次（避免叠成连响）', async () => {
    const s = await fresh()
    expect(s.playCue(s.CUE.DONE, { enabled: true, now: 1000 })).toBe(true)
    expect(s.playCue(s.CUE.ASK, { enabled: true, now: 1010 })).toBe(false)
    expect(s.playCue(s.CUE.ASK, { enabled: true, now: 1300 })).toBe(true)
  })

  it('解锁必须遍历全部音效且静音（按元素发凭证）', async () => {
    const s = await fresh()
    s.unlockAudio()
    expect(created.map((e) => e.src).sort()).toEqual([
      '/cue-ask.mp3',
      '/cue-done.mp3',
    ])
    for (const el of created) {
      expect(el.plays).toEqual([0])
      expect(el.pause).toHaveBeenCalled()
      expect(el.volume).toBe(s.CUE_GAIN)
    }
  })

  it('play() 被策略拒绝时如实返回 true 但不抛错（不能打断收尾链）', async () => {
    const s = await fresh()
    s.unlockAudio()
    created[0]!.play.mockImplementation(() =>
      Promise.reject(new Error('NotAllowedError')),
    )
    let ok = false
    expect(() => {
      ok = s.playCue(s.CUE.DONE, { enabled: true, now: 5000 })
    }).not.toThrow()
    expect(ok).toBe(true)
    // 不让未处理的拒绝冒到 window.onerror
    await Promise.resolve()
  })
})
