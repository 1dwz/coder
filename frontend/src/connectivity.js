// 后端可达性判定与「暂时性错误」识别（纯函数）。
//
// 为什么需要：coder 服务器是**会被重启的**（`build.ps1` 写入 `coder.exe.new` 后由外部
// 看门狗 `RoboTask.exe` 自动替换并重启）。重启窗口内前端的轮询/心跳请求必然全部失败，若把这些失败原样渲染成
// 「请求失败」横幅，用户看到的就是一条**过期且无处自动消失**的报错——服务其实几秒后就回来了。
//
// 应对：
// 1. `isTransportError` 把「后端暂时不可达」与「后端明确拒绝（有 HTTP 状态码与业务 error）」
//    区分开——前者不能当成普通错误弹给用户。
// 2. `classifyRunStatus` 把「任务已终态但本端从未订阅过」细分成
//    「服务刚重启、任务被中断」与「另一处发的任务、已正常跑完」，文案不同。
//
// 纯逻辑、无副作用，便于单测（见同目录 connectivity.test.mjs）。

/** 后端不可达时 fetch 抛出的错误特征。
 *
 * 浏览器抛 `TypeError: Failed to fetch`（Chrome/Edge）；网络栈差异下也可能是
 * `NetworkError` / `Load failed`（Safari）。服务退出后**没有进程监听端口**，
 * 因此连接直接被拒——这与「服务在跑但返回 4xx/5xx」是两回事：
 * 后者在 `api()` 里已被转成带 message 的 `Error`（`res.ok === false`），不会走到这里。
 */
export function isTransportError(err) {
  if (!err) return false
  // 带 HTTP 状态码的错误 = 后端明确答复，不是传输层失败
  if (err.status != null) return false
  const name = String(err.name || '')
  if (name === 'AbortError') return false   // 主动取消，不算故障
  const msg = String(err.message || err)
  return /failed to fetch|networkerror|network error|load failed|fetch failed/i.test(msg)
}

/** 供展示的「后端暂时不可达」文案。刻意区别于普通业务错误：说明它会自愈，让用户别去点。 */
export const OFFLINE_MESSAGE = '与服务器失联，正在自动重连…（服务器重启或网络中断时会短暂出现）'

/**
 * 把「后端认为任务已终态、但本端视图对不上」的两种成因分开。
 *
 * `streamKnown` = 本端是否曾订阅过这条 run 的 SSE（即这轮对话是不是自己发起的）。
 * - 订阅过 → 服务重启会清掉进程内的 run 条目，恢复时任务被标为 `interrupted`，
 *   界面停在中途；必须明确告诉用户「该重发」，而不是让他以为模型答完了。
 * - 没订阅过 → 任务是在别处（另一窗口/另一设备/重启前的历史）发起并正常完成的，
 *   直接把结果呈现出来即可，不该弹任何错误。
 */
export function classifyRunStatus(status, streamKnown) {
  const terminal = status === 'done' || status === 'error' || status === 'cancelled'
    || status === 'interrupted'
  if (!terminal) return 'running'
  if (streamKnown) {
    return status === 'interrupted' ? 'interrupted' : 'finished'
  }
  return status === 'interrupted' ? 'interrupted' : 'reload'
}

/** run 是否处于活跃态（未终态）。判据与后端 `routes.rs::is_terminal` 的补集一致。 */
export function isRunActive(status) {
  return status === 'pending' || status === 'running'
}

/**
 * 判定「本地视图是否已落后于后端事件日志」——即是否需要重建事件流。
 *
 * ⚠️ 这是本模块最反直觉的一条，改动前务必读完（真实缺陷，已实测复现）：
 * **不能只凭「流已关闭」判断落后。** 移动端切到别的 App / 锁屏时，系统直接掐断
 * TCP，而浏览器**未必**触发 `EventSource.onerror`——实际表现是连接静默挂起，
 * `readyState` 长期停在 `CONNECTING`。此时前端的「流不可信」标志（`streamClosed`）
 * 永远是 null，界面就永久停在旧进度：工具卡的本地计时器还在自增，看着像"活着"，
 * 实则早已不再接收任何事件，必须 F5 才恢复——这正是用户报的「切走再回来像卡住了」。
 *
 * 唯一能察觉这种静默失效的判据是**游标比对**：后端事件日志的 `seq`（= `run_events.id`，
 * 与 `/events?since=` 同源）若已超过本端已消费的最大 `seq`，就说明确实漏了事件。
 *
 * ⚠️⚠️ `localSeq` 的语义是「**本端已消费的最大 seq**」，**不是**「本端已收到的条数」。
 * `run_events.id` 是**全局自增**的（跨所有 run 共享一个序列），所以存量库上一条新 run
 * 的首个事件 id 可能是 827531 这种大数，而客户端刚订阅时已消费游标为 0。
 * 若拿 0 当基线，`serverSeq(827623) > 0` 会恒为真 → 健康流也被判定为陈旧 →
 * 每个心跳都重建一次事件流（请求风暴）。因此订阅成功的那一刻起就必须把
 * **当前已回放到的 seq** 记入 `localSeq`，此后只做增量比较。
 *
 * @param {{streamClosed: boolean, serverSeq: number, localSeq: number}} p
 * @returns {boolean} 是否需要重建事件流
 */
export function isViewStale({ streamClosed, serverSeq, localSeq }) {
  if (streamClosed) return true          // 流已明确不可信
  return (Number(serverSeq) || 0) > (Number(localSeq) || 0)
}

/**
 * 失联横幅的状态机——把「出现 → 自愈」的转移规则收成**唯一一份实现**。
 *
 * 为什么要有这个工厂：这套规则原先内联在 `App.jsx` 的两个函数里，端到端测试
 * `banner.e2e.mjs` 为了跑真端口又**逐行抄了一遍**（铁律 4 禁止的形态：抄的那份一改
 * 就静默失真，测试绿着但测的已经不是产品逻辑）。现在两边都 import 本函数，
 * 测试用真实 fetch 打真端口，规则仍然只有一份。
 *
 * `setText` 接受 React `setState` 那种「值或 updater」两种入参，因此界面侧可以直接
 * `createBannerMachine(setError)`；测试侧传一个普通函数即可。
 *
 * @param {(v: string | ((prev: string) => string)) => void} setText
 */
export function createBannerMachine(setText) {
  let offline = false
  return {
    /**
     * 一次请求失败。
     *
     * 传输层失败（后端没在听）走「失联」文案，且**只在第一次**刷横幅——重启窗口内
     * 轮询会连续失败几十次，反复 setError 同一句话会让用户以为错误在更新。
     * 业务错误（有 HTTP 状态码）语义不明，原样展示、由用户自己关。
     */
    onError(e) {
      if (isTransportError(e)) {
        const first = !offline
        offline = true
        if (first) setText(OFFLINE_MESSAGE)
        return
      }
      setText(String(e?.message || e))
    },
    /**
     * 一次请求成功。返回**本次是否从失联恢复**（调用方据此决定要不要重载首屏数据）。
     *
     * 清横幅时只清失联那一条：真实业务错误留在屏幕上，自动清掉等于把错误藏起来。
     */
    onRecover() {
      if (!offline) return false
      offline = false
      setText((prev) => (prev === OFFLINE_MESSAGE ? '' : prev))
      return true
    },
    /** 当前是否处于失联态（诊断与测试用）。 */
    isOffline: () => offline,
  }
}
