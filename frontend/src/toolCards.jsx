// 工具调用卡片：紧凑可折叠行 + 各类工具结果的自定义渲染。
//
// 从 App.jsx 抽出：这是**一整套自洽的展示层**——工具元数据表（TOOL_META）、
// 参数摘要生成、以及各工具的专用卡片（子代理 / 计划 / 文件变更 diff）。
// 它与主界面的状态机无关，只依赖 icons + markdown + toolDiff。
//
// 组件契约：`ToolRow` 只接收 `msg`（已由 `decorateMessages` 补好派生字段）；
// 它内部按 `TOOL_META` 分派到具体卡片，新增内置工具时**只需在此处加一行元数据**。

import React, { useEffect, useRef, useState } from 'react'
import { parseChangeSets, summarize, diffLines, compactDiff } from './toolDiff.js'
import { parseJson, fmtDuration } from './format.js'
import { unwrapCodeFence, isSuccessfulFinish, isTruncatedHtml, truncatedOf } from './finishCard.js'
import { parseExternalToolName } from './blocks.js'
import { CodeBlock, Markdown } from './markdown.jsx'
import { answerAsk, reviewGoalDraft, getActiveRun, subscribeRun, getSubagentsStatus, cancelSubagents } from './api.js'
import {
  EMPTY_ACTIVITY, ACTIVITY_PREVIEW_CHARS, isActivityEvent,
  reduceActivity, activityToolLabel, activityResultText, activityFailed,
  subagentResultText,
} from './subagentActivity.js'
import {
  TOOL_NAME as ASK_TOOL, CUSTOM_LABEL as ASK_CUSTOM_LABEL, parseAsk, createDraft,
  toggleOption, setCustom, setNote, hasAnswer, buildSubmission, buildDecline, summarizeAnswers,
} from './askCard.js'
// 草稿审批卡的数据层（与 askCard 同构：解析参数 / 交互态 / 提交载荷都是纯函数）。
import {
  TOOL_NAME as GOAL_DRAFT_TOOL, REVIEW_TIMEOUT_SECS as DRAFT_TIMEOUT_SECS,
  parseDraft, createReview, startFeedback, backToReview, setFeedback,
  canSubmitFeedback, buildApprove, buildFeedback, countdownText, approvedNotice,
  GOAL_DOC_RELATIVE,
} from './goalDraft.js'
// 目标工具名与状态字面量都从 `goalCard.js` 取（**唯一来源**）：写死字面量时后端改名
// 只会让「目标达成」卡静默退回通用工具行，没有任何报错。
import { GOAL_TOOL, blockedCardSubtitle } from './goalCard.js'
import {
  IcoTerminal, IcoFile, IcoEdit, IcoFolder, IcoWrench, IcoClock, IcoChevron, IcoQuestion, IcoGoal,
} from './icons.jsx'
const TOOL_ICONS = { terminal: IcoTerminal, file: IcoFile, pencil: IcoEdit, folder: IcoFolder, tool: IcoWrench, clock: IcoClock, question: IcoQuestion, goal: IcoGoal }
const TOOL_META = {
  run_command: { label: '运行命令', icon: 'terminal', kind: 'command', key: 'command' },
  run_background: { label: '后台运行命令', icon: 'terminal', kind: 'command', key: 'command' },
  wait_task: { label: '等待后台任务完成', icon: 'clock', kind: 'path', key: 'task_id' },
  get_task_output: { label: '读取后台任务输出', icon: 'file', kind: 'path', key: 'task_id' },
  kill_task: { label: '终止后台任务', icon: 'wrench', kind: 'path', key: 'task_id' },
  read_file: { label: '读取文件', icon: 'file', kind: 'path', key: 'path' },
  write_file: { label: '写入文件', icon: 'pencil', kind: 'path', key: 'path' },
  edit_file: { label: '编辑文件', icon: 'pencil', kind: 'path', key: 'path' },
  list_dir: { label: '列出目录', icon: 'folder', kind: 'path', key: 'path' },
  // 搜索卡片：形态由 `CARD_HINTS.search` 校正（与后端 `card_of` 的 `Card::Search` 同源），
  // 这里只补**中文标签**——`card` 描述的是形态、不是名字，缺了这一行就会显示成裸英文名。
  search_code: { label: '搜索代码', icon: 'folder', kind: 'path', key: 'pattern' },
  use_skill: { label: '读取技能', icon: 'file', kind: 'name', key: 'name', prefix: '技能' },
  // 同上：形态是 `generic`，中文标签只能在这里给。摘要取参数里的名字，
  // 否则用户只看到「运行成功」，不知道加载了哪条命令 / 连了哪个 server。
  use_command: { label: '加载流程指引', icon: 'file', kind: 'name', key: 'name', prefix: '命令' },
  mcp_reconnect: { label: '连接 MCP server', icon: 'tool', kind: 'name', key: 'server', prefix: 'server' },
  spawn_subagent: { label: '派发子代理', icon: 'tool', kind: 'subagent' },
  subagents_status: { label: '查询后台子代理', icon: 'tool', kind: undefined, key: 'batch_id' },
  subagents_wait: { label: '等待后台子代理', icon: 'clock', kind: undefined, key: 'batch_id' },
  subagents_cancel: { label: '取消后台子代理', icon: 'wrench', kind: undefined, key: 'batch_id' },
  todo_write: { label: '更新待办清单', icon: 'tool', kind: 'todo' },
  // `kind: 'finish'` 而非 `'name'`：summary 现在是**整篇 HTML 结论**，
  // 塞进行内 `meta`（等宽小字 + 省略号）只会显示成一串标签源码。
  // 成功的结束任务由 `FinishCard` 接管渲染（见下）；这里只服务失败/异常的那条回退路径。
  finish_task: { label: '结束任务', icon: 'tool', kind: 'finish' },
  // `finish_goal`：提交长期目标的最终报告并结束整个目标（仅 goal 轮出现）。
  // 与 finish_task 同用 `kind: 'finish'`——成功的调用由 GoalConclusionCard 接管，
  // 失败/异常仍回落通用工具行（与 finish_task 一致）。键取自 `GOAL_TOOL`（唯一来源）。
  [GOAL_TOOL]: { label: '结束目标', icon: 'tool', kind: 'finish' },
  // `get_goal_status`：只读查询当前目标进度/阻塞计数/预算（仅 goal 轮出现）。
  // **键名必须是后端规范名**（`goal::STATUS_TOOL_NAME`）：写成 `goal_status` 时本行永远命中不了，
  // 界面回落到裸英文名——这类错键不会报错，只能靠 `toolMeta.test.mjs` 的跨语言断言钉住。
  get_goal_status: { label: '查询目标状态', icon: 'clock', kind: undefined },
  ask_user_question: { label: '询问用户', icon: 'question', kind: 'ask' },
  // `submit_goal_draft`：草稿轮提交补全后的目标指令，工具**阻塞**等审批（仅 drafting 轮出现）。
  // 走独立的 GoalDraftCard（草稿正文 + 批准/反馈两个动作），行内摘要由它自己产生。
  // 键名必须是后端规范名（`goal::draft::TOOL_NAME`）——写错就永远命中不了，
  // 界面回落到裸英文名且没有交互按钮，`goalDraft.test.mjs` 的跨语言断言钉住这一点。
  submit_goal_draft: { label: '提交目标草稿', icon: 'goal', kind: 'goalDraft' },
}

/// 展示词汇（`card` 渲染意图）→ 卡片表现的映射。
///
/// 键是**后端** `crates/app/src/tools/presentation.rs::card_of` 发出的字面值（唯一来源）；
/// 前端不再各自维护一份「哪个工具是哪种卡片」的判据（那必然与后端漂移）。
/// `TOOL_META` 仍负责**中文标签**（`card` 描述的是形态，不是名字），两者互补：
/// 已知内置工具走 `TOOL_META`，形态由 `card` 校正；未知/外部工具只靠 `card` 也能拿到正确形态。
///
/// 未知 `card`（后端新增形态而这里未跟进）→ 不覆盖，静默回落 `TOOL_META`，绝不渲染坏卡片。
export const CARD_HINTS = {
  terminal: { icon: 'terminal', kind: 'command', key: 'command' },
  diff: { icon: 'pencil', kind: 'path', key: 'path' },
  search: { icon: 'folder', kind: 'path', key: 'pattern' },
  read: { icon: 'file', kind: 'path', key: 'path' },
  generic: null,
}

