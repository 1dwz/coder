// 长期目标（goal）卡片的数据层：状态判定、进度文案、纯函数（可直接 node 单测）。
//
// 契约来源是后端 `crates/app/src/goal/mod.rs`：
//   - 状态字面量：`drafting` / `active` / `completed` / `failed` / `cancelled` /
//     `blocked` / `paused`
//   - 记录字段：`id` / `session_id` / `objective` / `raw_request` / `status` / `turns` /
//     `max_turns` / `current_run_id` / `report` / `stop_reason` / `finished_at`
// 双方各有测试钉住这些字面量（后端 `工具定义声明完成语义与HTML契约` / 前端 `goalCard.test.mjs`）。

/// 工具名（成功调用由 GoalConclusionCard 接管；与后端 `goal::TOOL_NAME` 同值）。
/// **唯一来源**：渲染层判据（`toolCards.jsx`）必须引用它，不得再写一遍字面量。
export const GOAL_TOOL = 'finish_goal'

/// 开启目标时的输入上限，与后端 `goal::start_handler` 的 8000 同口径。
/// 面板的实时计数、提交前校验、错误文案三处共用它——写死三份必然漂移。
export const GOAL_TEXT_LIMIT = 8000

/// **修改已有目标**的文本上限，与后端 `goal::MAX_DOCUMENT_CHARS`（40000）同口径。
///
/// 为什么与 `GOAL_TEXT_LIMIT` 不同：草稿批准后 `goals.objective` 是整份目标文档
/// （十节骨架，实测 3–12k token），不是用户当初写的那一句话。两处共用一个 8000 会让
/// 「修改目标」对话框对任何经草稿流程创建的目标永久禁用确认按钮——用户看得见文本、
/// 却改不了，且提示语把文档说成「超长描述」（他从来没输入过它）。
export const GOAL_EDIT_LIMIT = 40000

/// 目标状态字面量（后端 `goals.status`）。**唯一来源**，UI 判据不散落字符串。
export const GOAL_STATUS = {
  active: 'active',
  completed: 'completed',
  failed: 'failed',
  cancelled: 'cancelled',
  /// 模型连续 3 轮报告同一阻塞条件后的终态（对齐 trae update_goal blocked）。
  blocked: 'blocked',
  /// **草稿阶段**（2026-10-19）：`/goal` 之后、目标真正开跑之前的那一轮。
  ///
  /// 这一轮里模型只探索并提交一份补全后的目标指令（`submit_goal_draft`），等人批准。
  /// 它**占会话活跃位**（与 active 互斥，库级部分唯一索引管着），但不推进目标本身——
  /// 因此「有活性」为真、「是终态」为假，而进度文案与提示音判据都不该按 active 处理。
  drafting: 'drafting',
  /// **暂停**（2026-10-22）：可恢复的中断态——停止当前轮、或轮次 / token 配额耗尽
  /// 都会落到这里（后端 `goal::pause_goal`）。
  ///
  /// 与 `cancelled` 的差别：那是「放弃」，这是「先停一下」，所以卡片上要有「继续」。
  /// 它**不占会话活跃位**（后端部分唯一索引只管 active/drafting），因此 `isGoalActive`
  /// 必须为假——否则目标条只给「停止目标」而没有恢复入口。
  paused: 'paused',
}

/// 是否为进行中的目标（决定是否有「停止目标」按钮 / 是否显示进度）。
///
/// `drafting` 也算：它同样占着会话活跃位、同样有一轮在跑、同样需要「停止目标」入口
/// （用户可能不想等审批了直接放弃）。两态的差别只在**推进的是什么**——草稿轮推进的是
/// 目标描述本身，因此进度文案与提示音判据另有专项（见 `goalRoundContinues`）。
export function isGoalActive(goal) {
  return !!goal && (goal.status === GOAL_STATUS.active || goal.status === GOAL_STATUS.drafting)
}

/// 是否处于草稿阶段（等审批）。目标条据此换措辞与动作集（不能改描述、没有轮次进度）。
export function isGoalDrafting(goal) {
  return !!goal && goal.status === GOAL_STATUS.drafting
}

/// 是否可「恢复」：**未达成的终态**才有恢复入口。
///
/// 「已达成」（completed）不是可恢复状态——它是目标的正常终点，不是中途停下；
/// 想要接着做别的事应当开启新目标。与后端 `goal::resume` 的拒绝判据同一语义
/// （**唯一来源**在这里，渲染层不得再写内联条件）。
///
/// `paused` 是恢复入口的**主要**用途（停止当前轮 / 配额耗尽都落到这里），
/// 且它是唯一「原地续跑」的分支（后端保留轮次与用量，不重开周期）。
export function isGoalResumable(goal) {
  return !!goal && [
    GOAL_STATUS.cancelled,
    GOAL_STATUS.failed,
    GOAL_STATUS.blocked,
    GOAL_STATUS.paused,
  ].includes(goal.status)
}

