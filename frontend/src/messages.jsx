// 消息渲染：把一条 DB 消息（或一轮流式 block）渲染成对话气泡/卡片。
//
// 从 App.jsx 抽出：这是「消息 → 视图」的完整映射层，包含压缩检查点卡、
// 工作区上下文卡、思考块、块渲染器与消息分流器。它与主界面的状态机无关，
// 只依赖 markdown / toolCards / icons。
//
// ⚠️ `MessageView` 的 `React.memo` 是长会话性能的关键（见其文档）：
// 不要去掉 memo，也不要让上游把新对象无条件传进来。

import React, { useEffect, useRef, useState } from 'react'
import { parseJson } from './format.js'
import { blockResult } from './blocks.js'
import { IcoBrain, IcoChevron } from './icons.jsx'
import { Markdown } from './markdown.jsx'
import { StreamBody } from './StreamBody.jsx'
import { ToolRow, SubagentTasks } from './toolCards.jsx'
import { classifyLiveTextBlock } from './messageDecorate.js'
import { parseContextNotice, contextSectionTitles } from './contextNotice.js'
import { GOAL_ROUND_KIND, parseGoalPrompt, goalPromptHeading } from './goalPrompt.js'
import { parseBackgroundTask, BACKGROUND_TASK_KIND } from './backgroundTaskText.js'
import { INPUT_KIND } from './insertStage.js'

// 上下文段解析的唯一实现在 `contextNotice.js`（纯函数模块，`contextCard.test.mjs` 直接测它）。
// 这里转出 `parseContextNotice` 是为了不搬动既有调用点（`threadPane.jsx` 从本文件取它）；
// **不要**在本文件里再写一份实现——两份必然漂移，且漂移不报错。
export { parseContextNotice }
// ---------------- 消息 ----------------

/// assistant 气泡正文。用 `React.memo` 包裹：`msg` 对象引用在历史列表中天然稳定
/// （`setMessages` 只在真正变更时才替换元素对象），因此 memo 能拦住
/// 「不相关 state 变化 → 全部气泡重渲染 → 全部 Markdown 重解析」。
///
/// **流式与定稿共用同一套 markdown 渲染路径**（`StreamBody` → `MarkdownBody`），
/// 这是不闪屏的关键：以前流式态是纯文本 `<div>`、定稿态是 markdown HTML 树，
/// 终态切换时整块 DOM 被卸载重建，肉眼可见一次大闪烁。现在两者都产出 markdown 树，
/// 终态只是尾块被补完，DOM 前缀原样复用。
///
/// 两态的**开头换行剥除规则必须一致**（`^\\n+`），否则切换瞬间内容会因空行差跳一行。
const AssistantBody = React.memo(function AssistantBody({ msg }) {
  // pre-wrap 会把文本开头的换行（模型常以 \\n 开头 / 工具后先空行）渲染成整行空白 → 剥掉
  const text = (msg.content || '').replace(/^\n+/, '')
  if (msg.streaming || msg.running) return <StreamBody text={text} />
  return <div className="assistant-body"><Markdown text={text} /></div>
})

