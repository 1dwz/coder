import { useState } from 'react'

import { MemberToolDetail } from '@/features/thread/toolview/MemberToolDetail'
import { toolTone } from '@/features/thread/toolview/toolTone'
import type { TeamAgent, TeamToolLine } from '@/features/thread/toolview/types'
import { useSessionAgents } from '@/state/query'

/**
 * `team_delegate_task` 的展开体：**三层**。
 *
 * | 层 | 看到什么 |
 * |---|---|
 * | 1 | 折叠行一行（`委派 2 个成员 · 1 完成 1 进行中`）——由 `ToolCard` 画，不由本组件负责 |
 * | 2 | 每位成员一条：成员、任务首行、状态、此刻在做什么（进度） |
 * | 3 | 每条成员再点开：**它调用过的工具**（工具名 + 路径/命令 + 成败）；单条调用再点开是
 *       参数与结果**原文**（按需取，见 `MemberToolDetail`）；以及它发布的结论 |
 *
 * # 为什么第 3 层要读轮询
 *
 * 工具结果里的 `tools` 是**收尾快照**（成员跑完时落的那一份）。成员还在跑时那一份还不存在，
 * 而用户要看的是「此刻在做什么」。所以本组件在还有成员在跑时，用
 * `GET /api/sessions/:id/agents`（3s 轮询，服务端读时投影）把流水覆盖成更新的那一份。
 *
 * 两条来源是**同一个投影**的两个时刻（见后端 `Db::team_task_tools`），因此：
 * 实时看到的内容与刷新后重建的内容形状一致，只是「新鲜度」不同——不是两套渲染。
 *
 * # 匹配必须**一对一**（2026-11-28 操作者报「重复显示」的修法）
 *
 * 名册里成员的 `id` 是**成员名**（后端 `"id": s.title`，如 `planner`），而 `task_id` 只给
 * 该成员**当前活跃**的那一条任务。于是派了两个 `planner`（一条 running、一条 queued）时：
 * running 那条按 `task_id` 命中自己，queued 那条 `task_id` 对不上——旧实现这时**按成员名
 * 回退**，命中的是同一个成员条目，把 running 的整份流水盖到自己头上。表现就是两行渲染
 * 同一批调用，看起来「重复显示」；而 queued 那条自己的一份快照被顶掉了。
 *
 * 现在的判据（`nameCount` 记每个成员名在本次委派里出现几次）：
 * 1. 先按 `task_id` **精确**匹配，命中就整份合并（流水 / 状态 / 真实任务 id）——
 *    这一刻我们确知名册条目与这一行是**同一条任务**；
 * 2. 只有**骨架行**（`draft`，结果还没到、`id` 只是成员名）才允许按成员名兜底，且
 *    `agents` 里同名成员**只有一条**（否则两条骨架行会认到同一个人）；兜底时
 *    **只借 `progress` 一句**——名册条目的 `status` / `tools` / `result` / `error` /
 *    `task_id` 属于「那个成员当前活跃的任务」，可能是**另一次执行**，借过来就是
 *    跨任务贴数据（见 `mergeDraft` 的注释）；
 * 3. 其余情况**保留快照**——不猜、不拿别人的流水顶上（服务端是事实的唯一作者）。
 *
 * 没有 `sessionId`（历史路径极端情形）时完全不轮询，只显示快照；按需详情也不可点开
 * （缺会话 id 就没有取原文的入口）。
 */
