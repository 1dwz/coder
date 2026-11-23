/**
 * 提示音：任务完成 / 需要用户作答（内置 mp3 素材 + HTMLAudioElement）。
 *
 * 从旧树 `frontend-legacy/src/sound.js` 移植（旧树已随设置页重写删除）。为什么保留
 * 「音频素材」而不是合成音：合成正弦音实测在笔记本扬声器上几乎听不见（用户原话
 * 「提示音太小了 没有感觉啊」），音色与响度都得靠素材。素材在 `frontend/public/`，
 * 随 Vite 构建进 dist 再由 rust-embed 编进 exe（合计约 19 KB）。
 *
 * ## 自动播放策略（反直觉，最易踩）
 *
 * 浏览器要求「有过用户手势」才允许播放。本项目是「提交任务 → 切去干别的 → 回来看结果」，
 * 任务完成往往发生在很久没交互之后，所以必须在**首次用户手势**时就把每个元素各静音
 * `play()` 一次：解锁凭证是**按元素**发的，只解锁其中一个的话，任务完成时换另一个元素
 * 仍会被拦。用户从未交互过时听不到，是浏览器策略而非本模块缺陷——`playCue` 如实返回
 * 「没响」，不重试、不抛错（它跑在事件处理链上，抛错会打断收尾）。
 *
 * ## 与桌面通知的分工
 *
 * 提示音默认开、无需授权、任何终态都响（人戴着耳机在别的窗口时听觉最快）；
 * 桌面通知默认关、要授权、只在前台之外发。两者是独立开关，不是替代关系。
 *
 * 纯逻辑（该不该响、放哪个音）与副作用（音频元素）分开：前者可直接单测。
 */

/** 音效开关的持久化键。默认开：只有显式的 `'0'` 才算关。 */
export const SOUND_STORAGE_KEY = 'coder:sound'

type Cue = 'done' | 'ask'

/** 音效种类。取值稳定（会出现在 `playCue` 入参与测试断言里）。 */
export const CUE = {
  /** 任务结束（done / error / cancelled / interrupted 都算「有结果了」）。 */
  DONE: 'done',
  /** 需要用户作答（`ask_user_question` 卡片出现）。 */
  ASK: 'ask',
} as const satisfies Record<string, Cue>

/**
 * 每种音效的静态资源路径（相对站点根，`frontend/public/*` 随构建进 dist）。
 *
 * 两个音必须**明显不同**：完成是钟声（有衰减尾 → 收束感），提问是极短弹响（催促感）。
 * 语义相反却用同一个音，用户分不清该不该立刻过来，那还不如不响。
 */
export const CUES: Record<Cue, string> = {
  [CUE.DONE]: '/cue-done.mp3',
  [CUE.ASK]: '/cue-ask.mp3',
}

/**
 * 播放音量（0-1）。
 *
 * 0.18 是旧合成音时代的值，实测在笔记本扬声器上基本听不见（用户报「太小了」）。
 * 素材经 loudnorm 规整，0.7 是不过载前提下的响亮值；再高会在系统音量较大时削波。
 */
export const CUE_GAIN = 0.7

/**
 * 两次播放之间的最小间隔（毫秒），**全局共用**。
 *
 * 一个回合可能连续到达多个终态信号（done 后紧跟标题刷新、重连重放），且提问与完成
 * 在极端时序下也会相邻出现（作答后任务立刻结束）；不节流会叠成连响、听起来像故障。
 * 250ms 够吞掉这些重复，又不影响用户区分两次真实事件。
 */
export const MIN_GAP_MS = 250

/**
 * 每种音效的**文件时长**（秒），与素材生成时的裁剪值一致（done=1.4s，ask=0.8s）。
 *
 * 不运行时读 `audio.duration`：元数据加载完成前它是 `NaN`，而调用方要的是确定值。
 * 改音频文件时必须同步这里。
 */
export const CUE_DURATION_SECS: Record<Cue, number> = {
  [CUE.DONE]: 1.4,
  [CUE.ASK]: 0.8,
}

/**
 * 读原始值 → 开关状态。只认显式的 `'0'` 为关闭。
 *
 * 任何异常值（null / 未设置 / 脏数据）都当开启：与默认关的桌面通知方向刻意相反。
 */
export function soundEnabled(raw: unknown): boolean {
  return String(raw ?? '') !== '0'
}

