/**
 * 工具调用卡片。
 *
 * 形态：一行「图标 + 动词 + 目标 + 读数 + 状态点」，点开展开正文。
 * 卡片种类由**后端下发**的 `card`（live）或 `view`（历史）决定——前端不再对工具名做归一化，
 * 那是服务端 `agent::canonical_tool_name` 的判据（两份判据必然分叉）。
 *
 * 展开区按工具类型渲染结构化视图（由 `tool-result.ts` 纯函数解析信封），
 * 绝不把 `{"ok":...}` 信封原样当正文 dump 给用户。
 */
import { useState } from 'react'

import { fmtDuration, type DiffRow } from '../../text/fmt'
import { Elapsed } from './Elapsed'
import { CodeText } from './Code'
import { planFromTool, reportTitle, statusLabel } from './report-plan'
import { ReportCard } from './ReportCard'
import { diffOf } from './tool-diff'
import { parseEnvelope, planTool, searchSummary, type ToolView } from './tool-result'
import { teamStatusLabel } from './tool-team'
import { readRange, toolTitle } from './tool-title'

export type ToolData = {
  tool: string
  view?: string
  args?: unknown
  result?: string
  status: 'running' | 'ok' | 'error'
  elapsedMs?: number
  /** 进行中卡片的计时起点（Unix 毫秒，`block_start.data.started_at_ms`）；历史行没有。 */
  startedAtMs?: number
  error?: string
}

const META: Record<string, { icon: string; verb: string }> = {
  run_command: { icon: '⌘', verb: '执行命令' },
  background_run: { icon: '⌘', verb: '后台运行' },
  background_wait: { icon: '⌘', verb: '等待任务' },
  background_output: { icon: '⌘', verb: '读取输出' },
  background_kill: { icon: '⌘', verb: '终止任务' },
  write_file: { icon: '✎', verb: '写入文件' },
  edit_file: { icon: '✎', verb: '编辑文件' },
  search_code: { icon: '⌕', verb: '搜索代码' },
  locate_code: { icon: '⌕', verb: '定位代码' },
  read_file: { icon: '▤', verb: '读取文件' },
  list_dir: { icon: '▤', verb: '浏览目录' },
  todo_write: { icon: '☑', verb: '更新待办' },
  finish_task: { icon: '★', verb: '交付结果' },
  ask_user_question: { icon: '?', verb: '向你提问' },
  use_skill: { icon: '◇', verb: '加载技能' },
  request_teammate: { icon: '✚', verb: '申请队友' },
  assign_task: { icon: '⇢', verb: '给队友派活' },
  wait_teammate: { icon: '⌛', verb: '等待队友' },
  get_teammate_transcript: { icon: '☰', verb: '队友过程' },
  list_teammates: { icon: '≡', verb: '队友名册' },
  dismiss_teammate: { icon: '✕', verb: '删除队友' },
}

function metaOf(d: ToolData): { icon: string; verb: string } {
  const view = d.view ?? d.tool
  const hit = META[view]
  if (hit) return hit
  if (view.startsWith('mcp__')) {
    const [, server, name] = view.split('__')
    return { icon: '⇄', verb: `${server ?? 'MCP'}${name ? ` · ${name}` : ''}` }
  }
  return { icon: '◇', verb: view.replace(/^ex__/, '') }
}

function clampText(t: string, max = 60_000): string {
  return t.length > max ? `${t.slice(0, max)}\n…（已截断，共 ${t.length} 字）` : t
}

