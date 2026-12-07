import { useQuery } from '@tanstack/react-query'

import { api } from '@/api/client'
import type { ScheduleKind } from '@/api/types'
import { SESSION_LIST_PAGE_ROWS, useUi } from '@/state/ui'

export type { CommandRow } from '@/api/client'

/**
 * 服务端状态的**唯一**缓存（ADR-03）。Query key 规范集中在 `queryKeys`：
 * 散落的字符串会让「失效哪个 key」变成猜谜，而猜错的症状是「改了但界面不变」。
 *
 * staleTime 的口径：
 * - 消息：`Infinity`——历史不会变（除终态回填，由 finalize 显式写入）；
 * - 会话列表：10s（标题生成/运行态由 SSE 事件触发失效）；
 * - health：5s（连接状态机轮询）；
 * - 设置/工具/规则：30s（改设置时显式失效）。
 */
export const queryKeys = {
  health: ['health'] as const,
  sessions: ['sessions'] as const,
  messages: (id: string) => ['messages', id] as const,
  /**
   * **含被压缩取代的行**的全量历史（`include_superseded=true`）。
   *
   * 与 `messages` 是两个 key，不是一个 key 的两种取法：可见集是全量集的一个子集，
   * 共用 key 会让「点开被折叠的原文」把可见集缓存顶掉（或反之），症状是
   * 对话框里突然冒出 2101 行、用户以为压缩没生效（那正是 2026-10-31 的实测缺陷）。
   *
   * 只有「检查点卡上点『查看被折叠的原文』」一个消费者，按需挂载。
   */
  messagesFull: (id: string) => ['messagesFull', id] as const,
  runStatus: (id: string) => ['run', id] as const,
  /**
   * 工具清单的**失效前缀**（`invalidateQueries` 默认按前缀匹配）。
   *
   * 带 cwd 的实际 key 见 `toolsOf`：MCP 工具按工作区不同（项目级 `.coder/mcp.json`），
   * 只刷当前那一份会让另一个工作区的弹窗停在旧数据上。
   */
  tools: ['tools'] as const,
  toolsOf: (cwd: string | null) => ['tools', cwd ?? ''] as const,
  /** 设置是**全局**读数（`model_purposes` 只随设置本身变化），不按工作区分桶。 */
  settings: ['settings'] as const,
  prompt: (cwd: string) => ['prompt', cwd] as const,
  rules: (cwd: string) => ['rules', cwd] as const,
  files: (sessionId: string) => ['files', sessionId] as const,
  /**
   * 技能清单。
   *
   * **必带 `cwd`**：技能分两层，工作区那层（`.coder/skills`）只由它决定。
   * 不带时后端只返回全局那一层——界面上就会「项目里的技能凭空不存在」，而没有任何报错。
   * queryKey 同样带 cwd：不带就会出现「切了会话、`/` 候选还是上个工作区的技能」。
   */
  skills: (cwd: string | null) => ['skills', cwd ?? ''] as const,
  /**
   * 角色清单。**必须带会话**：同一个角色清单在不同会话里 `session_selected` 与 `locked`
   * 不同；只按全局分桶会让切会话后仍显示上一个会话的角色。
   */
  agents: (sessionId: string | null) => ['agents', sessionId ?? ''] as const,
  commands: (cwd: string) => ['commands', cwd] as const,
  mcp: ['mcp'] as const,
  mcpOf: (cwd: string | null) => ['mcp', cwd ?? ''] as const,
  plugins: ['plugins'] as const,
  tasks: ['tasks'] as const,
  /**
   * 定时任务清单。
   *
   * 全局读数（不分工作区）：一条任务自带它自己的工作目录，与「当前会话在哪个工作区」无关。
   * 下一次触发时刻会在跑完一轮后被推进，所以这个 key 有轮询（见 `useSchedules`）。
   */
  schedules: ['schedules'] as const,
  /**
   * 排期预览（`POST /api/schedules/preview`）。
   *
   * key 带 (kind, spec)：同一串排期在两次输入之间反复命中时不会重复问服务端；
   * 换一个字符就是一次新查询（组件侧另有 300ms 防抖，不会逐键发请求）。
   */
  schedulePreview: (kind: string, spec: string) => ['schedulePreview', kind, spec] as const,
  runs: (sessionId: string) => ['runs', sessionId] as const,
  modelCatalog: (q: string) => ['modelCatalog', q] as const,
  pins: ['pins'] as const,
  workspaceNames: ['workspaceNames'] as const,
  queue: (sid: string) => ['queue', sid] as const,
  sessionTokens: (sid: string) => ['sessionTokens', sid] as const,
  /**
   * 工作区 git 读数（右栏「Git」块）。
   *
   * 不带 sessionId 而**带 cwd**：这条读数的内容只由工作区决定，两个会话开在同一个
   * 工作区里时应当共用一份缓存（否则切会话就重算一次、还会短暂出现两份不同的读数）。
   */
  git: (cwd: string) => ['git', cwd] as const,
  /** 会话当前待办清单（右栏「待办」块）——按会话分桶，清单本身就挂在会话上。 */
  todos: (sid: string) => ['todos', sid] as const,
  /** 会话当前目标（`/goal` 目标条）——按会话分桶。 */
  goal: (sid: string) => ['goal', sid] as const,
  /**
   * 会话派出的子代理（右栏「子代理」块）——按会话分桶。
   *
   * 只按会话分：子代理是「这个会话派出去的」这一条归属关系的内容，
   * 与当前打开哪个子代理会话无关（切到子会话时父会话那份仍然有效）。
   */
  subagents: (sid: string) => ['subagents', sid] as const,
  /**
   * 文件预览窗口（结论卡 `files` 的 `path:line` 点开）。
   *
   * key 带齐 (会话, 路径, 行)：同一目标反复点开共用一份缓存，换目标自然换 key；
   * 只带路径会让「同一文件的不同行」互相顶掉，点第 90 行看到的是第 12 行的窗口。
   */
  filePeek: (sid: string, path: string, line: number) => ['filePeek', sid, path, line] as const,
}

