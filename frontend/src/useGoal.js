// 长期目标（goal）的会话级状态机：拉取 / 开启 / 停止 / 修改 / 删除 / 复位。
//
// 为什么抽成 hook（本文件从 App.jsx 抽出，行为逐条对应）：
// 这几件事要在**多个**入口被调用——切会话、新建会话、回合结束（事件流收尾）、
// 输入区 /goal 命令开启、目标条按钮停止/改/删——而它们共享同一份状态与同一套会话
// 归属判据（`currentIdRef` / `sessionEpochRef`）。散在 App 的几千行里时，任何一处漏掉
// 复位都会留下「上一个会话的目标条」这类跨会话残留。
//
// 会话归属判据（`owner`）与队列/撤销同一手法：拉取是异步的，旧会话的响应可能晚于
// 切会话那一刻到达，渲染处据此只在本会话显示，绝不显示一个不知来自哪个会话的旧目标。

import { useState } from 'react'
import { startGoal, getGoal, pauseGoal, resumeGoal, editGoal, deleteGoal } from './api.js'
import { validateGoalInput, validateGoalEdit } from './goalCard.js'

/// `currentIdRef` / `sessionEpochRef` 由宿主持有（它们也在别处用）；
/// `onSessionsChanged` = 刷新侧栏会话列表（目标的「运行中」标记）；
/// `onError` = 宿主的错误出口（与其它请求同一条提示链路）；
/// `currentMode` = **取当下要提交的模式**（返回 `undefined` = 不指定，由后端按锁定值/默认算）。
///   为什么用函数而不是值：模式选择器是**受控**的，`modeSel` 随用户操作变；
///   传值会在 hook 首次渲染时捕获一份旧值（与 `currentCwdRef` 同一类陷阱）。
///   **不许省略**：不传它会回落到默认全能力，于是「用 /goal 会强制切成默认 mode」
///   （2026-10-15 用户报的缺陷，首轮 run 的 system 与之后的锁定值都被错误地定成默认）。
export function useGoal({ currentIdRef, sessionEpochRef, onSessionsChanged, onError, currentMode }) {
  const [goal, setGoal] = useState(null)
  const [owner, setOwner] = useState(null)              // 归属判据：发起方会话 id
  const [stopping, setStopping] = useState(false)
  const [resuming, setResuming] = useState(false)

  /// 拉取会话最近一条长期目标（任意状态）。
  ///
  /// 返回值是 `Promise<Goal|null>`：**回合收尾处的提示音判据依赖它**
  /// （`goalRoundContinues(goal, endedRunId)`，见 `App.jsx::handleRunEnd`）。
  /// 那里必须在后端 `supervise` 之后拿到**最新**状态，否则「目标达成的最后一轮」会拿到
  /// 收尾前的 `active` 快照、被误判成「还会继续」而静音。既有调用点忽略返回值，零影响。
  ///
  /// 失败**静默清空**（与撤销入口同口径）：拉不到目标就不显示目标条，绝不显示一个
  /// 不知来自哪个会话的旧目标——那比不显示更误导。此时返回 `null`
  /// （调用方的判据随之落回「照常响」，不会静音）。
  async function refresh(sid) {
    const target = sid || currentIdRef.current
    if (!target) { setGoal(null); setOwner(null); return null }
    const myEpoch = sessionEpochRef.current
    try {
      const g = await getGoal(target)
      // 会话代际守卫：await 期间又切走了就丢弃（否则旧响应会盖到新会话上）。
      // 返回值也要跟着作废——那个目标属于别的会话。
      if (sessionEpochRef.current !== myEpoch) return null
      setGoal(g || null)
      setOwner(target)
      return g || null
    } catch {
      if (sessionEpochRef.current !== myEpoch) return null
      setGoal(null)
      setOwner(null)
      return null
    }
  }

  /// 开启长期目标：校验输入 → POST → 打开（后端已建首轮 run）→ 通知宿主刷新会话列表。
  /// 返回是否成功（宿主据此决定是否退出 Goal 输入模式；失败时保留用户已输入的文本）。
  ///
  /// `images` = 随目标描述一起提交的图片。**必须传下去**（2026-10-18 修）：输入区在 Goal
  /// 模式下仍能贴图/选图，旧实现不透传，后端也只能硬编码 `None`，那些图被静默丢弃——
  /// 用户看到缩略图还在、模型却当它不存在，且没有任何报错。
  async function start(objective, images) {
    const sid = currentIdRef.current
    if (!sid) return false
    const v = validateGoalInput(objective)
    if (!v.ok) { onError?.(new Error(v.error)); return false }
    const myEpoch = sessionEpochRef.current
    try {
      // 带上用户当前选的模式（与会话锁定同一口径）：goal 首轮也是一次任务提交，
      // 不传 = 后端按默认全能力处理 + 把会话锁成它——正是用户报的「用 goal 被强制切成默认 mode」。
      const mode = typeof currentMode === 'function' ? currentMode() : undefined
      // 只带后端认识的字段（本地预览用的 url 等不该进请求体），与 `composeSubmitContent` 同口径。
      const imgs = Array.isArray(images)
        ? images.map(({ mime, data }) => ({ mime, data }))
        : undefined
      const g = await startGoal(sid, v.objective, mode, imgs)
      if (sessionEpochRef.current !== myEpoch) return true   // 期间切走了：后端已开启，只是不在本视图挂状态
      setGoal(g)
      setOwner(sid)
      onSessionsChanged?.()
      refresh(sid)
      return true
    } catch (e) {
      if (sessionEpochRef.current !== myEpoch) return false
      onError?.(e)
      return false
    }
  }

  /// 暂停目标：goal → paused + 取消当前轮 run（后端一次完成，前端不必分两步）。
  /// 判据是 `g.id`（不是会话 id）：暂停的是这一条目标本身。
  ///
  /// 与「删除」的差别：暂停可恢复且保留轮次/用量；真心放弃走删除（后端先 cancel 再删行）。
  /// 暂停释放会话活跃位，队列可能立刻推进，所以成功后要通知宿主刷新会话列表。
  async function pause(g) {
    if (!g?.id) return
    setStopping(true)
    try {
      const updated = await pauseGoal(g.id)
      setGoal(updated)
      onSessionsChanged?.()
    } catch (e) {
      onError?.(e)
    } finally {
      setStopping(false)
    }
  }

  /// 恢复目标：paused → 原地续跑；其余未达成终态 → 新周期（后端一次完成）。
  /// `note` = 给模型的一句话（`<user_note>` 注入），省略则不注入。
  ///
  /// 与 `stop` 同构：判据是 `g.id`（针对这一条目标）；失败走 `onError`（notice 链路），
  /// 目标条保持原状态——恢复失败时绝不能让卡片看起来「已经在跑了」。
  /// 成功后必须通知宿主刷新会话列表（侧栏的「运行中」标记）与重拉目标。
  async function resume(g, note) {
    if (!g?.id) return false
    setResuming(true)
    try {
      const updated = await resumeGoal(g.id, note)
      setGoal(updated)
      onSessionsChanged?.()
      return true
    } catch (e) {
      onError?.(e)
      return false
    } finally {
      setResuming(false)
    }
  }

  /// 修改目标描述（目标条「修改目标」）。只允许改进行中的目标（后端 409 兜底）。
  /// 返回是否成功（失败时模态保留文本与报错出口）。
  async function edit(g, objective) {
    if (!g?.id) return false
    const v = validateGoalEdit(objective)
    if (!v.ok) { onError?.(new Error(v.error)); return false }
    try {
      const updated = await editGoal(g.id, v.objective)
      setGoal(updated)
      return true
    } catch (e) {
      onError?.(e)
      return false
    }
  }

  /// 删除目标：活跃目标后端会先停止当前轮；成功后本地同步清空卡片。
  async function remove(g) {
    if (!g?.id) return false
    try {
      await deleteGoal(g.id)
      // 只清自己这条：await 期间目标可能已被推进/替换，别把新状态误清掉。
      setGoal((cur) => (cur?.id === g.id ? null : cur))
      onSessionsChanged?.()
      return true
    } catch (e) {
      onError?.(e)
      return false
    }
  }

  /// 切会话 / 新建会话：清空（不跨会话残留）。
  /// 调用方随后按**目标会话**调一次 `refresh(sid)`——本函数只负责清，不做拉取。
  function reset() {
    setGoal(null)
    setOwner(null)
  }

  return {
    goal, owner, stopping, resuming,
    refresh, start, pause, edit, remove, resume, reset,
  }
}
