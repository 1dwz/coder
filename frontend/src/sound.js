// 音效系统：任务完成 / 需要用户作答时发出提示音（Web Audio 合成，无音频文件）。
//
// 为什么用 Web Audio 合成而不是 mp3/wav 资源：
//   1. 产物由 `rust-embed` 把 `frontend/dist` 编进 exe（见 `routes/mod.rs`），
//      加二进制音频会**无谓撑大 exe**，而这些提示音只需要两个短促的和弦。
//   2. `AudioContext` 可在**不申请任何权限**的前提下播放（对比桌面通知要 `Notification.requestPermission`），
//      因此任务完成提示音可以默认开启——本文件不引入任何授权流程。
//   3. 合成音可随主题/语义调参（完成=上行三音，提问=两声提醒），不需要为每种语气准备素材。
//
// ⚠️ **自动播放策略（反直觉，最易踩）**：浏览器的 AudioContext 在**用户手势之前**
// 处于 `suspended` 状态，`resume()` 只有发生在用户手势的调用栈里才会真正生效。
// 本项目是「提交任务 → 切去干别的 → 回来看结果」的用法，任务完成往往发生在
// **很久没交互**之后，所以：
//   - 必须在**首次用户手势**（pointerdown / keydown）时就 `resume()` 一次，把这层
//     「解锁」先做掉；否则任务完成那一刻 `playCue` 会被浏览器静默丢弃；
//   - 但这只是尽力而为：用户从未与本页交互过（例如刚打开就切走）时，浏览器**不允许**
//     任何声音，这是浏览器的策略而非本模块的缺陷。因此 `playCue` 的失败一律静默——
//     不能让一个装饰性失败打断收尾流程。
//
// 与「桌面通知」的分工（`unseen.js` / App 的 `toggleDesktopNotify`）：
//   - 音效：**默认开**（无需授权），任何终态都提示（人在别的窗口也听得到）；
//   - 桌面通知：**默认关**（要授权），只在「没在前台」时才发。
//   两者是**独立开关**，把一个当成另一个的替代品会让用户失去其中一种选择。
//
// 纯逻辑（该不该响、放哪个音）与副作用（AudioContext）刻意分开：
// 前者可被 node 直接单测（见同目录 `sound.test.mjs`），后者只有一层薄封装。

/// 音效开关的持久化键（与 `coder:notifyDesktop` 同一命名习惯）。
export const SOUND_STORAGE_KEY = 'coder:sound'

/// 音效种类。取值是稳定的字符串（会出现在 `playCue` 的入参与测试断言里）。
export const CUE = {
  /// 任务结束（done / error / cancelled / interrupted 都算「有结果了」）。
  DONE: 'done',
  /// 需要用户作答（`ask_user_question` 卡片出现）。
  ASK: 'ask',
}

/// 每种音效的音符序列（频率 Hz + 相对时值秒）。
///
/// 为什么两个音必须**明显不同**：任务完成与「需要作答」都希望把人叫回来，但语义相反
/// ——前者是「没事了」，后者是「在等你」。用同一个音会让用户分不清该不该立刻过来，
/// 那还不如不响。完成用上行大三度（明亮、收束感），提问用同音反复（短促、催促感）。
export const CUES = {
  [CUE.DONE]: [
    { freq: 660, at: 0, dur: 0.12 },
    { freq: 880, at: 0.14, dur: 0.12 },
    { freq: 1320, at: 0.28, dur: 0.18 },
  ],
  [CUE.ASK]: [
    { freq: 880, at: 0, dur: 0.1 },
    { freq: 880, at: 0.18, dur: 0.16 },
  ],
}

/// 播放音量（0-1）。取 0.18：提示音是**背景信号**，不该盖过用户正在听的音乐/会议；
/// 太小又会在大音量噪声环境里漏掉。这是可调的经验值，不是规范要求。
export const CUE_GAIN = 0.18

/// 同一音效的最小间隔（毫秒）。
///
/// 为什么必须有：一个回合可能连续到达多个终态信号（例如 `done` 之后紧随
/// `session_title` 刷新、或流重连后重放终态），而「提问」「完成」在极端时序下也可能
/// 相邻出现（用户作答后任务立刻结束）。没有节流时会出现**叠在一起的连响**，
/// 听起来像故障。250ms 足够吞掉这些相邻重复，又不影响用户区分两次真实事件。
export const MIN_GAP_MS = 250

/// 读取音效开关。**默认开**（缺省 = 未显式关过）。
///
/// 之所以默认开：与桌面通知相反，音效不需要任何授权，而「任务完成时听到提示」
/// 是这个功能存在的全部理由——默认关等于没做。不想听的人在设置页关一次即可。
export function soundEnabled(raw) {
  // 只认显式的 '0' 为关闭：任何异常值（null / 未设置 / 脏数据）都当作开启，
  // 与 `desktopNotify` 那种「默认关」的取值方向刻意相反。
  return String(raw ?? '') !== '0'
}

