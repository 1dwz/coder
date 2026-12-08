import { useQueryClient } from '@tanstack/react-query'
import { useMemo, useState } from 'react'

import { navigate } from '@/app/routes'
import type { GitChange, GitReport, GitRepoReport, SubagentRow, TodoItem } from '@/api/types'
import { describeError } from '@/live/finalize'
import { useRunActions, useSessionActions } from '@/state/actions'
import {
  queryKeys,
  useGitStatus,
  useHealth,
  useSessions,
  useSessionTodos,
  useSubagents,
} from '@/state/query'
import { Badge, Box } from '@/ui'

/**
 * 右栏：**四块读数**，按「影响我现在做什么」排序（2026-11 操作者要求）。
 *
 * | 块 | 回答的问题 | 数据源 |
 * |---|---|---|
 * | **待办** | 这次任务还剩哪几步？ | `GET /api/sessions/:id/todos`（`todo_write` 的落库副本） |
 * | **队友** | 我申请的小弟们跑得怎样了？ | `GET /api/sessions/:id/subagents`（服务端算的状态与结论） |
 * | **Git** | 我的工作区现在有未提交改动吗？ | `GET /api/sessions/:id/git`（`git status --porcelain=v2`） |
 * | **运行** | 服务还健康吗？跑着几个任务？ | `/api/health` + `/api/sessions` |
 *
 * ## 为什么子代理紧跟在待办之后
 *
 * 两者都是「这件事的进度面」：待办是模型自己写下的计划，子代理是它真的分出去的活。
 * 用户抬头看右栏时问的第一句话是「还要多久」——而分出去的那几条（可能并行跑着）
 * 恰恰不在对话流里（它们有自己的会话），只能靠这块读数看见。
 *
 * ## 为什么是这个顺序
 *
 * 待办与子代理是**这次任务的工作面**——它们随任务变化，是用户一分钟内会看很多次的东西；
 * Git 是**工作区面**；最后一块是**机器面**（内存 / 运行时长 / 库体积 / MCP / 构建号），
 * 几分钟才需要瞄一眼。旧实现把「机器面」放在最上面（三张指标卡），于是每次抬头第一眼
 * 看到的都是「内存 110 MB」——一个从不变化、也不影响任何决策的数字。
 *
 * ## 三条贯穿全块的纪律
 *
 * 1. **读不到 ≠ 0**：任何读数拿不到时写「读不到」/ 整块不渲染，绝不写 0
 *    （0 的含义是「确实没有」，与「不知道」正相反）。
 * 2. **事实与故障分开**：「这个目录不是 git 仓库」是事实（`repo:false`）；
 *    「git 超时」是故障（`ok:false`）。两者在界面上必须是两句话。
 * 3. **不新开协议**：全部复用既有端点，前端只做投影。
 */
export function Panels({ sessionId }: { sessionId: string | null }) {
  const { data: sessions } = useSessions()
  const session = useMemo(
    () => (sessionId ? sessions?.find((s) => s.id === sessionId) : undefined),
    [sessions, sessionId],
  )
  /**
   * 「会话已经不在列表里」——**只在列表确实拿到了的时候**才成立。
   *
   * 不判 `sessions` 是否已到，会把「列表还在加载」说成「会话不存在」，
   * 那是把瞬态读成事实（本仓最忌讳的那类谎话）。
   *
   * 两个派生值分工不同，不能合并：
   * - `sessionExists`：**确认存在**才为真。待办块用它决定要不要发请求——
   *   用 `!sessionMissing` 会让首帧（列表未到）就发出那条注定 404 的请求，
   *   而那正是本次要修掉的形态（实测测试会抓到这条请求）。
   * - `sessionMissing`：**确认不存在**才为真。渲染「会话不存在」用。
   */
  const sessionsLoaded = sessions !== undefined
  const sessionExists = Boolean(sessionId && session)
  const sessionMissing = Boolean(sessionId && sessionsLoaded && !session)
  const running = useMemo(
    () =>
      (sessions ?? []).filter(
        // 子代理会话在跑时不进这份清单：它已经有专门的「子代理」块（那里能看状态、能停、
        // 能点开），在这里再列一次会让用户看到一个「自己没建过的会话」，
        // 而侧栏已经把它过滤掉了——两处口径必须一致。
        (s) => s.active_run && s.active_run.status === 'running' && !s.parent_session_id,
      ),
    [sessions],
  )
  return (
    <aside className="f-panels" aria-label="状态">
      <TodoBlock sessionId={sessionId} sessionExists={sessionExists} sessionMissing={sessionMissing} />
      <SubagentBlock
        sessionId={sessionId}
        sessionExists={sessionExists}
        sessionMissing={sessionMissing}
      />
      <GitBlock sessionId={sessionId} cwd={session?.cwd ?? null} sessionMissing={sessionMissing} />
      <RuntimeBlock sessionId={sessionId} running={running} />
    </aside>
  )
}

