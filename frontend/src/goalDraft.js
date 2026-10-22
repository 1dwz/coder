// `submit_goal_draft` 卡片的数据层：解析草稿参数、维护审批草稿、生成提交载荷。
//
// 纯函数（不依赖 React / DOM），因此可以直接用 node 跑单测（见 `goalDraft.test.mjs`）。
//
// 契约来源是后端 `crates/app/src/goal/draft.rs`：
//   - `TOOL_NAME`：工具名（后端 `draft::TOOL_NAME`）；
//   - `REVIEW_TIMEOUT_SECS`：无人响应即自动批准的秒数（后端 `draft::REVIEW_TIMEOUT_SECS`）。
// 这两处字面量必须与后端**逐字一致**，`goalDraft.test.mjs` 直接解析 Rust 源码钉住。
//
// 提交载荷的字段名（`call_id` / `approve` / `feedback`）与后端 `draft::ReviewReq` 同形——
// 后端 `Deserialize` + 校验是这个契约的唯一权威。

export const TOOL_NAME = 'submit_goal_draft'

/// 无人审批即自动批准的时限（秒），与后端 `draft::REVIEW_TIMEOUT_SECS` 同值。
/// 卡片的倒计时、超时说明、以及「已自动批准」的判据都用它——写死两处必然漂移。
export const REVIEW_TIMEOUT_SECS = 180

/// 反馈正文的字符上限，与后端 `draft::MAX_FEEDBACK_CHARS` 同口径。
/// 前端提前拦住超长输入，避免用户打了一大段才收到 400。
export const MAX_FEEDBACK_CHARS = 2000

/// 解析工具参数里的草稿摘要与目标文档。
///
/// 返回 `null` = 「这不是一次可渲染的草稿」：工具名不匹配，或 `instruction` 不是非空字符串。
/// **刻意不猜**：参数不合法时退回通用工具行（至少显示原始 args），比渲染半张卡片诚实
/// ——后端在校验阶段就会拒绝，走到这里的只会是被截断的历史数据。
///
/// `document` 是**可选**的（后端省略时会去读 `.coder/goal.md`，省掉双倍 token），
/// 所以这里也允许缺省：缺省时 `document` 为空串，卡片改提示「全文在工作区文件里」——
/// 不能因为模型没重复一遍文档就说这张卡不合法。
export function parseDraft(toolName, args) {
  if (toolName !== TOOL_NAME) return null
  const raw = args && typeof args.instruction === 'string' ? args.instruction.trim() : ''
  if (!raw) return null
  const doc = args && typeof args.document === 'string' ? args.document.trim() : ''
  return { instruction: raw, document: doc }
}

/// 目标文档在工作区里的相对路径（后端 `goal::goal_doc_path` 的末两段）。
///
/// 与后端同值：卡片在模型省略 `document` 时用它告诉用户「去哪儿读全文」。
export const GOAL_DOC_RELATIVE = '.coder/goal.md'

/// 空审批草稿。`mode` 只是本地交互态（'review' 待决定 / 'feedback' 正在写反馈）。
export function createReview() {
  return { mode: 'review', feedback: '' }
}

/// 切到「写反馈」态。重复点不重置已写的文本（用户可能只是想再看一眼草稿）。
export function startFeedback(review) {
  return { ...review, mode: 'feedback' }
}

/// 切回「待决定」态（放弃写反馈，不清掉已写文本——用户常是误点了返回）。
export function backToReview(review) {
  return { ...review, mode: 'review' }
}

/// 写入反馈正文。
export function setFeedback(review, text) {
  const t = String(text ?? '')
  return { ...review, mode: 'feedback', feedback: t.slice(0, MAX_FEEDBACK_CHARS) }
}

/// 反馈是否可提交：非空且不超上限。
/// 与后端同一条判据（空反馈与「批准」无法区分，后端直接 400），因此按钮必须提前禁用。
export function canSubmitFeedback(review) {
  const t = String(review?.feedback ?? '').trim()
  return t.length > 0 && t.length <= MAX_FEEDBACK_CHARS
}

/// 生成「批准」载荷（与后端 `draft::ReviewReq` 同形）。
export function buildApprove() {
  return { approve: true, feedback: '' }
}

/// 生成「给反馈」载荷。
export function buildFeedback(review) {
  return { approve: false, feedback: String(review?.feedback ?? '').trim() }
}

/// 剩余秒数的展示文案：`还剩 2:59`。
///
/// `deadlineMs` = 提交时刻 + REVIEW_TIMEOUT_SECS；`nowMs` 由调用方每秒推进。
/// 已到点返回 `'即将自动批准'`——**不要说「已批准」**：那是工具结果才能确认的事实，
/// 倒计时归零不等于后端真的把它批准了（后端可能已超时先走到，也可能请求丢了）。
export function countdownText(deadlineMs, nowMs) {
  const left = Math.ceil((Number(deadlineMs) - Number(nowMs)) / 1000)
  if (!Number.isFinite(left) || left <= 0) return '即将自动批准'
  const m = Math.floor(left / 60)
  const s = left % 60
  return `还剩 ${m}:${String(s).padStart(2, '0')}`
}

/// 批准后、工具结果到达之前的本地提示。
/// 与后端 `approved_message` 的语义一致：批准**不代表本轮开始干活**，执行轮会自动开始。
export function approvedNotice(auto) {
  return auto
    ? '已超时自动批准，目标即将进入执行轮'
    : '已批准，目标即将进入执行轮'
}
