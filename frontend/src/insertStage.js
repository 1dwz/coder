// 「运行中插入」的两档状态与落位（纯函数，可单测）。
//
// ## 为什么必须单独成模块
//
// 这段逻辑原先内联在 `App.jsx` 的 `input_inserted` 分支里，而它同时管三件事，
// 每一件错了都只表现为「界面看着不对」（不会有异常、不会有日志）：阶段标记、落位锚点、
// 去重。放 `.js` 里才能被 node 单测直接 import —— 本项目前端测试无 JSX 转译，
// 内联在 `.jsx` 里的逻辑只能靠静态扫源码来守（那挡不住「判据写反」这类错误）。
//
// ## 两档状态：界面上的区分就是「模型到底看到了没有」
//
// - `pending`：已落库 `run_inputs`、等 agent 走到轮边界 → 「⏳ 已提交，等待生效」。
//   模型**尚未看到它**，而这段窗口可能长达一整轮 LLM 请求（工具多时是几分钟）。
// - `inserted`：已并入上下文 → 「↩ 任务执行中插入」。只有后端 `input_inserted` 事件能确认。
//
// 旧实现从提交那一刻就打 `inserted`：在**最长**的那段等待里，界面陈述的是一件尚未发生的事，
// 用户会以为模型已经收到纠偏而它其实还没有。
//
// ## 落位锚点必须在**注入那一刻**取，不能取提交时
//
// `insertAnchor` = 那一刻已产生的 block 数，决定这条气泡被钉在本轮第几个 block 之后。
// 提交与真正注入之间隔着一整轮 LLM 请求，而那一轮产生的 block 在 DB 里排在插入消息
// **之前**（实测上游请求的角色序列：`system,user,assistant,user,user`）。
// 用提交时的锚点，实时视图会把这轮输出排在插入气泡**之后**，刷新（按 DB 重建）后又变样 ——
// 而「流式期顺序必须与 F5 后一致」是本仓铁律。
//
// 反向对照：把注入时的锚点换成提交时的锚点，`insertStage.test.mjs` 里
// 「锚点取注入时刻」那条即红（浏览器侧同一现象已实测）。

/// 用户中途插入的 `messages.kind`（后端 `db::INPUT_MESSAGE_KIND`）。
/// 由 `insertStage.test.mjs` 跨语言比对 Rust 字面量，改名即红。
/// 后台任务回注的 kind 不在此重复定义：唯一来源是 `backgroundTaskText.js::BACKGROUND_TASK_KIND`。
export const INPUT_KIND = 'input'

/**
 * 提交插入时的**乐观气泡**（阶段 = 待生效）。
 *
 * @param {object} p
 * @param {string} p.localId 本地临时 id（服务端返回后对齐为真实 message id）
 * @param {string} p.content 正文（含 @引用）
 * @param {string} [p.images] 图片 JSON 串（无图时省略）
 * @param {number} p.anchor 提交时已产生的 block 数（仅作兜底，注入时会被覆盖）
 * @returns {object} 可直接 push 进 `messages` 的消息项
 */
export function pendingInsertMessage({ localId, content, images, anchor }) {
  const m = {
    id: localId,
    role: 'user',
    content,
    pending: true,
    // 属于**本轮之后**的上下文：`ThreadPane` 据此不把它当「本轮用户输入」
    // （否则本轮已产生的输出会被截断在它之前）。
    mid_turn: true,
    insertAnchor: anchor,
  }
  if (images) m.images = images
  return m
}