/**
 * 「待办」块：模型自己维护的清单（`todo_write` 的覆盖式语义）。
 *
 * 三种状态各有明确文案，**不得合并**：
 * - 没有会话 → 整块显示「没有打开的会话」；
 * - 会话已不存在（URL 里的 id 被删了）→ 「会话不存在」，**不请求**（后端只会回 404）；
 * - 会话但没清单 → 「这次任务还没建清单」（事实）；
 * - 有清单但来源 run 已结束 → 标「上次任务」徽标（否则用户以为当前任务正按它推进）。
 */
function TodoBlock({
  sessionId,
  sessionExists,
  sessionMissing,
}: {
  sessionId: string | null
  /** 列表里**确认**有这个会话。未确认（含列表还没到）一概不发请求。 */
  sessionExists: boolean
  /** 列表里**确认**没有这个会话（列表已加载 + 找不到）。 */
  sessionMissing: boolean
}) {
  // 会话确认存在才去问它的清单。用 `!sessionMissing` 会在首帧就发出那条注定 404 的请求
  // （列表还没到时 `sessionMissing` 仍是 false），正是本次要修的形态。
  const { data, error } = useSessionTodos(sessionExists ? sessionId : null)
  const todos = data?.todos ?? null
  const items = todos?.todos ?? []
  const done = todos?.completed ?? 0
  const total = todos?.total ?? 0
  // 进度只认「已办完」：cancelled 不算完成，否则「取消掉一半」会显示成 50% 进度。
  const pct = total > 0 ? Math.round((done / total) * 100) : 0

  return (
    <Box
      tone="flat"
      title={
        <span className="f-panels__title">
          待办
          {total > 0 ? (
            <span className="f-panels__title-meta">
              {done}/{total}
            </span>
          ) : null}
          {data?.active === false && data?.run_exists !== false && total > 0 ? (
            <Badge tone="dim">上次任务</Badge>
          ) : null}
        </span>
      }
    >
      {!sessionId ? (
        <p className="f-panels__hint">没有打开的会话</p>
      ) : sessionMissing ? (
        // 事实：URL 里那个会话已经不在了（被删 / 列不到了）。这不是故障，
        // 也不该说成「后端不可达」——重启服务对这句话毫无用处。
        <p className="f-panels__hint">会话不存在（可能已被删除）</p>
      ) : error ? (
        /*
         * 原因按**错误类型**说，不写死「后端不可达」。
         *
         * 旧实现把这一支一律渲染成「待办清单读取失败（后端可能不可达）」，于是
         * 「URL 里的会话已被删除」（404）与「服务真的连不上」（transport）说成同一句话——
         * 前者去重启服务完全无用，后者才是该去看左下角状态的那种。`describeError`
         * 已按 `ApiError.kind/status` 分好档（404 说会话不存在、transport 说连不上），
         * 这里没有理由再自造一句更差的。与右边 Git 块同一处置（它一直用 `describeError`）。
         */
        <p className="f-panels__err">{describeError(error)}</p>
      ) : !data ? (
        <p className="f-panels__hint">读取中…</p>
      ) : items.length === 0 ? (
        <p className="f-panels__hint">
          这次任务还没建清单。多步任务开工前模型会先建一份，进度就在这儿看。
        </p>
      ) : (
        <>
          <div
            className="f-panels__progress"
            role="progressbar"
            aria-valuenow={done}
            aria-valuemin={0}
            aria-valuemax={total}
            aria-label={`待办进度 ${done}/${total}`}
          >
            <span className="f-panels__progress-fill" style={{ width: `${pct}%` }} />
          </div>
          <ul className="f-todos">
            {items.map((t) => (
              <TodoRow key={t.id} item={t} />
            ))}
          </ul>
        </>
      )}
    </Box>
  )
}