export function TeamView({
  agents,
  elapsedSecs,
  timedOut,
  cancelled,
  pending,
  rejected = [],
  sessionId,
  running,
}: {
  agents: TeamAgent[]
  elapsedSecs?: number
  timedOut?: boolean
  cancelled?: boolean
  pending?: number
  rejected?: Array<{ member: string; error: string }>
  sessionId?: string
  running?: boolean
}) {
  const live = agents.some((a) => a.status === 'running' || a.status === 'queued')
  const enabled = Boolean(sessionId) && (Boolean(running) || live)
  const { data } = useSessionAgents(sessionId ?? null, enabled)
  const liveMembers = data?.members ?? []

  const merged = mergeAgents(agents, liveMembers, sessionId)

  const pendingCount = pending ?? merged.filter((a) => a.status === 'running' || a.status === 'queued').length

  return (
    <div className="f-teamv" data-testid="team-view">
      <div className="f-teamv__note">
        {cancelled
          ? '等待被停止：任务本身未受影响，成员会继续跑到结束。'
          : timedOut
            ? `没在时限内全部结束（已等 ${elapsedSecs ?? '?'}s，仍有 ${pendingCount} 项在跑）。这不是失败，也不会取消任何任务。`
            : `${merged.length} 个成员 · 耗时 ${elapsedSecs ?? '?'}s`}
      </div>
      {rejected.length > 0 ? (
        <div className="f-teamv__rejected">
          <div className="f-tv__label">没有被派出</div>
          {rejected.map((r, i) => (
            <div key={i} className="f-teamv__reject">
              <span className="f-teamv__member">{r.member || '?'}</span>
              <span className="f-tv__out f-tv__out--err">{r.error}</span>
            </div>
          ))}
        </div>
      ) : null}
      {merged.length === 0 ? <div className="f-tv__empty">（没有任务）</div> : null}
      {merged.map((a, i) => (
        <AgentRow key={`${a.taskId ?? a.id}:${i}`} agent={a} sessionId={sessionId} />
      ))}
    </div>
  )
}

/** 合并后的行：多了「这条任务真实 id」（骨架行上是 `undefined`）与进度。 */
type MergedAgent = TeamAgent & { progress?: string | null; taskId?: string }

/** 轮询回来的成员条目（只用到这几个字段，不引入整份 API 类型）。 */
type LiveMember = {
  id: string
  status: string
  task_id: string | null
  progress?: string | null
  tool_calls?: Array<{
    call_id?: string
    tool: string
    view: string
    target: string
    state: string
    elapsed_ms?: number | null
  }>
}

/**
 * 把轮询到的成员态**一对一**并进结果里的那一份（判据见文件头注释）。
 *
 * 抽成纯函数是为了让「认领」这件事可以被逐条钉住：它没有 React、没有副作用，
 * 输入输出都是普通对象。
 */
export function mergeAgents(
  agents: TeamAgent[],
  liveMembers: LiveMember[],
  sessionId?: string,
): MergedAgent[] {
  // 同名成员计数：只有当这个名字**唯一**时，按成员名兜底才是无歧义的
  // ——两条同名骨架行（同一个成员被派了两次、结果都还没到）都兜底到同一个成员条目，
  // 就会一起显示同一句「此刻在做什么」，而那两行其实是两条不同的任务。
  const nameCount = new Map<string, number>()
  for (const a of agents) nameCount.set(a.member, (nameCount.get(a.member) ?? 0) + 1)

  return agents.map((a) => {
    // ① 精确匹配：结果里的任务 id 就是服务端的 `task_id`
    const byTask = liveMembers.find((x) => x.task_id && x.task_id === a.id)
    if (byTask) return mergeOne(a, byTask)
    // ② 骨架行只能按成员名「认出是谁」，**不能**借那个成员条目的任何事实
    //    （见 `mergeDraft` 的注释）；且同名成员必须唯一。
    if (a.draft === true && (nameCount.get(a.member) ?? 0) === 1) {
      const byName = liveMembers.find((x) => x.id === a.member)
      if (byName) return mergeDraft(a, byName)
    }
    // ③ 匹配不上：保留快照。骨架行的 `id` 不是任务 id，不能拿去拼按需详情端点。
    return { ...a, taskId: a.draft === true || !sessionId ? undefined : a.id }
  })
}