export function useHealth() {
  return useQuery({
    queryKey: queryKeys.health,
    queryFn: ({ signal }) => api.health(signal),
    staleTime: 5_000,
    refetchInterval: healthRefetchInterval,
    retry: 0,
  })
}

/**
 * health 的轮询节奏：**离线时 2s 快速探测，在线时 30s 常规节奏**。
 *
 * 为什么不能恒定 30s（2026-10-29 优化「服务器终止重连」场景）：`build.ps1` 重启替换的
 * 停机窗口只有 2~4 秒，而旧节奏下界面要在「后端失联」横幅里多等最多 30s 才发现服务已回来——
 * 用户盯着横幅以为重启坏了。判据取「上一次探测是否成功」：失败（或还没有数据）即快速重试，
 * 成功一次即回到慢节奏（不在空闲期白烧请求）。
 */
export function healthRefetchInterval(q: { state: { data?: unknown; error?: unknown } }): number {
  return q.state.data && !q.state.error ? 30_000 : 2_000
}

export function useSessions() {
  return useQuery({
    queryKey: queryKeys.sessions,
    // `limit` 走 `getState()` 而不是闭包：`invalidateQueries` 触发的重拉可能仍带着**上一次
    // 渲染**的 queryFn，读闭包就会用旧 limit 再拉一遍，症状是「点了显示更早的会话没反应」。
    // store 是唯一事实源（`useSessionListLimit` 只负责让侧栏重渲染）。
    //
    // 首页默认值不带参数：URL 形状与这条端点一直以来的样子保持一致（见 `api.sessions`）。
    queryFn: ({ signal }) => {
      const limit = useUi.getState().sessionLimit
      return api.sessions(limit > SESSION_LIST_PAGE_ROWS ? limit : undefined, signal)
    },
    staleTime: 10_000,
    // 运行态要持续可见：进行中的任务用轮询兜底（SSE 只覆盖当前会话）
    refetchInterval: (q) => {
      const rows = q.state.data
      if (!rows) return 5_000
      return rows.some((r) => r.active_run && r.active_run.status === 'running') ? 3_000 : 15_000
    },
    /**
     * **后台也要轮询**（2026-11-01）。
     *
     * `live/runWatch.ts` 靠这份列表的 `running → 终态` 跳变给「别的会话跑完了」发
     * 徽标/桌面通知。默认 `refetchIntervalInBackground: false` 会在标签页 hidden 时
     * 停掉定时器——那正是用户切走去干别的、最该收到通知的场景，功能会等于没做。
     * 浏览器对隐藏页本来就有节流（最狠约 1 次/分钟），延迟可接受，本地服务也不心疼这点请求。
     */
    refetchIntervalInBackground: true,
  })
}