/**
 * 把 `input_inserted` 事件并进消息列表（阶段 → 已插入，并落位到 `anchorNow`）。
 *
 * 三种情形（**顺序即优先级**）：
 * 1. 已有同一 `message_id` 的**已确认**行（`kind` 与事件一致且非 `pending`）→ 原样返回。
 *    重放（`since=0` 会把整段事件日志再发一遍）走到这里必须真正幂等，不得重写锚点。
 *    注意**不能**把它排到乐观匹配之后：`handleInsert` 在 POST 返回时已把真实 id 落到乐观
 *    气泡上，两者同 id 、同 kind、正文也相同——判据必须补一条「非 pending」才分得开。
 * 2. 本端有同名乐观气泡（`pending` / `inserted` 且正文相同）→ 就地升级为「已插入」并修正落位；
 * 3. 都没有（**另一台设备插入的**，或后台任务回注）→ 插在流式 assistant 气泡之前。
 * 第 3 种必须也带上 `anchorNow`：漏了它这条会落进 `midsTail` 兜底、漂到 blocks 末尾，
 * 与 DB 里的位置（上一轮输出之后）不符。
 *
 * ## `kind` 必须取事件里的那一份（不得写死 `input`）
 *
 * 同一个事件承载两种来源：用户纠偏（`input`）与后台任务回注（`background_task`）。
 * 旧实现无条件写 `kind:'input', inserted:true`，于是后台任务结果在**实时视图**里被渲染成
 * 「↩ 任务执行中插入」虚线气泡，F5 后由 DB 重建才变回折叠卡片——同一个事实两种形态，
 * 且界面把宿主代写的结果说成了用户自己插的话（不实）。现在 kind 直接跟着后端走，
 * 实时与 F5 两条路径的 kind 必然相同，渲染形态也就相同。
 *
 * `inserted` 只对 `input` 有意义（它是「两档状态」的升级版标记）：后台任务回注没有
 * 「用户刚提交」这一档，不得给它打这个标记，否则解析失败退化时会被当成插入气泡。
 *
 * @param {Array} prev 当前消息列表
 * @param {object} ev `input_inserted` 事件（`{ message_id, content, images, kind }`）
 * @param {number} anchorNow **注入那一刻**已产生的 block 数
 * @returns {Array} 新列表
 */
export function applyInputInserted(prev, ev, anchorNow) {
  const list = Array.isArray(prev) ? prev : []
  // 事件里的 kind：旧后端 / 旧事件日志**不带**这个字段，此时为 undefined（不是 `input`）。
  // 区分「没带」与「带了 input」很重要：没带时不得拿 input 去覆盖 DB 行已有的 kind。
  const evKind = typeof ev?.kind === 'string' && ev.kind ? ev.kind : undefined
  const kind = evKind || INPUT_KIND
  const isInsert = kind === INPUT_KIND
  // 幂等判据以 **message_id** 为准（id 才是同一条消息的唯一身份），kind 只用来决定要不要修正。
  // 旧实现要求「id 与 kind 同时相等」，于是升级窗口里（事件日志是旧后端写的、不带 kind，
  // 回落成 input）与 DB 行（kind=background_task）**认不出是同一条** → 追加第二行：
  // 实测线上同一条后台任务结果同时出现「卡片」与「↩ 任务执行中插入」气泡各一份（id 集合一致）。
  const sameId = list.find((m) => m && m.id === ev.message_id)
  if (sameId && !sameId.pending) {
    // 事件没带 kind → 保留库里那份（它是落库事实），不得降级成 input 气泡
    if (!evKind || sameId.kind === evKind) return list
    const copy = [...list]
    copy[list.indexOf(sameId)] = {
      ...sameId,
      kind: evKind,
      inserted: evKind === INPUT_KIND || undefined,
      mid_turn: true,
    }
    return copy
  }
  const optimistic = list.findIndex(
    (m) => m && m.role === 'user' && (m.inserted || m.pending) && m.content === ev.content,
  )
  if (optimistic >= 0) {
    const copy = [...list]
    copy[optimistic] = {
      ...copy[optimistic],
      id: ev.message_id,
      kind,
      inserted: isInsert || undefined,
      pending: false,
      mid_turn: true,
      insertAnchor: anchorNow,
    }
    return copy
  }
  // 同 id 但正文也对不上（极少见：乐观气泡带的是含 @引用的增强正文）：
  // **不得**再追加一行——同 id 两行会撞 React key，表现为整块闪屏（本仓实测过的形态）。
  if (sameId) return list
  const item = {
    id: ev.message_id,
    role: 'user',
    content: ev.content,
    kind,
    inserted: isInsert || undefined,
    mid_turn: true,
    insertAnchor: anchorNow,
  }
  if (ev.images) item.images = ev.images
  const idx = list.findIndex((m) => m && m.role === 'assistant' && m.streaming)
  if (idx < 0) return [...list, item]
  const copy = [...list]
  copy.splice(idx, 0, item)
  return copy
}