/**
 * 骨架行（结果还没到）只借「此刻在做什么」这一句，别的一概不借。
 *
 * # 为什么不能整份合并（2026-11-28 返工，独立验收提出的 P2）
 *
 * 骨架行的身份只有**成员名**，没有可对齐的任务 id。而名册条目的 `task_id` 属于
 * 「那个成员**当前活跃**的任务」——它很可能是**另一次执行**：上一轮委派因 `timed_out`
 * 返回、成员还在跑，此时又发一次委派，新卡片就处在 args 阶段。
 * 把名册条目的 `status` / `tools` / `result` / `error` / `task_id` 整份借过来，等于让
 * 排队中的新任务显示另一次执行的调用，用户点开还会用那个任务 id 取回**别人的**参数与
 * 结果原文——跨任务贴数据。
 *
 * 所以这里只允许拿两样：
 * - `progress`（「此刻在做什么」，它描述的是那个成员，不是某条任务的结果）；
 * - 「该成员有任务在跑」这件事本身由 `progress` 与骨架自己的 queued/running 表达。
 *
 * `tools` 保留骨架自己的（空数组），`taskId` 一律 `undefined`（不可点开、不发详情请求）。
 * 宁可少显示，也不显示别人的数据——服务端是事实的唯一作者。
 */
function mergeDraft(a: TeamAgent, m: LiveMember): MergedAgent {
  return {
    ...a,
    progress: m.progress,
    // 显式写出来（不靠 `...a` 隐含）：这两样**不许**被轮询覆盖
    tools: a.tools,
    taskId: undefined,
  }
}

/**
 * 把一条轮询读数**整份**并到一行上（流水 / 进度 / 状态 / 真实任务 id）。
 *
 * 只有 ①（按 `task_id` 精确匹配）能用它：那一刻我们确知名册条目与这一行是**同一条任务**。
 * 骨架行走 `mergeDraft`，只借 `progress` 一句。
 */
function mergeOne(a: TeamAgent, m: LiveMember): MergedAgent {
  const tools: TeamToolLine[] | undefined =
    m.tool_calls && m.tool_calls.length > 0
      ? m.tool_calls.map((c) => ({
          tool: c.tool,
          view: c.view,
          target: c.target,
          state: c.state,
          elapsed_ms: c.elapsed_ms ?? null,
          ...(c.call_id ? { call_id: c.call_id } : {}),
        }))
      : undefined
  return {
    ...a,
    // 成员正在跑时，轮询比快照新：只用它覆盖「还在跑」的那条，
    // 已经拿到终态的任务以结果为准（那才是队长这一轮看到的结论）。
    status:
      a.status === 'running' || a.status === 'queued'
        ? (m.status === 'idle' ? a.status : m.status)
        : a.status,
    tools: tools ?? a.tools,
    progress: m.progress,
    // 真实任务 id：按需详情端点要的就是它（骨架行只有成员名，不给）
    taskId: m.task_id ?? undefined,
  }
}