/**
 * 一条待办。
 *
 * 状态**三通道**：字形（✓ ◐ ○ ✕）+ 颜色 + 文字。只给颜色会让色盲用户分不出
 * 「进行中」与「待办」——而这两者恰好是「还要不要动手」的判据。
 *
 * `aria-label` 带状态词：读屏读到的是一个勾选框形状的字符时没有语义，
 * 必须由 label 补上「已完成 / 进行中 / 待办 / 已取消」。
 */
function TodoRow({ item }: { item: TodoItem }) {
  const mark =
    item.status === 'completed'
      ? '✓'
      : item.status === 'in_progress'
        ? '◐'
        : item.status === 'cancelled'
          ? '✕'
          : '○'
  const label =
    item.status === 'completed'
      ? '已完成'
      : item.status === 'in_progress'
        ? '进行中'
        : item.status === 'cancelled'
          ? '已取消'
          : '待办'
  return (
    <li className={`f-todos__item f-todos__item--${item.status}`} aria-label={`${label}：${item.content}`}>
      <span className="f-todos__mark" aria-hidden="true">
        {mark}
      </span>
      <span className="f-todos__text">{item.content}</span>
    </li>
  )
}

/**
 * 「队友」块：本会话申请过的队友（`request_teammate` / `assign_task` 的那些）。
 *
 * ## 为什么它必须存在
 *
 * 队友跑在**独立会话**里，那个会话不进侧栏（侧栏只列顶层会话）。也就是说：派出去之后，
 * 用户在主视图里看不到它的任何进展——除非这里有一块读数。这不是「锦上添花」的附加面板，
 * 它是这个功能在界面上的**唯一可见面**。
 *
 * ## 三种形态分开说（不得合并）
 *
 * - 没派过 → 一句话说明「什么会出现在这里」；
 * - 在跑 → 标题 + 状态 + 相位 + 「停止」（停止是真动作：`POST /api/runs/:id/cancel`）；
 * - 跑完 → 标题 + 状态 + 结论；结论**默认折叠**（一次子任务能带出几万字，
 *   展开渲染会把整块右栏推走）。
 *
 * ## 状态与结论都来自服务端
 *
 * `status` / `summary` / `active` 全部是 `GET /api/sessions/:id/subagents` 的读数。
 * 前端不自己数、不自己推：两份判据会在「界面说在跑、库里已结束」时分叉，而两边都不报错。
 */