/// 该不该播放这个音效。返回 `true` / `false`，**不产生副作用**。
///
/// @param {object} o
/// @param {string} o.cue    本模块 `CUE` 的取值
/// @param {boolean} o.enabled 用户开关（`soundEnabled` 的结果）
/// @param {number} o.now    当前时刻（`Date.now()`；显式传入以便单测）
/// @param {number} [o.lastAt] 上一次成功播放的时刻（无则视为从未播放）
export function shouldPlay({ cue, enabled, now, lastAt }) {
  if (enabled !== true) return false
  if (!CUES[cue]) return false
  if (Number.isFinite(lastAt) && Number.isFinite(now) && now - lastAt < MIN_GAP_MS) {
    return false
  }
  return true
}

/// 播放该音效的**总时长**（秒）——音符最晚结束点。用于 `close()` 的兜底排程。
export function cueDuration(cue) {
  const notes = CUES[cue]
  if (!notes || !notes.length) return 0
  return notes.reduce((max, n) => Math.max(max, n.at + n.dur), 0)
}

// ---------------------------------------------------------------------------
// 副作用层：AudioContext（薄封装，浏览器专有 API，node 下为 no-op）
// ---------------------------------------------------------------------------

/// 惰性单例的 AudioContext。
///
/// 惰性而不是模块加载时创建：模块加载发生在首屏渲染**之前**（`main.jsx` import 链），
/// 那时创建 AudioContext 会立即进入 `suspended` 并可能触发浏览器的自动播放警告。
/// 等到真正要用（首次用户手势 / 首次播放）再建。
let ctx = null
/// 上一次成功播放的时刻（节流用；只在真发出声音后更新）。
let lastPlayedAt = 0

function audioContext() {
  if (ctx) return ctx
  const Ctor = typeof window !== 'undefined'
    ? (window.AudioContext || window.webkitAudioContext)
    : null
  if (!Ctor) return null
  try {
    ctx = new Ctor()
  } catch {
    // 极端情况下（设备无音频输出 / 策略限制）构造会抛错：静默降级为无音效，
    // 不能因为一个装饰性能力让整个应用起不来。
    ctx = null
  }
  return ctx
}

/// 解锁音频上下文。**必须在用户手势的调用栈里调用**（见文件顶部「自动播放策略」）。
///
/// 多次调用是安全的（`resume()` 在已 running 时是 no-op）。
export function unlockAudio() {
  const c = audioContext()
  if (!c) return
  if (c.state === 'suspended' && typeof c.resume === 'function') {
    // resume() 返回 Promise，失败（例如不在手势栈里）不抛同步错误，故挂 catch。
    const p = c.resume()
    if (p && typeof p.catch === 'function') p.catch(() => {})
  }
}

/// 播放一个音效。`enabled` 为假、或节流窗口内、或环境不支持时**什么都不做**。
///
/// @returns {boolean} 是否真的发出了声音（供测试与调用方判断，不影响业务）
export function playCue(cue, { enabled = true, now = Date.now() } = {}) {
  if (!shouldPlay({ cue, enabled, now, lastAt: lastPlayedAt })) return false
  const c = audioContext()
  if (!c) return false
  // 仍处于 suspended（用户从未交互）：这里**不再**盲目 resume——非手势栈里的 resume
  // 不生效，只会留下一个永远 pending 的 Promise。如实返回「没响」。
  if (c.state !== 'running') {
    unlockAudio()
    if (c.state !== 'running') return false
  }
  try {
    const t0 = c.currentTime
    for (const n of CUES[cue]) {
      const osc = c.createOscillator()
      const gain = c.createGain()
      osc.type = 'sine'
      osc.frequency.value = n.freq
      // 每个音符自带短促的淡入淡出：直接开关振荡器会有「咔」的爆音（实测可闻）。
      const start = t0 + n.at
      const end = start + n.dur
      gain.gain.setValueAtTime(0, start)
      gain.gain.linearRampToValueAtTime(CUE_GAIN, start + 0.01)
      gain.gain.linearRampToValueAtTime(0, end)
      osc.connect(gain)
      gain.connect(c.destination)
      osc.start(start)
      osc.stop(end)
    }
    lastPlayedAt = now
    return true
  } catch {
    // 播放期的任何异常都不许冒泡到事件处理链（终端收尾 / 工具事件都在那里）。
    return false
  }
}

/// 重置内部状态（仅供单测：清节流计时与 AudioContext 单例）。
export function __resetSoundForTest() {
  lastPlayedAt = 0
  ctx = null
}