export function ToolCard({
  data,
  defaultOpen = false,
  onPeek,
}: {
  data: ToolData
  defaultOpen?: boolean
  onPeek?: (path: string, line?: number) => void
}) {
  const view = data.view ?? data.tool
  // 交付结果（finish_task）本身就是最终答复：默认展开，不把交付物藏在一次点击后面。
  const [open, setOpen] = useState(defaultOpen || view === 'finish_task')
  const meta = metaOf(data)
  // `finish_task` 的交付结论：`result.blocks` 是宿主装配后的权威形态（含模型不写的 `files` 改动段），
  // 不是数组才退回 `args.blocks`。展开区只有这几种出口，**没有一条**落到 JSON dump：
  // 有块 → 卡片；失败 → 错误文案（没带文案也要说「未成功」）；成功但没块 → 一句可读提示。
  const report = view === 'finish_task' ? planFromTool(data.args, data.result) : null
  const hasReport = report !== null && report.blocks.length > 0
  const reportError = report?.error
  const reportFailed = report?.failed === true
  // 成功但没有任何块：**不管权威形态在不在场**都算「没东西可展示」，
  // 否则 `{"ok":true,"status":"done"}`（无 blocks 字段）就只能退回 `<pre>` dump。
  // `running` 除外：那一刻该显示的是「进行中…」。
  const emptyReport = report !== null && !hasReport && !reportError && !reportFailed && data.status !== 'running'
  const emptyText = report?.authoritative ? '本次交付没有可展示的内容块' : '没有可展示的交付内容'
  // 折叠状态行：交付卡把「状态徽章 + 块数」都放这里（展开区不再重复「已完成」）。
  const headTitle = hasReport && report ? reportTitle(report) : ''
  const target =
    hasReport && report
      ? report.blocks.length > 0
        ? `${report.blocks.length} 块`
        : ''
      : emptyReport && report && report.authoritative
        ? statusLabel(report.status)
        : toolTitle(data)
  const diff = diffOf(view, data.args)
  const env = parseEnvelope(data.result)
  const plan = planTool(data, env)
  const range = readRange(data)
  const durationMs = plan.durationMs ?? data.elapsedMs
  const stateLabel = data.status === 'running' ? '进行中' : data.status === 'error' ? '失败' : '完成'

  return (
    <div className="tool" data-open={open ? 'true' : 'false'} data-state={data.status}>
      <button
        type="button"
        className="tool__head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        title={headTitle || target || data.tool}
      >
        <span className="tool__chev" aria-hidden="true">
          ▸
        </span>
        <span className="tool__icon" aria-hidden="true">
          {meta.icon}
        </span>
        <span className="tool__main">
          <span className="tool__title">
            <span className="tool__verb">{meta.verb}</span>
            {hasReport && report && report.status ? (
              <span className="report__status" data-status={report.status}>
                {statusLabel(report.status)}
              </span>
            ) : null}
            {target ? <span className="tool__target">{target}</span> : null}
            {/* read_file：把本次读取的行范围补在路径后面（1-100 / 150-200 / 1-end）。 */}
            {range ? <span className="tool__sub">{range}</span> : null}
            {/* 搜索卡：把关键词 + 命中计数补在折叠行右侧的空白里（不展开也能看见）。 */}
            {plan.kind === 'search' ? <span className="tool__sub">{searchSummary(plan)}</span> : null}
            {/* 队友卡：把名字 / 角色 / 状态 / 名册计数补在折叠行右侧（不展开也能看见）。 */}
            {plan.kind === 'team' && plan.headline ? <span className="tool__sub">{plan.headline}</span> : null}
          </span>
        </span>
        <span className="tool__meta">
          {diff ? (
            <>
              <span className="tool__add">+{diff.add}</span>
              <span className="tool__del">−{diff.del}</span>
            </>
          ) : null}
          {data.status === 'running' ? (
            data.startedAtMs ? (
              <Elapsed sinceMs={data.startedAtMs} />
            ) : null
          ) : typeof durationMs === 'number' && durationMs > 400 ? (
            <span>{(durationMs / 1000).toFixed(1)}s</span>
          ) : null}
        </span>
        {data.status === 'running' ? (
          <span className="tool__spin" role="img" aria-label={stateLabel} title={stateLabel} />
        ) : (
          <span
            className={`tool__state tool__state--${data.status === 'error' ? 'error' : 'ok'}`}
            title={stateLabel}
            aria-label={stateLabel}
          />
        )}
      </button>

      {open ? (
        <div className="tool__body">
          {/* finish_task 的展开区不重复工具原名（「finish_task」）：折叠状态行已说清
              「交付结果 + 状态 + 块数」，正文直接从结论块开始。 */}
          {view !== 'finish_task' ? (
            <div className="tool__raw">
              <span>{data.tool}</span>
              {typeof durationMs === 'number' && durationMs > 0 ? <span>{fmtDuration(durationMs)}</span> : null}
            </div>
          ) : null}
          {diff ? <Diff rows={diff.rows} /> : null}
          {hasReport && report ? <ReportCard report={report} onPeek={onPeek} /> : null}
          {reportError ? <p className="notice notice--err">{reportError}</p> : null}
          {/* 失败但服务端没给文案：不能说成「成功但没有内容」，也不能静默。 */}
          {reportFailed && !reportError ? <p className="notice notice--err">调用未成功（未返回错误说明）</p> : null}
          {emptyReport ? <p className="report__empty">{emptyText}</p> : null}
          {!diff && view !== 'finish_task' ? (
            <>
              <Body plan={plan} />
              {plan.stored ? <div className="tool__note">完整内容已保存：{plan.stored}</div> : null}
              {plan.error ? <p className="notice notice--err">{plan.error}</p> : null}
            </>
          ) : null}
          {view === 'finish_task' && !hasReport && !reportError && !reportFailed && !emptyReport ? (
            <p className="report__empty">{data.status === 'running' ? '进行中…' : '（无输出）'}</p>
          ) : null}
          {data.error && data.error !== plan.error ? <p className="notice notice--err">{data.error}</p> : null}
        </div>
      ) : null}
    </div>
  )
}

