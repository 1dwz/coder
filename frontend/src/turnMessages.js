// 回合内的工具行插入与气泡切换（纯函数，可单测）。
//
// 为什么必须单独成模块（真实缺陷，已实测复现于线上）：
//   这段逻辑原先内联在 `App.jsx` 的 `tool_start` 分支里，而它有一条**下标陷阱**——
//   `splice(idx, 0, toolRow)` 把工具行插在 `idx`，原 assistant 气泡因此下移到 `idx + 1`。
//   旧实现紧接着读 `copy[idx].content` 判断「当前气泡有没有正文」，读到的其实是刚插入的
//   工具行（它没有 `content`），判据恒为假，于是「冻结旧气泡 + 新建空气泡」整段失效：
//   本轮与后续每一轮的正文都被依次追加进**同一个**气泡，中间没有任何分隔。
//
//   用户可见形态（实测）：一次多轮任务里，第 1 轮与第 3 轮的正文被拼成
//   `AAA 第一段BBB 第二段` 这样一段无分隔的长文；因为轮与轮之间的边界消失，看上去
//   就像「任务没说清结论就意外结束了」。DB 里其实是**两条独立行**（写入侧无误），
//   纯属渲染侧把多行合成了一段——所以刷新（从 DB 重建）后反而正常。
//
// 目标顺序（权威基准是 F5 后的 DB 重建视图，两者必须一致）：
//   每一轮 = 「本轮正文气泡 → 该轮的若干工具行」，下一轮正文落在**工具行之后**的新气泡里。
//   实测确认（同一会话、同一消息）DB 与重载视图里 assistant 正文都在其工具卡**之前**，
//   而流式期旧实现渲染成工具卡在前，正是「刷新后顺序都变了」的兄弟症状。
//
// 放在 `.js` 而非内联在 `.jsx`：本项目前端测试用 `node src/*.test.mjs` 直接跑，
// 没有 JSX 转译。纯函数抽出来，测试测的就是线上真正跑的那一份，而不是抄一份实现。
// （同理见 `streamFinalize.js` / `messageDecorate.js` 的模块说明。）

/**
 * 插入一条工具行，并把「本轮后续正文」安置到工具行之后。
 *
 * 两种形态（都以「本轮正文在工具卡之前、下轮正文在工具卡之后」为准）：
 *
 * - **当前气泡已有正文**：冻结它，工具行插在它**之后**，再在其后开一个空气泡作为
 *   下一轮的流式目标。得到 `[本轮正文, 工具行, 新气泡]`。
 * - **当前气泡还是空的**（模型没说话就调工具，或本轮已插入过工具行）：工具行插在它
 *   **之前**，指针不动。得到 `[工具行…, 空气泡]`——空气泡留在末尾，下一轮正文依旧
 *   落在工具卡下方；连续多个工具行也**保持原序**（每次都插在同一个空气泡之前）。
 *
 * 为什么不一律「插在之后 + 开新气泡」：并行工具调用会在工具行之间夹出一串空气泡，
 * 使 `messageDecorate.js` 的「连续 tool 归为一组」判据失配（线上的「本轮 N 个工具
 * 并行执行」分组头会消失，而刷新后又有——又一处流式/重载不一致）。
 *
 * @param {Array} messages 当前消息列表（不被修改）
 * @param {string|null} currentAssistantId 当前流式 assistant 气泡的 id（可能已失效）
 * @param {object} opts
 * @param {string} opts.turnId 回合标识（构造稳定且唯一的 React key 用）
 * @param {string} [opts.callId] 工具调用 id（后端下发；缺失时退化为序号 key）
 * @param {string} opts.toolName 工具名
 * @param {string} opts.toolArgs 工具参数（**已序列化**的 JSON 字符串，原样展示）
 * @param {number} opts.keySeq 本回合单调递增的序号（构造 key，见下）
 * @param {boolean} [opts.hasStartedAt] 是否附加 `started_at`
 * @param {number} [opts.startedAt] 工具开始时刻（`opts.hasStartedAt` 为真时写入）
 * @param {string} [opts.runId] 本回合所属 run（交互式工具提交答案要用）
 * @returns {{messages: Array, assistantId: string|null, applied: boolean}}
 *   `applied=false` 表示当前气泡已不在列表里（指针失效）——调用方应保持原状态不变。
 *
 * key 的稳定性（勿改成 `Date.now()`）：新建的空气泡一旦有 key，后续所有 delta 都必须
 * 复用它，key 变化会让节点被销毁重建、整块 markdown DOM 重挂载（肉眼可见的闪屏）。
 * 而同一毫秒内连续插入两条工具行（并行工具调用）时 `Date.now()` 会给出**相同**的 key，
 * 故用调用方维护的单调递增计数器。
 */
export function beginToolRound(messages, currentAssistantId, opts) {
  const {
    turnId, callId, toolName, toolArgs, keySeq,
    hasStartedAt, startedAt, runId,
  } = opts

  const list = Array.isArray(messages) ? messages : []
  const idx = list.findIndex((m) => m && m.id === currentAssistantId)
  if (idx < 0) return { messages: list, assistantId: currentAssistantId, applied: false }

  const bubble = list[idx]
  const hasText = ((bubble.content) || '').length > 0

  const toolRow = {
    id: callId ? `t-${turnId}-${callId}` : `t-${turnId}-n${keySeq}`,
    role: 'tool',
    call_id: callId,
    tool_name: toolName,
    tool_args: toolArgs,
    running: true,
    run_id: runId,
  }
  if (hasStartedAt) toolRow.started_at = startedAt

  const copy = [...list]

  if (!hasText) {
    // 空气泡：工具行插在它之前，指针不动。空气泡留在末尾——下一轮正文因此仍然落在
    // 工具卡**下方**（与 F5 一致），且连续工具行按调用顺序排列。
    copy.splice(idx, 0, toolRow)
    return { messages: copy, assistantId: currentAssistantId, applied: true }
  }

  // 有正文：冻结本轮气泡，工具行紧随其后，再开一个空气泡承接下一轮正文。
  copy[idx] = { ...bubble, streaming: false }
  copy.splice(idx + 1, 0, toolRow)
  const nextId = `a-${turnId}-n${keySeq}`
  copy.splice(idx + 2, 0, { id: nextId, role: 'assistant', content: '', streaming: true })
  return { messages: copy, assistantId: nextId, applied: true }
}