/// 把后端下发的 `presentation`（`card` 渲染意图）合并进工具元数据。
///
/// 合并规则（顺序即优先级）：`TOOL_META`（已知内置工具的**中文标签**）为底，
/// `CARD_HINTS[card]` 覆盖**形态**（icon/kind/key）。这样：
/// - 已知工具：名字不变，形态由后端校正（与后端 `card_of` 同源）；
/// - 外部/未知工具（`TOOL_META` 缺项）：也能靠 `card` 拿到正确形态；
/// - `card` 缺失或未识别：逐字回落，行为与接线前完全一致。
function mergePresentation(meta, presentation) {
  const card = presentation && typeof presentation === 'object' ? presentation.card : null
  const hint = card ? CARD_HINTS[card] : null
  if (!hint) return meta
  return { ...meta, icon: hint.icon, kind: hint.kind || meta.kind, key: hint.key || meta.key }
}

/// 旧版历史记录的 tool 消息没存 tool_args，从同组 assistant 消息的 tool_calls 里按 call_id 回填，
/// 让刷新/重开会话后工具行仍能显示执行了什么命令。
export function backfillToolArgs(msgs) {
  const argsById = {}
  for (const m of msgs) {
    if (m.role === 'assistant' && m.tool_calls) {
      for (const c of parseJson(m.tool_calls) || []) {
        if (c.id && c.function?.arguments) argsById[c.id] = c.function.arguments
      }
    }
  }
  return msgs.map((m) =>
    m.role === 'tool' && !m.tool_args && m.tool_call_id && argsById[m.tool_call_id]
      ? { ...m, tool_args: argsById[m.tool_call_id] }
      : m,
  )
}

/// wait_task / get_task_output / kill_task 摘要：关联同组 run_background 的真实命令，否则显示裸 task_id。
/// （无 run_background 的记录如旧版历史会回退到裸 task_id。）
function describeTaskCard(msg, args, meta) {
  const id = String(args[meta.key] || '')
  if (!id) return ''
  const cmd = msg.bg_cmd
  return cmd ? `#${id.slice(-4)} ${cmd}` : id
}

/// 订阅子代理**子会话**的活跃 run 事件，把 `tool_start` / `tool_result` / `delta`
/// 折成「工具调用清单 + 实时正文」（归约逻辑见 `subagentActivity.js`）。
///
/// 为什么要订阅子会话而不是等整批 result：
/// 子任务卡此前在运行期间只有一个静态提示（「Task is running」），用户看不到子代理
/// 正在做什么；一批子代理跑几分钟时，界面上毫无进展可言。子代理在独立子会话里跑真实任务，
/// 其事件流与主 agent **完全同形**，因此复用现有订阅口即可——不需要后端新增事件，
/// 也不把子代理的中间过程写进主会话（那会污染主对话历史）。
///
/// 生命周期（有界，符合 7x24 约定）：
/// - `sessionId` 变化（子任务重建）→ 重订阅；
/// - 到达终态 / 组件卸载 → 关闭 EventSource 并清掉心跳定时器；
/// - 拿不到活跃 run（尚未开始 / 已结束）→ 按上限重试，超出后如实标注并停止轮询。
///
/// 失败**静默**（不弹横幅）：活动展示是锦上添花，拉不到工具流不该让整张卡变成错误；
/// 但界面上会明确说明「未取到实时进展」，而不是假装子代理什么都没做。
function useSubagentActivity(sessionId, enabled) {
  const [activity, setActivity] = useState(EMPTY_ACTIVITY)
  const [unavailable, setUnavailable] = useState(false)
  useEffect(() => {
    setActivity(EMPTY_ACTIVITY)
    setUnavailable(false)
    if (!enabled || !sessionId) return undefined
    let closed = false
    let es = null
    let poll = null
    // 重试次数上界：子代理可能尚未走到第一轮 LLM 调用（活跃 run 还没落库），
    // 但也可能整段任务里都取不到（后端版本差异）。无限重试就是一次永不停止的轮询，
    // 违反 7x24 的有界约定——到点后如实标注「未取到实时进展」并停止。
    let attempts = 0
    const MAX_ATTACH_ATTEMPTS = 40
    const stopAll = () => {
      if (es) { es.close(); es = null }
      if (poll) { clearTimeout(poll); poll = null }
    }
    const onEvent = (ev) => {
      if (closed) return
      if (!isActivityEvent(ev)) return
      // 无变化返回原引用 → 跳过 setState（长任务每帧都有事件，无谓渲染会拖慢界面）。
      setActivity((prev) => {
        const next = reduceActivity(prev, ev)
        return next === prev ? prev : next
      })
    }
    const attach = () => {
      if (closed) return
      attempts += 1
      getActiveRun(sessionId)
        .then((ar) => {
          if (closed) return
          const rid = ar?.run?.id
          const st = ar?.run?.status
          if (!rid || (st !== 'pending' && st !== 'running')) {
            // 子代理还没走到第一轮（活跃 run 未落库）或已结束（结果走整批 result 路径）。
            if (attempts >= MAX_ATTACH_ATTEMPTS) { setUnavailable(true); return }
            poll = setTimeout(attach, 3000)
            return
          }
          es = subscribeRun(rid, onEvent, () => { if (es) { es.close(); es = null } }, { since: 0 })
          // 心跳：run 结束（或子代理换到下一轮 run）后重取，保证长任务里始终跟着当前 run。
          poll = setTimeout(attach, 3000)
        })
        .catch(() => { if (!closed) setUnavailable(true) })
    }
    attach()
    return () => { closed = true; stopAll() }
  }, [sessionId, enabled])
  return { activity, unavailable }
}