/**
 * 本机提示音开关。
 *
 * 内存值优先于 localStorage：隐私模式/存储被禁时写入会抛错，只靠存储会让用户
 * 「关了却还响」。`memory` 让本次会话的切换立刻生效。
 */
let memoryEnabled: boolean | null = null

export function readSoundEnabled(): boolean {
  if (memoryEnabled !== null) return memoryEnabled
  if (typeof localStorage === 'undefined') return true
  try {
    return soundEnabled(localStorage.getItem(SOUND_STORAGE_KEY))
  } catch {
    return true
  }
}

/** 开关持久化：开启时**移除**键（缺省 = 开），关闭时写 `'0'`。 */
export function writeSoundEnabled(on: boolean): void {
  memoryEnabled = on
  if (typeof localStorage === 'undefined') return
  try {
    if (on) localStorage.removeItem(SOUND_STORAGE_KEY)
    else localStorage.setItem(SOUND_STORAGE_KEY, '0')
  } catch {
    // 存储不可用：内存值已生效，不打扰用户
  }
}

/**
 * 该不该播放。纯函数，无副作用（`now` / `lastAt` 显式传入以便单测）。
 */
export function shouldPlay({
  cue,
  enabled,
  now,
  lastAt,
}: {
  cue: Cue
  enabled: boolean
  now: number
  lastAt?: number
}): boolean {
  if (!enabled) return false
  if (!CUES[cue]) return false
  if (Number.isFinite(lastAt) && Number.isFinite(now) && now - (lastAt as number) < MIN_GAP_MS) {
    return false
  }
  return true
}

/** 播放时长（秒）。未知 cue 返回 0。 */
export function cueDuration(cue: Cue): number {
  return CUE_DURATION_SECS[cue] || 0
}

// ---------------------------------------------------------------------------
// 副作用层：HTMLAudioElement（薄封装；环境不支持时静默降级）
// ---------------------------------------------------------------------------

/**
 * 每个 cue 惰性创建并复用一个元素。
 *
 * 复用而不是每次 `new Audio()`：自动播放授权是**按元素累计**的，反复新建会把
 * 「已解锁」状态归零。Map 键只有 2 个，不存在无界增长。
 */
const els = new Map<Cue, HTMLAudioElement>()
/** 上一次真发出声音的时刻（节流；被拦下的播放不算）。`-Infinity` = 从未播过。 */
let lastPlayedAt = Number.NEGATIVE_INFINITY

function audioEl(cue: Cue): HTMLAudioElement | null {
  const src = CUES[cue]
  if (!src) return null
  if (typeof window === 'undefined' || typeof window.Audio !== 'function') return null
  const cached = els.get(cue)
  if (cached) return cached
  try {
    const el = new window.Audio(src)
    el.preload = 'auto'
    el.volume = CUE_GAIN
    els.set(cue, el)
    return el
  } catch {
    // 无音频设备等极端情况：静默降级，装饰性能力不得让应用起不来
    return null
  }
}

/**
 * 解锁自动播放。**必须在用户手势的调用栈里调用**。
 *
 * 遍历**每个** cue 的元素各静音 play 一次（见文件顶部），并把音量恢复。
 * 多次调用安全。
 */
export function unlockAudio(): void {
  for (const cue of Object.values(CUE)) {
    const el = audioEl(cue)
    if (!el) continue
    try {
      const prev = el.volume
      el.volume = 0
      const p = el.play()
      el.volume = prev
      if (p && typeof p.catch === 'function') p.catch(() => {})
      el.pause()
    } catch {
      // 无音频设备时个别浏览器同步抛错：忽略，别打断用户的点击
    }
  }
}

/**
 * 播放一个音效。开关关闭 / 节流窗口内 / 环境不支持时什么都不做。
 *
 * @returns 是否真的发出了声音（供测试与调用方判断，不影响业务）
 */
export function playCue(cue: Cue, { enabled = true, now = Date.now() } = {}): boolean {
  if (!shouldPlay({ cue, enabled, now, lastAt: lastPlayedAt })) return false
  const el = audioEl(cue)
  if (!el) return false
  try {
    // 回到开头再播：同一元素连续播两次时第二次不会自动重头开始
    el.currentTime = 0
    el.volume = CUE_GAIN
    const p = el.play()
    if (p && typeof p.catch === 'function') p.catch(() => {})
    lastPlayedAt = now
    return true
  } catch {
    // 播放期异常不许冒泡到事件处理链（终态收尾 / 工具事件都在那里）
    return false
  }
}
