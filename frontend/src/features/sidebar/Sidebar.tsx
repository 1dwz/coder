import { useEffect, useMemo, useState } from 'react'

import type { SessionRow } from '@/api/types'
import { navigate } from '@/app/routes'
import { NewSessionDialog } from '@/features/sidebar/NewSessionDialog'
import { RenameInput, useCloseRenameOnMissing } from '@/features/sidebar/SessionTitleEditor'
import {
  groupByWorkspace,
  normalizeWorkspace,
  shortTime,
  type WorkspaceGroup,
} from '@/features/sidebar/workspaceModel'
import { describeError } from '@/live/finalize'
import { useSessionActions, useWorkspaceActions } from '@/state/actions'
import { usePins, useSessionListLimit, useSessions, useWorkspaceNames } from '@/state/query'
import { useRenameStore } from '@/state/rename'
import { SESSION_LIST_MAX_ROWS, useUi } from '@/state/ui'
import { useUnseen } from '@/state/unseen'
import { isImeComposing } from '@/text/keyboard'
import { Badge, Button } from '@/ui'

/**
 * 分组/归一/时间三个纯函数住在 `workspaceModel.ts`（新建会话弹窗要共用同一份判据，
 * 留在本文件会让两者循环 import）。分组与时间仍从 `Sidebar.tsx` 再导出供既有调用方
 * 使用；归一化只在本文件内部取用，不再对外转出。
 */
export { groupByWorkspace, shortTime }

/**
 * 侧栏（2026-10-27 重设计）：置顶 → 工作区 → 会话。
 *
 * 设计目标（针对旧版截图里的四个问题）：
 * 1. **层级**：工作区是「可折叠分组」而不是又一行会话——分组头有箭头、名称、会话数；
 * 2. **可辨**：行尾显示更新时间，重名会话（如三个 coder）靠时间区分；运行中转绿点、排队显示 +N；
 * 3. **少噪音**：顶部只留「新建会话 + 搜索」，设置移到底部；不再把「工作区」当按钮放在工具栏中间；
 * 4. **置顶**：恢复按 cwd 的置顶（后端 `/api/pins`），无会话的置顶工作区也常驻。
 *
 * 判据仍按 cwd：正反斜杠/大小写/尾斜杠视为同一工作区（与后端 `normalize_workspace_path` 同源），
 * 否则会把同一个目录拆成两组（旧实现踩过）。
 */