/// 子代理任务卡：如实展示「派发了什么」与「模型漏写了什么」，运行中展示它调用了哪些工具，
/// 完成后展示输出结果。
///
/// 参数有两个来源，**必须合并**（缺一都会说谎）：
/// - `task`  = 模型原始入参 `args.tasks[i]`（`agent` 可能是 `undefined`，这正是要展示的事实）；
/// - `result` = 后端结果条目 `res.results[i]`，额外携带 `description` / `agent`（生效类型）/
///   `agent_explicit`（是否显式指定）/ `warnings`（参数问题）——因为运行记录表不落这些字段。
///
/// 反例（旧实现）：标题写 `task.agent || 'general-subagent'`——`agent` 缺失时凭空捏造
/// 一个不存在的类型名，用户完全看不出模型漏传了参数；`description`（Schema 必填）
/// 也被采集、被校验，却从不渲染，卡片标题退化成英文 slug 形式的 `name`。
///
/// 运行中的工具调用来自子会话事件流（见 `useSubagentActivity`），**不是**主会话的
/// `spawn_subagent` 工具行——子代理在自己的子会话里跑真实任务，它的 `tool_start` /
/// `tool_result` 只有从那条流里才拿得到。
function SubagentTaskCard({ task, result, progress, running, index }) {
  const [open, setOpen] = useState(true)
  // 结果只在整批子任务结束后一次性返回；运行期间以 SSE 的 subagent block 为准。
  // 未知状态不能伪装成 pending，否则工具已成功而卡片会显示「等待执行」。
  const progressStatus = progress?.status === 'error' ? 'failed' : progress?.status
  const status = result?.status || progressStatus || (running ? 'running' : '')
  const isRunning = status === 'running'
  // 子代理的子会话（进度块随 Start 事件下发）：据此订阅它的实时工具调用。
  // 取不到（如重启后恢复路径）时不订阅，卡片回落「无实时进展」的静态形态——
  // **不**伪造一个 session_id 去请求，那只会反复 404。
  const childSession = typeof progress?.data?.session_id === 'string' ? progress.data.session_id : ''
  const { activity, unavailable } = useSubagentActivity(childSession, isRunning)
  // 参数字段：结果条目优先（后端权威），缺失时回落原始入参。
  const description = (typeof result?.description === 'string' && result.description)
    || (typeof task?.description === 'string' ? task.description : '')
  const agent = (typeof result?.agent === 'string' && result.agent)
    || (typeof task?.agent === 'string' ? task.agent : '')
  // `agent_explicit === false` = 模型没传 agent，后端回落了默认类型。
  // 只有后端明确回答时才判定为「未指定」；拿不到该字段（如重启后恢复）就不下断言。
  const agentOmitted = result && result.agent_explicit === false
  const warnings = Array.isArray(result?.warnings) ? result.warnings : []
  const title = description || task?.name || task?.task || `子任务 ${index + 1}`
  const body = task?.task || ''
  // 结果正文有两个来源，**必须按优先级取**（只读 `result` 会让已有输出显示成
  // 「（子代理未返回正文输出）」——最刺眼的一种谎报）。优先级与判据的唯一实现在
  // `subagentActivity.js::subagentResultText`（有单测），此处不内联一份。
  // 其中 `progress.data.summary` 是终态进度块（`subagent_done`）携带的正文：整批结果
  // 还没回来、或该条最终落入「异常终止」时，正文只有这里才有。
  const resultText = subagentResultText({
    result,
    summary: typeof progress?.data?.summary === 'string' ? progress.data.summary : '',
    activityText: typeof activity?.text === 'string' ? activity.text : '',
  })
  const errorText = typeof result?.error === 'string' ? result.error : ''
  const items = Array.isArray(activity?.items) ? activity.items : []
  const runningCount = items.filter((it) => it && it.running).length
  // 该子任务整段生命周期耗时：终态事件（`subagent_done`）带 `elapsed_ms`，随进度块下发；
  // 未收到时回落到整批结果无——不显示，而不是编一个 0。
  const elapsed = Number.isFinite(progress?.data?.elapsed_ms)
    ? progress.data.elapsed_ms
    : (Number.isFinite(progress?.elapsed_ms) ? progress.elapsed_ms : null)
  const statusLabel = isRunning
    ? (items.length ? `执行中 · 已调用 ${items.length} 个工具${runningCount ? `（${runningCount} 个进行中）` : ''}` : '已派发，等待执行')
    : ''
  const depth = Math.max(1, Number(result?.depth) || 1)
  return (
    <div className={`subagent-task-card ${status}`} style={{ marginLeft: Math.min(24, (depth - 1) * 12) }}>
      <div className="subagent-task-head" onClick={() => setOpen((v) => !v)}>
        <span className="subagent-task-person">♙</span>
        <span className="subagent-task-title">{title}</span>
        {isRunning && items.length > 0 && <span className="subagent-task-count">{items.length}</span>}
        {!isRunning && elapsed != null && (
          <span className="subagent-task-elapsed" title="该子任务整段耗时（含重试）">
            {fmtDuration(elapsed)}
          </span>
        )}
        <span className="subagent-task-chevron">{open ? '⌃' : '⌄'}</span>
      </div>
      {open && <div className="subagent-task-body">
        <div className="subagent-task-meta">
          <span className={agentOmitted ? 'subagent-task-agent missing' : 'subagent-task-agent'}>
            类型：<code>{agent || '?'}</code>{agentOmitted ? '（未指定，已回落默认）' : ''}
          </span>
          {task?.name && description && <span className="subagent-task-slug">标识：<code>{task.name}</code></span>}
          {Array.isArray(task?.tools) && <span>工具：<code>{task.tools.join(' · ')}</code></span>}
          {Number(result?.depth) > 1 && <span>层级：<code>L{result.depth}</code></span>}
          {result?.isolation === 'worktree' && <span>隔离：<code>worktree</code></span>}
          {result?.patch_path && <span>补丁：<code>{result.patch_path}</code></span>}
          {result?.diff_stat && <span>改动：<code>{result.diff_stat}</code></span>}
        </div>
        {warnings.length > 0 && <div className="subagent-task-warn">
          <span className="stw-ico">⚠</span>
          <span className="stw-items">
            {warnings.map((w, i) => <span key={i} className="stw-item">{String(w)}</span>)}
          </span>
        </div>}
        {body && <div className="subagent-task-copy">{body}</div>}
        {/* 运行中：实时展示子代理调用的工具（数据来自子会话事件流，见 useSubagentActivity）。 */}
        {isRunning && (
          <div className="subagent-task-status running">
            <span className="spinner" />{statusLabel}
          </div>
        )}
        {isRunning && items.length > 0 && <SubagentActivity activity={activity} />}
        {isRunning && unavailable && items.length === 0 && (
          <div className="subagent-task-status notice">未取到实时进展（子会话事件流不可用），完成后将显示输出结果</div>
        )}
        {status === 'pending' && <div className="subagent-task-status">{'等待执行'}</div>}
        {status === 'done' && (
          <div className="subagent-task-summary">
            <div className="subagent-task-summary-head">输出结果</div>
            {resultText
              ? <pre className="subagent-task-output">{truncateForCard(resultText)}</pre>
              : <div className="subagent-task-output empty">（子代理未返回正文输出）</div>}
          </div>
        )}
        {/* 状态仍是 running，但**本端已经不在跑**（`msg.running` 为假 = 本轮已终态）：
            这是「子任务实际已产出、却因整批未收拢而状态卡住」的那一类。此时若只渲染一个
            转圈提示，用户看到的就是「明明有输出了，界面上什么都没有」——正是本卡片最该
            避免的谎报。有正文就照常展示，没有就如实说明状态不确定，绝不继续转圈。 */}
        {isRunning && !running && (
          <div className={`subagent-task-summary${resultText ? '' : ' unfinished'}`}>
            <div className="subagent-task-summary-head">
              {resultText ? '输出结果（该子任务状态未收拢，以下为已产出的内容）' : '执行状态不确定'}
            </div>
            {resultText
              ? <pre className="subagent-task-output">{truncateForCard(resultText)}</pre>
              : <div className="subagent-task-output empty">
                  （本轮已结束，但该子任务的最终状态未能确认）
                </div>}
          </div>
        )}
        {status === 'failed' && (
          <div className="subagent-task-summary failed">
            <div className="subagent-task-summary-head">执行失败</div>
            <pre className="subagent-task-output">{errorText || '（未返回错误说明）'}</pre>
          </div>
        )}
      </div>}
    </div>
  )
}

/// 活动清单：每条工具调用一行（工具名 + 参数摘要 + 运行态），结果可展开看原文。
///
/// 与主对话的工具卡**同一套判据**（`toolCards` 的 `ToolRow` 口径）：轻量、可折叠、
/// 结果截断并显式标注——子代理的活动是「概览」，不该比主对话的工具卡更铺张。
function SubagentActivity({ activity }) {
  const [openIdx, setOpenIdx] = useState(null)
  const items = Array.isArray(activity?.items) ? activity.items : []
  const dropped = Number.isFinite(activity?.dropped) ? activity.dropped : 0
  if (!items.length) return null
  return (
    <div className="subagent-activity">
      {dropped > 0 && <div className="sa-dropped">已省略更早的 {dropped} 条工具调用</div>}
      {items.map((it, i) => {
        const text = activityResultText(it)
        const failed = activityFailed(it)
        const open = openIdx === i
        return (
          <div key={`${it.call_id || i}`} className={`sa-item${it.running ? ' running' : ''}${failed ? ' failed' : ''}`}>
            <div className="sa-row" onClick={() => (text ? setOpenIdx(open ? null : i) : undefined)}>
              <span className={`sa-dot${it.running ? ' running' : failed ? ' failed' : ''}`} />
              <span className="sa-tool">{activityToolLabel(it)}</span>
              <span className="sa-args" title={summarizeArgs(it.args)}>{summarizeArgs(it.args)}</span>
              {it.running
                ? <span className="sa-state running"><span className="spinner" />运行中</span>
                : <span className={`sa-state${failed ? ' failed' : ''}`}>{failed ? '✗ 失败' : '✓'}{it.elapsed_ms != null ? ` ${fmtDuration(it.elapsed_ms)}` : ''}</span>}
              {text && <span className="sa-chev">{open ? '⌃' : '⌄'}</span>}
            </div>
            {open && text && <pre className="sa-result">{truncateForCard(text)}</pre>}
          </div>
        )
      })}
    </div>
  )
}