/**
 * 会话列表本次要多少条（订阅它才会在「显示更早的会话」后重渲染）。
 *
 * 为何住 UI 状态而不是本地 state：会话列表是**单一**查询，所有消费者（侧栏 / 输入区 /
 * 右栏 / 标题追踪）必须看到同一份数据——各自分页就会出现「侧栏能看见、但输入区找不到
 * 这条会话」的漂移。
 */
export function useSessionListLimit() {
  return useUi((s) => s.sessionLimit)
}

/**
 * 会话消息。
 *
 * `staleTime: Infinity` 只对**同一次停留期间**成立：历史在流式期间不会变
 * （终态由 `live/finalize.ts` 显式重拉覆盖）。但**切走再切回必须重新向后端对一次**——
 * 否则会永久显示旧内容：
 *
 * 实测缺陷（2026-10-28，操作者报「切换会话前端更新不及时，要手动刷新」）：
 * 在会话 A 停留时，A 在服务端又有了新消息（后台 run 跑完 / 别的标签或设备发消息）。
 * 切到 B 再切回 A 时**一个 messages 请求都不发**，直接读缓存。
 * 实测读数：服务端 1459 条，页面只渲染 1135 行，且切回窗口内 `messages` 请求数 = 0。
 * 用户唯一的出路是 F5（重建整个 Query 缓存）——这正是他描述的症状。
 *
 * 为什么用 `refetchOnMount: 'always'` 而不是把 staleTime 调小：staleTime 是时间判据，
 * 而这里的正确判据是**"这已经是一次新的进入"**。时间判据会两头错：
 * 调太短 → 同一会话内读一次也要重拉（浪费且会与流式渲染打架）；
 * 调太长 → 用户切回来的那一刻仍读到旧缓存。`refetchOnMount: 'always'` 精确表达
 * 「每次挂载都向后端确认一次」，与停留时长无关。
 */
export function useMessages(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.messages(sessionId ?? ''),
    queryFn: ({ signal }) => api.messages(sessionId!, { signal }),
    enabled: Boolean(sessionId),
    // 历史不会变；终态由 finalize 显式 refetch 覆盖（它不往缓存写本地构造的行）
    staleTime: Infinity,
    // 但每次进入这个会话（重新挂载）都必须向后端确认一次，见上面的实测缺陷。
    refetchOnMount: 'always',
  })
}

/**
 * **含被压缩取代的行**的全量历史（审计 / 「查看被折叠的原文」）。
 *
 * 为什么单列一个 hook 而不给 `useMessages` 加开关：可见集与全量集是两个语义不同的
 * 集合（`load_history` 只返回 `superseded_by IS NULL`），共用一个 hook 意味着每个
 * 调用点都要传一遍"我要哪个"，而漏传的默认值在后端是**全量**——2026-10-31 那次
 * 「压缩了没反应」就是这么来的（前端把被折叠的行全拉回来了）。两个 hook 两个 key，
 * 调用点想错了也只会看不见，不会看到不该看见的。
 *
 * `staleTime: 10_000`：被折叠的行一旦折叠就不再变化，但**新的一次压缩**会给它添新成员；
 * 反复点开/收起同一个检查点不该每次重拉几 MB 的 JSON。
 */
export function useMessagesFull(sessionId: string | null, enabled = true) {
  return useQuery({
    queryKey: queryKeys.messagesFull(sessionId ?? ''),
    queryFn: ({ signal }) => api.messages(sessionId!, { includeSuperseded: true, signal }),
    // `enabled` 默认 true，但**调用点必须显式**决定：对话流首屏不该读全量历史，
    // 只有用户点了「加载更早的消息」才挂载这份查询（见 `Thread` 的 `loadedIds`）。
    enabled: Boolean(sessionId) && enabled,
    staleTime: 10_000,
  })
}