/// 压缩检查点卡片：展示 role="summary" 的上下文压缩结果（默认折叠，点击展开摘要正文）。
/// content 可能是检查点纯文本（<compacted-summary>…</compacted-summary>）或旧版 JSON。
const SummaryCard = React.memo(function SummaryCard({ msg }) {
  const meta = parseJson(msg.content)
  // 新版持久化是 JSON 信封 {summary, checkpoint, tokens_before, tokens_after, dropped_count}
  const env = meta && typeof meta === 'object' && !Array.isArray(meta) ? meta : null
  const summary = (env && typeof env.summary === 'string') ? env.summary : (msg.content || '')
  const dropped = env ? env.dropped_count : null
  const before = env ? env.tokens_before : null
  const after = env ? env.tokens_after : null
  const [open, setOpen] = useState(false)
  // 被取代的历史行（替换语义下不再进入上下文），前端默认隐藏；此卡片是它们的替身。
  return (
    <div className={`summary-card ${open ? 'open' : ''}`}>
      <div className="summary-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">上下文压缩检查点</span>
        {dropped > 0 && <span className="meta">{dropped} 条早期消息已折叠</span>}
        {before > 0 && after > 0 && <span className="meta dim-text">≈{before} → {after} tokens</span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="summary-body">
        <Markdown text={summary} />
      </div>
    </div>
  )
})

/// 上下文段标记：正文以 ⟦ctx⟧ 开头（首轮注入的 user 消息：技能 / lazy MCP 清单 /
/// 可用命令 / spec-kit 快照）。单独解析以便渲染为可折叠卡片，避免大段清单以裸气泡淹没对话。
/// 解析实现住在 `contextNotice.js`（纯函数、有单测），本文件只做渲染。

/// 工作区上下文卡片：内容随工作区变化（技能 / lazy MCP 清单 / 可用命令 / spec-kit 快照），
/// 默认折叠。
///
/// 摘要列出正文里**实际存在**的分段标题（判据与提取实现都在 `contextNotice.js`，
/// 配 `contextCard.test.mjs` 守着）。**不要**退回「硬编码一份已知段名清单再 filter」的写法：
/// 清单过期时只会静默少列几项，不报错也不变红——实测它停在 2026-10-11 之前，
/// 摘要只覆盖了正文的 39%（当时的陈旧名字是「子代理协作 / 项目规则 / MCP 连接状态」）。
const ContextCard = React.memo(function ContextCard({ parsed }) {
  const [open, setOpen] = useState(false)
  const sections = contextSectionTitles(parsed.body)
  const bytes = new Blob([parsed.body]).size
  return (
    <div className={`ctx-notice ${open ? 'open' : ''}`}>
      <div className="ctx-notice-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">工作区上下文</span>
        {sections.length > 0 && <span className="meta">{sections.join(' · ')}</span>}
        <span className="meta dim-text">{bytes > 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${bytes} B`}</span>
        <span className="chev"><IcoChevron /></span>
      </div>
      <div className="ctx-notice-body">
        <Markdown text={parsed.body} />
      </div>
    </div>
  )
})

/// 后台任务回注卡（`kind='background_task'`）：**默认折叠**。
///
/// 为什么必须折叠：那条正文是宿主写的任务报告（命令 + 状态 + 最多 80 行输出尾部，
/// 上限 6000 字符），在对话流里是一块占了整屏的裸气泡，把真正的对话内容挤下去。
/// 而用户扫一眼只需要知道「哪个任务、什么状态、跑了多久」。
///
/// **不是**用户说的话（语义与 `kind='input'` 不同，不得合并）：角标写清来源。
/// 解析失败（旧格式 / 手改过的历史行）**退化为带来源标题的卡片壳**——宁可占地方，不可丢内容。
///
/// `pending`（已落库 `run_inputs`、还没走到轮边界注入）同样渲染成本卡片：
/// 「任务已结束」在那一刻已经是事实（正文就是终态报告），只是模型尚未看到它。
/// 旧实现在这一档退回「⏳ 已提交，等待生效」气泡，于是同一条结果在三个时刻长三种样子
/// （待生效气泡 → 插入气泡 → 卡片）。现在三档统一是卡片，只在头部多一句「等待生效」。
const BackgroundTaskCard = React.memo(function BackgroundTaskCard({ msg, parsed }) {
  const [open, setOpen] = useState(false)
  const failed = !!(parsed.status && parsed.exitCode != null && parsed.exitCode !== 0)
  const bits = []
  if (parsed.status) bits.push(parsed.exitCode != null ? `${parsed.status}（退出码 ${parsed.exitCode}）` : parsed.status)
  if (parsed.duration) bits.push(parsed.duration)
  if (parsed.truncated) bits.push('输出有截断')
  return (
    <div className={`bg-task-card ${open ? 'open' : ''} ${failed ? 'failed' : ''}`}>
      <div className="btc-head" onClick={() => setOpen(!open)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">后台任务结束</span>
        <span className="btc-id">{parsed.id}</span>
        {bits.length > 0 && <span className="meta">{bits.join(' · ')}</span>}
        {msg && msg.pending && (
          <span className="btc-wait" title="结果已写进会话，但 agent 还没走到轮边界，模型尚未看到它">等待生效</span>
        )}
        <span className="chev"><IcoChevron /></span>
      </div>
      {open && (
        <div className="btc-body">
          {parsed.command && (
            <p className="btc-cmd"><span className="btc-k">命令</span><code>{parsed.command}</code></p>
          )}
          {parsed.outTail && <pre className="btc-pre">{parsed.outTail}</pre>}
          {parsed.errTail && (
            <>
              <p className="btc-k">错误尾部</p>
              <pre className="btc-pre btc-err">{parsed.errTail}</pre>
            </>
          )}
          {parsed.empty && <p className="hint">（无输出）</p>}
          {parsed.truncated && (
            <p className="hint">输出超过缓冲上限，仅保留尾部；完整输出可用 <code>get_task_output</code> 查看。</p>
          )}
        </div>
      )}
    </div>
  )
})

/// 长期目标每轮注入的提示词卡（`kind='goal_round'`）：**默认折叠**。
///
/// 为什么必须折叠（用户报的界面问题，2026-10-17）：后端每轮把 goal 提示词作为普通
/// user 消息落库（目标全文 + 上一轮收尾总结，实测 3195 字符），以右侧大气泡铺开时
/// 一屏都装不下，一个 50 轮的目标会往会话里塞 50 块，真正的对话被彻底稀释。
///
/// 与 `BackgroundTaskCard` 同一范式（一行头 + 可折叠体 + 旋转箭头），差别只在：
/// - 折叠态摘要取「轮次 + 上一轮结果首行」，用户扫一眼就知道这段是第几轮、上轮做到哪；
/// - 展开态按 `# ` 分段渲染（`goalPrompt.js::parseGoalPrompt` 的 `sections`），
///   而不是把整段当一段 Markdown —— 分段才读得下去。
///
/// 解析失败（旧格式 / 手改过的历史行）**退化为通用卡片**：标题固定「长期目标」、
/// 正文原样渲染。宁可少给信息，也不丢内容，更不渲染坏卡片。
const GoalPromptCard = React.memo(function GoalPromptCard({ msg }) {
  const [open, setOpen] = useState(false)
  const parsed = parseGoalPrompt(msg.content)
  const heading = parsed ? goalPromptHeading(parsed) : '长期目标'
  return (
    <div className={`goal-round-card ${open ? 'open' : ''}`}>
      <div className="grc-head" onClick={() => setOpen((v) => !v)}>
        <span className="ico"><IcoChevron /></span>
        <span className="label">{heading}</span>
        {parsed?.digest && <span className="grc-digest" title={parsed.digest}>{parsed.digest}</span>}
        <span className="chev"><IcoChevron /></span>
      </div>
      {open && (
        <div className="grc-body">
          {parsed && parsed.sections.length > 0
            ? parsed.sections.map((s, i) => (
                <div key={i} className="grc-section">
                  <div className="grc-section-h">{s.title}</div>
                  <Markdown text={s.body} />
                </div>
              ))
            : <Markdown text={msg.content || ''} />}
        </div>
      )}
    </div>
  )
})

/// 解析消息的图片列（后端存 JSON 字符串 `[{"mime","data"}]`）。
function parseMessageImages(raw) {
  if (!raw) return []
  try {
    const arr = typeof raw === 'string' ? JSON.parse(raw) : raw
    return Array.isArray(arr) ? arr.filter((x) => x && x.data) : []
  } catch { return [] }
}

/// 思考块（reasoning）：模型返回 reasoning_content 时由后端发出。
/// - 流式进行中：只显示「思考中 Ns」计时（不逐字抖动，丝滑），用紧凑胶囊样式；
/// - 已完成：定格「已思考 Ns」，默认折叠，点击展开思考全文（纯文本，避免 Markdown 误渲染）。
/// 计时器以块挂载时刻为起点，随秒自增；done 时用后端回传的真实 elapsed_ms 定格。
function ReasoningBlock({ block }) {
  const [open, setOpen] = useState(false)
  const [, forceTick] = useState(0)
  const running = block.status === 'streaming' || block.status === 'pending'
  const text = block.data?.content || ''
  const elapsedMs = block.data?.elapsed_ms
  // 运行中：每秒重渲染驱动计时显示；结束即清除。
  useEffect(() => {
    if (!running) return
    const t = setInterval(() => forceTick((n) => n + 1), 1000)
    return () => clearInterval(t)
  }, [running])
  const startRef = useRef(Date.now())
  const seconds = running
    ? Math.max(0, Math.round((Date.now() - startRef.current) / 1000))
    : (typeof elapsedMs === 'number' ? Math.round(elapsedMs / 1000) : 0)
  const expandable = !running && !!text
  return (
    <div className={`reasoning-block ${running ? 'running' : 'done'} ${open ? 'open' : ''}`}>
      <div
        className="reasoning-head"
        onClick={() => expandable && setOpen(!open)}
        title={expandable ? (open ? '收起思考过程' : '展开思考过程') : undefined}
      >
        {running
          ? <span className="work-dots"><i /><i /><i /></span>
          : <span className="reasoning-ico"><IcoBrain size={12} /></span>}
        <span className="reasoning-label">{running ? `思考中 ${seconds}s` : `已思考 ${seconds}s`}</span>
        {expandable && <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={11} /></span>}
      </div>
      {expandable && open && (
        <div className="reasoning-body">{text}</div>
      )}
    </div>
  )
}

/// 过程叙述折叠条：结论已在结论卡里时，把同轮的过场正文收成一行。
///
/// 为什么不直接删掉：那段正文是模型当时的真实输出，也是刷新/审计的事实；
/// 删它会重演本仓忌讳的「实时看到的与刷新后不一致」。折叠保留可展开的入口。
/// 默认折叠：任务结果是**结论**，过场话不该占掉首屏。
///
/// 定义必须在 `BlockRenderer` **之前**：这里是 `const`（TDZ），被下面的函数体引用时
/// 只要求「调用发生在定义之后」，但同模块内提前引用会让 `check-tdz.mjs` 报红。
const ProcessNote = React.memo(function ProcessNote({ msg }) {
  const [open, setOpen] = useState(false)
  const chars = (msg.content || '').length
  return (
    <div className={`process-note${open ? ' open' : ''}`}>
      <div className="process-note-head" onClick={() => setOpen((v) => !v)}>
        <span className="chev"><IcoChevron /></span>
        <span>本轮过程叙述（结论见下方任务结论卡）</span>
        <span className="len">{chars} 字</span>
      </div>
      <div className="process-note-body">
        <Markdown text={msg.content} />
      </div>
    </div>
  )
})

/// 单条 UI block 渲染。`blocks` 为本轮全量 block 列表：spawn_subagent 的工具块需要它来
/// 关联**同一轮的 subagent 进度块**（按任务名匹配），把子代理的实时状态注入各自的子任务卡。
///
/// 注意（去重）：子代理任务卡**只由 spawn_subagent 工具块渲染一次**（见 SubagentTasks）。
/// `block_type === "subagent"` 的进度块不再单独渲染成卡片——它只作为上述工具块的「实时状态来源」，
/// 否则同一次派发会被渲染两遍（工具块 N 张 + 进度块 N 张 = 2N 张），任务结束后（blocks 清空、
/// 回退到历史消息路径）又只剩 N 张，用户看到「N 张 → 2N 张 → N 张」的跳动。
export function BlockRenderer({ block, blocks, textKind }) {
  if (!block) return null
  if (block.type === 'reasoning') {
    return <ReasoningBlock block={block} />
  }
  // 文本块该渲染成什么：与刷新侧同源的唯一判据（含「结论回声」与「过场叙述」两种收敛），
  // 见 messageDecorate.js::classifyLiveTextBlocks。整批 blocks 由 threadPane 一次性算好
  // 传入（textKind 与 blocks 下标对齐），避免每个块各全量重扫一遍（流式每帧 O(n²) 卡顿）。
  const kind = textKind ?? classifyLiveTextBlock(blocks, blocks.indexOf(block))
  if (block.type === 'text') {
    const content = block.data?.content || ''
    if (kind === 'none') return null
    // 与结论卡逐字相同的正文（`finish_task.summary` / `finish_goal.report` 的回声）：结论卡
    // 就在同一轮里承载了它，不再重复渲染。不隐藏就会看到「实时两遍、刷新一遍」——正是本仓
    // 最忌讳的刷新才一致。
    if (kind === 'echo') return null
    // 同轮的过场正文（结论已在结论卡里）：与刷新后的 `process_text` 同一形态、同一判据。
    if (kind === 'process') {
      return <ProcessNote msg={{ content }} />
    }
    return <div className="assistant-body"><Markdown text={content} /></div>
  }
  if (block.type === 'tool') {
    const d = block.data || {}
    // spawn_subagent 进度块：只作为「实时状态来源」注入同一轮的工具块；
    // 若本轮没有该工具块（历史重放边界）则自行渲染，避免子任务卡消失。
    if (d.tool === 'spawn_subagent' && !(d.args && typeof d.args === 'object')) {
      return <ToolRow msg={{
        id: block.id, role: 'tool', call_id: d.call_id, tool_name: d.tool,
        tool_args: '{}', tool_result: blockResult(d.result, block.status),
        running: block.status !== 'done', elapsed_ms: d.elapsed_ms, started_at: block.startedAt,
      }} />
    }
    const args = d.args && typeof d.args === 'object' ? d.args : {}
    const toolResult = blockResult(d.result, block.status)
    if (d.tool === 'spawn_subagent' && Array.isArray(args.tasks)) {
      // subagent 进度块由后端单独推送；按任务名合并，避免整批 tool_result 返回前显示「等待执行」。
      const progress = (blocks || []).filter((b) => b.type === 'subagent')
      const result = d.result != null ? (typeof d.result === 'string' ? parseJson(d.result) : d.result) : null
      return <SubagentTasks
        msg={{ running: block.status !== 'done' }}
        args={args}
        res={result}
        progress={progress}
      />
    }
    return <ToolRow msg={{
      id: block.id, role: 'tool', call_id: d.call_id, tool_name: d.tool,
      tool_args: JSON.stringify(args), tool_result: toolResult,
      running: block.status !== 'done', elapsed_ms: d.elapsed_ms,
      // 交互式工具（ask_user_question）要拿 run_id 去 POST 回答；它是后端随工具块下发的
      // （`data.run_id`），不是前端猜出来的。缺它时卡片会明确说明无法提交。
      run_id: d.run_id,
      // 展示词汇（`card` 渲染意图）：后端 `tools::presentation` 投影，卡片类型由**工具语义**
      // 决定（命令→terminal、写入→diff、搜索→search、读取→read）。前端不在多处硬编码同一张表，
      // 未知/缺失时回落 `TOOL_META`（见 toolCards.jsx）。
      presentation: d.presentation,
    }} />
  }
  if (block.type === 'subagent') return null
  return null
}

/// 单条消息。`React.memo` 是关键分流点：否则 `App` 因任一无相关 state（`input` 每次
/// 键入、`queue`、`sessionTokens`、打字机 tick 的 `setMessages`）重渲染时，全部消息
/// 子树都会重跑——对长会话（实测 1760 个 Markdown 块）就是每帧数千次重复解析。
///
/// 安全性：`App` 侧已用 `useMemo` 稳定 `decorateMessages` 的输出与元素引用，
/// 且消息对象不会被原地变异（`decorateMessages` 返回新对象），故 `msg` 引用变化
/// 总是伴随真实内容变化，memo 不会漏更新。
export const MessageView = React.memo(function MessageView({ msg }) {
  // 压缩检查点：role='summary' 是上下文压缩的替身卡（被取代的历史行默认不进入上下文）。
  if (msg.role === 'summary') return <SummaryCard msg={msg} />
  if (msg.role === 'system') return <div className="sys-notice">🎯 {msg.content}</div>
  if (msg.role === 'user') {
    const imgs = parseMessageImages(msg.images)
    const hasText = !!(msg.content || '').trim()
    // 服务端注入的工作区上下文（技能 / lazy MCP 清单 / 可用命令 / spec-kit 快照）：
    // 渲染为可折叠卡片，避免大段清单以裸气泡淹没对话。仅当没有附图时才降级为卡片。
    const ctx = imgs.length === 0 ? parseContextNotice(msg.content) : null
    if (ctx) return <ContextCard parsed={ctx} />
    // 长期目标每轮注入的提示词（`kind='goal_round'`，后端在插入 user 消息时按
    // `goals.current_run_id == 本 run` 打的标记）：**它不是用户说的话**，而是宿主为这一轮
    // 写的指令（目标全文 + 上一轮收尾总结，实测 3195 字符）。渲染成默认折叠卡片，
    // 否则一个 50 轮的目标会往会话里塞 50 块整屏气泡。
    // 判据用 kind（结构化）而不是正文前缀：用户自己打了一模一样的开头时不得被折叠。
    // 放在 `inserted` / `pending` 之前：Goal 轮的提示词天然不会是「用户中途插入」。
    if (msg.kind === GOAL_ROUND_KIND) return <GoalPromptCard msg={msg} />
    // 运行中补入的消息（kind='input' 或本地乐观标记 inserted）：加标识，与普通提问区分，
    // 让用户一眼看出「这条是在任务执行中途插进去的纠偏信息」。
    // `pending` 是**更早的一档**：已提交落库、但 agent 还没走到轮边界，尚未成为真正的消息。
    // 两档分开显示，用户才能判断「是没生效还是没提交成功」——此前这档在刷新后直接消失。
    const pending = !!msg.pending
    const inserted = !pending && (msg.kind === INPUT_KIND || msg.inserted)
    // 后台任务结束回注（`kind='background_task'`）：**它不是用户说的话**，
    // 而是宿主在任务进入终态时代它写进会话的结果。因此必须显式标出来源，
    // 否则用户会把它当成自己发过的消息（而正文里的「[后台任务结束] …」又只是文字，
    // 刷新前后靠它认会与普通提问混淆）。
    // **不再把 `pending` 排除在外**（旧判据是 `!pending && kind===…`）：待生效那一档的正文
    // 已经是终态报告，它该是卡片而不是「⏳ 等待生效」气泡——否则同一条结果在实时视图与
    // F5 后长得不一样，违反本仓「流式期渲染必须与 F5 后一致」铁律。
    const fromBgTask = msg.kind === BACKGROUND_TASK_KIND
    // 后台任务回注：渲染成**默认折叠的卡片**（正文可能长到 6000 字符，会淹掉对话）。
    // 解析不出形态（旧格式 / 手改过的历史行）→ 退化为带来源角标的卡片壳，不丢内容。
    if (fromBgTask) {
      const parsed = parseBackgroundTask(msg.content)
      if (parsed) return <BackgroundTaskCard msg={msg} parsed={parsed} />
      return (
        <div className="bg-task-card">
          <div className="btc-head">
            <span className="ico"><IcoChevron /></span>
            <span className="label">后台任务结果（自动回注）</span>
            {msg.pending && <span className="btc-wait">等待生效</span>}
          </div>
          <div className="btc-body"><Markdown text={msg.content || ''} /></div>
        </div>
      )
    }
    // 三条 `fromBgTask` 分支已在上面 return（卡片或卡片壳），走到这里的不可能是后台任务回注，
    // 因此 tag 与 className 不得再留它的分支（留了就永不命中的死代码）。
    const tag = pending
      ? '⏳ 已提交，等待生效'
      : inserted
        ? '↩ 任务执行中插入'
        : ''
    return (
      <div
        className={`msg-user ${inserted ? 'inserted' : ''} ${pending ? 'pending-input' : ''}`}
      >
        {tag && (
          <div className={pending ? 'pending-tag' : 'inserted-tag'}>{tag}</div>
        )}
        {imgs.length > 0 && (
          <div className="bubble-images">
            {imgs.map((im, i) => (
              <img key={i} className="bubble-img" src={`data:${im.mime};base64,${im.data}`} alt="附图"
                onClick={() => window.open(`data:${im.mime};base64,${im.data}`, '_blank')} />
            ))}
          </div>
        )}
        {hasText && <div className="bubble"><Markdown text={msg.content} /></div>}
      </div>
    )
  }
  if (msg.role === 'assistant') {
    const text = (msg.content || '').trim()
    if (!text) return null
    // finish_task 追问造成的逐字复述：库里两行都在（审计事实），但同一段话只渲染一次。
    // 标记出自 `messageDecorate.js`，实时与刷新两条路径都过它，所以两种视图不会分叉。
    if (msg.dup_text) return null
    // 结论回声：本轮正文与结论卡正文（`finish_task.summary` / `finish_goal.report`）逐字相同，
    // 结论卡已经承载了这段内容——再渲染一遍就是用户报的「卡片一遍、后面又渲染一遍」。
    // （同上：库里保留、只是不渲染。）判据见 `messageDecorate.js` 的 `conclusion_echo`。
    if (msg.conclusion_echo) return null
    // 同轮的过场正文（结论已在结论卡里）：折叠成一行，避免与结论卡内容重复。
    if (msg.process_text) return <div className="msg-assistant"><ProcessNote msg={msg} /></div>
    return <div className="msg-assistant"><AssistantBody msg={msg} /></div>
  }
  if (msg.group_start) {
    return <><div className="tool-group">↳ 本轮 {msg.group_size} 个工具并行执行</div><ToolRow msg={msg} /></>
  }
  return <ToolRow msg={msg} />
})