function Body({ plan }: { plan: ToolView }) {
  switch (plan.kind) {
    case 'term':
      return <TermBody v={plan} />
    case 'search':
      return <SearchBody v={plan} />
    case 'file':
      return <FileBody v={plan} />
    case 'dir':
      return <DirBody v={plan} />
    case 'todo':
      return <TodoBody v={plan} />
    case 'ask':
      return <AskBody v={plan} />
    case 'skill':
      return <SkillBody v={plan} />
    case 'team':
      return <TeamBody v={plan} />
    case 'generic':
      return <GenericBody v={plan} />
  }
}

function TermBody({ v }: { v: Extract<ToolView, { kind: 'term' }> }) {
  const output = v.output || (v.running ? '执行中…' : v.error ? '（未执行）' : '（无输出）')
  const hasExitLine = v.failed || (v.exitCode !== undefined && v.exitCode !== 0)
  return (
    <>
      {v.command ? (
        <div className="term__cmd">
          <CodeText text={v.command} forceScript />
        </div>
      ) : null}
      <pre className={`term__out${v.failed ? ' term__out--err' : ''}${v.command ? '' : ' term__out--solo'}`}>
        {clampText(output)}
      </pre>
      {hasExitLine ? (
        <div className="term__meta">
          {v.exitCode !== undefined && v.exitCode !== 0 ? <span className="term__code">退出码 {v.exitCode}</span> : null}
          {v.failed && (v.exitCode === undefined || v.exitCode === 0) ? (
            <span className="term__code">执行失败</span>
          ) : null}
        </div>
      ) : null}
    </>
  )
}

function SearchBody({ v }: { v: Extract<ToolView, { kind: 'search' }> }) {
  const empty = v.groups.length === 0 && v.notes.length === 0
  return (
    <div className="search">
      <div className="search__head">
        {v.pattern ? <code className="search__pat">{v.pattern}</code> : null}
        {v.path && v.path !== '.' ? <span className="search__scope">范围: {v.path}</span> : null}
        {v.include ? <span className="search__scope">include: {v.include}</span> : null}
        <span className="search__count">
          匹配 {v.hitCount} 处 · {v.groups.length} 个文件
        </span>
      </div>
      {v.groups.map((g) => (
        <div className="search__group" key={g.file}>
          <div className="search__file">{g.file}</div>
          {g.hits.map((h, i) => (
            <div className={`search__hit${h.context ? ' search__hit--ctx' : ''}`} key={`${h.line}-${i}`}>
              <span className="search__line">{h.line}</span>
              <span className="search__code">{h.text || ' '}</span>
            </div>
          ))}
        </div>
      ))}
      {empty ? <p className="tool__note">{v.running ? '搜索中…' : '（无匹配）'}</p> : null}
      {v.notes.length > 0 ? (
        <div className="tool__notes">
          {v.notes.map((n, i) => (
            <p key={i}>{n}</p>
          ))}
        </div>
      ) : null}
    </div>
  )
}