export function useTools(cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.toolsOf(cwd),
    queryFn: ({ signal }) => api.tools(cwd, signal),
    staleTime: 30_000,
  })
}

export function useSettings() {
  return useQuery({
    queryKey: queryKeys.settings,
    queryFn: ({ signal }) => api.settings(signal),
    staleTime: 30_000,
  })
}

export function usePromptPreview(cwd: string | null, sessionId: string | null = null) {
  return useQuery({
    queryKey: [...queryKeys.prompt(cwd ?? ''), sessionId ?? ''] as const,
    queryFn: ({ signal }) => api.prompt(cwd!, signal, sessionId),
    enabled: Boolean(cwd),
    staleTime: 30_000,
  })
}

export function useRules(cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.rules(cwd ?? ''),
    queryFn: ({ signal }) => api.rules(cwd!, signal),
    enabled: Boolean(cwd),
    staleTime: 30_000,
  })
}

export function useSkills(cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.skills(cwd),
    queryFn: ({ signal }) => api.skills(cwd, signal),
    staleTime: 30_000,
  })
}

export function useAgents(sessionId?: string | null) {
  return useQuery({
    queryKey: queryKeys.agents(sessionId ?? null),
    queryFn: ({ signal }) => api.agents(sessionId, signal),
    staleTime: 10_000,
  })
}

export function useCommands(cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.commands(cwd ?? ''),
    queryFn: ({ signal }) => api.commands(cwd!, signal),
    enabled: Boolean(cwd),
    staleTime: 30_000,
  })
}

export function useMcpServers(cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.mcpOf(cwd),
    queryFn: ({ signal }) => api.mcpServers(cwd, signal),
    staleTime: 15_000,
  })
}

/**
 * 文件预览窗口（结论卡 `files` 的 `path:line` 点开的那一眼）。
 *
 * `target === null` 时 `enabled:false`：弹窗没打开就不该发请求。
 * 不重试：读不到就是读不到（文件被删/越界），重试只会让弹窗多转三圈。
 */
export function useFilePreview(target: { sessionId: string; path: string; line?: number } | null) {
  return useQuery({
    queryKey: queryKeys.filePeek(target?.sessionId ?? '', target?.path ?? '', target?.line ?? 0),
    enabled: target !== null,
    retry: false,
    staleTime: 30_000,
    queryFn: ({ signal }) => {
      if (!target) throw new Error('没有要预览的文件')
      return api.filePreview(target, signal)
    },
  })
}

export function usePlugins() {
  return useQuery({ queryKey: queryKeys.plugins, queryFn: ({ signal }) => api.plugins(signal), staleTime: 15_000 })
}



export function usePins() {
  return useQuery({ queryKey: queryKeys.pins, queryFn: ({ signal }) => api.pins(signal), staleTime: 30_000 })
}

/**
 * 后台任务清单（设置弹窗「运行」分区）。
 *
 * `refetchInterval` 只在**有任务在跑**时开启：任务表是纯内存的，空闲期轮询只是
 * 白烧 CPU；而有一任务在跑时用户正盯着「它还在不在」。
 */
export function useBackgroundTasks() {
  return useQuery({
    queryKey: queryKeys.tasks,
    queryFn: ({ signal }) => api.tasks({ limit: 100, signal }),
    staleTime: 3_000,
    refetchInterval: (q) => ((q.state.data?.stats.running ?? 0) > 0 ? 5_000 : false),
    retry: 0,
  })
}

/** 任务历史（全部会话；只取最近 50 条）。 */export function useRuns(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.runs(sessionId ?? ''),
    queryFn: ({ signal }) => api.runs({ sessionId: sessionId ?? undefined, limit: 50, signal }),
    staleTime: 10_000,
    refetchInterval: 15_000,
    retry: 0,
  })
}

/**
 * 模型目录候选。`q` 为空时**不发请求**（后端空查询返回空表，发请求没有意义）。
 *
 * 失败静默：目录是「自动填充的便利」，拉不到不该在模型表单上弹错误——
 * 用户手填 Model ID 本来就是完全合法的路径。
 */