/// 刚结束的这一轮是否只是「目标**还会继续**」的中间轮——是则**不播**完成提示音。
///
/// 用户报的缺陷（2026-10-17）：「goal模式 没有完成目标情况下 不要发出提示音」。
/// 一个 goal 轮 = 一个普通 run，而 `handleRunEnd` 原本无条件 `playCue(CUE.DONE)`，
/// 于是 50 轮的目标会响 50 次——听觉上等同于故障。
///
/// 判据（用户拍板的口径）：**只有目标进入终态才响**。终态 = `active` 之外的四种
/// （`completed` / `failed` / `cancelled` / `blocked`）：达成、失败、被停止、受阻都需要人回来
/// 看一眼，所以这四种都要响。
///
/// 为什么还要比 `current_run_id`：`active` 只说「目标还在推进」，而同一个会话里还可能有
/// 别的 run（用户中途插入后的普通任务、队列任务）。只有当刚结束的这条 run **正是目标的当前轮**
/// 时，这一次收尾才代表「目标又推进了一轮」。历史轮（`current_run_id` 已指向下一轮）与
/// 非目标 run 都该照常响——那一次结束对用户就是「任务完了」。
///
/// ⚠️ **必须在后端 `supervise` 之后求值**（即 `goalCtl.refresh(sid)` 回来之后）：
/// `finalize_run` 的顺序是 `emit(Done)` → `runs.finish` → `goal::supervise`，前端收到 `done`
/// 的那一刻 goals 行还是本轮开始前的样子（`active` 且 `current_run_id` 指向刚结束的这轮）。
/// 用那份快照求值会把「目标达成的最后一轮」也判成「还会继续」而**静音**——恰好漏掉最重要的那一次。
///
/// 三条 fallback 全部返回 `false`（→ 照常响）：没有目标、没有 run id、状态不是 active。
/// 方向是刻意的——静音是「已经知道目标还会跑」才做的事，不知道就响；
/// 漏掉一次「任务真的结束了」比多响一次更糟。
///
/// @param {object|null} goal 后端 `GET /api/sessions/:id/goal` 的最新记录
/// @param {string|null} runId 刚结束的那条 run id
/// @returns {boolean} true = 目标还会继续（不响）；false = 该响
export function goalRoundContinues(goal, runId) {
  if (!goal || !runId) return false
  if (!isGoalActive(goal)) return false
  return goal.current_run_id === runId
}

/// 是否到达终态（终态才显示报告 / 停止原因）。
export function isGoalTerminal(goal) {
  return !!goal && [
    GOAL_STATUS.completed,
    GOAL_STATUS.failed,
    GOAL_STATUS.cancelled,
    GOAL_STATUS.blocked,
    GOAL_STATUS.paused,
  ].includes(goal.status)
}

/// 状态 → 中文短标签（卡片头部徽标）。
export function goalStatusLabel(status) {
  switch (status) {
    case GOAL_STATUS.drafting: return '待审批'
    case GOAL_STATUS.active: return '进行中'
    case GOAL_STATUS.completed: return '已达成'
    case GOAL_STATUS.failed: return '失败'
    case GOAL_STATUS.cancelled: return '已停止'
    case GOAL_STATUS.blocked: return '已受阻'
    case GOAL_STATUS.paused: return '已暂停'
    default: return '未知'
  }
}

/// 状态 → 目标条标题（「进行中的目标」等，Trae 样式目标条的固定措辞）。
export function goalHeading(status) {
  switch (status) {
    case GOAL_STATUS.drafting: return '正在拟定目标'
    case GOAL_STATUS.active: return '进行中的目标'
    case GOAL_STATUS.completed: return '已达成的目标'
    case GOAL_STATUS.failed: return '未达成的目标'
    case GOAL_STATUS.cancelled: return '已停止的目标'
    case GOAL_STATUS.blocked: return '受阻的目标'
    case GOAL_STATUS.paused: return '已暂停的目标'
    default: return '目标'
  }
}

/// token 数紧凑展示：1234 → 1.2k，12_300_000 → 12.3M。非有限数/0 以下返回 ''。
export function formatTokens(n) {
  const v = Number(n)
  if (!Number.isFinite(v) || v <= 0) return v === 0 ? '0' : ''
  if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
  if (v >= 1000) return `${(v / 1000).toFixed(1).replace(/\.0$/, '')}k`
  return String(v)
}