function FileBody({ v }: { v: Extract<ToolView, { kind: 'file' }> }) {
  const text = v.text || (v.running ? '读取中…' : v.error ? '' : '（空文件）')
  return text ? <pre className="pre">{clampText(text)}</pre> : null
}

function DirBody({ v }: { v: Extract<ToolView, { kind: 'dir' }> }) {
  if (v.fallback) return <pre className="pre">{clampText(v.fallback)}</pre>
  return (
    <>
      {v.entries.length > 0 ? (
        <div className="dir">
          {v.entries.map((e, i) => {
            const kindClass = e.type === '?' ? 'unknown' : e.type
            return (
              <div className={`dir__row${e.type === 'dir' ? ' dir__row--dir' : ''}`} key={`${e.name}-${i}`}>
                <span className={`dir__kind dir__kind--${kindClass}`} aria-hidden="true">
                  {e.type === 'dir' ? '▸' : e.type === 'link' ? '↪' : e.type === 'file' ? '·' : '?'}
                </span>
                <span className="dir__name">{e.name}</span>
                {e.target ? <span className="dir__target">→ {e.target}</span> : null}
                <span className="dir__size">{e.type === 'dir' ? '' : e.sizeText}</span>
              </div>
            )
          })}
        </div>
      ) : (
        <p className="tool__note">{v.running ? '读取目录中…' : '（空目录）'}</p>
      )}
      {v.notes.length > 0 ? (
        <div className="tool__notes">
          {v.notes.map((n, i) => (
            <p key={i}>{n}</p>
          ))}
        </div>
      ) : null}
    </>
  )
}

const TODO_LABEL: Record<string, string> = {
  completed: '已完成',
  in_progress: '进行中',
  pending: '待办',
  cancelled: '已取消',
}

const TODO_MARK: Record<string, string> = {
  completed: '✓',
  in_progress: '◐',
  pending: '○',
  cancelled: '✕',
}

function TodoBody({ v }: { v: Extract<ToolView, { kind: 'todo' }> }) {
  if (v.items.length === 0) {
    return <p className="tool__note">{v.running ? '更新中…' : '（待办清单为空）'}</p>
  }
  // 类名用 `.todo-list*` 而**不是** `.todo*`：右栏待办行也叫 `.todo`（panels.css 的
  // `display:flex`），且 panels.css 在 tools.css 之后加载 → 同名容器被覆盖成横向 flex 行，
  // 每条待办挤成一条竖排细列（2026-12 操作者截图）。专属类名 + 每行「状态列 + 正文」两列。
  return (
    <div className="todo-list">
      {v.items.map((t, i) => {
        const known = t.status === 'completed' || t.status === 'in_progress' || t.status === 'cancelled'
        const cls = known ? t.status : 'pending'
        return (
          <div className={`todo-list__item todo-list__item--${cls}`} key={`${t.id}-${i}`}>
            <span className="todo-list__state">
              <span className="todo-list__mark" aria-hidden="true">
                {TODO_MARK[t.status] ?? '·'}
              </span>
              <span className="todo-list__label">{TODO_LABEL[t.status] ?? t.status}</span>
            </span>
            <span className="todo-list__text">{t.content || '（空）'}</span>
          </div>
        )
      })}
    </div>
  )
}