export function Sidebar({
  currentId,
  onNavigate,
}: {
  currentId: string | null
  /**
   * 用户主动切走时调用（窄屏抽屉用它收起自己）。
   *
   * 为什么不在 Sidebar 内部判断「窄屏就收起」：侧栏是**宽屏的一列**，
   * 在那里点会话行不该让整列消失。收起是覆盖层的语义，只属于调用方。
   */
  onNavigate?: () => void
}) {
  const [newOpen, setNewOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({})
  const [pinError, setPinError] = useState<string | null>(null)
  /** 待确认删除的会话 id（不可逆操作：第一次点只进入确认态，第二次才真删） */
  const [confirmDel, setConfirmDel] = useState<string | null>(null)
  /**
   * 确认态要**自己过期**。
   *
   * `deleteSession` 的注释承诺「3 秒内再点才执行」，而 2026-12 审查发现代码里根本没有
   * 计时器：那一行会一直停在「确认删除」上，几小时后的误点照样把整段历史删掉
   * （后端是级联删除）。判据与 `ToolCard` 的展开态不同——那是有意常驻，这里不是。
   */
  useEffect(() => {
    if (confirmDel === null) return
    const t = window.setTimeout(() => setConfirmDel(null), 3000)
    return () => window.clearTimeout(t)
  }, [confirmDel])
  const [deleting, setDeleting] = useState<string | null>(null)
  /** 正在哪个工作区里创建会话（禁用该行的 + 并显示进度） */
  const [creatingIn, setCreatingIn] = useState<string | null>(null)
  /**
   * 正在改名的工作区（按归一 key 存）。
   *
   * 为何与 `renamingId`（会话标题）分开：两者是**不同字段**（工作区别名按 cwd 共享，
   * 会话标题属于单条会话），生命周期也不同——改名工作区不会让某个会话进入编辑态。
   */
  const [renamingWs, setRenamingWs] = useState<string | null>(null)
  const [wsDraft, setWsDraft] = useState('')
  const { data: sessions, isLoading, error, refetch } = useSessions()
  /**
   * 「还有更早的会话」的判据。
   *
   * 为何需要：`GET /api/sessions` 单次返回有硬上限（内存有界），而**写死的上限**等于
   * 把第 N 条以后的会话从界面上永久拿掉——侧栏看不到，也没有按 id 直达的读端点。
   * 这里用「拿满一页」当作「可能还有」：准确值后端没有下（它不额外查一次 count），
   * 而多显示一个按钮的代价远小于让历史会话不可达。
   */
  const sessionLimit = useSessionListLimit()
  const growSessionLimit = useUi((s) => s.growSessionLimit)
  const hasMore = (sessions?.length ?? 0) >= sessionLimit && sessionLimit < SESSION_LIST_MAX_ROWS
  const loadMore = () => {
    growSessionLimit()
    // `refetch` 即可：`useSessions` 的 queryFn 在**取数时**读 store 里的 limit
    // （见那里的注释：读闭包会用到上一渲染的旧值，症状是「点了没反应」）。
    void refetch()
  }
  /**
   * 置顶与工作区别名两份读数也要看**失败**。
   *
   * 只解构 `data` 时：`/api/pins` 失败 ⇒ 已置顶的工作区整块消失（用户以为「置顶被清了」）；
   * `names` 失败 ⇒ 分组标题静默回落成目录名（用户以为「我起的名字丢了」）。
   * 两者都不改变任何数据，只是读不到，所以界面上要说「读不到」而不是装作没有。
   */
  const { data: names, error: namesError } = useWorkspaceNames()
  const { data: pins, error: pinsError } = usePins()
  // 每条会话的「结束但没看过」计数（圆点）；与标题徽标生命周期不同，见 state/unseen.ts
  const unseenBy = useUnseen((s) => s.bySession)
  const actions = useWorkspaceActions()
  const sessionActions = useSessionActions()
  /** 标题编辑态的唯一来源（与顶栏共用，见 `state/rename`）。 */
  const beginRename = useRenameStore((s) => s.begin)
  /**
   * 这一行是否处于编辑态。
   *
   * **必须按 `origin` 判**，不能只看 `state.sessionId === s.id`：那样顶栏打开编辑时
   * 侧栏也会把整行换成输入框 → 两个 `autoFocus` 同时抢焦点，用户敲的字随机落到
   * 其中一个，另一个看起来「没反应」（本轮实测踩到）。判据只在
   * `state/renameModel.shouldEdit` 一处定义。
   */
  const renamingId = useRenameStore((s) =>
    s.state && s.state.origin === 'sidebar' ? s.state.sessionId : null,
  )
  /**
   * 工作区的**当前别名**（未配置时返回空串）。
   *
   * 改名输入框的初始值必须是别名而不是 `label`：未设别名时 `label` 是目录名，
   * 而它可能被「同名目录补短后缀」处理过（`rust/coder`）——把它填进去再提交，
   * 就会给工作区存一个带斜杠的假名字。
   */
  const aliasOf = (cwd: string): string => {
    const key = normalizeWorkspace(cwd)
    const hit = names?.names.find((n) => normalizeWorkspace(n.cwd) === key)
    return hit?.name ?? ''
  }
  const groups = useMemo(
    () => groupByWorkspace(sessions ?? [], names?.names, pins?.pins ?? []),
    [sessions, names, pins],
  )
  /**
   * 会话被删时强制收起标题编辑态。
   *
   * 「这条会话已经不在清单里」是 `sessions` 查得到的**事实**，所以判据直接用
   * `currentId` 在不在清单里（`sessions === undefined` 是「还没读到」，不能当删了）。
   *
   * 不接这一条的症状：删掉某条正在改名的会话后编辑框留在原地，用户接着敲的字
   * 提交时后端 404（会话没了）——而界面上看不出任何区别。
   */
  const currentExists =
    !sessions || currentId === null ? true : (sessions?.some((s) => s.id === currentId) ?? true)
  useCloseRenameOnMissing(currentId, currentExists)

  const term = query.trim().toLowerCase()
  const visible = useMemo(() => {
    if (!term) return groups.map((g) => ({ group: g, rows: g.sessions }))
    return groups
      .map((g) => {
        // 只匹配显示名与会话标题。**不要匹配 cwd**：所有会话都在数据目录
        // `…\coder\workspace\…` 下，搜 "coder" 会把每个工作区都命中。
        const groupHit = g.label.toLowerCase().includes(term)
        const rows = groupHit
          ? g.sessions
          : g.sessions.filter((s) => (s.title || s.id).toLowerCase().includes(term))
        return rows.length > 0 || (groupHit && g.sessions.length === 0) ? { group: g, rows } : null
      })
      .filter((x): x is { group: WorkspaceGroup; rows: SessionRow[] } => x !== null)
  }, [groups, term])

  const pinned = visible.filter((v) => v.group.pinned)
  const rest = visible.filter((v) => !v.group.pinned)

  const togglePin = async (cwd: string) => {
    setPinError(null)
    try {
      await actions.togglePin(cwd)
    } catch (e) {
      // 存**完整**文案（带操作前缀）：渲染处不再统一加「置顶失败：」，
      // 否则删除失败会读成「置顶失败：删除失败：…」（两个前缀打架）。
      setPinError(`置顶失败：${describeError(e)}`)
    }
  }

  /**
   * 提交工作区别名。
   *
   * `name` 去空白后为空 = **清除别名**（回落目录名）——这是后端的契约，
   * 不要在前端改写成「不传这个字段」：后端把它当同一个动作的两个方向。
   *
   * 成功后不失效 `sessions`：别名不改会话。`queryKeys.workspaceNames` 由
   * `useWorkspaceActions().renameWorkspace` 用后端返回的权威列表直接覆盖。
   */
  const submitWsRename = async (g: { cwd: string; key: string; label: string }) => {
    const name = wsDraft.trim()
    if (name === g.label) {
      setRenamingWs(null)
      return
    }
    setPinError(null)
    try {
      await actions.renameWorkspace(g.cwd, name)
      setRenamingWs(null)
    } catch (e) {
      // 不关输入框：用户改一改就能过（后端的 400 只要求 cwd 非空）。
      setPinError(`重命名工作区失败：${describeError(e)}`)
    }
  }

  /**
   * 删除会话（不可逆）。
   *
   * 两处必须做对，否则症状是「点了没反应」或「删了还停在那个会话」：
   * 1. **二次确认**：第一次点把该行置为确认态（`confirmDel`），**3 秒内**再点才执行；
   *    避免误触直接删掉整段历史（后端是级联删除，消息一并没了）。
   * 2. **删的是当前会话时要离开**：删完后该会话已不存在，停留在 `/s/<id>` 会渲染
   *    一个 404 的会话（界面显示「读取会话失败」）。因此删当前会话后回到根路由。
   */
  const deleteSession = async (s: SessionRow) => {
    if (confirmDel !== s.id) {
      setConfirmDel(s.id)
      return
    }
    setConfirmDel(null)
    setDeleting(s.id)
    setPinError(null)
    try {
      await sessionActions.remove(s.id)
      if (s.id === currentId) navigate({ view: 'thread', sessionId: null })
    } catch (e) {
      setPinError(`删除失败：${describeError(e)}`)
    } finally {
      setDeleting(null)
    }
  }

  /**
   * 在已有工作区里开一个新会话。
   *
   * **不弹对话框、直接创建并切过去**：工作区目录已经确定了，对话框唯一的输入项
   * （选目录）在这一路径上恒有值——弹出来只是让用户再点一次「创建」。
   * 手输路径 / 「浏览…」仍走对话框（那两条路径确实需要输入）。
   * 「新建空白工作区」走对话框，但那个按钮**自己一次点完**（建目录 → 建会话 → 切过去），
   * 不再回到「先建目录、再点创建」两步（见 `NewSessionDialog` 里的同名注释）。
   */
  const createIn = async (cwd: string) => {
    setPinError(null)
    setCreatingIn(cwd)
    try {
      const s = (await sessionActions.create(cwd)) as SessionRow
      navigate({ view: 'thread', sessionId: s.id })
      onNavigate?.()
    } catch (e) {
      setPinError(`新建会话失败：${describeError(e)}`)
    } finally {
      setCreatingIn(null)
    }
  }
  const closeNew = () => {
    setNewOpen(false)
  }

  const renderGroup = ({ group: g, rows }: { group: WorkspaceGroup; rows: SessionRow[] }) => {
    // 置顶但还没有会话的工作区压成一行：显示「目录名 + ＋」，不占两行去写「暂无会话」。
    // 7 个空置顶各占 60px 会把真正有会话的工作区挤到屏外（2026-10-27 新版截图实测）。
    if (g.pinned && g.sessions.length === 0 && !term) {
      return (
        <section key={g.key} className="f-sidebar__ws f-sidebar__ws--empty">
          <div className="f-sidebar__ws-head" title={g.cwd}>
            <button
              type="button"
              className="f-sidebar__ws-new"
              aria-label={`在 ${g.label} 新建会话`}
              disabled={creatingIn === g.cwd}
              onClick={() => void createIn(g.cwd)}
            >
              <span className="f-sidebar__ws-label">{g.label}</span>
              <span className="f-sidebar__ws-plus" aria-hidden="true">
                {creatingIn === g.cwd ? '…' : '＋'}
              </span>
            </button>
            <button
              type="button"
              className="f-sidebar__pin"
              aria-label={`取消置顶 ${g.label}`}
              aria-pressed={true}
              title="取消置顶"
              onClick={() => void togglePin(g.cwd)}
            >
              ★
            </button>
            {/*
              这里**不给改名按钮**（旧实现有，且是个坏按钮）：
              本分支的整块 DOM 里没有改名输入框，点 ✎ 只会 `setRenamingWs(g.key)` ——
              界面上什么都不会发生（「点了没反应」）。若照搬有会话分支的写法而不预填草稿，
              还会出现更糟的形态：草稿里残留的是**上一个工作区**的别名，而输入框
              `autoFocus` + `onBlur` 立即提交 ⇒ 随手点别处就把这个工作区改成了别人的名字。
              要给这里加改名，必须同时做三件事：渲染输入框、`setWsDraft(aliasOf(g.cwd))`、
              以及 `onBlur` 判据「草稿真的变过」。在那之前，不提供一个假按钮。
            */}
          </div>
        </section>
      )
    }
    const open = term.length > 0 || !collapsed[g.key]
    return (
      <section key={g.key} className={`f-sidebar__ws${g.pinned ? ' f-sidebar__ws--pinned' : ''}`}>
        <div className="f-sidebar__ws-head" title={g.cwd}>
          {renamingWs === g.key ? (
            /*
              改名输入框**替掉整个头部按钮行**：头部是一个折叠按钮，
              把 input 放进去是非法结构（浏览器会把交互内容拆到外面），
              而用户打字时的点击会先命中折叠——「想改名字却把分组收起了」。
            */
            <div className="f-sidebar__ws-rename">
              <input
                className="u-input f-sidebar__ws-input"
                value={wsDraft}
                autoFocus
                aria-label={`重命名工作区 ${g.label}`}
                placeholder="留空 = 回落目录名"
                onFocus={(e) => e.currentTarget.select()}
                onChange={(e) => setWsDraft(e.target.value)}
                onKeyDown={(e) => {
                  // 输入法组字期间不接管：工作区别名多半是中文，Enter 是「上屏候选词」。
                  // 不看这条会提交半截名字；更坑的是它紧接着还走 `onBlur` 那条提交路径。
                  if (isImeComposing(e)) return
                  if (e.key === 'Escape') {
                    e.preventDefault()
                    setRenamingWs(null)
                    return
                  }
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void submitWsRename(g)
                  }
                }}
                onBlur={() => void submitWsRename(g)}
              />
            </div>
          ) : (
            <>
              <button
                type="button"
                className="f-sidebar__ws-toggle"
                aria-expanded={open}
                onClick={() => setCollapsed((c) => ({ ...c, [g.key]: !c[g.key] }))}
              >
                <span className="f-sidebar__chev" aria-hidden="true">{open ? '▾' : '▸'}</span>
                <span className="f-sidebar__ws-label">{g.label}</span>
                <span className="f-sidebar__ws-count">{rows.length}</span>
                {!g.exists ? <Badge tone="err">已删除</Badge> : null}
              </button>
              {/*
                有会话的工作区也要有「＋」：截图里的实际问题就是**只有空置顶才有**，
                于是 `manifold` 这类含会话的工作区没有新建入口 —— 用户只能先切到那个
                工作区的某个会话、或回退到顶部的「＋ 新建会话」再手选目录。
                直接创建并切过去（不弹对话框），与空置顶那一行同一条链路。
              */}
              <button
                type="button"
                className="f-sidebar__ws-add"
                aria-label={`在 ${g.label} 新建会话`}
                title="在此工作区新建会话"
                disabled={creatingIn === g.cwd}
                onClick={() => void createIn(g.cwd)}
              >
                {creatingIn === g.cwd ? '…' : '＋'}
              </button>
              <button
                type="button"
                className="f-sidebar__ws-ren"
                aria-label={`重命名工作区 ${g.label}`}
                title="重命名工作区（只改显示名，不动真实路径）"
                onClick={() => {
                  setWsDraft(aliasOf(g.cwd))
                  setRenamingWs(g.key)
                }}
              >
                ✎
              </button>
              <button
                type="button"
                className="f-sidebar__pin"
                aria-label={g.pinned ? `取消置顶 ${g.label}` : `置顶 ${g.label}`}
                aria-pressed={g.pinned}
                title={g.pinned ? '取消置顶' : '置顶工作区'}
                onClick={() => void togglePin(g.cwd)}
              >
                {g.pinned ? '★' : '☆'}
              </button>
            </>
          )}
        </div>
        {open ? (
          <ul>
            {rows.length === 0 ? (
              <li className="f-sidebar__empty">暂无会话</li>
            ) : (
              rows.map((s) => {
                const title = s.title || s.id.slice(0, 8)
                const running = Boolean(s.active_run && s.active_run.status === 'running')
                // 这一轮在等人作答（最高优先级的提示：不答就一直阻塞）
                const asking = s.active_run?.pending_ask === true
                // 运行中优先显示绿点：新一轮开始了，上一轮的「未查看」不该盖住它
                const unseen = !running && !asking && (unseenBy[s.id] ?? 0) > 0
                const active = s.id === currentId
                const confirming = confirmDel === s.id
                const busyDel = deleting === s.id
                const renaming = renamingId === s.id
                return (
                  <li key={s.id} className={`f-sidebar__item${confirming ? ' f-sidebar__item--confirm' : ''}`}>
                    {/*
                      标题编辑态**替掉整行按钮**，不倒进按钮里：
                      按钮内不得有交互内容（input），浏览器会把内层拆到外层之外，
                      「点了改名却打开了会话」正是这么来的。
                    */}
                    {renaming ? (
                      <RenameInput session={s} />
                    ) : (
                      <button
                        type="button"
                        className={`f-sidebar__row${active ? ' f-sidebar__row--active' : ''}`}
                        onClick={() => {
                          navigate({ view: 'thread', sessionId: s.id })
                          // 窄屏抽屉：选完就收起（否则要再点两次才能看到正文）。
                          // 宽屏下 `onNavigate` 为空——那里侧栏是一列，不该消失。
                          onNavigate?.()
                        }}
                        aria-current={active ? 'page' : undefined}
                        aria-label={
                          asking
                            ? `${title}（等你作答）`
                            : running
                              ? `${title}（运行中）`
                              : unseen
                                ? `${title}（有未查看的完成结果）`
                                : title
                        }
                        title={`${title}\n${asking ? '等你作答\n' : running ? '运行中\n' : unseen ? '有未查看的完成结果\n' : ''}${s.title ? s.id : ''}`}
                      >
                        <span
                          className="f-sidebar__dot"
                          data-running={running}
                          data-unseen={unseen || undefined}
                          aria-hidden="true"
                        />
                        {/* 等人作答：字母通道（?）比颜色更醒目，且不只靠色相区分 */}
                        {asking ? (
                          <span className="f-sidebar__ask" aria-hidden="true">
                            ?
                          </span>
                        ) : null}
                        <span className="f-sidebar__name">{title}</span>
                        {/* 行尾：排队数 + 时间。包一层右对齐块——两者各自的宽度都不固定，
                          散在行里会让时间左缘逐行参差（见 CSS 里 .f-sidebar__meta 的注释）。 */}
                        <span className="f-sidebar__meta">
                          {(s.queued ?? 0) > 0 ? <span className="f-sidebar__queued">+{s.queued}</span> : null}
                          <time className="f-sidebar__time" dateTime={s.updated_at}>
                            {shortTime(s.updated_at)}
                          </time>
                        </span>
                      </button>
                    )}
                    {/*
                      铅笔：与行按钮、删除按钮并列的**兄弟** button。
                      为何不放进行里：行按钮的可访问名就是标题，内部再挂一个按钮会让
                      屏幕阅读器读成一串（而点击命中取决于布局）。
                      编辑中不渲染它：此时框子自己就是编辑态，多个铅笔只会让人以为能再点。
                    */}
                    {renaming ? null : (
                      <button
                        type="button"
                        className="f-sidebar__ren"
                        aria-label={`重命名会话 ${title}`}
                        title="重命名（Enter 保存 / Esc 取消）"
                        onClick={() => beginRename(s.id, 'sidebar', s.title || '')}
                      >
                        ✎
                      </button>
                    )}
                    <button
                      type="button"
                      className="f-sidebar__del"
                      disabled={busyDel}
                      aria-label={confirming ? `确认删除会话 ${title}` : `删除会话 ${title}`}
                      aria-pressed={confirming}
                      title={
                        busyDel
                          ? '删除中…'
                          : confirming
                            ? '再点一次确认删除（会话与其全部消息都会被删除，不可恢复）'
                            : '删除会话'
                      }
                      onClick={() => void deleteSession(s)}
                    >
                      {/* 忙态必须有字：请求期间退回灰色「×」看起来像没生效，会再点一次。 */}
                      {busyDel ? '删除中…' : confirming ? '确认删除' : '×'}
                    </button>
                  </li>
                )
              })
            )}
          </ul>
        ) : null}
      </section>
    )
  }

  return (
    <aside className="f-sidebar" aria-label="会话">
      <div className="f-sidebar__actions">
        <Button
          size="sm"
          tone="primary"
          onClick={() => setNewOpen(true)}
        >
          ＋ 新建会话
        </Button>
      </div>
      {/*
        这个对话框只服务**需要输入**的路径：手输路径、浏览目录、新建空白工作区。
        「在已有工作区里新建」已改为直接创建并切过去（`createIn`），不走对话框。
      */}
      <NewSessionDialog open={newOpen} onClose={closeNew} />

      <div className="f-sidebar__search">
        <input
          className="u-input"
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="搜索会话 / 工作区"
          aria-label="搜索会话"
        />
        {query ? (
          <button type="button" className="f-sidebar__clear" aria-label="清除搜索" onClick={() => setQuery('')}>
            ×
          </button>
        ) : null}
      </div>

      {isLoading ? <p className="f-sidebar__hint">读取中…</p> : null}
      {/*
        读取失败时**不写**「还没有会话」、页脚也不写「0 个会话」：
        后端不可达时那两个数字与文案会把故障说成事实（「是我把会话删光了吗」）。
        失败时下面另有一条带重试的提示。
      */}
      {error ? (
        <p className="f-sidebar__hint f-sidebar__hint--err">
          会话列表读取失败
          <button type="button" className="f-sidebar__retry" onClick={() => void refetch()}>
            重试
          </button>
        </p>
      ) : null}
      {/* `pinError` 里存的是**完整**的操作级文案（改名/删除/新建各自带自己的前缀），
          这里不再统一加「置顶失败：」——那会让删除失败读成「置顶失败：删除失败：…」。 */}
      {pinError ? <p className="f-sidebar__hint f-sidebar__hint--err">{pinError}</p> : null}
      {/*
        置顶 / 别名两份读数失败：说「读不到」，并给出下一步。
        **不能静默**：置顶失败的表现是「置顶的工作区全不见了」、别名失败是
        「我起的名字全变回目录名」——两者看起来都像数据被清掉了。
      */}
      {pinsError ? <p className="f-sidebar__hint f-sidebar__hint--err">置顶读数读取失败（已置顶的工作区可能未显示）</p> : null}
      {namesError ? <p className="f-sidebar__hint f-sidebar__hint--err">工作区别名读取失败（标题暂时显示目录名）</p> : null}

      <div className="f-sidebar__scroll">
        {pinned.length > 0 ? <div className="f-sidebar__section">★ 置顶</div> : null}
        {pinned.map(renderGroup)}
        {rest.length > 0 ? <div className="f-sidebar__section">工作区</div> : null}
        {rest.map(renderGroup)}
        {hasMore ? (
          <button type="button" className="f-sidebar__retry" onClick={loadMore}>
            显示更早的会话
          </button>
        ) : null}
        {groups.length === 0 && !isLoading && !error ? (
          <p className="f-sidebar__hint">
            还没有会话。
            <button type="button" className="f-sidebar__retry" onClick={() => setNewOpen(true)}>
              新建一个
            </button>
          </p>
        ) : null}
        {groups.length > 0 && visible.length === 0 ? (
          <p className="f-sidebar__hint">没有匹配「{query.trim()}」的会话</p>
        ) : null}
      </div>

      <div className="f-sidebar__foot">
        <span className="f-sidebar__count">
          {/* 读不到写 `—`，不写 0（「读不到 ≠ 0」） */}
          {error ? '— 个会话' : `${sessions?.length ?? '—'} 个会话`}
        </span>
        <Button size="sm" tone="ghost" onClick={() => navigate({ view: 'settings', tab: 'general' })}>
          设置
        </Button>
      </div>
    </aside>
  )
}