function SubagentBlock({
  sessionId,
  sessionExists,
  sessionMissing,
}: {
  sessionId: string | null
  sessionExists: boolean
  sessionMissing: boolean
}) {
  const { data, error } = useSubagents(sessionExists ? sessionId : null)
  const { cancel } = useRunActions()
  const { remove } = useSessionActions()
  const qc = useQueryClient()
  const [stopping, setStopping] = useState<string | null>(null)
  const [dismissing, setDismissing] = useState<string | null>(null)
  const [actErr, setActErr] = useState<string | null>(null)
  const rows = data?.subagents ?? []
  const active = data?.active ?? 0
  // 坏形状（老后端 / 代理返回空对象）时降级成 0 而不是崩：`limits` 是**附加说明**，
  // 它缺失不该让整块右栏白掉（`data?.limits.x` 在 `limits` 缺失时会抛 TypeError）。
  const maxActive = data?.limits?.max_active ?? 0
  const maxTeammates = data?.limits?.max_teammates ?? 0

  return (
    <Box
      tone="flat"
      title={
        <span className="f-panels__title">
          队友
          {active > 0 ? <span className="f-panels__title-meta">{active} 在跑</span> : null}
        </span>
      }
    >
      {!sessionId ? (
        <p className="f-panels__hint">没有打开的会话</p>
      ) : sessionMissing ? (
        // 与另外两块同一句话、同一判据：右栏三处各说各的会自相矛盾。
        <p className="f-panels__hint">会话不存在（可能已被删除）</p>
      ) : error ? (
        // 原因按错误类型说（404 说会话不存在、transport 说连不上），不写死一句「读取失败」。
        <p className="f-panels__err">{describeError(error)}</p>
      ) : !data ? (
        <p className="f-panels__hint">读取中…</p>
      ) : rows.length === 0 ? (
        <p className="f-panels__hint">
          还没申请过队友。模型申请一个队友并派活时，它的进度和结论会出现在这里
          {maxActive > 0 ? `（同时最多 ${maxActive} 个在跑` : ''}
          {maxTeammates > 0 ? `，名册上限 ${maxTeammates} 个）` : maxActive > 0 ? '）' : ''}。
        </p>
      ) : (
        <>
          <ul className="f-subagents">
            {rows.map((s) => (
              <SubagentRowView
                key={s.session_id}
                row={s}
                active={s.session_id === sessionId}
                stopping={stopping === s.run_id}
                deleting={dismissing === s.session_id}
                onOpen={() => navigate({ view: 'thread', sessionId: s.session_id })}
                onStop={() => {
                  if (!s.run_id) return
                  setActErr(null)
                  setStopping(s.run_id)
                  void cancel(s.run_id)
                    // 停止成功**立刻按权威重拉**：轮询窗口是 4 秒，靠它等会把「点了停止却
                    // 还在转圈」呈现给用户。这里不自己把状态改成「已取消」——那是在客户端
                    // 编一条服务端事实（`.coder/rules/服务器权威.md`）。
                    .then(() =>
                      sessionId
                        ? qc.invalidateQueries({ queryKey: queryKeys.subagents(sessionId) })
                        : undefined,
                    )
                    .catch((e: unknown) => setActErr(describeError(e)))
                    .finally(() => setStopping(null))
                }}
                onDelete={() => {
                  const running = s.status === 'pending' || s.status === 'running'
                  const ok = window.confirm(
                    running
                      ? `删除队友「${s.name}」会先停止它正在跑的任务，并永久删除它的历史。继续？`
                      : `删除队友「${s.name}」并永久删除它的历史？`,
                  )
                  if (!ok) return
                  setActErr(null)
                  setDismissing(s.session_id)
                  void remove(s.session_id)
                    .then(() =>
                      sessionId
                        ? qc.invalidateQueries({ queryKey: queryKeys.subagents(sessionId) })
                        : undefined,
                    )
                    .catch((e: unknown) => setActErr(describeError(e)))
                    .finally(() => setDismissing(null))
                }}
              />
            ))}
          </ul>
          {actErr ? <p className="f-panels__err">{actErr}</p> : null}
        </>
      )}
    </Box>
  )
}

/**
 * 一个队友：状态徽标 + 名字 + 角色 + 操作 + 结论（折叠）。
 *
 * 状态文案用**词**而不是只有颜色：色盲用户分不出「运行中」与「完成」，
 * 而这两者恰好是「要不要等它」的判据。`aria-label` 同时带上状态词。
 */
function SubagentRowView({
  row,
  active,
  stopping,
  deleting,
  onOpen,
  onStop,
  onDelete,
}: {
  row: SubagentRow
  /** 当前打开的就是这个队友会话（用 `aria-current` 标出来）。 */
  active: boolean
  stopping: boolean
  deleting: boolean
  onOpen: () => void
  onStop: () => void
  onDelete: () => void
}) {
  const status = row.status ?? null
  const running = status === 'pending' || status === 'running'
  const tone = running ? 'warn' : status === 'done' ? 'ok' : status === 'cancelled' ? 'dim' : 'err'
  const label =
    status === 'pending'
      ? '排队中'
      : status === 'running'
        ? '运行中'
        : status === 'done'
          ? '完成'
          : status === 'cancelled'
            ? '已取消'
            : status === 'interrupted'
              ? '已中断'
              : status === null
                ? '未开始'
                : '失败'
  // 相位只在运行中有意义（`thinking` / `tool` / `retrying`）：跑完之后读它没有信息量。
  const phase =
    running && row.phase
      ? row.phase === 'tool'
        ? '工具'
        : row.phase === 'retrying'
          ? '重试中'
          : '思考'
      : null
  return (
    <li className="f-subagents__item" aria-current={active ? 'true' : undefined}>
      <div className="f-subagents__head">
        <Badge tone={tone}>{label}</Badge>
        <button
          type="button"
          className="f-subagents__title"
          title="打开这个子代理的会话（看它的完整过程）"
          onClick={onOpen}
        >
          {row.name || row.session_id.slice(0, 8)}
        </button>
      </div>
      <div className="f-subagents__meta">
        <span className="f-panels__dim">角色：{row.role || '未知'}</span>
        {phase ? <span className="f-panels__dim">当前：{phase}</span> : null}
        {running && row.run_id ? (
          <button
            type="button"
            className="f-subagents__act"
            disabled={stopping}
            onClick={onStop}
            title="停止这个子代理（它自己的会话仍在，可打开查看）"
          >
            {stopping ? '停止中…' : '停止'}
          </button>
        ) : null}
        <button
          type="button"
          className="f-subagents__act"
          disabled={deleting}
          onClick={onDelete}
          title="删除这个队友及其全部历史（不可恢复）"
        >
          {deleting ? '删除中…' : '删除'}
        </button>
      </div>
      {/*
        运行中优先：**即使载荷里带了正文也不把它当结论展示**。
        服务端在运行中对 `summary` 一律返回 null（那是过程稿），但界面不能只靠这一条——
        后果是把半成品当结论给用户看（用户会以为它做完了）。判据在渲染处再判一次，
        代价是一次 `running` 判断，收益是这条谎话不可能成立。
      */}
      {running ? (
        <p className="f-panels__dim">还在跑，跑完会有结论（也可以先结束本轮，它会回注一条消息）。</p>
      ) : row.summary ? (
        <details className="f-subagents__summary">
          <summary>结论</summary>
          {/* 与 `CheckpointCard` 同一取向：结论正文按纯文本展示，不做 Markdown——
              队友的结论里常含代码块与路径，转 Markdown 会把缩进吃掉。 */}
          <pre>{row.summary}</pre>
        </details>
      ) : null}
    </li>
  )
}