export function useModelCatalog(q: string) {
  const term = q.trim()
  return useQuery({
    queryKey: queryKeys.modelCatalog(term),
    queryFn: ({ signal }) => api.modelCatalog(term, 20, signal),
    enabled: term.length >= 2,
    staleTime: 60_000,
    retry: 0,
  })
}

export function useWorkspaceNames() {
  return useQuery({
    queryKey: queryKeys.workspaceNames,
    queryFn: ({ signal }) => api.workspaceNames(signal),
    staleTime: 30_000,
  })
}

/** 会话待执行队列（当前任务结束后依次开始）。 */
export function useQueue(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.queue(sessionId ?? ''),
    queryFn: ({ signal }) => api.queue.list(sessionId!, signal),
    enabled: Boolean(sessionId),
    // 队列由后端在交接时改变（终态 → 出队），前端只在提交/撤销时显式失效，
    // 因此 staleTime 可以放长；运行中的队列变化由 `sessions.queued` 计数兜住。
    staleTime: 10_000,
    // 会话在跑时队列随时可能被消费掉一条：这条读数是「还有几条没开始」，
    // 停在旧值会让用户以为提交丢了。只在有会话时轮询。
    refetchInterval: sessionId ? 8_000 : false,
  })
}

/**
 * 工作区的 git 读数（右栏「Git」块）。
 *
 * 两个参数**不能合并**：
 * - `sessionId` 是**请求**用的（端点按会话定位，后端自己从会话取 cwd——浏览器不该拼
 *   服务器路径，拼错只会静默显示「不是仓库」）；
 * - `cwd` 只是**缓存键**（同一工作区的两个会话共用一份读数）与 `enabled` 判据。
 *
 * 第一版把 `cwd` 当成 sessionId 发出去，症状是请求打到
 * `/api/sessions/D:/w/git` → 404 → 载荷是 `{}` → `GitDetail` 在
 * `counts.changed` 上崩掉（右栏整块白）。测试夹具抓到了它（fetch 路径不在表里）。
 *
 * 轮询 8s：git 状态会因为**用户自己**在编辑器里存盘而变，与本应用的任何事件都无关
 * （没有 SSE 能通知它）。8s 是「走开去改一个文件、回来能看见」的量级；
 * 更密只是白烧进程（每次都是 fork 一个 git.exe，实测 30ms）。
 *
 * `retry: 0`：读不到时后端已经给了 `ok:false` 说明，重试只会把同一句话再问一遍。
 */
export function useGitStatus(sessionId: string | null, cwd: string | null) {
  return useQuery({
    queryKey: queryKeys.git(cwd ?? ''),
    queryFn: ({ signal }) => api.sessionGit(sessionId!, signal),
    enabled: Boolean(sessionId && cwd),
    staleTime: 4_000,
    refetchInterval: sessionId && cwd ? 8_000 : false,
    retry: 0,
  })
}

/**
 * 会话当前待办清单（右栏「待办」块）。
 *
 * 轮询 5s：清单只由模型调 `todo_write` 改变，而那次调用发生在**正在跑的任务**里
 * （SSE 有工具事件，但事件里不带清单全文——工具结果在 `block_done` 里，那时
 * `tool_result` 已入库，本端点是最便宜的读法）。
 *
 * `todos:null` 是**事实**（还没建清单），不弹错误也不显示 0。
 */
export function useSessionTodos(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.todos(sessionId ?? ''),
    queryFn: ({ signal }) => api.sessionTodos(sessionId!, signal),
    enabled: Boolean(sessionId),
    staleTime: 2_000,
    refetchInterval: sessionId ? 5_000 : false,
    retry: 0,
  })
}

/**
 * 会话派出的子代理（右栏「子代理」块）。
 *
 * 轮询 4s：子代理的状态变化**不会**给父会话发事件（它跑在自己的会话里，父会话的 SSE
 * 只覆盖父 run）。所以这条读数只能靠轮询——把它做成事件需要一条「跨会话」的广播，
 * 而那个广播的订阅方只有右栏一处，代价远大于一次 4 秒的小查询。
 *
 * 无子代理时也照常轮询：**离线渲染是错的**（用户刚派出的那一个必须尽快出现），
 * 而子代理是低频动作，空转的代价是一个空的单行结果。
 */
