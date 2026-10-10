// 子代理卡片的活动归约：把子代理**子会话**的 run 事件折成「工具调用清单 + 输出」。
//
// 为什么需要单独一层（纯函数、可被 node 单测直接 import）：
// 子任务卡此前只有两个数据源——工具入参（派发了什么）与整批返回的 result（最终文本）。
// 运行期间用户看不到子代理**在做什么**（界面上只有一句「Task is running」）；而
// 「子代理自己写了什么结论」也只以一大段纯文本铺在卡片里，既看不到它调了哪些工具，
// 也无法判断这段输出是怎么来的。
//
// 数据来源是子代理**子会话**的事件流（`GET /api/runs/:id/events`）：子代理在独立子会话里
// 跑真实任务，其 `tool_start` / `tool_result` 与主 agent 完全同形。因此卡片只需订阅
// 「该子会话当前活跃 run」的事件流即可拿到实时进展——**不需要后端为前端新增事件**，
// 也不需要把子代理的中间过程写进主会话。
//
// 归约规则（与主对话的 `messages` 列表**同形**，便于复用同一套展示口径）：
// - `tool_start` 追加一条 `{ call_id, tool, args, running: true }`；
// - `tool_result` 按 `call_id` 就地补 `result` / `elapsed_ms` / `running: false`；
//   找不到对应 call_id 时（事件流从中间接上、或后端重放边界）**追加**一条，
//   宁可多一行也不静默丢弃——丢了用户就以为「这个工具没跑」。
// - `delta` 累积正文，用于「子代理正在写什么」的实时预览。
//
// 纯函数、不可变：返回新数组/新对象，供 React 直接比较引用（卡片是 memo 组件）。

/// 活动清单最多保留多少条工具调用。
///
/// 存在的理由：子代理可能跑几十轮工具（探索类任务实测上百次 read_file/list_dir），
/// 卡片是概览视图、不是日志查看器；无限增长会让卡片高度失控并让每次事件都重建大数组。
/// 保留**最后** N 条（最新的才是有用的），并额外给出被折叠的条数供界面如实说明。
export const MAX_ACTIVITY_ITEMS = 50

/// 单条工具结果在卡片里预览的字符上限。
///
/// 与 `toolCards.jsx` 里通用工具行的 `MAX_BODY_CHARS` 同口径（够看清结论即可），
/// 完整内容仍在数据库里——卡片截断处会显式标注，不让用户以为这就是全部。
export const ACTIVITY_PREVIEW_CHARS = 4000

/// 空活动态（供组件初值 / 复位使用；避免每处各写一个字面量对象）。
export const EMPTY_ACTIVITY = { items: [], text: '', dropped: 0 }

/// 一个事件的**类型**是否属于「子代理活动」。
///
/// 只认这三类：`tool_start` / `tool_result` / `delta`。其余（usage / reasoning /
/// block_* / subagent_* / done 等）与本卡片无关，调用方据此避免无谓的 setState。
export function isActivityEvent(ev) {
  const t = ev && ev.type
  return t === 'tool_start' || t === 'tool_result' || t === 'delta'
}

/// 把一条事件并入活动态，返回**新的**活动态对象。
///
/// 无变化时返回**原对象**（引用不变）：调用方可据此跳过 setState，
/// 长任务里每帧都有事件，无谓的 setState 会让整张卡片重建。
///
/// @param {{items: Array, text: string, dropped: number}} state 上一状态（`EMPTY_ACTIVITY` 或本函数返回值）
/// @param {object} ev 子会话 run 事件（形状同主会话：`{type, call_id, tool, args, result, ...}`）
/// @returns {{items: Array, text: string, dropped: number}}
export function reduceActivity(state, ev) {
  const base = state || EMPTY_ACTIVITY
  if (!isActivityEvent(ev)) return base
  if (ev.type === 'delta') {
    const chunk = typeof ev.text === 'string' ? ev.text : ''
    if (!chunk) return base
    return { ...base, text: `${base.text || ''}${chunk}` }
  }
  const items = Array.isArray(base.items) ? base.items : []
  const dropped = Number.isFinite(base.dropped) ? base.dropped : 0
  if (ev.type === 'tool_result') {
    const callId = ev.call_id
    const idx = items.findIndex((it) => it && it.call_id && callId && it.call_id === callId)
    if (idx >= 0) {
      const next = [...items]
      next[idx] = {
        ...next[idx],
        result: ev.result,
        elapsed_ms: ev.elapsed_ms,
        running: false,
      }
      return { ...base, items: next }
    }
    // 找不到配对的 tool_start：这条结果仍然要落地（见文件头说明）。
    // 它计入的是「保留窗口」而非「被挤掉」，故按普通新增处理。
    const appended = [...items, resultItem(ev)]
    return { ...base, ...trimActivity(appended, dropped) }
  }
  // tool_start
  const callId = ev.call_id
  // 同一 call_id 重复到达（SSE 从 since=0 重放后又被实时推一次）：合并而不是重复加行，
  // 否则界面上同一个命令会出现两行。
  if (callId && items.some((it) => it && it.call_id === callId)) return base
  const started = { call_id: callId || `anon-${items.length}`, tool: ev.tool || '', args: ev.args, running: true }
  return { ...base, ...trimActivity([...items, started], dropped) }
}

