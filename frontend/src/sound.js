// 音效系统：任务完成 / 需要用户作答时发出提示音（内置音频文件，HTMLAudio 播放）。
//
// 为什么改回音频文件（2026-10-15，推翻此前的「合成音」决策）：
//   1. 合成正弦音**听起来不像提示音**——用户原话「提示音太小了 没有感觉啊」。
//      实测根因有两个，都指向同一个结论：
//      - 音量：旧实现把增益钉死在 `CUE_GAIN = 0.18`，且单音时值仅 0.12s；
//        正弦短音在笔记本扬声器上几乎听不见（三段音符还各带 10ms 淡入淡出，有效能量更低）。
//      - 音色：正弦波没有泛音，缺乏「叮」的存在感；换成真实录制的钟声/弹响即解决。
//   2. 体积代价可接受：两个 mp3 合计约 19 KB，相对 `frontend/dist` 现有数百 KB
//      （含整套 KaTeX 字体）可忽略。
//   3. 音频文件仍是**静态资源**，`rust-embed` 无需改动；且走 `frontend/public`
//      随构建进 dist（不参与打包哈希，路径稳定、便于运维直接替换）。
//
// ⚠️ 为什么不用 `AudioContext` + `decodeAudioData`：那需要额外的 fetch/解码流程，
// 而 `HTMLAudioElement` 原生支持「设置 currentTime=0 后重播」，代码更少、失败面更窄。
// 自动播放策略对两者同样适用（见下），所以换 API 不损失任何能力。
//
// ⚠️ **自动播放策略（反直觉，最易踩）**：浏览器要求「有过用户手势」才允许播放声音。
// 本项目是「提交任务 → 切去干别的 → 回来看结果」的用法，任务完成往往发生在
// **很久没交互**之后，所以：
//   - 必须在**首次用户手势**（pointerdown / keydown）时就解锁一次，把这层先做掉；
//     否则任务完成那一刻播放会被浏览器静默拒绝；
//   - 解锁的具体做法是按「猜你想听哪个音」的顺序各播一次**静音**的 `play()`：
//     `HTMLAudioElement` 的解锁凭证是**按元素**发的，只解锁「被 play 过的那个元素」——
//     只在解锁时播一个音、任务完成时换另一个元素播，那个新元素仍会被拦。
//   - 但这只是尽力而为：用户从未与本页交互过（例如刚打开就切走）时，浏览器**不允许**
//     任何声音，这是浏览器的策略而非本模块的缺陷。因此 `playCue` 的失败一律静默——
//     不能让一个装饰性失败打断收尾流程。
//
// 与「桌面通知」的分工（`unseen.js` / App 的 `toggleDesktopNotify`）：
//   - 音效：**默认开**（无需授权），任何终态都提示（人在别的窗口也听得到）；
//   - 桌面通知：**默认关**（要授权），只在「没在前台」时才发。
//   两者是**独立开关**，把一个当成另一个的替代品会让用户失去其中一种选择。
//
// 纯逻辑（该不该响、放哪个音）与副作用（HTMLAudioElement）刻意分开：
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

/// 每种音效对应的**静态资源路径**（相对站点根，`frontend/public/*` 随构建进 dist）。
///
/// 为什么两个音必须**明显不同**：任务完成与「需要作答」都希望把人叫回来，但语义相反
/// ——前者是「没事了」，后者是「在等你」。用同一个音会让用户分不清该不该立刻过来，
/// 那还不如不响。
///
/// 两种音的听感差异（实测源素材）：
///   - DONE = 钟声（`bell_alarm` 前 1.4s）：有明确的**衰减尾巴**，收束感；
///   - ASK  = 弹响（`cartoon_pop` 前 0.8s）：极短、突兀，催促感。
/// 时长为裁剪后的真实值，`cueDuration` 据此工作（播放期不重复触发）。
export const CUES = {
  [CUE.DONE]: '/cue-done.mp3',
  [CUE.ASK]: '/cue-ask.mp3',
}

/// 播放音量（0-1）。取 0.7。
///
/// 为什么从 0.18 提到 0.7：旧值配合「正弦短音」实测在笔记本扬声器上基本听不见，
/// 用户反馈「太小了 没有感觉」。现在音源经 `loudnorm=I=-14` 规整（见 `.tmp/make-cues.ps1`
/// 的生成口径），0.7 是**不过载**前提下的响亮值；再高会在系统音量较大时削波。
/// `max_volume` 实测 -1.3 dB（DONE）/ -1.9 dB（ASK），留有余量。
export const CUE_GAIN = 0.7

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