/**
 * 「Git」块：工作区未提交改动。
 *
 * 三种形态分开（这是本块唯一容易写错的地方）：
 * - `repo:false` → 「不在 git 仓库里」（**事实**）；
 * - `ok:false` → 「读不到」+ 原因（**故障**，且原因必须显示——只说「读不到」等于让人去翻日志）；
 * - `repo:true` → 分支 + ahead/behind + 改动分组。
 *
 * 文件列表按「冲突 / 已暂存 / 工作区 / 未跟踪」分组而不是平铺：同一个文件可能同时
 * 「已暂存又改了」，平铺时会出现两行同路径，用户会以为是两个文件。
 */
/**
 * 收窄到「真的有仓库」那一支。
 *
 * 为什么是**本文件内的**局部函数而不是 `api/types.ts` 导出的谓词：`archBoundary`
 * 门禁禁止 `features/**` 导入 `api/**` 的**运行期值**（只允许 `import type`——
 * 类型编译后被擦除，不产生依赖）。谓词是运行期值，所以它必须住在消费侧。
 *
 * 为什么值得抽成谓词而不是在 JSX 里内联 `data.repo !== true`：内联要写两遍判据
 * （一次分支、一次传参），而两份判据一旦与上游漂移（比如将来多一种 `repo:'submodule'`），
 * 症状是 `GitDetail` 在 `counts.changed` 上崩掉——整个右栏白掉，控制台里才有线索。
 */
function hasRepo(v: GitReport): v is GitRepoReport {
  return v.repo === true
}
function GitBlock({
  sessionId,
  cwd,
  sessionMissing,
}: {
  sessionId: string | null
  cwd: string | null
  sessionMissing: boolean
}) {
  const { data, error } = useGitStatus(sessionId, cwd)
  return (
    <Box tone="flat" title={<span className="f-panels__title">Git</span>}>
      {!sessionId ? (
        <p className="f-panels__hint">没有打开的会话</p>
      ) : sessionMissing ? (
        // 与左边「待办」块同一句话、同一判据：两块各说各的会让右栏自相矛盾
        // （一块说「会话不存在」、另一块说「没有打开的会话」）。
        <p className="f-panels__hint">会话不存在（可能已被删除）</p>
      ) : !cwd ? (
        <p className="f-panels__hint">读取中…</p>
      ) : error ? (
        /*
         * 「读不到」的原因必须显示出来。后端对四种失败（git 不在 / 超时 / 输出过大 /
         * 目录不存在）返回的是 `200 + {ok:false, error}`，而 `api.request` 把
         * 「2xx 带 `{ok:false,error}`」统一归一成业务失败并**抛出** `ApiError`
         * （全仓约定，见 client.ts 的「错误只归一化一次」）。
         *
         * **绝不能**把它渲染成「工作区干净」或「不在 git 仓库」——那两句是事实陈述，
         * 而这是一次读取故障。
         */
        <p className="f-panels__err">{describeError(error)}</p>
      ) : !data ? (
        <p className="f-panels__hint">读取中…</p>
      ) : data.repo === false ? (
        <p className="f-panels__hint">{data.reason}</p>
      ) : hasRepo(data) ? (
        <GitDetail data={data} />
      ) : (
        /*
         * 载荷形状不认识：**必须说出来**，不能当成「仓库干净」。
         *
         * 这条分支不是假想的：第一版把 cwd 当 sessionId 发出去，后端 404 返回
         * `{error}`（已被 client 归一成 ApiError，所以实际走的是 error 分支）；
         * 而「后端版本不一致、浏览器持旧 bundle」也可能给出别的形状——
         * 那时 `GitDetail` 会在 `counts.changed` 上崩掉，右栏整块白。
         */
        <p className="f-panels__err">git 读数形状不认识（后端版本可能不一致，试试刷新）</p>
      )}
    </Box>
  )
}