/// 结果条目：运行期订阅中断（或从中间接上）时只能拿到 result 而拿不到 args，
/// 仍按同一形状产出，缺失的字段留空——界面据此显示「（参数未知）」而不是渲染坏卡片。
function resultItem(ev) {
  return {
    call_id: ev.call_id || `anon-result-${ev.tool || ''}`,
    tool: ev.tool || '',
    args: undefined,
    result: ev.result,
    elapsed_ms: ev.elapsed_ms,
    running: false,
  }
}

/// 截断活动清单到上限，保留**最后** N 条；被挤掉的部分累加进 `dropped`。
///
/// 被折叠的条数必须能被界面读到（`dropped`），否则用户看到的是「只有 50 次工具调用」——
/// 一个被静默截断的假读数。
function trimActivity(items, dropped) {
  if (items.length <= MAX_ACTIVITY_ITEMS) return { items, dropped }
  const cut = items.length - MAX_ACTIVITY_ITEMS
  return { items: items.slice(cut), dropped: dropped + cut }
}

/// 取工具调用的展示名（未知工具回落原字面值，绝不显示空串）。
export function activityToolLabel(item) {
  const name = item && typeof item.tool === 'string' ? item.tool : ''
  return name || '工具'
}

/// 取工具结果的可读文本（`output` 优先，其次 `error`，最后原样 JSON）。
///
/// 判据与 `toolCards.jsx::ToolRow` 一致：后端工具结果统一是 `{ok, output|error}`，
/// 但外部工具（MCP/插件）可能只回结构化内容——那时整体 JSON 化展示，
/// 而不是渲染一个空白块。
export function activityResultText(item) {
  const res = item && item.result
  if (res == null) return ''
  if (typeof res === 'string') return res
  if (typeof res === 'object') {
    if (typeof res.output === 'string' && res.output) return res.output
    if (typeof res.error === 'string' && res.error) return res.error
    try { return JSON.stringify(res, null, 2) } catch { return '' }
  }
  return String(res)
}

/// 结果是否失败（`ok === false`）。缺 `ok` 字段的外部工具结果按成功处理——
/// 不谎报失败（多数外部工具并不回 `ok`）。
export function activityFailed(item) {
  const res = item && item.result
  return !!(res && typeof res === 'object' && res.ok === false)
}

/// 子任务卡要展示的**正文**：三个来源按优先级取第一个非空。
///
/// 存在的理由（真实缺陷）：卡片原先只读 `result.result`（整批结果里的字段），于是
/// 「整批还没回来」或「该项最终落入异常终止」时一律显示「（子代理未返回正文输出）」——
/// 可正文其实就在另外两处，用户看到的是一句**与事实相反的谎报**。
///
/// 优先级与理由：
/// 1. `result.result`：整批结果的权威正文（正常路径，最完整）；
/// 2. `summary`（`subagent_done` 进度块的 `data.summary`）：终态事件携带的正文。
///    整批结果尚未收拢时，这是唯一已有的权威文本；
/// 3. `activityText`：子会话事件流累积的 delta，运行期间唯一可见的正文。
///
/// 全空才返回 `''`，由调用方显示「未返回正文输出」。
export function subagentResultText({ result, summary, activityText } = {}) {
  if (typeof result?.result === 'string' && result.result) return result.result
  if (typeof summary === 'string' && summary) return summary
  if (typeof activityText === 'string' && activityText) return activityText
  return ''
}
// 反向对照锚点：注释掉上面两档回落（只留 result.result）时本文件用例必须变红。
// 反向对照锚点：注释掉上面两档回落（只留 result.result）时本文件用例必须变红。