/** 第 2 层（一次成员执行）+ 第 3 层（它调了什么、结论是什么）。 */
function AgentRow({ agent, sessionId }: { agent: MergedAgent; sessionId?: string }) {
  const [open, setOpen] = useState(agent.status === 'running' || agent.status === 'queued')
  const first = firstLine(agent.task)
  const tone = stateTone(agent.status)
  const tools = agent.tools ?? []
  return (
    <div className="f-teamv__agent" data-open={open ? 'true' : 'false'} data-state={agent.status}>
      <button
        type="button"
        className="f-teamv__head"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={open ? '收起这位成员的执行详情' : '展开：它调用了哪些工具、结论是什么'}
      >
        <span className="f-tool__caret" aria-hidden="true" />
        <span className="f-teamv__member">{agent.member}</span>
        <span className={`f-teamv__state f-teamv__state--${tone}`}>{stateLabel(agent.status)}</span>
        <span className="f-teamv__task">
          {agent.progress && (agent.status === 'running' || agent.status === 'queued')
            ? agent.progress
            : first}
        </span>
        <span className="f-teamv__count">
          {tools.length > 0 ? `${tools.length} 次调用` : ''}
        </span>
      </button>
      {open ? (
        <div className="f-teamv__body">
          {tools.length > 0 ? (
            <ol className="f-teamv__tools" data-testid="team-tools">
              {tools.map((t, i) => (
                <ToolLine
                  // key 以 `call_id` 为主：它是这条调用的**稳定身份**。用下标会让
                  // 「流水满 12 条、最老的被淘汰」时后面每一条都换了 key，React 于是重建
                  // 它们——已展开的详情会跟着收起 / 换到别的行上。
                  // 旧记录没有 `call_id`（那时这一行本来就不可点开，没有展开态要保），
                  // 退回「展示器键 + 目标 + 下标」够用。
                  key={t.call_id ? `c:${t.call_id}` : `${t.view}:${t.target}:${i}`}
                  line={t}
                  sessionId={sessionId}
                  taskId={agent.taskId}
                />
              ))}
            </ol>
          ) : (
            <div className="f-tv__empty">
              {agent.status === 'running' || agent.status === 'queued'
                ? '还没调用工具'
                : '这次执行没有留下工具调用记录'}
            </div>
          )}
          {agent.result?.trim() ? (
            <>
              <div className="f-tv__label">结论</div>
              <div className="f-tv__out f-teamv__result">{agent.result}</div>
            </>
          ) : null}
          {agent.error?.trim() ? (
            <>
              <div className="f-tv__label">失败原因</div>
              <div className="f-tv__out f-tv__out--err">{agent.error}</div>
            </>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/**
 * 第 3 层里的一条调用。
 *
 * **可点开的条件**（缺一即不可点，如实退化成一行静态文字）：
 * 这条调用有稳定的 `call_id`（旧记录没有），
 * 且它所属的那条任务有**真实任务 id**（骨架行的 `id` 只是成员名），
 * 且本组件拿到了会话 id（按需详情端点的另一半路径）。
 *
 * 详情**点开时才挂载**（`{tOpen ? <MemberToolDetail/> : null}`），不是提前预取：
 * 一份响应最坏可达数百 KB，而用户绝大多数时候只展开一两条。
 */
function ToolLine({
  line,
  sessionId,
  taskId,
}: {
  line: TeamToolLine
  sessionId?: string
  taskId?: string
}) {
  const [tOpen, setTOpen] = useState(false)
  const canOpen = Boolean(sessionId && taskId && line.call_id)
  const body = (
    <>
      <span className="f-teamv__dot" aria-hidden="true" />
      <code className="f-teamv__tool-name">{line.view || line.tool}</code>
      {line.target ? (
        <span className="f-teamv__tool-target" title={line.target}>
          {line.target}
        </span>
      ) : null}
      {line.elapsed_ms != null ? <span className="f-teamv__ms">{fmtMs(line.elapsed_ms)}</span> : null}
    </>
  )
  return (
    <li className={`f-teamv__tool is-${toolTone(line.state)}`} data-call={line.call_id ?? ''}>
      {canOpen ? (
        <button
          type="button"
          className="f-teamv__tool-btn"
          aria-expanded={tOpen}
          onClick={() => setTOpen((v) => !v)}
          title={tOpen ? '收起参数与结果' : '展开：这条调用的参数与结果原文'}
        >
          {body}
        </button>
      ) : (
        body
      )}
      {canOpen && tOpen ? (
        <MemberToolDetail sessionId={sessionId!} taskId={taskId!} callId={line.call_id!} />
      ) : null}
    </li>
  )
}

/** 任务正文的第一行（任务书是多段 Markdown，车道里只放最前面那点信息）。 */
function firstLine(task: string): string {
  const line = task
    .split('\n')
    .map((s) => s.trim())
    .find((s) => s && !s.startsWith('#'))
  if (!line) return task.slice(0, 80)
  return line.length > 80 ? line.slice(0, 80) + '…' : line
}

function stateLabel(st: string): string {
  if (st === 'queued') return '排队'
  if (st === 'running') return '执行中'
  if (st === 'completed') return '完成'
  if (st === 'failed') return '失败'
  if (st === 'cancelled') return '已取消'
  return st || '?'
}

function stateTone(st: string): string {
  if (st === 'failed') return 'fail'
  if (st === 'running' || st === 'queued') return 'run'
  return 'ok'
}

function fmtMs(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`
  return `${(ms / 1000).toFixed(1)}s`
}