function GitDetail({ data }: { data: GitRepoReport }) {
  const { counts } = data
  const clean = counts.changed === 0
  /*
   * 裁剪范围：工作区只是仓库的一个子目录时，这里的读数**不含**仓库其它部分。
   * 必须说出来——否则用户看到「3 个改动」会以为整个仓库只有 3 个（而实际可能有几千个，
   * 那正是 2026-11 操作者报「有问题啊 不是工作路径 的git」时看到的形态）。
   */
  const scoped = (data.scope ?? '') !== ''
  return (
    <>
      <div className="f-panels__git-head">
        <span className="f-panels__git-branch" title={data.root ?? ''}>
          {data.detached ? '（分离 HEAD）' : (data.branch ?? '（分支未知）')}
        </span>
        {/*
          ahead/behind 为 null = 没设上游，**不是 0**：显示 0 会被读成「与远端齐平」，
          而事实是「不知道远端在哪」。两类文案必须分开。
        */}
        {data.ahead !== null || data.behind !== null ? (
          <span className="f-panels__git-ab" title={`上游 ${data.upstream ?? '未知'}`}>
            {data.ahead ? `↑${data.ahead}` : ''}
            {data.behind ? `↓${data.behind}` : ''}
            {!data.ahead && !data.behind ? '齐平' : ''}
          </span>
        ) : (
          <span className="f-panels__git-ab f-panels__dim" title="该分支没有设置上游">
            无上游
          </span>
        )}
      </div>

      {/* 工作区在仓库子目录里时，明确说出「只统计这里」 */}
      {scoped ? (
        <p className="f-panels__dim f-panels__scope" title={`仓库根：${data.root ?? '—'}`}>
          只统计工作区 <span className="f-panels__mono">{data.scope}</span>
        </p>
      ) : null}

      {clean ? (
        <p className="f-panels__hint">
          {scoped ? '这个工作区没有未提交改动' : '工作区干净（没有未提交改动）'}
        </p>
      ) : (
        <>
          <div className="f-panels__git-counts">
            {counts.conflicted > 0 ? <Badge tone="err">冲突 {counts.conflicted}</Badge> : null}
            {counts.staged > 0 ? <Badge tone="ok">已暂存 {counts.staged}</Badge> : null}
            {counts.unstaged > 0 ? <Badge tone="warn">未暂存 {counts.unstaged}</Badge> : null}
            {counts.untracked > 0 ? <Badge tone="dim">未跟踪 {counts.untracked}</Badge> : null}
          </div>
          <ul className="f-panels__list f-panels__list--tight">
            {data.files.map((f) => (
              <GitRow key={`${f.x}${f.y}:${f.path}`} file={f} />
            ))}
          </ul>
          {/* 被列表上限截掉的条数必须显示：静默少几行最容易被读成「就这些」。 */}
          {data.more > 0 ? (
            <p className="f-panels__hint">还有 {data.more} 个文件未列出（列表上限）</p>
          ) : null}
        </>
      )}

      {/*
        仓库范围内、但不属于本工作区的改动条数。

        **必须显示**：它回答「我少看了多少」。不显示时用户会以为仓库里就这些改动，
        而点开 `git status` 才发现有几千个（这正是本次修复的缺陷）。
      */}
      {data.out_of_scope > 0 ? (
        <p className="f-panels__hint" title="仓库的其它部分有这些改动，它们不属于当前工作区">
          另有 {data.out_of_scope} 个改动在工作区外（{data.root ?? '仓库根'}）
        </p>
      ) : null}
    </>
  )
}