/// token 预算文案：`tokens 12.3k/50k`。只在设了预算（token_budget>0）时返回，
/// 未设预算返回 ''（不显示，避免把噪声放上目标条）。
export function goalBudgetText(goal) {
  if (!goal) return ''
  const budget = Number(goal.token_budget)
  if (!Number.isFinite(budget) || budget <= 0) return ''
  const used = Math.max(0, Number(goal.tokens_used) || 0)
  return `tokens ${formatTokens(used)}/${formatTokens(budget)}`
}

/// blocked 结局结论卡的副标题：带第 n/limit 次（工具结果里带 blocked_count/blocked_limit）。
/// limit 缺失时只说「报告阻塞」。第 n 次（n<limit）目标会续跑；达到 limit 时该调用
/// 即终止条件，必须说「目标终止」而不是「继续」（否则用户读到与结果相反的文案）。
export function blockedCardSubtitle(meta) {
  const n = Number(meta?.blocked_count)
  const limit = Number(meta?.blocked_limit)
  if (Number.isFinite(n) && Number.isFinite(limit) && limit > 0) {
    return n >= limit
      ? `阻塞报告（第 ${n}/${limit} 次，达到连续上限，目标终止）`
      : `阻塞报告（第 ${n}/${limit} 次，目标继续）`
  }
  return '阻塞报告'
}

/// 进度文案：`第 N/M 轮`。拿不到 `turns`/`max_turns` 时给出更保守的说明，而不是编造数字。
///
/// 草稿阶段不显示轮次：`turns` 那一刻是 1，显示成「第 1/50 轮」会让用户以为目标已经在跑了，
/// 而它其实还在等审批。
export function goalProgressText(goal) {
  if (!goal) return ''
  if (isGoalDrafting(goal)) return '草稿待审批'
  const turns = Number.isFinite(goal.turns) ? goal.turns : null
  const max = Number.isFinite(goal.max_turns) ? goal.max_turns : null
  if (turns == null && max == null) return ''
  if (turns == null) return `最多 ${max} 轮`
  if (max == null) return `第 ${turns} 轮`
  return `第 ${turns}/${max} 轮`
}

/// 目标卡片的标题：优先用户原话（`raw_request`，可能很长，调用方自行截断），无则用目标描述。
///
/// 为什么优先 `raw_request`：草稿被批准后 `objective` 会被换成**模型补全的版本**（可能是一大段
/// 带背景与验收条件的指令）。目标条上要显示的是「我当初让它干什么」，而不是那份展开稿；
/// 展开稿在详情里看（它才是模型执行时的真实依据）。两字段都由后端下发，缺 `raw_request`
/// （旧记录）时自然回落 `objective`。
export function goalTitle(goal) {
  const raw = goal && typeof goal.raw_request === 'string' ? goal.raw_request.trim() : ''
  if (raw) return raw
  const obj = goal && typeof goal.objective === 'string' ? goal.objective.trim() : ''
  return obj || '（未命名目标）'
}

/// 终态说明：失败/停止显示 `stop_reason`；达成显示空串（报告本身就是交付物）。
/// 进行中显示空串（进度由 `goalProgressText` 提供）。
export function goalStopReason(goal) {
  if (!goal) return ''
  if (goal.status === GOAL_STATUS.completed) return ''
  const r = typeof goal.stop_reason === 'string' ? goal.stop_reason.trim() : ''
  return r
}

/// 开启目标的输入校验（与后端 8000 字符上限同口径，且非空）。
/// 返回 `{ ok, objective, error }`；`error` 为可直接显示的中文说明。
///
/// 完成标准（`done_when`）已于 2026-10-18 整体移除——不再有第二段输入，
/// 因此校验只剩「目标描述非空且不超上限」这一条。
export function validateGoalInput(objective) {
  const obj = String(objective ?? '').trim()
  if (!obj) return { ok: false, error: '请填写目标描述（要达成什么）' }
  if (obj.length > GOAL_TEXT_LIMIT) {
    return { ok: false, error: `目标描述超长（${obj.length} > ${GOAL_TEXT_LIMIT} 字符）` }
  }
  return { ok: true, objective: obj, error: '' }
}

/// 修改已有目标的校验：非空 + `GOAL_EDIT_LIMIT`（目标文档体量）。
///
/// 与 `validateGoalInput` 分开是**故意的**：开启时用户输入一句话，修改时面对的是
/// 审批通过的整份文档，两者体量差一个数量级，共用一个上限必有一边错。
export function validateGoalEdit(objective) {
  const obj = String(objective ?? '').trim()
  if (!obj) return { ok: false, error: '目标描述不能为空' }
  if (obj.length > GOAL_EDIT_LIMIT) {
    return { ok: false, error: `目标文档超长（${obj.length} > ${GOAL_EDIT_LIMIT} 字符）` }
  }
  return { ok: true, objective: obj, error: '' }
}
