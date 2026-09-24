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
import { parseExternalToolName } from './blocks.js'
import { CodeBlock } from './markdown.jsx'
import {
  IcoTerminal, IcoFile, IcoEdit, IcoFolder, IcoWrench, IcoClock, IcoChevron,
} from './icons.jsx'
const TOOL_ICONS = { terminal: IcoTerminal, file: IcoFile, pencil: IcoEdit, folder: IcoFolder, tool: IcoWrench, clock: IcoClock }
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
  use_skill: { label: '读取技能', icon: 'file', kind: 'name', key: 'name', prefix: '技能' },
  spawn_subagent: { label: '派发子代理', icon: 'tool', kind: 'subagent' },
  update_plan: { label: '更新任务计划', icon: 'tool', kind: 'plan' },
  finish_task: { label: '结束任务', icon: 'tool', kind: 'name', key: 'summary', prefix: '结论' },
  // 电脑控制工具（仅支持图片输入的模型可见）。截图结果以图片形式附在随后的消息中，
  // 由既有的 `bubble-images` 路径渲染，这里只需给出可读的标题与摘要。
  computer_screenshot: { label: '截取屏幕', icon: 'file', kind: 'name', key: 'monitor', prefix: '显示器' },
  computer_screens: { label: '列出显示器', icon: 'file', kind: 'name' },
  computer_windows: { label: '列出窗口', icon: 'folder', kind: 'name' },
  computer_focus: { label: '聚焦窗口', icon: 'tool', kind: 'name', key: 'handle', prefix: '窗口句柄' },
  computer_click: { label: '鼠标点击', icon: 'tool', kind: 'xy', key: 'x' },
  computer_move: { label: '移动鼠标', icon: 'tool', kind: 'xy', key: 'x' },
  computer_drag: { label: '鼠标拖拽', icon: 'tool', kind: 'xy', key: 'x1' },
  computer_scroll: { label: '滚动滚轮', icon: 'tool', kind: 'name', key: 'delta', prefix: '格数' },
  computer_keys: { label: '发送按键', icon: 'terminal', kind: 'name', key: 'keys', prefix: '按键' },
  computer_type: { label: '输入文本', icon: 'terminal', kind: 'name', key: 'text', prefix: '文本' },
  computer_clipboard: { label: '读取剪贴板', icon: 'file', kind: 'name' },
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

/// 电脑控制坐标摘要：把工具参数里的坐标编成一行可读文本。
/// 原因：这组工具的入参是裸数字（`x`/`y`/`x1`/`y1`…），直接 `args[key]` 只能显示一个数，
/// 无法看出「点哪里」「从哪拖到哪」；且这组工具的正确用法依赖模型理解坐标，用户看卡片
/// 也要能一眼核对坐标对不对。
function describeComputerPoint(toolName, args) {
  if (toolName === 'computer_drag') {
    return `(${args.x1}, ${args.y1}) → (${args.x2}, ${args.y2})`
  }
  const parts = []
  if (args.x != null) parts.push(`x=${args.x}`)
  if (args.y != null) parts.push(`y=${args.y}`)
  if (toolName === 'computer_click') {
    if (args.button && args.button !== 'left') parts.push(String(args.button))
    if (args.clicks && args.clicks !== 1) parts.push(`×${args.clicks}`)
  }
  return parts.length ? parts.join(' ') : '（未指定坐标）'
}

/// wait_task / get_task_output / kill_task 摘要：关联同组 run_background 的真实命令，否则显示裸 task_id。
/// （无 run_background 的记录如旧版历史会回退到裸 task_id。）
function describeTaskCard(msg, args, meta) {
  const id = String(args[meta.key] || '')
  if (!id) return ''
  const cmd = msg.bg_cmd
  return cmd ? `#${id.slice(-4)} ${cmd}` : id
}