/// 每种音效的**文件时长**（秒）。
///
/// 与旧版「由音符表算出」不同：现在时长是素材本身的属性（由生成脚本的 `-t` 参数定死），
/// 这里给常量表而不是运行时读 `audio.duration`——后者在元数据加载完成前是 `NaN`，
/// 而调用方（`MIN_GAP_MS` 的节流语义说明、测试断言）需要的是**确定值**。
///
/// 改音频文件时必须同步这里（两张表对不上会让节流窗口失去依据）。
/// 取值 = 生成脚本里的 `-t`：cue-done.mp3 = 1.4s，cue-ask.mp3 = 0.8s。
export const CUE_DURATION_SECS = {
  [CUE.DONE]: 1.4,
  [CUE.ASK]: 0.8,
}

/// 播放该音效的**总时长**（秒）。未知 cue 返回 0。
export function cueDuration(cue) {
  return CUE_DURATION_SECS[cue] || 0
}

// ---------------------------------------------------------------------------
// 副作用层：HTMLAudioElement（薄封装，浏览器专有 API，node 下为 no-op）
// ---------------------------------------------------------------------------

/// 每个 cue 惰性创建并复用一个 `Audio` 元素。
///
/// 复用而不是每次 `new Audio()`：浏览器对同一元素的自动播放授权是**累计**的，
/// 反复新建元素会让「已经解锁过了」这个状态每次归零。
/// （`Map` 的键是 cue 名，最多 2 个，不存在无界增长。）
const els = new Map()
/// 上一次成功播放的时刻（节流用；只在真发出声音后更新）。
let lastPlayedAt = 0

/// 取（必要时创建）某 cue 的音频元素。环境不支持时返回 null。
function audioEl(cue) {
  const src = CUES[cue]
  if (!src) return null
  if (typeof window === 'undefined' || typeof window.Audio !== 'function') return null
  const cached = els.get(cue)
  if (cached) return cached
  try {
    const el = new window.Audio(src)
    el.preload = 'auto'
    // 音量在这里设：元素级音量是「播放响度」的唯一开关（旧实现的增益现在由素材响度承担）。
    el.volume = CUE_GAIN
    els.set(cue, el)
    return el
  } catch {
    // 极端情况下构造抛错：静默降级为无音效，不能因为一个装饰性能力让整个应用起不来。
    return null
  }
}

/// 解锁自动播放。**必须在用户手势的调用栈里调用**（见文件顶部「自动播放策略」）。
///
/// 关键：解锁凭证是**按元素**发的，所以这里要把**每个** cue 的元素都用静音 `play()`
/// 过一遍——只解锁其中一个的话，任务完成时换另一个元素仍会被浏览器拦下。
/// 静音是刻意的：解锁不该真的发出声音（用户在首次点击时不该听到两声提示）。
///
/// 多次调用是安全的（重复 play 同一元素无副作用）。
export function unlockAudio() {
  for (const cue of Object.values(CUE)) {
    const el = audioEl(cue)
    if (!el) continue
    try {
      const prev = el.volume
      el.volume = 0
      const p = el.play()
      el.volume = prev
      // play() 返回 Promise；不在手势栈里会 reject，这不影响后续重试，故静默。
      if (p && typeof p.catch === 'function') p.catch(() => {})
      el.pause()
    } catch {
      // 个别浏览器在无音频设备时同步抛错：忽略，不能让解锁流程打断用户的点击。
    }
  }
}

/// 播放一个音效。`enabled` 为假、或节流窗口内、或环境不支持时**什么都不做**。
///
/// @returns {boolean} 是否真的发出了声音（供测试与调用方判断，不影响业务）
export function playCue(cue, { enabled = true, now = Date.now() } = {}) {
  if (!shouldPlay({ cue, enabled, now, lastAt: lastPlayedAt })) return false
  const el = audioEl(cue)
  if (!el) return false
  try {
    // 回到开头再播：同一元素连续播两次时，第二次不会自动重头开始（会直接什么都不做）。
    // `currentTime` 赋值对未加载完成的元素可能抛错，故整段包在 try 里。
    el.currentTime = 0
    el.volume = CUE_GAIN
    const p = el.play()
    if (p && typeof p.catch === 'function') {
      // 被自动播放策略拦下 / 解码失败：如实返回「没响」，不抛给调用方。
      p.catch(() => {})
    }
    lastPlayedAt = now
    return true
  } catch {
    // 播放期的任何异常都不许冒泡到事件处理链（终端收尾 / 工具事件都在那里）。
    return false
  }
}
