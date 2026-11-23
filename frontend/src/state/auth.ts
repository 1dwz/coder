import { useCallback, useEffect, useState } from 'react'

import { AUTH_REQUIRED_EVENT, api } from '@/api/client'
import { stripTokenHash, tokenFromHash } from '@/state/lanLink'

/**
 * 局域网口令门的接线（state 层：调 api、管状态；不渲染）。
 *
 * 两个来源会打开这道门，都必须接上：
 *
 * 1. **任一 API 返回 401**（`AUTH_REQUIRED_EVENT`，由 `api/client.ts` 的 `request`
 *    统一广播）。不在各调用点分别分支的理由见那里的注释：首屏是并行拉三批，逐处
 *    分支必漏一处，而漏掉的那处只显示「加载失败」。
 * 2. **`#t=<口令>` 扫码进来但口令换不到 Cookie**（多半是口令轮换前截的图）。
 *    这时要把原因带进门里，否则用户对着空表单只会想「我明明扫了」。
 *
 * ## 扫码链路的三条约束
 *
 * - 口令只从**哈希**读（不读查询串）：哈希只在浏览器本地，永不发给服务端。
 * - 读到**立刻**从地址栏抹掉（`stripTokenHash`）：否则它进浏览历史与书签。
 * - 在途时**压住口令门**（`pending`）：否则会「先要求输口令、一秒后自己进去」，
 *   用户以为口令门坏了。校验通过**整页重载**：首屏那批请求全部失败过，
 *   只拆掉门口那一层会留下一片空白。
 */
export function useAuthGate(): {
  /** 是否需要出示口令（401 或扫码失败） */
  needsToken: boolean
  /** 扫码失败的原因（作为口令门的 `initialError`） */
  scanError: string
  /** 扫码登录请求在途：此时不弹口令门 */
  scanPending: boolean
  /** 提交口令；成功后整页重载，失败时抛错（文案由 API 层给可读原因） */
  submit: (token: string) => Promise<void>
} {
  /**
   * 扫码口令与「在途」状态。
   *
   * 初值一次性读哈希：那必须发生在**渲染之前**（哪怕一帧），否则地址栏里的口令可能
   * 被截图或写进历史。
   */
  const [scanToken, setScanToken] = useState(() => tokenFromHash(window.location.hash))
  /**
   * 「又收到一次扫码口令」的计数，专供登录 effect 作依赖。
   *
   * 不能拿 `scanToken` 的变化代表「又收到一次」：重复粘**同一条**链接时它取到相同
   * 字符串，React 对相同 state 值 bail out，登录 effect 不重跑；而监听器已经把
   * `scanPending` 置真、`needsToken` 置假，于是既没有请求在途、也没有失败回调会
   * 把它们改回来——口令门（`needsToken && !scanPending`）永久消失。计数每次 +1
   * 保证 effect 一定重跑，失败回调照旧负责复位 `scanPending`。
   */
  const [scanNonce, setScanNonce] = useState(0)
  const [scanError, setScanError] = useState('')
  const [scanPending, setScanPending] = useState(() => tokenFromHash(window.location.hash) !== '')
  const [needsToken, setNeedsToken] = useState(false)

  // 401 广播 → 开门。挂载一次即可（事件名与广播点在 api/client.ts）。
  useEffect(() => {
    const onAuthRequired = () => setNeedsToken(true)
    window.addEventListener(AUTH_REQUIRED_EVENT, onAuthRequired)
    return () => window.removeEventListener(AUTH_REQUIRED_EVENT, onAuthRequired)
  }, [])

  /**
   * **同页面的 hash 变化也要接**。
   *
   * 为什么不能只靠挂载时的初值（2026-11 实测）：页面已经打开时（比如口令门正开着，
   * 用户把扫码链接粘进地址栏，或从浏览历史回到那条链接），改 hash **不重新加载文档**，
   * 于是挂载逻辑永不重跑——地址栏里躺着一条带口令的链接、界面一动不动。
   * 手机扫码通常是新开页面（能走到挂载路径），但「粘贴链接」这条路走不到。
   */
  useEffect(() => {
    const onHashChange = () => {
      const t = tokenFromHash(window.location.hash)
      if (!t) return
      setScanToken(t)
      // 递增而不是只 setScanToken：同一条链接粘第二次时字符串没变，effect 不会重跑
      setScanNonce((n) => n + 1)
      setScanPending(true)
      setScanError('')
      setNeedsToken(false)
    }
    window.addEventListener('hashchange', onHashChange)
    return () => window.removeEventListener('hashchange', onHashChange)
  }, [])

  useEffect(() => {
    if (!scanToken) return
    // 口令已进内存：立刻抹掉地址栏那一份。`replaceState` 不触发导航、不留历史条目，
    // 也不会再触发一次 hashchange（那正是我们要的：只抹一次）。
    if (window.location.hash) {
      window.history.replaceState(null, '', stripTokenHash(window.location.href))
    }
    let alive = true
    api.login(scanToken).then(
      () => {
        if (alive) window.location.reload()
      },
      (e: unknown) => {
        if (!alive) return
        setScanError(e instanceof Error ? e.message : String(e))
        setScanPending(false)
        setNeedsToken(true)
      },
    )
    return () => {
      alive = false
    }
    // `scanNonce` 只用来「让同一条口令也能再触发一次」，本身不参与登录；
    // 放进依赖是这里的全部目的，删掉它就会退回「重贴同一链接卡死」。
  }, [scanToken, scanNonce])

  const submit = useCallback(async (token: string) => {
    await api.login(token)
    window.location.reload()
  }, [])

  return { needsToken, scanError, scanPending, submit }
}