function AskBody({ v }: { v: Extract<ToolView, { kind: 'ask' }> }) {
  return (
    <>
      <div className="ask tool__ask">
        {v.questions.map((q, i) => (
          <div className="ask__q" key={i}>
            <div className="ask__header">
              {q.header || `问题 ${i + 1}`}
              {q.multiSelect ? ' · 可多选' : ''}
            </div>
            {q.question ? <div>{q.question}</div> : null}
            {q.options.length > 0 ? (
              <div className="ask__opts">
                {q.options.map((o, j) => (
                  <div className="ask__opt" key={j}>
                    <b>{o.label}</b>
                    {o.description ? <span>{o.description}</span> : null}
                  </div>
                ))}
              </div>
            ) : null}
          </div>
        ))}
      </div>
      {v.answer ? <pre className="pre">{clampText(v.answer)}</pre> : null}
    </>
  )
}

function SkillBody({ v }: { v: Extract<ToolView, { kind: 'skill' }> }) {
  const text = v.output || (v.running ? '加载中…' : v.error ? '' : '（无输出）')
  return (
    <>
      {v.path ? <div className="tool__note">路径：{v.path}</div> : null}
      {text ? <pre className="pre">{clampText(text)}</pre> : null}
    </>
  )
}

function GenericBody({ v }: { v: Extract<ToolView, { kind: 'generic' }> }) {
  if (v.text.trim()) return <pre className="pre">{clampText(v.text)}</pre>
  if (v.rows.length > 0) {
    return (
      <div className="tool__kv">
        {v.rows.map((r, i) => (
          <div className="tool__kv-row" key={`${r.key}-${i}`}>
            <span className="tool__kv-key">{r.key}</span>
            <span className="tool__kv-val">{r.value || '—'}</span>
          </div>
        ))}
      </div>
    )
  }
  return <p className="tool__note">{v.running ? '进行中…' : '（无输出）'}</p>
}

/** 队友运行状态 → 颜色档（未知状态用中性色，不抛错）。 */
const TEAM_STATE_TONE: Record<string, string> = {
  pending: 'run',
  running: 'run',
  done: 'ok',
  error: 'err',
  interrupted: 'err',
  cancelled: 'warn',
}

function TeamBody({ v }: { v: Extract<ToolView, { kind: 'team' }> }) {
  const empty = v.members.length === 0 && v.fields.length === 0 && v.notes.length === 0 && !v.output
  if (empty) return <p className="tool__note">{v.running ? '进行中…' : '（无输出）'}</p>
  return (
    <div className="team">
      {v.members.length > 0 ? (
        <div className="team__members">
          {v.members.map((m, i) => (
            <div className="team__member" key={`${m.sessionId || m.name}-${i}`}>
              <span className="team__name">{m.name || m.sessionId || '（未命名队友）'}</span>
              {m.role ? <span className="team__role">{m.role}</span> : null}
              {m.status ? (
                <span className={`team__state team__state--${TEAM_STATE_TONE[m.status] ?? 'plain'}`}>
                  {teamStatusLabel(m.status)}
                </span>
              ) : null}
              {m.summary ? <span className="team__summary">{m.summary}</span> : null}
            </div>
          ))}
        </div>
      ) : null}
      {v.fields.length > 0 ? (
        <div className="team__fields">
          {v.fields.map((f, i) => (
            <div className="team__field" key={`${f.label}-${i}`}>
              <span className="team__label">{f.label}</span>
              <span className="team__value">{f.value}</span>
            </div>
          ))}
        </div>
      ) : null}
      {v.notes.length > 0 ? (
        <div className="team__notes">
          {v.notes.map((n, i) => (
            <p key={i}>{n}</p>
          ))}
        </div>
      ) : null}
      {v.output ? <pre className="pre">{clampText(v.output)}</pre> : null}
      {v.running && !v.output ? <p className="tool__note">进行中…</p> : null}
    </div>
  )
}

function Diff({ rows }: { rows: DiffRow[] }) {
  return (
    <div className="diff">
      {rows.map((r, i) => (
        <div key={i} className={`diff__row${r.k === 'ctx' ? '' : ` diff__row--${r.k}`}`}>
          <span className="diff__no">{r.no > 0 ? r.no : ''}</span>
          <span className="diff__sign">{r.k === 'add' ? '+' : r.k === 'del' ? '−' : ''}</span>
          <span className="diff__code">{r.text || ' '}</span>
        </div>
      ))}
    </div>
  )
}