/**
 * 一条改动文件。
 *
 * 两个状态字符并排显示，沿用 `git status --short` 的两列约定：`. ` 位置用空格占位
 * （`A ` = 已暂存的新文件，` M` = 只改了工作区，`MM` = 改了又暂存过）。
 *
 * 为什么不做 `trim()`：`A ` 与 `A` 在视觉上一样，但 ` M` 与 `M` 差一整列——
 * 裁掉前导空格后「只改了工作区」会显示成「已暂存」，而那正是最容易误判
 * 要不要 `git add` 的一档。空格由 CSS 的 `white-space: pre` 保住。
 */
function GitRow({ file }: { file: GitChange }) {
  const cls = file.conflicted
    ? 'err'
    : file.untracked
      ? 'dim'
      : file.x !== '.' && file.x !== '?'
        ? 'ok'
        : 'warn'
  // 目录部分与文件名分开着色：路径是 `crates/app/src/…` 这种长串，整行进一类颜色
  // 时文件名会被长前缀挤掉（268px 宽，实测只看得见目录）。
  const cut = file.path.lastIndexOf('/')
  const dir = cut >= 0 ? file.path.slice(0, cut + 1) : ''
  const name = cut >= 0 ? file.path.slice(cut + 1) : file.path
  // `.` → 空格：与 `git status --short` 的两列形态一致（`A ` / ` M` / `MM`）
  const xy = `${file.x === '.' ? ' ' : file.x}${file.y === '.' ? ' ' : file.y}`
  return (
    <li className="f-panels__git-row" title={file.orig ? `${file.orig} → ${file.path}` : file.path}>
      <span className={`f-panels__git-xy f-panels__git-xy--${cls}`} aria-hidden="true">
        {file.untracked ? ' ?' : file.conflicted ? ' !' : xy}
      </span>
      <span className="f-panels__git-path">
        <span className="f-panels__dim">{dir}</span>
        {name}
        {file.orig ? <span className="f-panels__dim"> ← {file.orig}</span> : null}
      </span>
    </li>
  )
}

/**
 * 「运行」块：机器面读数（健康 / 任务 / MCP / 插件 / 构建）。
 *
 * 三张指标卡（内存 / 运行时长 / 库体积）留在这里而不是最上面：它们是**趋势**读数
 * （「这台机器还健康吗」），不需要每秒盯着，但也不该被删——7x24 标准里
 * 「故障可观测」的唯一界面入口就是它们。
 */