/// 工具参数的一行摘要（够判断「它在对什么动手」即可）。
/// 无参数时返回空串而不是 `{}`——空对象对用户没有信息量，只会占位。
function summarizeArgs(args) {
  if (args == null) return ''
  if (typeof args === 'string') return args
  if (typeof args !== 'object') return String(args)
  for (const key of ['command', 'path', 'pattern', 'name', 'task_id']) {
    const v = args[key]
    if (typeof v === 'string' && v.trim()) return v.trim()
  }
  try {
    const s = JSON.stringify(args)
    return s === '{}' ? '' : s
  } catch { return '' }
}

/// 卡片内文本截断（超限显式标注，不让用户以为这就是全部；完整内容仍在数据库与事件日志里）。
function truncateForCard(text) {
  const s = String(text || '')
  return s.length > ACTIVITY_PREVIEW_CHARS
    ? `${s.slice(0, ACTIVITY_PREVIEW_CHARS)}…（已截断）`
    : s
}

export function SubagentTasks({ msg, args, res, progress = [] }) {
  const tasks = Array.isArray(args.tasks) ? args.tasks : []
  const backgroundBatch = res?.background && res?.batch_id ? String(res.batch_id) : ''
  const [liveRuns, setLiveRuns] = useState(null)
  const [pollError, setPollError] = useState('')
  const [cancelling, setCancelling] = useState(false)

  // 后台批次在父轮结束后仍在跑：组件必须自己轮询，不能依赖 `msg.running`（它已变 false）。
  // 终态后停止定时器；失败时退避重试，且把「读不到」如实显示出来（不假装仍在运行）。
  useEffect(() => {
    if (!backgroundBatch) return undefined
    let alive = true
    let timer = null
    const tick = async () => {
      try {
        const out = await getSubagentsStatus(backgroundBatch)
        if (!alive) return
        const runs = Array.isArray(out?.runs) ? out.runs : []
        setLiveRuns(runs)
        setPollError('')
        // 空集不算终态：后台任务刚派发时 run 行可能还没插入，直接当「已结束」
        // 会让卡片停在「后台运行中」却再也不会刷新。等第一行出现后再判终态。
        const terminal = runs.length > 0
          && runs.every((r) => ['done', 'failed', 'cancelled'].includes(r?.status))
        if (!terminal) timer = setTimeout(tick, 1500)
      } catch (e) {
        if (!alive) return
        setPollError(String(e?.message || e || '读取失败'))
        timer = setTimeout(tick, 4000)
      }
    }
    tick()
    return () => { alive = false; if (timer) clearTimeout(timer) }
  }, [backgroundBatch])

  const results = liveRuns ?? (Array.isArray(res?.results) ? res.results : [])
  const backgroundTerminal = liveRuns !== null && liveRuns.length > 0
    && liveRuns.every((r) => ['done', 'failed', 'cancelled'].includes(r?.status))
  const backgroundRunning = !!backgroundBatch && !backgroundTerminal
  const resultsByIndex = new Map(results.map((r, i) => [Number.isInteger(r?.task_index) ? r.task_index : i, r]))
  // 进度块按 `task_index` 配对（后端随 Start/Done 事件下发）：`name` 可能重复
  // （模型常给两个子任务起同名），按名字配对会把两张卡串成一张——同一个进度块
  // 被两条 `tasks` 命中，其中一条永远拿不到实时进展、另一条显示别人的工具调用。
  // 旧数据没有 `task_index`（历史事件）时回落到按 name 配对，不丢卡片。
  const progressByIndex = new Map()
  const progressByName = new Map()
  progress.forEach((p) => {
    const idx = Number.isInteger(p?.data?.task_index) ? p.data.task_index
      : (Number.isInteger(p?.task_index) ? p.task_index : null)
    if (idx != null && !progressByIndex.has(idx)) { progressByIndex.set(idx, p); return }
    const name = p?.data?.name || p?.name
    if (name && !progressByName.has(name)) progressByName.set(name, p)
  })
  const cancelBatch = async () => {
    if (!backgroundBatch || cancelling) return
    setCancelling(true)
    try {
      await cancelSubagents(backgroundBatch)
    } catch (e) {
      setPollError(String(e?.message || e || '取消失败'))
    } finally {
      setCancelling(false)
    }
  }
  return <div className="subagent-task-list">
    {backgroundBatch && (
      <div className="subagent-batch-head">
        <span className="subagent-batch-label">批次 <code>{backgroundBatch}</code></span>
        <span className={backgroundRunning ? 'subagent-batch-state running' : 'subagent-batch-state'}>
          {backgroundRunning ? '后台运行中' : (liveRuns === null ? '后台运行中' : '已结束')}
        </span>
        {backgroundRunning && (
          <button type="button" className="subagent-batch-cancel" disabled={cancelling} onClick={cancelBatch}>
            {cancelling ? '取消中…' : '取消批次'}
          </button>
        )}
      </div>
    )}
    {pollError && <div className="subagent-task-status notice">状态读取失败：{pollError}（会自动重试）</div>}
    {tasks.map((task, i) => {
      const progressItem = progressByIndex.get(i) || progressByName.get(task?.name)
      return <SubagentTaskCard
        key={i}
        task={task}
        result={resultsByIndex.get(i)}
        progress={progressItem}
        running={msg.running || backgroundRunning}
        index={i}
      />
    })}
  </div>
}

/// 单条 diff 行：前缀符号 + 文本（删除红、新增绿、上下文灰、gap 折叠行）。
function DiffLine({ line }) {
  if (line.type === 'gap') {
    return <div className="diff-gap">… 省略 {line.count} 行 …</div>
  }
  const prefix = line.type === 'del' ? '−' : line.type === 'add' ? '+' : ' '
  return (
    <div className={`diff-line ${line.type}`}>
      <span className="diff-sign">{prefix}</span>
      <span className="diff-text">{line.text || ' '}</span>
    </div>
  )
}

/// 展示「改了什么」：write_file 显示写入内容；edit_file 显示逐处 old→new 的行级 diff。
/// 数据来自工具参数（见 toolDiff.js），不依赖后端结果文案，因此折叠外的内容也完整可见。
function FileChangePreview({ toolName, args, res }) {
  const sets = parseChangeSets(toolName, args)
  if (!sets.length) return null
  // 写入失败时 diff 仍展示（用户需要看到「本打算改什么」），但加失败提示避免误解为已生效。
  const failed = res && res.ok === false
  return (
    <div className="file-changes">
      {failed && <div className="fc-warning">✗ 该次改动未成功，以下为原本要写入的内容（文件未被修改）</div>}
      {sets.map((s, si) => {
        const sum = summarize([s])
        return (
          <div key={si} className="fc-file">
            <div className="fc-head">
              <span className="fc-path" title={s.path}>{s.path}</span>
              {s.kind === 'write'
                ? <span className="fc-stat"><span className="add">+{sum.added}</span></span>
                : <span className="fc-stat">
                    {sum.added > 0 && <span className="add">+{sum.added}</span>}
                    {sum.removed > 0 && <span className="del">−{sum.removed}</span>}
                  </span>}
              {s.changes.length > 1 && <span className="fc-count">{s.changes.length} 处编辑</span>}
            </div>
            {s.kind === 'write' ? (
              <pre className="fc-content">{s.content || '（空内容）'}</pre>
            ) : (
              s.changes.map((ch, ci) => (
                <EditDiff key={ci} change={ch} index={ci} total={s.changes.length} />
              ))
            )}
          </div>
        )
      })}
    </div>
  )
}