/// 子代理任务卡：如实展示「派发了什么」与「模型漏写了什么」。
///
/// 参数有两个来源，**必须合并**（缺一都会说谎）：
/// - `task`  = 模型原始入参 `args.tasks[i]`（`agent` 可能是 `undefined`，这正是要展示的事实）；
/// - `result` = 后端结果条目 `res.results[i]`，额外携带 `description` / `agent`（生效类型）/
///   `agent_explicit`（是否显式指定）/ `warnings`（参数问题）——因为运行记录表不落这些字段。
///
/// 反例（旧实现）：标题写 `task.agent || 'general-subagent'`——`agent` 缺失时凭空捏造
/// 一个不存在的类型名，用户完全看不出模型漏传了参数；`description`（Schema 必填）
/// 也被采集、被校验，却从不渲染，卡片标题退化成英文 slug 形式的 `name`。
function SubagentTaskCard({ task, result, progress, running, index }) {
  const [open, setOpen] = useState(true)
  // 结果只在整批子任务结束后一次性返回；运行期间以 SSE 的 subagent block 为准。
  // 未知状态不能伪装成 pending，否则工具已成功而卡片会显示「等待执行」。
  const progressStatus = progress?.status === 'error' ? 'failed' : progress?.status
  const status = result?.status || progressStatus || (running ? 'running' : '')
  const statusLabel = status === 'done' ? '已完成' : status === 'failed' ? '执行失败' : status === 'running' ? 'Task is running' : ''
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
  const resultText = typeof result?.result === 'string' ? result.result : ''
  const errorText = typeof result?.error === 'string' ? result.error : ''
  return (
    <div className={`subagent-task-card ${status}`}>
      <div className="subagent-task-head" onClick={() => setOpen((v) => !v)}>
        <span className="subagent-task-person">♙</span>
        <span className="subagent-task-title">{title}</span>
        <span className="subagent-task-chevron">{open ? '⌃' : '⌄'}</span>
      </div>
      {open && <div className="subagent-task-body">
        <div className="subagent-task-meta">
          <span className={agentOmitted ? 'subagent-task-agent missing' : 'subagent-task-agent'}>
            类型：<code>{agent || '?'}</code>{agentOmitted ? '（未指定，已回落默认）' : ''}
          </span>
          {task?.name && description && <span className="subagent-task-slug">标识：<code>{task.name}</code></span>}
          {task?.mode && <span>模式：<code>{task.mode}</code></span>}
          {Array.isArray(task?.tools) && <span>工具：<code>{task.tools.join(' · ')}</code></span>}
        </div>
        {warnings.length > 0 && <div className="subagent-task-warn">
          <span className="stw-ico">⚠</span>
          <span className="stw-items">
            {warnings.map((w, i) => <span key={i} className="stw-item">{String(w)}</span>)}
          </span>
        </div>}
        {body && <div className="subagent-task-copy">{body}</div>}
        {status === 'running' && <div className="subagent-task-status running"><span className="spinner" />{statusLabel}</div>}
        {status === 'pending' && <div className="subagent-task-status">{statusLabel || '等待执行'}</div>}
        {status === 'done' && <div className="subagent-task-summary">Execution Summary{resultText ? `: ${resultText}` : ''}</div>}
        {status === 'failed' && <div className="subagent-task-summary failed">Execution failed{errorText ? `: ${errorText}` : ''}</div>}
      </div>}
    </div>
  )
}