function RuntimeBlock({
  sessionId,
  running,
}: {
  sessionId: string | null
  running: { id: string; title: string }[]
}) {
  const { data, error } = useHealth()
  if (error) {
    return (
      <Box tone="flat" title="运行">
        <p className="f-panels__err">读不到健康读数（后端可能不可达）</p>
      </Box>
    )
  }
  if (!data) {
    return (
      <Box tone="flat" title="运行">
        <p className="f-panels__hint">读取中…</p>
      </Box>
    )
  }

  const rss = typeof data.rss_bytes === 'number' ? `${Math.round(data.rss_bytes / 1024 / 1024)} MB` : '—'
  const healthy = data.status === 'ok'
  return (
    <Box tone="flat" title="运行">
      {/*
        表面只留**活数据**（2026-11-17 用户评审）：连接状态、执行中、排队、MCP、插件——
        这些是「现在要不要做点什么」的依据。内存 / 运行时长 / 库体积 / 构建号是**快照**
        （几分钟才变一次，且几乎不影响决策），原先和三张指标卡并列，把右栏 268px 的
        窄列填成一团。现在收进下面的「诊断」折叠区：需要时一眼可查，平时不占地方。
      */}
      <dl className="f-panels__kv">
        <dt>连接</dt>
        <dd>
          {healthy ? (
            <Badge tone="ok">
              <Dot tone="ok" />
              正常
            </Badge>
          ) : (
            <Badge tone="warn">
              <Dot tone="warn" />
              降级 · {data.degraded_because.join(', ') || '未知'}
            </Badge>
          )}
        </dd>
        <dt>运行中</dt>
        <dd>{data.runs?.active_entries ?? running.length}</dd>
        <dt>排队</dt>
        {/* `?? 0` 会把「读不到」写成「没有待执行任务」—— 与同表其它行的「读不到」自相矛盾，
            而用户会据此判断「我提交的排队内容没进去」。 */}
        <dd>{data.runs?.queued_total ?? '读不到'}</dd>
        <dt>MCP</dt>
        {/* 失败数必须报出来：MCP 连不上**不再**降级（外部能力缺失 ≠ 进程不可用，
            见后端 `health::snapshot` 的判据分族），这里就是它在界面上唯一的总览入口。 */}
        <dd>{data.mcp ? `${data.mcp.connected}/${data.mcp.total} 已连${data.mcp.failed ? ` · ${data.mcp.failed} 失败` : ''}` : '读不到'}</dd>
        <dt>插件</dt>
        <dd>{data.plugins ? `${data.plugins.connected}/${data.plugins.total} 已连${data.plugins.failed ? ` · ${data.plugins.failed} 失败` : ''}` : '读不到'}</dd>
      </dl>

      {/*
        诊断区：静态快照与趋势读数。**默认折叠**——不影响任何即时决策，但必须在需要时
        一眼可查（7x24 标准里「故障可观测」的界面入口仍是它，只是不该占主视线）。
        `<details>` 而不是自管 state：原生语义可键盘操作、无需额外接线。
      */}
      <details className="f-panels__diag">
        <summary>诊断</summary>
        <div className="f-panels__metrics">
          <Metric label="内存" value={rss} />
          <Metric label="运行时长" value={formatUptime(data.uptime_secs)} />
          {/*
            库体积：取 `db.total_bytes`（主库 + WAL 的实际占用），**不是** `messages.bytes`。
            后者是「消息正文的合计」，图片与索引都不在里面——把它标成「库体积」会让
            一张 10 MB 的截图（实测两次全屏截图 9.97 MB）在读数上完全隐身。
          */}
          <Metric
            label="库体积"
            value={fmtBytes(data.db?.total_bytes)}
            hint={
              data.messages
                ? `正文 ${fmtBytes(data.messages.bytes)} · 图片 ${fmtBytes(data.messages.images_bytes)} · ${data.messages.total ?? '—'} 条消息`
                : '读不到'
            }
          />
        </div>
        <dl className="f-panels__kv">
          <dt>构建</dt>
          <dd className="f-panels__mono">{data.frontend_build ?? '（旧后端未提供）'}</dd>
        </dl>
      </details>

      {running.length > 0 ? (
        <ul className="f-panels__list">
          {running.map((s) => (
            <li key={s.id}>
              <button
                type="button"
                onClick={() => navigate({ view: 'thread', sessionId: s.id })}
                aria-current={s.id === sessionId ? 'true' : undefined}
              >
                <Dot tone="ok" /> {s.title || s.id.slice(0, 8)}
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </Box>
  )
}

/**
 * 指标卡：标签 + 大字号读数 + 可选说明。
 *
 * 为什么 `value` 允许字符串 `—`：读数拿不到时**不显示 0**（「读不到 ≠ 0」是全仓纪律，
 * 出处见 `.coder/memory/前端总览.md`）。零会被读成「真的是 0」。
 */
function Metric({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return (
    <div className="f-panels__metric" title={hint}>
      <span className="f-panels__metric-k">{label}</span>
      <span className="f-panels__metric-v">{value}</span>
    </div>
  )
}

/**
 * 状态圆点：语义色的**第二通道**（第一通道是旁边的文字）。
 *
 * `aria-hidden`：读屏已经读到了「正常 / 降级」，圆点是纯装饰，播报它只是噪声。
 */
function Dot({ tone }: { tone: 'ok' | 'warn' | 'dim' | 'err' }) {
  return <span className={`f-panels__dot f-panels__dot--${tone}`} aria-hidden="true" />
}

function formatUptime(secs: number): string {
  if (!Number.isFinite(secs)) return '—'
  const d = Math.floor(secs / 86400)
  const h = Math.floor((secs % 86400) / 3600)
  const m = Math.floor((secs % 3600) / 60)
  return d ? `${d}d${h}h` : h ? `${h}h${m}m` : `${m}m`
}

/**
 * 字节数 → 人读体积。
 *
 * 三档而不是恒 KB：库到 GB 时 `1048576 KB` 没人读得出来；图片单独统计时又常只有几十 KB。
 * `null` / undefined 一律 `—`：**读不到不是 0**（`null / 1024 === 0` 会渲染成「0 KB」，
 * 而 0 的含义是「库里什么都没有」，与「读不到」完全相反）。
 */
function fmtBytes(n: number | null | undefined): string {
  if (typeof n !== 'number' || !Number.isFinite(n)) return '—'
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}

