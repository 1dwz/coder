/**
 * 工具调用卡片。
 *
 * 形态：一行「图标 + 动词 + 目标 + 读数 + 状态点」，点开展开正文。
 * 卡片种类由**后端下发**的 `card`（live）或 `view`（历史）决定——前端不再对工具名做归一化，
 * 那是服务端 `agent::canonical_tool_name` 的判据（两份判据必然分叉）。
 */
import { useState } from 'react'

import { asRecord, asString, diffLines, diffStats, fmtClock, type DiffRow } from '../../text/fmt'
import { planFromTool, reportTitle, statusLabel } from './report-plan'
import { ReportCard } from './ReportCard'

export type ToolData = {
  tool: string
  view?: string
  args?: unknown
  result?: string
  status: 'running' | 'ok' | 'error'
  elapsedMs?: number
  error?: string
}

const META: Record<string, { icon: string; verb: string }> = {
  run_command: { icon: '⌘', verb: '执行命令' },
  run_background: { icon: '⌘', verb: '后台运行' },
  wait_task: { icon: '⌘', verb: '等待任务' },
  get_task_output: { icon: '⌘', verb: '读取输出' },
  kill_task: { icon: '⌘', verb: '终止任务' },
  write_file: { icon: '✎', verb: '写入文件' },
  edit_file: { icon: '✎', verb: '编辑文件' },
  search_code: { icon: '⌕', verb: '搜索代码' },
  read_file: { icon: '▤', verb: '读取文件' },
  list_dir: { icon: '▤', verb: '浏览目录' },
  todo_write: { icon: '☑', verb: '更新待办' },
  finish_task: { icon: '★', verb: '交付结果' },
  ask_user_question: { icon: '?', verb: '向你提问' },
  use_skill: { icon: '◇', verb: '加载技能' },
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

function targetOf(d: ToolData): string {
  const a = asRecord(d.args)
  for (const k of ['path', 'file_path', 'command', 'pattern', 'query', 'objective', 'name', 'url']) {
    const v = a[k]
    if (typeof v === 'string' && v.trim()) return v.trim()
  }
  if (typeof d.args === 'string') return d.args.slice(0, 160)
  return ''
}

type DiffInfo = { rows: DiffRow[]; add: number; del: number }

function diffOf(d: ToolData): DiffInfo | null {
  const view = d.view ?? d.tool
  const a = asRecord(d.args)
  const hunks: { before: string; after: string }[] = []
  if (view === 'edit_file') {
    if (Array.isArray(a.edits)) {
      for (const e of a.edits) {
        const r = asRecord(e)
        hunks.push({ before: asString(r.old_string ?? ''), after: asString(r.new_string ?? '') })
      }
    } else if (typeof a.old_string === 'string' || typeof a.new_string === 'string') {
      hunks.push({ before: asString(a.old_string ?? ''), after: asString(a.new_string ?? '') })
    }
  } else if (view === 'write_file') {
    hunks.push({ before: '', after: asString(a.content ?? '') })
  } else {
    return null
  }
  if (hunks.length === 0) return null
  const rows: DiffRow[] = []
  for (const h of hunks) {
    const r = diffLines(h.before, h.after)
    // 多个 hunk 之间插一行省略，避免读成一处连续修改
    if (rows.length > 0) rows.push({ k: 'ctx', no: 0, text: '⋯' })
    rows.push(...r)
  }
  const { add, del } = diffStats(rows)
  return { rows, add, del }
}

function clampText(t: string, max = 60_000): string {
  return t.length > max ? `${t.slice(0, max)}\n…（已截断，共 ${t.length} 字）` : t
}

export function ToolCard({ data, defaultOpen = false }: { data: ToolData; defaultOpen?: boolean }) {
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
  const target =
    hasReport && report
      ? reportTitle(report)
      : emptyReport && report && report.authoritative
        ? statusLabel(report.status)
        : targetOf(data)
  const diff = diffOf(data)
  const isTerm = ['run_command', 'run_background', 'wait_task', 'get_task_output', 'kill_task'].includes(view)
  const command = asRecord(data.args).command
  const stateLabel = data.status === 'running' ? '进行中' : data.status === 'error' ? '失败' : '完成'

  return (
    <div className="tool" data-open={open ? 'true' : 'false'} data-state={data.status}>
      <button
        type="button"
        className="tool__head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        title={target || data.tool}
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
            {target ? <span className="tool__target">{target}</span> : null}
          </span>
          {target ? null : null}
        </span>
        <span className="tool__meta">
          {diff ? (
            <>
              <span className="tool__add">+{diff.add}</span>
              <span className="tool__del">−{diff.del}</span>
            </>
          ) : null}
          {data.elapsedMs && data.elapsedMs > 400 ? <span>{(data.elapsedMs / 1000).toFixed(1)}s</span> : null}
        </span>
        <span
          className={`tool__state tool__state--${
            data.status === 'error' ? 'error' : data.status === 'running' ? 'running' : 'ok'
          }`}
          title={stateLabel}
          aria-label={stateLabel}
        />
      </button>

      {open ? (
        <div className="tool__body">
          <div className="tool__raw">
            <span>{data.tool}</span>
            {data.elapsedMs ? <span>{fmtClock(new Date(Date.now()).toISOString())}</span> : null}
          </div>
          {diff ? <Diff rows={diff.rows} /> : null}
          {hasReport && report ? <ReportCard report={report} /> : null}
          {reportError ? <p className="notice notice--err">{reportError}</p> : null}
          {/* 失败但服务端没给文案：不能说成「成功但没有内容」，也不能静默。 */}
          {reportFailed && !reportError ? <p className="notice notice--err">调用未成功（未返回错误说明）</p> : null}
          {emptyReport ? <p className="report__empty">{emptyText}</p> : null}
          {isTerm && typeof command === 'string' ? (
            <>
              <div className="term__cmd">{command}</div>
              <pre className={`term__out${data.status === 'error' ? ' term__out--err' : ''}`}>
                {clampText(data.result ?? (data.status === 'running' ? '执行中…' : '（无输出）'))}
              </pre>
            </>
          ) : null}
          {!hasReport && !reportError && !reportFailed && !emptyReport && !diff && !isTerm ? (
            <pre className="pre">
              {clampText(
                data.result ??
                  (data.status === 'running'
                    ? '进行中…'
                    : Object.keys(asRecord(data.args)).length > 0
                      ? JSON.stringify(data.args, null, 2)
                      : '（无输出）'),
              )}
            </pre>
          ) : null}
          {data.error ? <p className="notice notice--err">{data.error}</p> : null}
        </div>
      ) : null}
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
