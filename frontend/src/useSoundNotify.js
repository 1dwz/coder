// 「声音 + 桌面通知」两个开关的状态簇（自 App.jsx 抽出，行为逐条对应）。
//
// 为什么把这两个放一起（它们是**独立开关**，不是替代关系，见 sound.js 顶部）：
// 它们的形态完全同构——都有一条 localStorage 持久化键、一个受控 checkbox、
// 一个「要不要申请浏览器权限 / 要不要解锁 AudioContext」的一次性副作用。
// 更实际的理由：两者都**在 SSE 回调里被读**（`handleRunEvent` / `handleRunEnd` 是普通函数，
// 闭包捕获的是订阅那一刻的值），因此都需要一个 ref 兜住最新值。那条纪律写在一处才不会漏。
//
// 关键约束（搬动时逐字保留，别"优化"）：
// ① 两个开关的**默认值方向相反**：通知默认关（静默 requestPermission 会被判打扰），
//    提示音默认开（AudioContext 不需要授权，而"跑完能听见"正是它存在的理由）。
// ② 持久化写法也相反：通知「开着」写 '1'、关掉移除键；
//    提示音「关着」写 '0'、开着移除键（`soundEnabled` 把缺省当开启）。
// ③ `soundOnRef` 必须**在渲染期同步赋值**（`soundOnRef.current = soundOn`，不是放 effect）：
//    SSE 回调可能在 effect 之前就触发；放 effect 会读到上一轮的值。

import { useEffect, useRef, useState } from 'react'
import { SOUND_STORAGE_KEY, soundEnabled, unlockAudio } from './sound.js'

export function useSoundNotify() {
  // 桌面通知**默认关**：静默 requestPermission 会被浏览器判为打扰，且等于没经用户同意。
  const [desktopNotify, setDesktopNotify] = useState(() => localStorage.getItem('coder:notifyDesktop') === '1')
  const [notifyPerm, setNotifyPerm] = useState(() => (
    typeof Notification === 'undefined' ? 'unsupported' : Notification.permission))
  // 提示音（任务完成 / 需要作答）**默认开**：`AudioContext` 不需要任何授权，
  // 而「跑完了能听见」正是这个开关存在的理由，默认关等于没做。
  // 取值方向与 `desktopNotify` 相反，两者是**独立开关**，不是替代关系（见 sound.js 顶部）。
  const [soundOn, setSoundOn] = useState(() => soundEnabled(localStorage.getItem(SOUND_STORAGE_KEY)))

  // `handleRunEvent` 是普通函数（不是 useCallback），它在 SSE 回调里被调用，闭包捕获的是
  // **订阅那一刻**的 state。用户中途改开关时，重放/重连路径仍会读到旧值。用 ref 兜住「最新值」。
  // **渲染期同步赋值**：放 effect 里会让 SSE 回调在 effect 之前读到上一轮的值。
  const soundOnRef = useRef(soundOn)
  soundOnRef.current = soundOn

  /// 打开桌面通知时才申请权限；三种结果都如实回显，不静默重试。
  /// 关掉时同时清掉 localStorage，避免「显示关着、下次开机又偷偷开着」。
  async function toggleDesktopNotify(e) {
    if (!e.target.checked) {
      setDesktopNotify(false)
      localStorage.removeItem('coder:notifyDesktop')
      return
    }
    if (typeof Notification === 'undefined') {
      setNotifyPerm('unsupported')
      setDesktopNotify(false)
      return
    }
    let perm = Notification.permission
    if (perm !== 'granted') {
      try {
        perm = await Notification.requestPermission()
      } catch {
        /* 非安全上下文（http://局域网IP）或被策略拦截：拿不到权限就走「未授权」 */
      }
    }
    setNotifyPerm(perm)
    const on = perm === 'granted'
    setDesktopNotify(on)
    if (on) localStorage.setItem('coder:notifyDesktop', '1')
    else localStorage.removeItem('coder:notifyDesktop')
  }

  /// 开关提示音。持久化取值是「显式关闭」标记：开着时**移除**键（`soundEnabled` 把
  /// 缺省当开启），与 `desktopNotify` 写 '1' 的方向相反——两边的默认值本来就相反。
  function toggleSound(e) {
    const on = e.target.checked
    setSoundOn(on)
    if (on) localStorage.removeItem(SOUND_STORAGE_KEY)
    else localStorage.setItem(SOUND_STORAGE_KEY, '0')
  }

  /// 首次用户手势解锁音频上下文（浏览器自动播放策略，见 `sound.js` 顶部注释）。
  ///
  /// **必须挂在手势事件上**：任务完成常常发生在用户很久没交互之后，那时若 AudioContext
  /// 仍是 `suspended`，`playCue` 会被浏览器静默丢弃。在这里补一次 `resume()` 把这层解锁
  /// 提前做掉。用 `once` 语义（两个监听各自只做一次）避免每次点击都跑一遍。
  useEffect(() => {
    if (typeof window === 'undefined' || !soundOn) return undefined
    const unlock = () => unlockAudio()
    // pointerdown / keydown 覆盖鼠标、触摸与键盘三类「用户手势」。
    window.addEventListener('pointerdown', unlock, { once: true })
    window.addEventListener('keydown', unlock, { once: true })
    return () => {
      window.removeEventListener('pointerdown', unlock)
      window.removeEventListener('keydown', unlock)
    }
  }, [soundOn])

  return {
    desktopNotify, notifyPerm, setNotifyPerm, setDesktopNotify,
    soundOn, soundOnRef, setSoundOn,
    toggleDesktopNotify, toggleSound,
  }
}