/// 待办清单卡（`todo_write`）：模型的**覆盖式**清单，每次调用给整份。
///
/// 为什么不做成折叠：用户关心「还剩几步、当前在做什么」，这两项在折叠态就看不到了。
/// `cancelled` 单独计数而不归入完成：直接放弃的步骤伪装成完成，是向用户陈述一件不实的事。
function TodoCard({ args, result, running }) {
  const src = result && result.ok !== false ? result : args
  const todos = Array.isArray(src?.todos) ? src.todos : []
  const count = (s) => todos.filter((t) => t.status === s).length
  const done = count('completed')
  const cancelled = count('cancelled')
  const active = todos.find((t) => t.status === 'in_progress')
  const mark = (s) => (s === 'completed' ? '✓' : s === 'in_progress' ? '●' : s === 'cancelled' ? '✕' : '○')
  return (
    <div className="plan-card">
      <div className="plan-card-head">
        <span className="plan-icon">☑</span>
        <strong>{running ? '正在更新待办' : '待办清单'}</strong>
        {todos.length > 0 && (
          <span className="plan-progress">
            {done}/{todos.length} 已完成{cancelled > 0 ? ` · ${cancelled} 已取消` : ''}
          </span>
        )}
      </div>
      {active && <div className="plan-active">当前：{active.content}</div>}
      {todos.length > 0 && (
        <ol className="plan-items">
          {todos.map((t, i) => (
            <li key={t.id || `${i}-${t.content}`} className={`plan-item ${t.status || 'pending'}`}>
              <span className="plan-status">{mark(t.status)}</span>
              <span>{t.content}</span>
            </li>
          ))}
        </ol>
      )}
      {/* 无条目时必须给出说明，而不是只剩一行标题悬浮的空卡片：
          实测「卡片看起来是空的」有两种成因——模型没按 schema 传 todos（校验失败，走 plan-error），
          或本轮压根没产生条目。两者都要让用户看得见，不能用折叠掩盖。 */}
      {!todos.length && (
        <div className="plan-empty">
          {running ? '正在生成待办…' : (result?.ok === false ? '' : '本次更新未包含待办条目')}
        </div>
      )}
      {result?.ok === false && <div className="plan-error">{result.error || '待办更新失败'}</div>}
    </div>
  )
}