export function SubagentTasks({ msg, args, res, progress = [] }) {
  const tasks = Array.isArray(args.tasks) ? args.tasks : []
  const results = Array.isArray(res?.results) ? res.results : []
  const resultsByIndex = new Map(results.map((r, i) => [Number.isInteger(r?.task_index) ? r.task_index : i, r]))
  const progressByName = new Map(progress
    .map((p) => [p?.data?.name || p?.name, p])
    .filter(([name]) => name))
  return <div className="subagent-task-list">
    {tasks.map((task, i) => {
      const progressItem = progressByName.get(task?.name)
      return <SubagentTaskCard
        key={i}
        task={task}
        result={resultsByIndex.get(i)}
        progress={progressItem}
        running={msg.running}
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

/// 单处编辑的 diff 块：默认折叠（只留变化点上下各 2 行），可点击展开全部。
/// 展开状态按「这一处编辑」独立持有，互不影响。
function PlanCard({ args, result, running }) {
  const plan = result && result.ok !== false ? result : args
  const items = Array.isArray(plan?.items) ? plan.items : []
  const completed = items.filter((item) => item.status === 'completed').length
  const active = items.find((item) => item.status === 'in_progress')
  const goal = String(plan?.goal || args?.goal || '').trim()
  return (
    <div className="plan-card">
      <div className="plan-card-head">
        <span className="plan-icon">☷</span>
        <strong>{running ? '正在制定任务计划' : '任务计划'}</strong>
        {items.length > 0 && <span className="plan-progress">{completed}/{items.length} 已完成</span>}
      </div>
      {goal && <div className="plan-goal"><span>目标</span><b>{goal}</b></div>}
      {active && <div className="plan-active">当前：{active.step}</div>}
      {items.length > 0 && (
        <ol className="plan-items">
          {items.map((item, index) => (
            <li key={`${index}-${item.step}`} className={`plan-item ${item.status || 'pending'}`}>
              <span className="plan-status">{item.status === 'completed' ? '✓' : item.status === 'in_progress' ? '●' : '○'}</span>
              <span>{item.step}</span>
            </li>
          ))}
        </ol>
      )}
      {/* 无步骤时必须给出说明，而不是只剩一行标题悬浮的空卡片：
          实测「卡片看起来是空的」有两种成因——模型没按 schema 传 items（校验失败，走 plan-error），
          或本轮压根没产生步骤。两者都要让用户看得见，不能用折叠掩盖。 */}
      {!items.length && (
        <div className="plan-empty">
          {running ? '正在生成步骤…' : (result?.ok === false ? '' : '本次更新未包含步骤')}
        </div>
      )}
      {result?.ok === false && <div className="plan-error">{result.error || '计划更新失败'}</div>}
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

/// 工具调用行。`React.memo`：历史里的工具行数量巨大（实测单会话 2260 条），
/// 而它仅在自身 `msg` 变化时才需要重渲染——不加 memo 时，`App` 任一无关 state 变化
/// （打字机 tick、输入框键入）都会让全部工具行重解析 `tool_args`/`tool_result` 并重建
/// 上千个 `parseChangeSets` diff，是长会话卡顿的主要来源之一。
export const ToolRow = React.memo(function ToolRow({ msg }) {
  const args = parseJson(msg.tool_args) || {}
  const external = TOOL_META[msg.tool_name] ? null : parseExternalToolName(msg.tool_name)
  const meta = TOOL_META[msg.tool_name]
    || { label: external ? external.label : (msg.tool_name || '工具'), icon: 'tool', kind: 'path', key: 'path' }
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
  } else if (meta.kind === 'xy') {
    summary = describeComputerPoint(msg.tool_name, args)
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

  if (meta.kind === 'subagent' && Array.isArray(args.tasks)) {
    return <SubagentTasks msg={msg} args={args} res={res} />
  }
  if (meta.kind === 'plan') {
    return (
      <div className="tool plan-tool">
        <div className="tool-row">
          <span className="ico"><Icon /></span>
          <span className="label">{meta.label}</span>
          {!done && msg.running && <span className="state running"><span className="spinner" />更新中</span>}
          {done && !failed && <span className="state"><span className="ok-text">✓ 已更新</span></span>}
          {failed && <span className="state"><span className="err-text">✗ 更新失败</span></span>}
        </div>
        <PlanCard args={args} result={res} running={!done && !!msg.running} />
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
        {meta.kind === 'xy' && <div className="kv">坐标：<code>{describeComputerPoint(msg.tool_name, args)}</code></div>}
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

