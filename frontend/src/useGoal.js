// 长期目标（goal）的会话级状态机：拉取 / 开启 / 停止 / 复位。
//
// 为什么抽成 hook（本文件从 App.jsx 抽出，行为逐条对应）：
// 这几件事要在**多个**入口被调用——切会话、新建会话、回合结束（事件流收尾）、
// 输入区按钮开面板——而它们共享同一份状态与同一套会话归属判据
// （`currentIdRef` / `sessionEpochRef`）。散在 App 的几千行里时，任何一处漏掉复位
// 都会留下「上一个会话的目标条」这类跨会话残留，而前端**没有编译期标识符检查**
// 之外的门禁能发现它（见 `.coder/memory/长期目标功能.md`）。
//
// 会话归属判据（`owner`）与队列/撤销同一手法：拉取是异步的，旧会话的响应可能晚于
// 切会话那一刻到达，渲染处据此只在本会话显示，绝不显示一个不知来自哪个会话的旧目标。

import { useState } from 'react'
import { startGoal, getGoal, cancelGoal } from './api.js'
import { validateGoalInput } from './goalCard.js'

/// `currentIdRef` / `sessionEpochRef` 由宿主持有（它们也在别处用）；
/// `onSessionsChanged` = 刷新侧栏会话列表（目标的「运行中」标记）；
/// `onError` = 宿主的错误出口（与其它请求同一条提示链路）。
export function useGoal({ currentIdRef, sessionEpochRef, onSessionsChanged, onError }) {
  const [goal, setGoal] = useState(null)
  const [owner, setOwner] = useState(null)              // 归属判据：发起方会话 id
  const [panelOpen, setPanelOpen] = useState(false)     // 开启目标面板
  const [starting, setStarting] = useState(false)
  const [stopping, setStopping] = useState(false)
  const [error, setError] = useState('')                // 开启失败的原因（给面板显示）

  /// 拉取会话最近一条长期目标（任意状态）。
  ///
  /// 失败**静默清空**（与撤销入口同口径）：拉不到目标就不显示目标条，绝不显示一个
  /// 不知来自哪个会话的旧目标——那比不显示更误导。
  async function refresh(sid) {
    const target = sid || currentIdRef.current
    if (!target) { setGoal(null); setOwner(null); return }
    const myEpoch = sessionEpochRef.current
    try {
      const g = await getGoal(target)
      // 会话代际守卫：await 期间又切走了就丢弃（否则旧响应会盖到新会话上）
      if (sessionEpochRef.current !== myEpoch) return
      setGoal(g || null)
      setOwner(target)
    } catch {
      if (sessionEpochRef.current !== myEpoch) return
      setGoal(null)
      setOwner(null)
    }
  }

  /// 开启长期目标：校验输入 → POST → 打开（后端已建首轮 run）→ 通知宿主刷新会话列表。
  ///
  /// 首轮 run 由后端创建并立即后台执行，宿主那边的 `GET /api/sessions/:id/active-run`
  /// （打开会话时已做）+ 事件流订阅共同驱动；目标开启后「进行中」状态由目标条显示，
  /// 用户不必盯着消息流。
  async function start(objective, doneWhen) {
    const sid = currentIdRef.current
    if (!sid) return
    const v = validateGoalInput(objective, doneWhen)
    if (!v.ok) { setError(v.error); return }
    const myEpoch = sessionEpochRef.current
    setStarting(true)
    setError('')
    try {
      const g = await startGoal(sid, v.objective, v.doneWhen)
      if (sessionEpochRef.current !== myEpoch) return   // 期间切走了：不把旧会话的目标挂到新会话
      setGoal(g)
      setOwner(sid)
      setPanelOpen(false)
      onSessionsChanged?.()
      refresh(sid)
    } catch (e) {
      if (sessionEpochRef.current !== myEpoch) return
      setError(String(e?.message || e))
    } finally {
      setStarting(false)
    }
  }

  /// 停止目标：goal → cancelled + 取消当前轮 run（后端一次完成，前端不必分两步）。
  /// 判据是 `g.id`（不是会话 id）：停止的是这一条目标本身。
  async function stop(g) {
    if (!g?.id) return
    setStopping(true)
    try {
      const updated = await cancelGoal(g.id)
      setGoal(updated)
    } catch (e) {
      onError?.(e)
    } finally {
      setStopping(false)
    }
  }

  /// 切会话 / 新建会话：清空（不跨会话残留），面板与错误一并收起。
  /// 调用方随后按**目标会话**调一次 `refresh(sid)`——本函数只负责清，不做拉取。
  function reset() {
    setGoal(null)
    setOwner(null)
    setPanelOpen(false)
    setError('')
  }

  return {
    goal, owner, panelOpen, setPanelOpen, starting, stopping, error, setError,
    refresh, start, stop, reset,
  }
}