/// 任务结论卡（`finish_task`）：本次任务的**唯一**交付结论。
///
/// 为什么单独成卡（而不是继续当普通工具行）：实测（2026-10-08，本机 7 次结束任务）
/// 有 6 次同轮正文与 `summary` 都非空、各 1200~2500 字、措辞不同 —— 用户看到的是
/// 「正文气泡 + 工具行 meta + 工具详情」三份结论。收敛办法：
///   1. 成功的 finish_task **不渲染**工具行，只渲染这张卡（本组件）；
///   2. 同一轮的正文降级为可折叠的「过程叙述」（`messageDecorate.js::process_text`）。
///
/// 内容按 **HTML** 渲染（`summary` 的契约就是 HTML，见 `crates/app/src/finish.rs`）：
/// 走 `Markdown` 是因为它会兜底 Markdown 与纯文本（模型偶尔仍写 Markdown），
/// 而 `styleGuard` 让模型的内联 style 里「会脱离卡片布局」的声明被剥掉。
///
/// 默认展开：它是任务的结果，折叠等于把答案藏起来（要折叠的是**过程**）。
///
/// 关于「渲染不完整」的三条已修缺陷（2026-10-08，浏览器实测）：
///   1. `.conclusion-card` 的 `overflow: hidden` 会**裁掉**模型写出的超宽内容
///      （长路径 / 宽表 / `white-space: pre` 的长代码），超出部分直接消失且没有任何提示。
///      现在卡片只在**头部圆角**处收口，正文容器自己横向滚动（见 `styles.css`）。
///   2. 摘要被后端按字符数截断（`finish.rs::MAX_SUMMARY_CHARS`）时 HTML 标签不闭合，
///      渲染出的 DOM 会丢尾部整块。这里在**渲染前**检测并给出显式提示，
///      而不是让用户对着一张「少了一截」的卡猜原因。
///   3. 超长卡片（实测 1500+ px）会把整条会话流高度吃掉；超过视口 70% 时正文内部滚动，
///      头部固定可见，结论不再因为「要一直往下翻」而显得不完整。
///
/// **「标签不闭合」不等于「被后端截断」**（2026-10-21 实测修掉的误报）：
/// 这是两种独立成因，必须分开说，否则用户会被指向错误的修法——
/// - 后端截断：宿主按 `MAX_SUMMARY_CHARS` 砍了尾部，`truncated` 标记为真（后端权威给出）；
/// - 模型少写结束标签：内容一个字都没丢，浏览器会容错补全。
///   实测 5 张 3.3~3.6KB 的卡片（远低于 8000 上限）全部命中这一条，
///   却被旧文案说成「超过后端长度上限」；对同一批卡片跑 `marked.parse` 后
///   逐字比对正文，**4 份全部 lost=0**。
///
/// 因此判据只读后端给的 `truncated`（见 `finish::execute`），不在前端复制那个常量——
/// 复制一份就是「同一个事实两处实现」，必然漂移。
function FinishCard({ summary, duration, truncated = false }) {
  const [open, setOpen] = useState(true)
  // 围栏剥壳只在渲染前做一次：模型把结论包进 ```html … ``` 时，
  // 不剥就会把源码当代码块渲染（与「观感更好」正好相反）。
  const body = unwrapCodeFence(summary || '')
  if (!body.trim()) return null
  const unbalanced = isTruncatedHtml(body)
  return (
    <div className={`conclusion-card${open ? '' : ' collapsed'}`}>
      <div className="conclusion-head" onClick={() => setOpen((v) => !v)}>
        <span className="ico">✓</span>
        <span className="label">任务结论</span>
        {truncated && <span className="trunc-badge" title="摘要超过后端上限，尾部已被截断">已截断</span>}
        {!truncated && unbalanced && (
          <span className="trunc-badge" title="正文末尾有未闭合的 HTML 标签，内容未丢失（浏览器会补全）">标签未闭合</span>
        )}
        {duration != null && <span className="meta">{fmtDuration(duration)}</span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="conclusion-body">
        {truncated && (
          <div className="fcon-note fcon-warn">
            摘要超过后端长度上限，尾部内容已被截断。完整结论请让模型分段输出，或写入文件后用 read_file 查看。
          </div>
        )}
        {!truncated && unbalanced && (
          <div className="fcon-note fcon-warn">
            正文末尾有未闭合的 HTML 标签（模型少写了结束标签），<strong>内容未丢失</strong>——浏览器已自动补全，下方即全文。
          </div>
        )}
        <Markdown text={body} styleGuard />
      </div>
    </div>
  )
}

/// 目标结论卡（`finish_goal`）：长期目标的**唯一**交付结论。
///
/// 与 FinishCard 的差别只在头部语义与配色：FinishCard 讲「本次任务结论」，
/// 这里讲「长期目标达成」。正文同为 HTML（后端 `goal::report_format_contract` 的契约），
/// 因此复用同一套 `unwrapCodeFence` + `isTruncatedHtml` + `Markdown styleGuard` 渲染与
/// 截断提示——两份报告格式契约相同，渲染逻辑必须同源，否则「一处支持、另一处丢样式」。
///
/// `truncated` 与 FinishCard 同源（后端 `goal::execute_finish` 给出）：区分「真被截断」
/// 与「模型少写结束标签」，理由见 FinishCard 的说明。
function GoalConclusionCard({ report, duration, outcome = 'complete', meta = null, truncated = false }) {
  const [open, setOpen] = useState(true)
  const blocked = outcome === 'blocked'
  const body = unwrapCodeFence(report || '')
  if (!body.trim()) return null
  const unbalanced = isTruncatedHtml(body)
  return (
    <div className={`conclusion-card goal-conclusion${blocked ? ' blocked' : ''}${open ? '' : ' collapsed'}`}>
      <div className="conclusion-head" onClick={() => setOpen((v) => !v)}>
        <span className="ico">★</span>
        <span className="label">{blocked ? blockedCardSubtitle(meta) : '目标达成'}</span>
        {truncated && <span className="trunc-badge" title="报告超过后端上限，尾部已被截断">已截断</span>}
        {!truncated && unbalanced && (
          <span className="trunc-badge" title="正文末尾有未闭合的 HTML 标签，内容未丢失（浏览器会补全）">标签未闭合</span>
        )}
        {duration != null && <span className="meta">{fmtDuration(duration)}</span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="conclusion-body">
        {blocked && (
          <div className="fcon-note fcon-warn">
            模型本轮无法推进（未到连续 3 次的终止条件，目标已自动续跑并要求换做法）。
          </div>
        )}
        {truncated && (
          <div className="fcon-note fcon-warn">
            报告超过后端长度上限，尾部内容已被截断。完整报告请让模型分段输出，或写入文件后用 read_file 查看。
          </div>
        )}
        {!truncated && unbalanced && (
          <div className="fcon-note fcon-warn">
            正文末尾有未闭合的 HTML 标签（模型少写了结束标签），<strong>内容未丢失</strong>——浏览器已自动补全，下方即全文。
          </div>
        )}
        <Markdown text={body} styleGuard />
      </div>
    </div>
  )
}

function EditDiff({ change, index, total }) {
  const [expandAll, setExpandAll] = useState(false)
  const diff = diffLines(change.old, change.new)
  const shown = expandAll ? diff : compactDiff(diff, 2)
  const kept = shown.filter((x) => x.type !== 'gap').length
  const hidden = diff.length - kept
  return (
    <div className="fc-edit">
      {total > 1 && <div className="fc-edit-idx">编辑 #{index + 1}</div>}
      <div className="diff-block">
        {shown.map((l, li) => <DiffLine key={li} line={l} />)}
      </div>
      {hidden > 0 && (
        <div className="fc-expand" onClick={() => setExpandAll(true)}>
          展开全部（还有 {hidden} 行）
        </div>
      )}
    </div>
  )
}

/// 用户提问卡（`ask_user_question`）：模型提出 1-4 个选择题，工具**阻塞**等待用户作答。
/// 全仓唯一需要用户交互的工具卡（其余都是只读展示）。
///
/// 数据来源与其它卡片完全一致，因此**不需要新的事件类型**：
/// - 问题清单来自 `tool_start` 的 `args.questions`（后端校验通过后才会走到这里）；
/// - `tool_result` 一出现就代表提问已经结束（作答 / 拒绝 / 超时 / 无交互界面被拒），
///   卡片随即切成只读视图——`res.output` / `res.error` 是后端的权威原文，
///   前端不解析它、只展示它（刷新后本地草稿没了，靠这段原文仍能还原「答了什么」）。
///
/// 提交地址用 `msg.run_id`（后端随工具块与 `tool_start` 一起下发）。缺它时**不渲染
/// 可点的按钮**，而是说明缺什么——一个点了没反应的按钮比没有按钮更糟。
function AskCard({ msg, questions, res, done }) {
  const [draft, setDraft] = useState(() => createDraft(questions))
  const [phase, setPhase] = useState('idle')   // idle | sending | sent | error
  const [err, setErr] = useState('')
  const [nowMs, setNowMs] = useState(() => Date.now())
  const startRef = useRef(Date.now())

  // 等待中每秒刷新计时：让用户看见「它确实在等我」，而不是一个静止的卡片
  useEffect(() => {
    if (done) return
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [done])

  const runId = msg.run_id
  const locked = phase === 'sending' || phase === 'sent'
  const submit = async (payload) => {
    setPhase('sending')
    setErr('')
    try {
      await answerAsk(runId, { call_id: msg.call_id, ...payload })
      setPhase('sent')
    } catch (e) {
      // 后端 409/400/404 都是不可重试的（提问已结束 / 载荷过期 / 任务不存在），
      // 因此只如实显示原因，不自动重发。
      setPhase('error')
      setErr(String(e?.message || e))
    }
  }

  const Icon = IcoQuestion
  const stateNode = done ? (
    <span className="state">
      {res?.ok === false
        ? <span className="err-text">✗ 未作答{msg.elapsed_ms != null ? ` · ${fmtDuration(msg.elapsed_ms)}` : ''}</span>
        : <span className="ok-text">✓ 已回答{msg.elapsed_ms != null ? ` · ${fmtDuration(msg.elapsed_ms)}` : ''}</span>}
    </span>
  ) : (
    <span className="state running">
      <span className="spinner" />
      {phase === 'sent' ? '已提交，等待模型继续' : `等待你的回答 · ${fmtDuration(nowMs - startRef.current)}`}
    </span>
  )

  return (
    <div className={`tool ask-tool ${done ? 'settled' : 'pending'}`}>
      <div className="tool-row">
        <span className="ico"><Icon /></span>
        <span className="label">询问用户</span>
        <span className="meta">{questions.length} 个问题</span>
        {stateNode}
      </div>
      <div className="ask-body">
        {done ? (
          <>
            <AskAnswers lines={summarizeAnswers(draft, questions)} />
            <pre className={`result-preview${res?.ok === false ? ' ask-declined' : ''}`}>
              {(res?.ok === false ? res.error : res.output) || '（提问已结束）'}
            </pre>
          </>
        ) : (
          <>
            {questions.map((q, qi) => {
              const a = draft.answers[qi] || { selected: [], custom: '' }
              const preview = !q.multiSelect
                ? (q.options.find((o) => o.label === a.selected[0]) || {}).preview
                : ''
              return (
                <div key={qi} className="ask-question">
                  <div className="ask-q-head">
                    {q.header && <span className="ask-q-chip">{q.header}</span>}
                    <span className="ask-q-text">{q.question}</span>
                    {q.multiSelect && <span className="ask-q-multi">可多选</span>}
                  </div>
                  <div className="ask-options">
                    {q.options.map((o) => {
                      const on = a.selected.includes(o.label)
                      return (
                        <label key={o.label} className={`ask-option${on ? ' on' : ''}`}>
                          <input
                            type={q.multiSelect ? 'checkbox' : 'radio'}
                            checked={on}
                            disabled={locked}
                            onChange={() => setDraft((d) => toggleOption(d, qi, o.label, q.multiSelect))}
                          />
                          <span className="ask-option-main">
                            <span className="ask-option-label">{o.label}</span>
                            {o.description && <span className="ask-option-desc">{o.description}</span>}
                          </span>
                        </label>
                      )
                    })}
                    <div className={`ask-option ask-option-custom${a.custom.trim() ? ' on' : ''}`}>
                      <span className="ask-option-label">{ASK_CUSTOM_LABEL}</span>
                      <input
                        type="text"
                        className="ask-custom-input"
                        value={a.custom}
                        disabled={locked}
                        placeholder="直接输入你的答案（填了就以此为准）"
                        onChange={(e) => setDraft((d) => setCustom(d, qi, e.target.value))}
                      />
                    </div>
                  </div>
                  {preview && <div className="ask-preview"><Markdown text={preview} /></div>}
                </div>
              )
            })}
            <textarea
              className="ask-note"
              rows={2}
              value={draft.note}
              disabled={locked}
              placeholder="补充说明（可选）：选项之外的要求、约束或原因都可以写在这里"
              onChange={(e) => setDraft((d) => setNote(d, e.target.value))}
            />
            {err && <div className="ask-error">提交失败：{err}</div>}
            {!runId && (
              <div className="ask-error">
                缺少任务标识（run_id），无法提交回答。请刷新页面重试；不提交的话，该提问会在超时后自动作废，
                模型将自行决策并在结论里说明假设。
              </div>
            )}
            <div className="ask-actions">
              <span className="ask-hint">模型会一直等到你作答</span>
              <button
                className="ask-btn"
                disabled={!runId || locked}
                onClick={() => submit(buildDecline(draft))}
              >拒绝回答</button>
              <button
                className="ask-btn primary"
                disabled={!runId || locked || !hasAnswer(draft)}
                onClick={() => submit(buildSubmission(draft))}
              >提交回答</button>
            </div>
          </>
        )}
      </div>
    </div>
  )
}

/// 本地作答摘要（每题一行）。提交后到 `tool_result` 到达之间显示，让用户核对「我选的是这个」。
/// 刷新后本地草稿为空 → 整块不渲染，此时以后端原文为准。
function AskAnswers({ lines }) {
  if (!lines.length) return null
  return (
    <div className="ask-answers">
      {lines.map((l, i) => (
        <div key={i} className="ask-answer">
          <span className="ask-answer-q">{l.question}</span>
          <span className="ask-answer-a">{l.answer}{l.custom ? <em>（自行输入）</em> : null}</span>
        </div>
      ))}
    </div>
  )
}

/// 目标草稿审批卡（`submit_goal_draft`）：模型探索后提交补全的目标指令，工具**阻塞**等审批。
///
/// 与 `AskCard` 同一套数据来源，**不需要新的事件类型**：
/// - 草稿正文来自 `tool_start` 的 `args.instruction`（后端校验通过后才会走到这里）；
/// - `tool_result` 一出现就代表这次审批已结束（批准 / 反馈 / 超时自动批准 / 任务结束），
///   卡片随即切成只读视图——`res.output` 是后端的权威原文。
///
/// 三个动作，**没有「拒绝」**：后端把「空反馈」与「批准」视为同一件事（无法区分，直接 400），
/// 因此反馈必须是具体内容；不想继续就停止任务（目标在草稿阶段也占活跃位，`cancel` 接受它）。
///
/// 倒计时按 `REVIEW_TIMEOUT_SECS` 走：超时后后端**自动批准**，卡片必须说清这件事，
/// 否则用户会以为「我不理它就一直等着」。
function GoalDraftCard({ msg, instruction, document, res, done }) {
  const [review, setReview] = useState(() => createReview())
  const [phase, setPhase] = useState('idle')   // idle | sending | sent | error
  const [err, setErr] = useState('')
  const [nowMs, setNowMs] = useState(() => Date.now())
  // 截止时刻在挂载时定一次：重渲染（打字、tick）不得把它往后推。
  const deadlineRef = useRef(Date.now() + DRAFT_TIMEOUT_SECS * 1000)

  useEffect(() => {
    if (done) return
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [done])

  const runId = msg.run_id
  const locked = phase === 'sending' || phase === 'sent'
  const submit = async (payload) => {
    setPhase('sending')
    setErr('')
    try {
      await reviewGoalDraft(runId, { call_id: msg.call_id, ...payload })
      setPhase('sent')
    } catch (e) {
      // 404/409/400 都不可重试（审批已结束 / 页面过期 / 载荷不合法），只如实显示原因。
      setPhase('error')
      setErr(String(e?.message || e))
    }
  }

  const approved = !!res && res.ok !== false
  const Icon = IcoGoal
  const stateNode = done ? (
    <span className="state">
      {res?.ok === false
        ? <span className="err-text">✗ 未批准{msg.elapsed_ms != null ? ` · ${fmtDuration(msg.elapsed_ms)}` : ''}</span>
        : <span className="ok-text">✓ 已批准{msg.elapsed_ms != null ? ` · ${fmtDuration(msg.elapsed_ms)}` : ''}</span>}
    </span>
  ) : (
    <span className="state running">
      <span className="spinner" />
      {phase === 'sent'
        ? '已提交，等待模型继续'
        : `等待审批 · ${countdownText(deadlineRef.current, nowMs)}`}
    </span>
  )

  return (
    <div className={`tool goal-draft-tool ${done ? 'settled' : 'pending'}`}>
      <div className="tool-row">
        <span className="ico"><Icon /></span>
        <span className="label">提交目标草稿</span>
        <span className="meta">{instruction.length} 字符摘要{document ? ` · 文档 ${document.length} 字符` : ''}</span>
        {stateNode}
      </div>
      <div className="gd-body">
        <div className="gd-draft">{instruction}</div>
        {/* 目标文档才是批准后真正成为目标的东西（后端 `goal::approve_draft` 写的是它），
            所以审批人必须能读到全文。模型省略 `document` 时省了 token，卡片就指路到磁盘。 */}
        {document ? (
          <details className="gd-doc">
            <summary>目标文档全文 · {document.length} 字符（批准后它就是目标本身）</summary>
            <pre className="result-preview">{document.length > 20000 ? `${document.slice(0, 20000)}\n…（已截断，完整内容见 ${GOAL_DOC_RELATIVE}）` : document}</pre>
          </details>
        ) : (
          <div className="gd-hint">
            目标文档全文在工作区的 <code>{GOAL_DOC_RELATIVE}</code>（可先打开核对再批准）。
          </div>
        )}
        {done ? (
          <pre className={`result-preview${res?.ok === false ? ' ask-declined' : ''}`}>
            {(res?.ok === false ? res.error : res.output) || '（审批已结束）'}
          </pre>
        ) : (
          <>
            <div className="gd-hint">
              批准后目标就按这份目标文档（不是上面这段摘要）开跑；不满意就直接写反馈，模型会按它改完再提交一次。
              {' '}不理它 {Math.round(DRAFT_TIMEOUT_SECS / 60)} 分钟后自动批准。
            </div>
            {review.mode === 'feedback' && (
              <textarea
                className="gd-feedback"
                rows={3}
                value={review.feedback}
                disabled={locked}
                autoFocus
                placeholder="要改什么？说清边界、验收条件或不要动的地方"
                onChange={(e) => setReview((r) => setFeedback(r, e.target.value))}
              />
            )}
            {err && <div className="ask-error">提交失败：{err}</div>}
            {!runId && (
              <div className="ask-error">
                缺少任务标识（run_id），无法提交审批。请刷新页面重试；不提交的话，该草稿会在超时后自动批准。
              </div>
            )}
            <div className="ask-actions">
              <span className="ask-hint">
                {phase === 'sent' ? approvedNotice(false) : '模型会一直等到你审批'}
              </span>
              {review.mode === 'feedback' ? (
                <>
                  <button
                    className="ask-btn"
                    disabled={locked}
                    onClick={() => setReview((r) => backToReview(r))}
                  >返回</button>
                  <button
                    className="ask-btn primary"
                    disabled={!runId || locked || !canSubmitFeedback(review)}
                    onClick={() => submit(buildFeedback(review))}
                  >提交反馈</button>
                </>
              ) : (
                <>
                  <button
                    className="ask-btn"
                    disabled={!runId || locked}
                    onClick={() => setReview((r) => startFeedback(r))}
                  >给反馈</button>
                  <button
                    className="ask-btn primary"
                    disabled={!runId || locked}
                    onClick={() => submit(buildApprove())}
                  >批准并开跑</button>
                </>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  )
}

/// 工具调用行。`React.memo`：历史里的工具行数量巨大（实测单会话 2260 条），
/// 而它仅在自身 `msg` 变化时才需要重渲染——不加 memo 时，`App` 任一无关 state 变化
/// （打字机 tick、输入框键入）都会让全部工具行重解析 `tool_args`/`tool_result` 并重建
/// 上千个 `parseChangeSets` diff，是长会话卡顿的主要来源之一。
export const ToolRow = React.memo(function ToolRow({ msg }) {
  const args = parseJson(msg.tool_args) || {}
  const external = TOOL_META[msg.tool_name] ? null : parseExternalToolName(msg.tool_name)
  const meta = mergePresentation(
    TOOL_META[msg.tool_name]
      || { label: external ? external.label : (msg.tool_name || '工具'), icon: 'tool', kind: 'path', key: 'path' },
    msg.presentation,
  )
  const Icon = TOOL_ICONS[meta.icon] || IcoWrench
  const res = parseJson(msg.tool_result)
  const failed = res && res.ok === false
  const done = !!msg.tool_result
  const [open, setOpen] = useState(false)
  const startRef = useRef(Date.now())   // 运行计时起点（挂载时刻 ≈ tool_start 到达）
  const [nowMs, setNowMs] = useState(() => Date.now())

  // 工具运行中：每秒刷新当前时间，驱动「⚙ 运行中 · 12s」计时；tool_result 到达后停表
  useEffect(() => {
    if (!msg.running) return
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [msg.running])

  useEffect(() => { if (failed) setOpen(true) }, [failed])

  let summary = ''
  if (meta.kind === 'subagent') {
    const tasks = Array.isArray(args.tasks) ? args.tasks : []
    summary = tasks.length ? `${tasks.length} 个子任务` : (args.task || '')
  } else if (msg.tool_name === 'wait_task' || msg.tool_name === 'get_task_output' || msg.tool_name === 'kill_task') {
    summary = describeTaskCard(msg, args, meta)
  } else {
    summary = args[meta.key] || ''
  }
  // 写文件类工具：折叠行即给出「改了多少」（+A −R），无需展开即可判断影响面。
  const changeSets = parseChangeSets(msg.tool_name, args)
  const changeStat = changeSets.length ? summarize(changeSets) : null
  const body = res ? (res.output ?? res.error) : ''
  const bodyText = typeof body === 'string' ? body : JSON.stringify(body ?? '', null, 2)
  // 空内容体必须**说清为什么空**，而不是渲染一个空白块。
  // 实测缺陷：MCP 工具的 `output` 可以是空字符串（工具只回 structuredContent 时），
  // 而 `''` 是假值 → 旧实现 `{done && bodyText && …}` 整块不渲染，用户看到的就是
  // 一个带内边距、没有任何内容的卡片，无法区分「没输出」与「渲染坏了」。
  const emptyNote = res && !bodyText
    ? (res.ok === false ? '（工具未返回错误说明）' : '（无文本输出）')
    : ''
  // 超长输出截断：预览区可滚动，但不截断时会把整页高度吃掉（单条工具输出可达百 KB 级）。
  // 截断长度以「够看清结论」为准，完整内容仍在数据库里（展开前已限制 4000 字符）。
  const MAX_BODY_CHARS = 4000
  const bodyShown = bodyText.length > MAX_BODY_CHARS ? `${bodyText.slice(0, MAX_BODY_CHARS)}\n…（已截断）` : bodyText
  const duration = msg.elapsed_ms ?? (res && res.duration_ms)

  // 交互式提问卡：只在参数形状合法时才接管渲染。非法形状退回下面的通用工具行
  // （至少把原始参数摆出来），而不是渲染半张点不动的卡片。
  if (msg.tool_name === ASK_TOOL) {
    const ask = parseAsk(msg.tool_name, args)
    if (ask) return <AskCard msg={msg} questions={ask.questions} res={res} done={done} />
  }
  // 目标草稿审批卡：同上——参数不合法（instruction 缺失）就退回通用工具行。
  if (msg.tool_name === GOAL_DRAFT_TOOL) {
    const d = parseDraft(msg.tool_name, args)
    if (d) return <GoalDraftCard msg={msg} instruction={d.instruction} document={d.document} res={res} done={done} />
  }
  if (meta.kind === 'subagent' && Array.isArray(args.tasks)) {
    return <SubagentTasks msg={msg} args={args} res={res} />
  }
  if (meta.kind === 'todo') {
    return (
      <div className="tool plan-tool">
        <div className="tool-row">
          <span className="ico"><Icon /></span>
          <span className="label">{meta.label}</span>
          {!done && msg.running && <span className="state running"><span className="spinner" />更新中</span>}
          {done && !failed && <span className="state"><span className="ok-text">✓ 已更新</span></span>}
          {failed && <span className="state"><span className="err-text">✗ 更新失败</span></span>}
        </div>
        <TodoCard args={args} result={res} running={!done && !!msg.running} />
      </div>
    )
  }
  // 任务结论卡：成功的 finish_task 不再渲染工具行——结论就是这张卡本身。
  // 判据用 `isSuccessfulFinish`（ok && finished 双真），与后端「何时算收尾」同一口径；
  // 失败/异常的调用继续走下面的通用工具行，让用户看见它没成功。
  if (msg.tool_name === 'finish_task' && isSuccessfulFinish(msg.tool_result)) {
    const summary = typeof args.summary === 'string' ? args.summary : ''
    return (
      <div className="tool finish-tool">
        <FinishCard summary={summary} duration={duration} truncated={truncatedOf(msg.tool_result)} />
      </div>
    )
  }
  // 目标结论卡：成功的 finish_goal 按 outcome 渲染——complete=「目标达成」，
  // blocked=「阻塞报告（第 n/3 次，目标继续）」（report 与 finish_task 的 summary 同为
  // HTML，复用同一套渲染与截断提示）。outcome 以后端工具结果为准（结果比参数
  // 多带 blocked_count/blocked_limit）；解析不到时按 complete（兼容旧记录）。
  if (msg.tool_name === GOAL_TOOL && isSuccessfulFinish(msg.tool_result)) {
    const report = typeof args.report === 'string' ? args.report : ''
    let meta = null
    try { meta = JSON.parse(msg.tool_result) } catch { meta = null }
    const outcome = meta?.outcome === 'blocked' ? 'blocked' : 'complete'
    return (
      <div className="tool finish-tool">
        <GoalConclusionCard report={report} duration={duration} outcome={outcome} meta={meta}
          truncated={truncatedOf(msg.tool_result)} />
      </div>
    )
  }

  return (
    <div className={`tool ${open ? 'open' : ''}`}>
      <div className="tool-row" onClick={() => setOpen(!open)}>
        <span className="ico"><Icon /></span>
        <span className="label">{meta.label}</span>
        {summary && <span className="meta" title={String(summary)}>{String(summary)}</span>}
        {changeStat && (changeStat.added > 0 || changeStat.removed > 0) && (
          <span className="row-diffstat" title="本次改动的行数增减（展开查看具体内容）">
            {changeStat.added > 0 && <span className="add">+{changeStat.added}</span>}
            {changeStat.removed > 0 && <span className="del">−{changeStat.removed}</span>}
          </span>
        )}
        {!done && !failed && msg.running && <span className="state running"><span className="spinner" />运行中 · {fmtDuration(nowMs - startRef.current)}</span>}
        {(failed || done) && <span className="state">
          {failed && <span className="err-text">✗ 运行失败{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
          {!failed && done && <span className="ok-text">✓ 运行成功{duration != null ? ` · ${fmtDuration(duration)}` : ''}</span>}
        </span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="tool-body">
        {meta.kind === 'command' && args.command && <CodeBlock lang="bash" code={String(args.command)} />}
        {meta.kind === 'path' && args.path && changeSets.length === 0 && <div className="kv">路径：<code>{String(args.path)}</code></div>}
        {changeSets.length > 0 && <FileChangePreview toolName={msg.tool_name} args={args} res={res} />}
        {meta.kind === 'name' && summary && <div className="kv">{meta.prefix || '名称'}：<code>{String(summary)}</code></div>}
        {meta.kind === 'subagent' && Array.isArray(args.tasks) && args.tasks.map((t, i) => (
          <div key={i} className="kv">子任务 {i + 1}：<code>{String(t.name || t.task || '')}</code></div>
        ))}
        {done && meta.kind === 'subagent' && Array.isArray(res?.results) && res.results.map((r, i) => (
          <div key={i} className="subagent-result">
            <div className="kv">返回 · {String(r.name || '')} · <span className={r.status === 'failed' ? 'err-text' : (r.status === 'done' ? 'ok-text' : 'dim-text')}>{r.status || 'done'}</span></div>
            {typeof r.result === 'string' && r.result && <pre className="result-preview">{r.result.length > 4000 ? `${r.result.slice(0, 4000)}\n…（已截断）` : r.result}</pre>}
            {r.status === 'failed' && typeof r.error === 'string' && r.error && <pre className="result-preview">{r.error}</pre>}
          </div>
        ))}
        {done && (bodyText || emptyNote) && (
          <pre className={`result-preview${emptyNote ? ' empty-note' : ''}`}>
            {emptyNote || bodyShown}
          </pre>
        )}
      </div>
    </div>
  )
})

