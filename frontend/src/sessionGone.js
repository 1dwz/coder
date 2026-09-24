// 「当前会话是不是已经在别处被删掉了」的判定。
//
// 单独成模块的理由：这段规则的后果是**破坏性的**（判定为「已删除」就会清空用户正在看的
// 会话视图），而最容易搞错的恰恰是三态里的第三态 —— 探针失败返回的 `null` 既不是「在」
// 也不是「没了」，是「不知道」。把「不知道」当成「已删除」，用户会在后端重启的那几秒里
// 凭空丢掉自己的界面。这种判据必须能被单测钉住，所以不留在组件闭包里。

/**
 * 这一轮列表里没看到当前会话，要不要去向后端确认一次？
 *
 * `absent` 由调用方算（`!list.some(s => s.id === currentId)`）：**缺席不等于已删除** ——
 * 刚创建的会话可能赶不上这一轮列表请求，历史会话也可能被后端 500 行上限截断在列表外。
 */
export function shouldProbe({ currentId, absent, probedId }) {
  if (!currentId || !absent) return false
  return probedId !== currentId   // 同一个会话只问一次，别在轮询里反复问
}

/**
 * 探针结果 → 动作。返回 `'drop'`（复位视图）或 `'none'`（什么都不做）。
 *
 * `probe === null`（失联 / 5xx / 口令过期）走 `'none'` 是本函数存在的全部意义。
 * `stillCurrent` 用于挡掉「探针在途时用户自己切走了会话」的竞态。
 */
export function probeAction({ probe, stillCurrent }) {
  if (probe !== false) return 'none'
  if (!stillCurrent) return 'none'
  return 'drop'
}
