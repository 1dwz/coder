// 提示/错误条的状态 + 自动消失定时器。
//
// 为什么抽成 hook：写入点有近二十处（各请求失败、会话被别处删除、上次任务中断、
// 失联横幅状态机…），而「什么时候该收起来」有两套规则（提示级定时过期、错误级常驻）。
// 规则散在各调用点 ⇒ 每加一个写入点就要重想一遍，漏掉的那处要么永不消失、要么提前消失。
//
// 与 `connectivity.js::createBannerMachine` 的接缝：它的 `setText` 契约是 React
// `setState` 那种「值或 updater 两种入参」（端到端测试 `banner.e2e.mjs` 直接 import 它，
// 契约不能改）。所以本 hook 的 setter 也支持 updater 形式：传函数时以**当前文案**为入参，
// 于是横幅的 `prev => prev === OFFLINE_MESSAGE ? '' : prev`（只清失联那条、保留业务错误）
// 原样可用。

import { useCallback, useEffect, useState } from 'react'
import { INFO_NOTICE_MS, NOTICE_KIND, nextNotice } from './notice.js'

/// @returns {{notice: object|null, setNotice: (text: string|Function, kind?: string) => void,
///            clearNotice: () => void}}
/// `kind` 缺省是 `error`：写入方不特别说明时按错误处理——把错误误标成提示只是不够醒目，
/// 把提示误标成错误则会让人以为出了问题，两者代价不对称。
export function useNotice() {
  const [notice, setNoticeState] = useState(null)

  const setNotice = useCallback((v, kind = NOTICE_KIND.ERROR) => {
    setNoticeState((prev) => {
      const text = typeof v === 'function' ? v(prev ? prev.text : '') : v
      return nextNotice(prev, text, kind, Date.now())
    })
  }, [])

  const clearNotice = useCallback(() => setNoticeState(null), [])

  // 只有提示级挂定时器。写法上按**剩余时长**排程（而不是固定 5 秒），
  // 这样「同一条提示被重复写入」不会把它自己的时限往后推。
  useEffect(() => {
    if (!notice || notice.kind !== NOTICE_KIND.INFO) return undefined
    const left = Math.max(0, INFO_NOTICE_MS - (Date.now() - notice.at))
    const timer = setTimeout(
      // 到期时只清**自己这一条**：期间若有新提示写入，定时器必须放过它
      // （否则旧定时器会把刚出现的新提示一起吞掉）。
      () => setNoticeState((cur) => (cur === notice ? null : cur)),
      left,
    )
    return () => clearTimeout(timer)
  }, [notice])

  return { notice, setNotice, clearNotice }
}