export function useSubagents(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.subagents(sessionId ?? ''),
    queryFn: ({ signal }) => api.sessionSubagents(sessionId!, signal),
    enabled: Boolean(sessionId),
    staleTime: 1_500,
    refetchInterval: sessionId ? 4_000 : false,
    retry: 0,
  })
}

/**
 * 会话当前目标（`/goal` 目标条）。
 *
 * 轮询口径：`active` 时 5s（token/耗时在目标回合内部持续变化，而 `goal_updated`
 * 事件只在记账时发一次；两者互为兜底），停下后不再轮询——终态目标只会被用户命令
 * 或工具显式改变，那些入口都会失效本 key。
 */
export function useGoal(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.goal(sessionId ?? ''),
    queryFn: ({ signal }) => api.goal(sessionId!, signal),
    enabled: Boolean(sessionId),
    staleTime: 2_000,
    refetchInterval: (q) => (q.state.data?.goal?.status === 'active' ? 5_000 : false),
    retry: 0,
  })
}

/** 工作区文件清单（@ 引用用）：按**会话**取（后端用 session_id 定位工作区）。 */export function useFiles(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.files(sessionId ?? ''),
    queryFn: ({ signal }) => api.files(sessionId!, signal),
    enabled: Boolean(sessionId),
    staleTime: 15_000,
  })
}

/**
 * 会话 token 汇总（底栏）。顶层 `prompt_tokens` / `completion_tokens` 就是本会话合计。
 *
 * 轮询口径：token 只在一轮 LLM 调用结束时变化，而那时前端会收到 `usage` 事件并
 * 显式失效这个 key（见 `live` 的 reduce → finalize）。这里的 30s 只是兜底——
 * 覆盖「别的客户端/后台任务在同一个会话里花掉 token」以及「漏收一次事件」。
 * 没有会话时不发请求。
 */
export function useSessionTokens(sessionId: string | null) {
  return useQuery({
    queryKey: queryKeys.sessionTokens(sessionId ?? ''),
    queryFn: ({ signal }) => api.sessionTokens(sessionId!, signal),
    enabled: Boolean(sessionId),
    staleTime: 15_000,
    refetchInterval: sessionId ? 30_000 : false,
    // token 统计是**读数**：读失败就显示上次的读数（或空），不必惊动用户。
    // 它不影响任何操作，弹错误只会让人以为任务坏了。
    retry: 0,
  })
}

/**
 * 排期预览：这条 cron / 间隔接下来什么时候跑。
 *
 * `enabled` 由调用方给（排期为空 / 表单收起时不发请求）。`staleTime` 放长：同一条
 * 排期的「接下来三次」在几秒内不会变，反复切回来不该重新问一遍。
 * `retry: 0`：预览失败就是排期不合法（`valid:false` 是 200，不会走到 retry）。
 */
export function useSchedulePreview(kind: ScheduleKind, spec: string, enabled: boolean) {
  return useQuery({
    queryKey: queryKeys.schedulePreview(kind, spec),
    queryFn: () => api.previewSchedule(kind, spec),
    enabled: enabled && spec.trim().length > 0,
    staleTime: 30_000,
    retry: 0,
  })
}

/**
 * 定时任务清单（设置弹窗「定时」分区）。
 *
 * 轮询 15s：`next_run_at` 是**服务端**推进的（到点检查每 20 秒一轮），
 * 而前端收不到任何「它跑了一轮」的事件——不轮询的话，界面上的「下次触发」
 * 会一直停在上一次的读数，看起来像排期没生效。
 *
 * 有待跑任务时更快（5s）：用户盯着「还有 10 秒」那几行，慢一拍就像卡住了。
 * 没有任务时完全不轮询：空表不会自己变出内容（要变是用户新建，那条路径会失效本 key）。
 */
export function useSchedules() {
  return useQuery({
    queryKey: queryKeys.schedules,
    queryFn: ({ signal }) => api.schedules(signal),
    staleTime: 5_000,
    refetchInterval: (q) => ((q.state.data?.tasks.length ?? 0) > 0 ? 15_000 : false),
    retry: 0,
  })
}
