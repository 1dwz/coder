import type {
  AskSubmission,
  FilePreview,
  GitReport,
  GoalCommandResponse,
  GoalResponse,
  Health,
  MessagesResponse,
  ModelCatalogResponse,
  NotifyHealth,
  RunRow,
  RunStatus,
  RunsResponse,
  SessionRow,
  SessionTodosResponse,
  SessionTokens,
  Settings,
  SettingsPatch,
  ShellFocus,
  TasksResponse,
  ToolsResponse,
} from '@/api/types'

/**
 * 唯一出网层（ADR-12）：所有 fetch 都从这里出，错误统一成 `ApiError`。
 *
 * 三条纪律：
 * 1. **超时/中止由本层负责**。调用方不该各自 `AbortController`——那会让「卡住」的
 *    表现因入口而异（有的 10s 超时、有的永不返回）。
 * 2. **错误只归一化一次**。`kind` 决定 UI 是「重试」还是「改输入」：
 *    - `transport`：网络层失败（后端不可达）→ 可重试；
 *    - `http`：有状态码但非 2xx → 4xx 多半不可重试（除 408/429）；
 *    - `business`：2xx 但体里 `{ok:false,error}` / `{error}` → 由 code 决定。
 * 3. **不吞错**。任何一条路径都抛 `ApiError`，不返回 `null` 让调用方猜。
 */

type ApiErrorKind = 'transport' | 'http' | 'business'

export class ApiError extends Error {
  readonly kind: ApiErrorKind
  readonly status?: number
  readonly code?: string
  readonly retryable: boolean

  constructor(
    kind: ApiErrorKind,
    message: string,
    opts: { status?: number; code?: string; retryable?: boolean; cause?: unknown } = {},
  ) {
    super(message)
    this.name = 'ApiError'
    this.kind = kind
    this.status = opts.status
    this.code = opts.code
    this.retryable = opts.retryable ?? kind === 'transport'
    if (opts.cause !== undefined) this.cause = opts.cause
  }
}

/** 默认超时：普通请求 20s（health 轮询另有更短的超时）。 */
const DEFAULT_TIMEOUT_MS = 20_000

/**
 * 「优化指令」的等待上限（毫秒）。与后端 `polish::POLISH_DEADLINE_SECS` 的关系是契约：
 * **客户端必须晚于服务端到期**，否则错误归因永远错（完整推导见 `api.polish` 的注释）。
 *
 * 写在 `client.ts` 而不是 `polishModel.ts`：它是**传输层**的口径（多久算没响应），
 * 不是业务校验（多长算太长）——后者才住 polishModel。
 */
export const POLISH_TIMEOUT_MS = 120_000

/**
 * 「压缩上下文」的等待上限（毫秒）。与后端 `manual_compaction::COMPACT_DEADLINE_SECS`
 * 的关系是契约：**客户端必须晚于服务端到期**（同 `POLISH_TIMEOUT_MS` 的推导）。
 *
 * 真实缺陷（2026-11-22 实测）：这两个端点原先都没传 `timeoutMs`，落回
 * `DEFAULT_TIMEOUT_MS = 20s`。而同一会话（485k token）的摘要调用本身就要 **19.1s**
 * （`elapsed_ms=19108`），再加重建 400 条历史与装配工具——先到期的必然是浏览器，
 * 用户看到「请求超时：服务在期限内没有响应（它可能正忙，或上游模型太慢）」，
 * 服务其实一直在正常摘要。那次压缩整份作废（库里 `compactions` 没有对应行），
 * 5 分钟后自动压缩才做了同一件事。
 */
export const COMPACT_TIMEOUT_MS = 150_000

/**
 * 局域网鉴权失败（401）时派发的全局事件名。
 *
 * `App.tsx` 订阅它来放出「输口令」的门。见 `request` 里 401 分支的注释：
 * 广播集中在这一处，调用点不得各自分支。
 */
export const AUTH_REQUIRED_EVENT = 'coder:auth-required'

type RequestOpts = {
  method?: 'GET' | 'POST' | 'PUT' | 'DELETE' | 'PATCH'
  body?: unknown
  /** 覆盖默认超时 */
  timeoutMs?: number
  /** 外部取消信号（组件卸载/切会话） */
  signal?: AbortSignal
  /** 允许 2xx 但不是 JSON 的响应（目前只有 DELETE 204） */
  allowEmpty?: boolean
  /**
   * 这些**非 2xx** 状态码也按成功处理，返回解析后的 body。
   *
   * 只给「错误状态码本身就是读数」的端点用——目前是 `/api/health` 的 503：
   * 它返回的是**完整的健康快照**（`status: "degraded"` + `degraded_because`），
   * 只是借 503 让外部 watchdog 能据此判定「进程活着但不可用」。
   * 当错误抛掉的后果是状态机把「服务降级」误报成「连不上后端」，
   * 且设置页那段 `data.status !== 'ok'` 的降级展示成了死代码。
   */
  okStatuses?: number[]
}

function joinQuery(path: string, query?: Record<string, string | number | boolean | undefined>) {
  if (!query) return path
  const parts = Object.entries(query)
    .filter(([, v]) => v !== undefined)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
  return parts.length ? `${path}?${parts.join('&')}` : path
}

/**
 * 发一条请求并把所有失败形态归一成 `ApiError`。
 *
 * 为什么必须显式区分「超时」与「主动取消」：切会话会 abort 上一批请求，
 * 那不是错误（不该弹横幅、不该计入重连次数）。AbortError 因此标 `code='aborted'`
 * 且 `retryable=false`，由调用方按 code 决定是否静默。
 */
export async function request<T>(
  path: string,
  opts: RequestOpts & { query?: Record<string, string | number | boolean | undefined> } = {},
): Promise<T> {
  const method = opts.method ?? 'GET'
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(new DOMException('timeout', 'TimeoutError')), timeoutMs)
  const onOuterAbort = () => controller.abort(new DOMException('aborted', 'AbortError'))
  opts.signal?.addEventListener('abort', onOuterAbort, { once: true })

  let resp: Response
  try {
    resp = await fetch(joinQuery(path, opts.query), {
      method,
      headers: opts.body === undefined ? undefined : { 'Content-Type': 'application/json' },
      body: opts.body === undefined ? undefined : JSON.stringify(opts.body),
      signal: controller.signal,
      credentials: 'same-origin',
    })
  } catch (e) {
    const aborted = controller.signal.aborted
    const reason = (controller.signal as AbortSignal & { reason?: unknown }).reason
    const isTimeout = aborted && reason instanceof DOMException && reason.name === 'TimeoutError'
    if (isTimeout) {
      throw new ApiError('transport', `请求超时（${timeoutMs}ms）`, { code: 'timeout', retryable: true })
    }
    if (aborted) {
      throw new ApiError('transport', '请求已取消', { code: 'aborted', retryable: false, cause: e })
    }
    throw new ApiError('transport', `网络不可达：${e instanceof Error ? e.message : String(e)}`, {
      code: 'network',
      cause: e,
    })
  } finally {
    clearTimeout(timer)
    opts.signal?.removeEventListener('abort', onOuterAbort)
  }

  if (resp.status === 204 && opts.allowEmpty) return undefined as T
  const text = await resp.text()
  let parsed: unknown = undefined
  if (text) {
    try {
      parsed = JSON.parse(text)
    } catch {
      parsed = undefined // 非 JSON 响应由下面的分支处理
    }
  }

  if (!resp.ok && !(opts.okStatuses?.includes(resp.status) ?? false)) {
    const body = parsed as { error?: unknown; message?: unknown } | undefined
    const msg =
      (typeof body?.error === 'string' && body.error) ||
      (typeof body?.message === 'string' && body.message) ||
      (text ? text.slice(0, 200) : `HTTP ${resp.status}`)
    /*
     * 401 必须在这里统一广播，**不能**让各调用点各自分支。
     *
     * 为什么（旧树的同一结论，新树重建时必须补回来）：局域网模式下后端对非回环来源
     * 一律 401，而首屏是**并行**拉 会话/设置/工具 三批。逐处分支必漏一处，漏掉的那处
     * 只会显示「加载失败」——用户看到的是七八种不同的报错，而真相只是「没输口令」。
     * 一处广播、一处订阅（`App.tsx` 的口令门），全部入口一起被覆盖。
     *
     * 用 `window` 上的 CustomEvent 而不是抛特殊错误类型：`EventSource` 与
     * `sessionExists` 这类不走 `request` 的路径也要能报同一件事。
     */
    if (resp.status === 401) {
      window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
    }
    // 429/408 是「稍后重试可能成功」，其余 4xx 重试无意义（同一条请求必然同样被拒）。
    const retryable = resp.status === 429 || resp.status === 408 || resp.status >= 500
    throw new ApiError('http', msg, { status: resp.status, retryable })
  }

  if (parsed === undefined) {
    if (opts.allowEmpty) return undefined as T
    throw new ApiError('business', '响应不是合法 JSON', { status: resp.status, code: 'bad_json' })
  }

  // 业务失败：2xx 但体里明确说没成功（本仓约定 `{ok:false,error}` 或 `{error}`）。
  const biz = parsed as { ok?: unknown; error?: unknown }
  if (biz?.ok === false || (biz?.error !== undefined && biz?.ok === undefined && method !== 'GET')) {
    const msg = typeof biz.error === 'string' ? biz.error : '操作失败（后端未给原因）'
    throw new ApiError('business', msg, { status: resp.status, code: 'business', retryable: false })
  }

  return parsed as T
}

// ---------------------------------------------------------------------------
// 具名端点：路径与 `crates/app/src/routes/table.rs` 一一对应
// （`gates/apiContract.test.mjs` 会把守这一点）
// ---------------------------------------------------------------------------

export const api = {
  // 503 也是**成功读数**：它带完整快照（`status: "degraded"` + 判据码），只是借 503
  // 让外部 watchdog 能区分「进程活着但不可用」。当错误抛掉会丢掉整份快照，状态机随之
  // 误报 offline，设置页的降级展示也永远执行不到。
  health: (signal?: AbortSignal) =>
    request<Health>('/api/health', { signal, timeoutMs: 5_000, okStatuses: [503] }),

  sessions: (signal?: AbortSignal) =>
    request<SessionRow[]>('/api/sessions', { signal }),

  session: (id: string, signal?: AbortSignal) => request<SessionRow>(`/api/sessions/${id}`, { signal }),

  /**
   * 取会话消息。`includeSuperseded` **默认为 false**（只看可见上下文）。
   *
   * ⚠️ **不要用「不传参数」代表 false**：后端 `MessagesQuery.include_superseded`
   * 的缺省值是 **true**（`#[serde(default = "default_true")]`），所以不传参数
   * 等价于**全量拉取**。旧树就因这一条踩过：`api.js::getMessages` 只在为真时才加
   * query，于是四个调用点全部走全量路径，且前端根本不具备「只取可见行」的表达能力。
   * 新树重建时又退回了同一种写法（本函数原为 `opts.includeSuperseded ? … : undefined`）。
   *
   * 为何默认必须是 false（2026-10-31 操作者报「运行了压缩上下文失败了？没有变化」）：
   * 压缩是**替换语义**，被折叠的行标 `superseded_by` 后仍留在库里。全量拉回它们，
   * 「压缩」在界面上就只多出一张检查点卡、老消息一条不少——看起来就是「点了没反应」。
   * 实测该会话：库内可见 **89** 行，全量 **2101** 行。
   * `docs/CONFIGURATION.md` §2.4 的表格与 `CheckpointCard` 的文案都写着
   * 「被折叠的行不再可见」，实现必须与那句话一致。
   *
   * 需要完整历史（审计/排查）时显式传 `{ includeSuperseded: true }`；
   * 后端也仍然默认 true，所以那是显式请求而不是副作用。
   */
  messages: (id: string, opts: { includeSuperseded?: boolean; signal?: AbortSignal } = {}) =>
    request<MessagesResponse>(`/api/sessions/${id}/messages`, {
      signal: opts.signal,
      // 两端都显式写出：缺省值在后端是 true，靠「省略」表达 false 表达不出来。
      query: { include_superseded: opts.includeSuperseded === true },
    }),

  /**
   * 会话 token 汇总（底栏展示）。
   *
   * 顶层字段与 `main` 同值（底栏取顶层；`main` 是稳定形状）。
   */
  sessionTokens: (id: string, signal?: AbortSignal) =>
    request<SessionTokens>(`/api/sessions/${id}/tokens`, { signal }),

  createSession: (cwd: string) => request<SessionRow>('/api/session', { method: 'POST', body: { cwd } }),

  /** 系统目录选择框（后端拉起原生对话框；无桌面会话时返回 {cwd:null}）。 */
  pickWorkspace: () => request<{ cwd: string | null }>('/api/pick-workspace', { method: 'POST' }),

  /**
   * 把桌面壳（`pake-coder.exe`）带到前台，必要时拉起它。
   *
   * 为什么必须走服务端：网页里的 `window.focus()` 只能激活**自己这个浏览上下文**,
   * 拿不到另一个应用进程的窗口；而壳没开时更要有人把它拉起来，那份能力只有活在
   * 浏览器进程之外的服务端才有。
   *
   * 响应体 `ok:false` 不是异常（如“还没装”），因此**不抛错**——调用方按 `outcome`
   * 决定提示文案。只有回环来源能拿到 200，局域网打开时这里会得到 403。
   */
  focusShell: () => request<ShellFocus>('/api/notify/focus', { method: 'POST' }),

  /**
   * 请服务端弹一条**真的 Windows 原生通知**（测试入口）。
   *
   * 为什么不是前端 `new Notification`：网页通知在 WebView2 里不可靠，
   * 而且它点击后拉不起另一个应用的窗口。服务端用 WinRT 弹 Toast，
   * 点击会把桌面壳（必要时拉起）带到前台。
   */
  notifyTest: () => request<{ ok: boolean }>('/api/notify/test', { method: 'POST' }),

  /**
   * 收尾/提问时的通知信号（**服务端发 Toast**）。
   *
   * 请求体只有客户端唯一知道的那两件事：哪一条 run（`run_id`）与人**是不是正在看**
   * （`foreground`）。终态、会话标题、提问正文都由服务端从库里读——前端上报它们等于
   * 让客户端替服务端作证，而它随时可能过期（轮询间隔、切会话、多标签页各自一份视图）。
   * 服务端在前台时**不弹**（只记未读）：叠系统通知只是噪声。
   */
  ///
  /// 响应类型只声明 `ok`：这个调用是 fire-and-forget，收尾链上没有人读 `sent` / `reason`
  /// （它们是对外诊断读数，`GET /api/notify/settings` 才是核对入口）。
  /// `apiContract` 的「声明了就必须有人读」把守着这一条——声明用不上的字段等于假装在用。
  notifyEvent: (body: { run_id: string; foreground: boolean }) =>
    request<{ ok: boolean }>('/api/notify/event', { method: 'POST', body }),

  /** 读通知开关与能否发送（服务端事实，不发则说明原因）。 */
  notifySettings: (signal?: AbortSignal) =>
    request<NotifyHealth>('/api/notify/settings', { signal }),

  /** 写通知开关。服务端发通知，它必须自己读得到这个开与关。 */
  putNotifySettings: (enabled: boolean) =>
    request<NotifyHealth>('/api/notify/settings', { method: 'POST', body: { enabled } }),

  /** 新建默认工作区（数据目录下 `YYYYMMDD-xxxxxx`），返回 {cwd}。 */
  newWorkspace: () => request<{ cwd: string }>('/api/new-workspace', { method: 'POST' }),

  /**
   * 重命名工作区（侧栏显示名，`POST /api/workspaces/rename`）。
   *
   * 只改显示名，**不动真实路径**：`cwd` 仍按原目录参与寻址，会话/规则/技能等所有
   * 按 cwd 的查找都不受影响。`name` 去空白后为空 = **清除别名**（回落目录名），
   * 不是存一个空名字。
   *
   * 返回体是**权威列表**（`{names}`）：本地不乐观改一份，否则两个标签页会各自显示
   * 不同的名字（别名住在 settings 表，是服务端事实）。
   */
  renameWorkspace: (cwd: string, name: string) =>
    request<{ names: WorkspaceName[] }>('/api/workspaces/rename', {
      method: 'POST',
      body: { cwd, name },
    }),

  /**
   * 重命名会话标题（`POST /api/sessions/:id/rename`）。
   *
   * 返回的 `title` 是**归一化后实际入库**的值（折叠空白 + 按 Unicode 字符截断到 60），
   * 调用方要用它回填界面，而不是用户刚敲进去的原文。
   */
  renameSession: (id: string, title: string) =>
    request<{ ok: boolean; title: string }>(`/api/sessions/${id}/rename`, {
      method: 'POST',
      body: { title },
    }),

  /**
   * 工作区的 git 读数（右栏「Git」块）。
   *
   * ⚠️ **`ok:false` 不是 HTTP 失败**：后端对「读不到」（git 不在 / 超时 / 输出过大）
   * 返回 **200 + `{ok:false,error}`**，因为那是这条读数的内容而不是请求失败——
   * 与 `/api/health` 的 degraded 仍返回完整读数同一取向。所以这里不能靠 try/catch
   * 分流「读不到」与「仓库干净」，必须看载荷里的 `ok` / `repo`。
   *
   * 超时给 10s：后端自己 3s 就会放弃并回一条 `ok:false`，这里只是防它整条路由卡住
   * （默认 20s 会让一次点击把右栏吊住太久）。
   */
  sessionGit: (sessionId: string, signal?: AbortSignal) =>
    request<GitReport>(`/api/sessions/${encodeURIComponent(sessionId)}/git`, {
      signal,
      timeoutMs: 10_000,
    }),

  /**
   * 会话当前待办清单（右栏「待办」块）。
   *
   * `todos:null` = 还没建过清单（事实）；会话不存在是 404（不是「没有清单」）。
   */
  sessionTodos: (sessionId: string, signal?: AbortSignal) =>
    request<SessionTodosResponse>(`/api/sessions/${encodeURIComponent(sessionId)}/todos`, { signal }),

  /**
   * 会话当前目标（`GET /api/sessions/:id/goal`）。
   *
   * `goal:null` 是事实（还没设过目标），不是错误——目标条据此隐藏。
   */
  goal: (sessionId: string, signal?: AbortSignal) =>
    request<GoalResponse>(`/api/sessions/${encodeURIComponent(sessionId)}/goal`, { signal }),

  /**
   * 执行一条 `/goal` 命令（`POST /api/sessions/:id/goal`）。
   *
   * 传**整条命令原文**：命令词与目标正文的边界只有后端解析器知道
   * （`/goal pause` 与 `/goal pause everything` 只差一个空格）。
   * `Set` 成功开跑时后端回 202 + `run`；纯状态命令回 200 + `run:null`。
   */
  goalCommand: (sessionId: string, command: string, tokenBudget?: number | null) =>
    request<GoalCommandResponse>(`/api/sessions/${encodeURIComponent(sessionId)}/goal`, {
      method: 'POST',
      body: { command, ...(tokenBudget != null ? { token_budget: tokenBudget } : {}) },
    }),

  /** 清除目标（`DELETE /api/sessions/:id/goal`，幂等）。 */
  clearGoal: (sessionId: string) =>
    request<GoalResponse>(`/api/sessions/${encodeURIComponent(sessionId)}/goal`, {
      method: 'DELETE',
    }),

  /**
   * 大剪贴板文本落盘（`POST /api/paste`）：把超长粘贴内容写成工作区文件，
   * 返回相对工作目录的路径与字节数。
   *
   * 为什么需要它：单条消息正文上限是 **1 MiB**（后端 `MAX_CHAT_CONTENT_BYTES`），
   * 而本接口的上限是 **5 MiB**（`MAX_PASTE_BYTES`）。超过 1 MiB 的粘贴只能走这里，
   * 否则用户会在点发送后才收到一条 413。落盘位置是 `<cwd>/.coder/tmp/paste<时间戳>.txt`，
   * 由周期维护的 `cleanup_paste_dir` 按时间窗口回收。
   */
  savePaste: (sessionId: string, content: string) =>
    request<{ path: string; abs_path: string; bytes: number }>('/api/paste', {
      method: 'POST',
      body: { session_id: sessionId, content },
      // 一次最多 5 MiB 正文：默认 20s 在慢盘 / UNC 工作区上会把正常写入误报为网络故障。
      timeoutMs: 60_000,
    }),

  /** 目录浏览（用于「浏览目录…」之外的纯前端树；当前 UI 只用系统对话框）。 */
  dirs: (path: string, signal?: AbortSignal) =>
    request<{ path: string; dirs: string[]; parent?: string | null }>('/api/dirs', {
      signal,
      query: { path },
    }),

  /**
   * 指令优化：把输入框草稿改写成更可执行的指令（**一次**调用，回填草稿，不发送）。
   *
   * 为什么单独一个端点而不是「先发一条消息再让它回复」：那会在会话里留下两条用户从没发过的
   * 消息、占掉会话活跃位（`idx_runs_one_active`），用户还要手动清理。
   *
   * 后端拼的上下文是 AGENTS.md + 规则 + 记忆索引 + 最近对话尾段；它**不改库**。
   * 返回的 `via_tool` 说明产物是不是从强制工具的参数拿到的（`false` = 该上游忽略了
   * `tool_choice`，结果从正文兑底——结果仍可用，但那是「这个上游不守约定」的现场证据）。
   *
   * # 超时为什么是 120s，而不是旧的 180s
   *
   * 这里的值与后端 `polish::POLISH_DEADLINE_SECS`(90s) 的关系是**契约**，不是手感：
   * 客户端必须比服务端**完得晚**。两者倒过来时（旧值是 180s，而旧后端没有任何总时限，
   * 实际可跑数百秒），先到期的是浏览器：fetch 被 abort → `request()` 报
   * `kind='transport'` → `describeError` 把它说成「连不上后端：检查服务是否在运行」。
   * 而真相是「上游模型响应慢」，服务一直好好跑着（那个请求后来真的完成了，只是没人收）。
   * 用户照那句提示去重启服务/查端口，恰好把唯一一次真的成功丢掉。
   * 现在后端 90s 内必回一个 504 + 可执行的文案，客户端这道只是「后端真挂了」的兵底。
   * 两侧的大小关系由 `gates/polishContract.test.mjs` 把守。
   *
   * `signal` 由调用方传（切会话 / 卸载 / 用户主动取消）：不传就只能等到超时。
   */
  polish: (sessionId: string, instruction: string, signal?: AbortSignal) =>
    request<{ instruction: string; has_context: boolean; via_tool: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/polish`,
      {
        method: 'POST',
        body: { instruction },
        signal,
        timeoutMs: POLISH_TIMEOUT_MS,
      },
    ),

  deleteSession: (id: string) =>
    request<void>(`/api/sessions/${id}`, { method: 'DELETE', allowEmpty: true }),

  setSessionModel: (id: string, model: string) =>
    request<{ ok: boolean; model: string }>(`/api/sessions/${id}/model`, {
      method: 'POST',
      body: { model },
    }),

  /** 提交任务：立即返回 202 + run；事件走 SSE。 */
  chat: (body: { session_id: string; content: string; images?: { mime: string; data: string }[] }) =>
    request<RunRow>('/api/chat', { method: 'POST', body }),

  runStatus: (runId: string, signal?: AbortSignal) =>
    request<RunStatus>(`/api/runs/${runId}/status`, { signal }),

  // 取消成功是 204 No Content（`routes/runs.rs`），不是 `{ok}`：必须 allowEmpty，
  // 否则请求成功却抛「响应不是合法 JSON」，停止按钮在控制台留下未捕获异常。
  cancelRun: (runId: string) =>
    request<void>(`/api/runs/${runId}/cancel`, { method: 'POST', allowEmpty: true }),

  retryRun: (runId: string) => request<RunRow>(`/api/runs/${runId}/retry`, { method: 'POST' }),

  /** 运行中补入（不打断当前任务，下一轮边界生效）。 */
  inputToRun: (runId: string, content: string, images?: { mime: string; data: string }[]) =>
    request<{ ok: boolean }>(`/api/runs/${runId}/input`, {
      method: 'POST',
      body: { content, ...(images?.length ? { images } : {}) },
    }),

  /**
   * 回退到某条用户消息：删掉这条及其之后的全部历史（编辑并重发的第一步）。
   *
   * 不改服务端以外的任何东西——调用方随后用普通 `chat()` 提交改写后的正文。
   * 有活跃任务时后端返回 409（截断正在跑的任务会让上下文分叉）。
   */
  rewind: (sessionId: string, messageId: number) =>
    request<{ deleted: number }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/rewind`,
      { method: 'POST', body: { message_id: messageId } },
    ),

  /**
   * 手动压缩上下文（会话级）：预览与执行是同一路径的 GET / POST。
   *
   * 会话 id 里可能含 `/`，**必须** `encodeURIComponent`——不转义就是 404
   * 
   * 错误语义也与全局不同：会话不存在 → 404；其他拒绝（有任务在跑 / 未配模型）
   * → 400 且带原文；超时 → **504**（上游慢，不是输入不合法），调用方要把响应体里的
   * 原因透出来，不能只说「服务器错误」。
   *
   * **执行必须显式传 `COMPACT_TIMEOUT_MS`**：这个端点会发一次真实的上游摘要调用，
   * 485k 上下文的实测耗时是 19.1s，落回 20s 默认值等于让浏览器先到期（见该常量的注释）。
   * 预览不发模型调用（只读库 + 估算），保持默认超时即可——给它 150s 只会让
   * 「服务卡住」这类故障多等 130 秒才显形。
   */
  compactPreview: (sessionId: string) =>
    request<{
      est_tokens: number
      context_window: number
      auto_threshold_reached: boolean
      message_count: number
      active_run: boolean
    }>(`/api/sessions/${encodeURIComponent(sessionId)}/compact`),

  compactNow: (sessionId: string) =>
    request<{
      compacted: boolean
      dropped_count: number
      tokens_before: number
      tokens_after: number
      summary_id?: number | null
      reason?: string
    }>(`/api/sessions/${encodeURIComponent(sessionId)}/compact`, {
      method: 'POST',
      timeoutMs: COMPACT_TIMEOUT_MS,
    }),

  /**
   * 回答 `ask_user_question`（唤醒**阻塞中**的工具调用）。
   *
   * ⚠️ 后端 `AnswerReq` 要求 `call_id`（那次工具调用的 id）——**只发 answers 会被 400**：
   * 后端第一件事就是 `req.call_id.trim()` 判空并报
   * 「call_id 不能为空（它是那次工具调用的 id）」。而 `call_id` 只随 `tool_start`
   * 下发到前端，所以调用方必须把它一路传到卡片里（不能靠会话/任务 id 反查）。
   *
   * 这也是「提问卡一直显示 running」这类故障的一个可能成因：载荷缺 call_id 时
   * 后端拒收，而阻塞中的工具等不到投递，界面就永远停在那里。
   */
  answerRun: (runId: string, body: { call_id: string; cancelled?: boolean; note?: string; answers?: AskSubmission['answers'] }) =>
    request<{ ok: boolean }>(`/api/runs/${runId}/answer`, {
      method: 'POST',
      body: {
        call_id: body.call_id,
        cancelled: body.cancelled ?? false,
        note: body.note ?? '',
        answers: body.answers ?? [],
      },
    }),

  queue: {
    // 后端响应是 `{queue: [...]}`（routes/runs.rs::list_queue），不是 `{items}`。
    list: (sessionId: string, signal?: AbortSignal) =>
      request<{ queue: QueueItem[] }>(`/api/sessions/${sessionId}/queue`, { signal }),
    add: (sessionId: string, content: string, images?: { mime: string; data: string }[]) =>
      request<QueueItem>(`/api/sessions/${sessionId}/queue`, {
        method: 'POST',
        body: { content, ...(images?.length ? { images } : {}) },
      }),
    remove: (sessionId: string, qid: number) =>
      request<void>(`/api/sessions/${sessionId}/queue/${qid}`, { method: 'DELETE', allowEmpty: true }),
    /**
     * 编辑排队条目（只改正文）。
     *
     * 后端刻意只接受 `content`：`images` 与只读标记由服务端原样保留。
     * 若这里顺手把整条（含 images）发回去，「改一次错别字」就成了静默改写附件/权限的入口。
     */
    edit: (sessionId: string, qid: number, content: string) =>
      request<QueueItem>(`/api/sessions/${sessionId}/queue/${qid}`, {
        method: 'PATCH',
        body: { content },
      }),
  },

  tools: (cwd: string | null, signal?: AbortSignal) =>
    // MCP 工具按**会话 cwd** 解析（项目级 mcp.json 每工作区一份），清单也必须同口径：
    // 不带 cwd 时只能看到全局层，于是项目里配置的工具在清单里凭空消失。
    request<ToolsResponse>('/api/tools', { signal, query: { cwd: cwd ?? undefined } }),

  settings: (signal?: AbortSignal) => request<Settings>('/api/settings', { signal }),

  // 保存成功同样是 204（`routes/settings.rs`）。曾按 `{ok}` 解析：后端已生效，
  // 界面却报「保存失败：响应不是合法 JSON」——设置页的保存实际完全不可用。
  putSettings: (patch: SettingsPatch) =>
    request<void>('/api/settings', { method: 'PUT', body: patch, allowEmpty: true }),

  /** 主 agent 的 system 全文（设置弹窗「预览」分区）。 */
  prompt: (cwd: string, signal?: AbortSignal, sessionId?: string | null) =>
    request<{
      system: string
      context: string
      role_source?: string
      /** 生效模型来自哪一层：`session_override` / `default` / `first_available`；null = 无可用模型 */
      model_source?: string | null
      /** 链条上被跳过的绑定（已删 / 已停用）；空数组 = 都生效了 */
      model_problems?: string[]
    }>('/api/prompt', {
      signal,
      // 带 session_id 时规则 `globs` 那档才能拿到真实的「本会话读写过哪些文件」；
      // 只给 cwd 时那档只会列介绍行，看起来像「规则没生效」。
      query: { cwd, session_id: sessionId || undefined },
    }),

  rules: (cwd: string, signal?: AbortSignal) =>
    request<{ rules: RuleRow[] }>('/api/rules', { signal, query: { cwd } }),

  /**
   * 工作区文件清单（@ 引用用）。
   *
   * 参数是 `session_id` 而不是 `cwd`——后端 `FilesQuery` 用会话定位工作区
   * （这样「工作区已被删」也能被后端如实拒绝）。早先按 `cwd` 传会 400，
   * 而 400 在浏览器里只表现为控制台一行红字，界面上「@ 没有候选」看不出根因。
   */
  files: (sessionId: string, signal?: AbortSignal) =>
    // 后端 `routes/files.rs::list_files` 直接 `Json(files)`：**裸数组**，不是 `{files:[…]}`。
    // 曾按 `{files}` 解析，导致 @ 引用候选恒为空、补全层永不出现。
    request<string[]>('/api/files', {
      signal,
      query: { session_id: sessionId },
    }),

  /**
   * 文件预览（结论卡里 `path:line` 点开的那一眼）。
   *
   * 只拿目标行附近的一个窗口（后端 `preview_file` 切好），不是全文：大文件也不该
   * 让一次点击把几百 KB 塞进 DOM。`line` 省略时看文件头。
   */
  filePreview: (
    opts: { sessionId: string; path: string; line?: number },
    signal?: AbortSignal,
  ) =>
    request<FilePreview>('/api/file', {
      signal,
      query: {
        session_id: opts.sessionId,
        path: opts.path,
        line: opts.line,
      },
    }),

  skills: (cwd: string | null, signal?: AbortSignal) =>
    // 技能分三层（工作区 `.coder/skills` / `.pi/skills` / 全局）：带 cwd 才能列出工作区那两层。
    // 旧实现不带参数，于是「项目里放的技能界面上完全不存在」（而后端本来就能给）。
    request<{ skills: SkillRow[]; dir?: string; dirs?: SkillDirRow[] }>('/api/skills', {
      signal,
      query: { cwd: cwd ?? undefined },
    }),

  commands: (cwd: string, signal?: AbortSignal) =>
    request<{ commands: CommandRow[] }>('/api/commands', { signal, query: { cwd } }),

  /**
   * 角色清单：内置角色（身份 + 专家成员，**数量由后端决定**，前端不写死）与
   * `<数据目录>/Agents/*.md` 外部子代理。
   *
   * `selected` 是**新会话默认**；带 `sessionId` 时后端还回答 `locked` 与该会话实际角色。
   * 只有 `selectable === true` 的角色能作为主代理；其余（验收者与专家成员）只能被编排者委派，
   * 但同样出现在编排名册里。
   */
  agents: (sessionId?: string | null, signal?: AbortSignal) =>
    request<AgentsResponse>(
      sessionId ? `/api/agents?session_id=${encodeURIComponent(sessionId)}` : '/api/agents',
      { signal },
    ),

  /** 切换角色；`id` 为空串 = 回到默认 Worker。 */
  selectAgent: (id: string, sessionId?: string | null) =>
    request<{ selected: string }>('/api/agents/select', {
      method: 'POST',
      body: sessionId ? { id, session_id: sessionId } : { id },
    }),

  /** 某个角色的正文与元数据（设置页「看看它写了什么」）。 */
  agentBody: (id: string, signal?: AbortSignal) =>
    request<AgentBody>(
      `/api/agents/${encodeURIComponent(id)}/body`,
      { signal },
    ),

  /** Orchestrator 会话的名册（含各成员忙碌状态）与任务列表。 */
  sessionAgents: (sessionId: string, signal?: AbortSignal) =>
    request<SessionAgentsResponse>(
      `/api/sessions/${encodeURIComponent(sessionId)}/agents`,
      { signal },
    ),

  /**
   * 某条委派任务的**按需详情**：每条工具调用的参数与结果原文。
   *
   * 摘要（工具名 / 目标 / 成败）住在名册轮询的 `tool_calls` 里，原文不跟它一起下发：
   * 一位成员 12 条调用就可能带出几十 KB，而名册是 3 秒一次的轮询。原文只在用户
   * **点开单条调用**时来取——这是「按需」而不是「少给」。
   *
   * 路径必须写成**整串模板字面量**：`gates/routeCoverage.test.mjs` 靠解析字面量
   * 判断「这个后端端点有没有前端调用点」，拆成拼接它仍然会报「没有入口」。
   */
  teamTaskTools: (sessionId: string, taskId: string, signal?: AbortSignal) =>
    request<TeamTaskToolsResponse>(
      `/api/sessions/${encodeURIComponent(sessionId)}/team-tasks/${encodeURIComponent(taskId)}/tools`,
      { signal },
    ),

  mcpServers: (cwd: string | null, signal?: AbortSignal) =>
    // 项目级 `.coder/mcp.json` 属于**某个工作区**：不带 cwd 时后端只列全局层，
    // 界面会显示「没有配置 MCP server」——而死活找不到的项目配置就在那个工作区的文件里。
    request<McpResponse>('/api/mcp/servers', { signal, query: { cwd: cwd ?? undefined } }),

  mcpReload: (cwd: string | null) =>
    request<{ ok: boolean }>('/api/mcp/reload', {
      method: 'POST',
      query: { cwd: cwd ?? undefined },
    }),

  pluginReload: () => request<{ ok: boolean }>('/api/plugins/reload', { method: 'POST' }),

  // 注意字段名是 servers（不是 plugins）：按 plugins 读会让 .map 抛 TypeError，
  // 而 React 会因此卸载整棵树——设置页整页白屏（2026-10-27 e2e 实测踩到）。
  plugins: (signal?: AbortSignal) =>
    request<{ config_path?: string; servers: PluginRow[] }>('/api/plugins/servers', { signal }),

  // ---- MCP / 插件 管理动作（设置弹窗「集成」分区） ----
  // 一律走服务器权威回执（`{servers}`），不做乐观更新：这些操作会改**能力集合**，
  // 乐观改一处而另一处没改，就会出现「面板说已连接、下发的 tools 里没有它」。
  //
  // MCP 的四个动作都带 `cwd`：同名 server 可以在全局层与多个工作区各存一份，
  // 不带 cwd 只能操作全局条目——项目条目会报「未找到」，而人看到的是同名的那个。
  mcpReconnect: (name: string, cwd: string | null) =>
    request<{ ok: boolean; name: string }>(`/api/mcp/servers/${encodeURIComponent(name)}/reconnect`, {
      method: 'POST',
      query: { cwd: cwd ?? undefined },
    }),

  mcpStop: (name: string, cwd: string | null) =>
    request<{ ok: boolean; name: string }>(`/api/mcp/servers/${encodeURIComponent(name)}/stop`, {
      method: 'POST',
      query: { cwd: cwd ?? undefined },
    }),

  mcpSetEnabled: (name: string, enabled: boolean, cwd: string | null) =>
    request<{ ok: boolean; name: string; enabled: boolean }>(
      `/api/mcp/servers/${encodeURIComponent(name)}/enabled`,
      { method: 'POST', body: { enabled }, query: { cwd: cwd ?? undefined } },
    ),

  /**
   * 新增/编辑插件（写回 `plugins.json`）。
   *
   * 编辑既有插件时必须传 `original_name`（后端按它定位并允许改名）；不传就是新增。
   * 只传 snake_case：后端对这两个字段加了 camelCase 别名，但反过来没有——
   * 前端写 camelCase 在编辑路径上会被当成**新增同名插件**→ 400。
   */
  pluginUpsert: (body: {
    name: string
    url: string
    vars?: Record<string, string>
    enabled?: boolean
    original_name?: string
    remove_vars?: string[]
  }) =>
    request<{ ok: boolean; servers: PluginRow[] }>('/api/plugins/servers', {
      method: 'POST',
      body,
    }),

  pluginRemove: (name: string) =>
    request<{ ok: boolean; servers: PluginRow[] }>(
      `/api/plugins/servers/${encodeURIComponent(name)}`,
      { method: 'DELETE' },
    ),

  pluginReconnect: (name: string) =>
    request<{ ok: boolean; name: string }>(
      `/api/plugins/servers/${encodeURIComponent(name)}/reconnect`,
      { method: 'POST' },
    ),

  pluginStop: (name: string) =>
    request<{ ok: boolean; name: string }>(`/api/plugins/servers/${encodeURIComponent(name)}/stop`, {
      method: 'POST',
    }),

  pluginSetEnabled: (name: string, enabled: boolean) =>
    request<{ ok: boolean; name: string; enabled: boolean }>(
      `/api/plugins/servers/${encodeURIComponent(name)}/enabled`,
      { method: 'POST', body: { enabled } },
    ),

  /** 模型目录候选（设置弹窗填 Model ID 时自动填充）。**只读**，不触发上游请求。 */
  modelCatalog: (q: string, limit = 20, signal?: AbortSignal) =>
    request<ModelCatalogResponse>('/api/model-catalog', {
      signal,
      query: { q, limit },
    }),

  /** 手动刷新模型目录（不必等下一轮维护；失败保留现有缓存）。超时给足：它要真的去拉上游。 */
  modelCatalogReload: () =>
    request<{ ok: boolean; models: number; updated_at?: number | null }>(
      '/api/model-catalog/reload',
      { method: 'POST', timeoutMs: 120_000 },
    ),

  // ---- 后台任务（设置弹窗「运行」分区） ----
  tasks: (opts: { status?: string; limit?: number; signal?: AbortSignal } = {}) =>
    request<TasksResponse>('/api/tasks', {
      signal: opts.signal,
      query: { status: opts.status, limit: opts.limit },
    }),

  /** 终止一个后台任务（整个进程树）。幂等：已终态的任务返回 200 并说明当前状态。 */
  cancelTask: (id: string) =>
    request<{ ok: boolean; id: string; message: string }>(
      `/api/tasks/${encodeURIComponent(id)}/cancel`,
      { method: 'POST' },
    ),

  runs: (opts: { sessionId?: string; status?: string; limit?: number; signal?: AbortSignal } = {}) =>
    request<RunsResponse>('/api/runs', {
      signal: opts.signal,
      query: { session_id: opts.sessionId, status: opts.status, limit: opts.limit },
    }),

  /**
   * 局域网口令轮换（`POST /api/auth/rotate`）。
   *
   * 换完**其它已登录设备会下线**（它们的 Cookie 里是旧值）——这是有意为之：
   * 换口令的目的就是把未知设备踢掉。本机回环不受影响。
   */
  rotateLanToken: () => request<{ ok: boolean; token: string }>('/api/auth/rotate', { method: 'POST' }),

  /**
   * 用访问口令换会话 Cookie（`POST /api/auth`）。
   *
   * **故意不走 `request`**：`request` 会把 401 归一成 `ApiError`，而这里是**唯一**
   * 该处理「还没登录」的地方——让它自己也去广播「需要口令」就形成自触发循环。
   * 返回值里成功没有额外信息（Cookie 由浏览器的 `Set-Cookie` 落地），失败时把
   * 「口令不正确」与其它原因区分开：用户最需要知道的就是「是口令错了还是网断了」。
   */
  async login(token: string): Promise<void> {
    let resp: Response
    try {
      resp = await fetch('/api/auth', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ token }),
        credentials: 'same-origin',
      })
    } catch (e) {
      throw new ApiError('transport', `网络不可达：${e instanceof Error ? e.message : String(e)}`, {
        code: 'network',
        cause: e,
      })
    }
    if (resp.status === 401) {
      throw new ApiError('http', '口令不正确', { status: 401, code: 'bad_token', retryable: false })
    }
    if (!resp.ok) {
      throw new ApiError('http', `登录失败（HTTP ${resp.status}）`, { status: resp.status, retryable: resp.status >= 500 })
    }
  },


  pins: (signal?: AbortSignal) => request<{ pins: string[] }>('/api/pins', { signal }),

  togglePin: (cwd: string) =>
    request<{ pinned: boolean; pins: string[] }>('/api/pins/toggle', { method: 'POST', body: { cwd } }),

  workspaceNames: (signal?: AbortSignal) =>
    // 后端返回 `{names: [{cwd, name}, …]}`（数组，不是对象映射）。
    // 曾按 Record 读，`aliases[cwd]` 恒 undefined —— 工作区别名从未生效。
    request<{ names: WorkspaceName[] }>('/api/workspaces/names', { signal }),
}

export type WorkspaceName = { cwd: string; name: string }

export type QueueItem = { id: number; content: string; created_at?: string }
/**
 * 规则行（`GET /api/rules`）。
 *
 * 字段名必须与后端 `routes/files.rs::list_rules` 逐个一致——2026-11 实测的旧实现把
 * `alwaysApply` 写成 `always_apply`、`source` 写成 `path`，于是：
 * ① 所有规则（含 `alwaysApply: true`）在设置里都显示「按需」；
 * ② 路径列永远是空的（`r.path` 恒 `undefined`）；
 * ③ `key={r.path}` 全为 `undefined` → React 重复 key 警告。
 * 三处症状都没有任何报错，TypeScript 也拦不住（类型是手写的）。守它的是
 * `frontend/gates/apiContract.test.mjs` 的响应形状那一节。
 */
type RuleRow = {
  name: string
  description?: string
  /** 生效档位（后端 `RuleApply::label()`）：always / glob / description / manual */
  apply?: string
  /** 四档判定的第一档：true = 每轮注入正文 */
  alwaysApply?: boolean
  globs?: string[]
  /** 层（后端 `RuleLayer::label()`）：工作区 / 全局 */
  layer?: string
  /** 来源文件的绝对路径 */
  source?: string
  bytes?: number
  /** 正文前 200 字符 */
  preview?: string
}
type SkillRow = { name: string; description?: string; path?: string; layer?: SkillLayer }
/**
 * 技能来源层（后端 `SkillLayer::label` / serde 同一个值）。
 *
 * 旧版的 `preset` 层（角色目录自带技能）已随 `Models/` 一起移除；
 * 是有意的：刚选中的那个预设就是「我此刻要用的那套能力」。
 */
type SkillLayer = 'preset' | 'workspace' | 'pi' | 'global'
/** `GET /api/skills` 的 `dirs`：本轮参与扇描的三层，顺序即优先级。 */
type SkillDirRow = { path: string; layer: SkillLayer; exists: boolean }
/**
 * 一条命令（`commands::Command`，逐字段对齐）。
 *
 * `when` 是**触发条件**（什么场景该用这条命令），与 `description` 不是一回事：
 * 后者是「它是什么」，前者是「什么时候用它」。设置页只显示 `description` 时，
 * 用户看到「/deploy · 部署」「/rollback · 回滚」这种平行描述，无法判断该选哪个。
 *
 * `scope` 在新后端**不存在**（旧树按 内置/全局/项目 三档标过），别在这里声明它：
 * 声明了也恒 undefined，而类型上看着像有值。
 */
export type CommandRow = {
  name: string
  description?: string
  when?: string
  /** 指引正文（已按后端上限截断）；`/` 补全里不展示 */
  body?: string
  builtin?: boolean
  /** 定义来源文件绝对路径 */
  source?: string
}
export type McpServerRow = {
  name: string
  transport?: string
  lifecycle?: string
  /** 首轮上下文里那一行提示（`whenUse`，只能展示不能改这里） */
  whenUse?: string
  enabled: boolean
  source?: string
  /**
   * 项目条目的归属工作区（归一化路径）；全局条目为 `null`。
   *
   * 同名 server 可以在全局层与多个工作区各存一份，只给 `source` 无区分它们——
   * 而 React 的 `key` 与「重连/禁用/断开」的目标都靠它定位。
   */
  configRoot?: string | null
  /** `idle` / `connecting` / `connected` / `failed` */
  status: string
  error?: string | null
  tools?: string[]
}

/** 一个角色：内置（`roles/*.rs`）或外部子代理（`<数据目录>/Agents/<id>.md`）。 */
export type AgentRow = {
  id: string
  name: string
  description: string
  /** 何时应该选用它（外部文件的 `when-use:`，内置角色也带一句） */
  when_use: string
  /** 能否作为主代理；`agent-option: false` 与内置专家成员为 false（只能被编排者委派） */
  selectable: boolean
  builtin: boolean
  /** 外部文件的绝对路径；内置角色为 null */
  source: string | null
  /** 是否为内置默认角色（Worker） */
  default: boolean
  /**
   * 该角色**能调用**哪些工具（`tools:`，内置专家成员由 `builtins()` 声明）。
   *
   * **缺省或空数组 = 不限**。后端恒下发数组（空数组表示「没声明」），写成可选是为了兼容
   * 旧快照与其它实现。`finish_task` 与全部 `team_*` 工具不受它约束——裁掉前者这个角色
   * 永远交不了货，后者由身份（队长 / 成员）决定。
   */
  allowed_tools?: string[]
  /**
   * 该角色**能把任务派给**哪些成员（`can-delegate-to`）。只对编排者角色有意义；
   * 缺省或空数组 = 名册全员。
   */
  can_delegate_to?: string[]
}

/** `GET /api/agents`。 */
export type AgentsResponse = {
  /** 外部子代理目录 `<数据目录>/Agents` */
  root: string
  /** 新会话默认角色 id（Worker） */
  selected: string
  /** 只在带 `session_id` 时下发 */
  locked?: boolean
  session_selected?: string | null
  agents: AgentRow[]
}

export type AgentBody = {
  id: string
  name: string
  description: string
  when_use: string
  selectable: boolean
  builtin: boolean
  source: string | null
  body: string
}

/** 成员 run 里一次工具调用的紧凑投影（后端读事件日志折出来，见 `Db::recent_tool_calls`）。 */
export type AgentToolCall = {
  /** 这次调用的稳定 id（用于按需取参数 / 结果） */
  call_id?: string
  /** 模型给的原始工具名 */
  tool: string
  /** 后端归一化后的展示器键（`read_file` / `run_command` …） */
  view: string
  /** 展示目标：命令 / 路径 / 模式；通用卡片没有这一格（空串） */
  target: string
  /** `running` / `ok` / `fail` */
  state: string
  /** 工具自报耗时（ms）；还在跑或没报为 `null` */
  elapsed_ms?: number | null
}

/** 委派卡片按需取回的单条工具原文（`GET /api/sessions/:id/team-tasks/:taskId/tools`）。 */
export type AgentToolDetail = AgentToolCall & {
  /** 原始参数 JSON 字符串；还没落库时为 null */
  args?: string | null
  /** 工具结果原文；还在跑或没落库时为 null */
  result?: string | null
}

export type TeamTaskToolsResponse = {
  task_id: string
  tools: AgentToolDetail[]
}

/** `GET /api/sessions/:id/agents` 的成员运行态。 */
export type AgentMemberState = {
  id: string
  session_id: string
  /** idle / queued / running */
  status: string
  task_id: string | null
  /**
   * 成员最近一条进度摘要（v10）。`null` = 还没报过（刚开跑的前几秒是正常的）。
   *
   * 这是「成员是不是活着」的唯一可见证据：没有它，名册条上只有 `running` 三个字，
   * 用户无法区分「在写代码」与「卡死了」。
   */
  progress?: string | null
  /** `progress` 的写入时刻（RFC3339）；前端据此算「多久没动静」。 */
  progress_at?: string | null
  /** 当前任务的创建时刻（算「这一项跑了多久」）。 */
  since?: string | null
  /** 成员当前 run 的阶段（thinking / tool / …），没有活跃 run 时为 `null`。 */
  run_phase?: string | null
  /** 成员当前 run 的 id；没有活跃 run 时为 `null`。 */
  run_id?: string | null
  /**
   * 成员 run 最近的工具调用（最多 `Db::RECENT_TOOL_CALLS_CAP` 条，按发生顺序）。
   *
   * `progress` 只说「正在执行 X」这一句，用户看不到「它到底动了哪些工具」；
   * 这一格是服务端从该 run 的事件日志**读时投影**出来的，前端只做展示映射。
   */
  tool_calls?: AgentToolCall[]
}

export type AgentTaskRow = {
  id: string
  member: string
  status: string
  task: string
  result: string | null
  error: string | null
  /** 成员最近一条进度摘要（v10）。 */
  progress?: string | null
  created_at: string
  updated_at: string
}

/** `GET /api/sessions/:id/agents`。`team` 为 `null` = 非 Orchestrator 会话。 */
export type SessionAgentsResponse = {
  team: {
    id: string
    lead: string
    description: string
    /** 名册条目，字段见后端 `team::def::to_json` */
    members: {
      id: string
      role: string
      instructions: string
      effective_role: string
      is_lead: boolean
      agent_exists: boolean
      builtin: boolean
    }[]
  } | null
  missing?: string
  error?: string
  is_lead?: boolean
  members: AgentMemberState[]
  tasks: AgentTaskRow[]
  /** 「进行中 / 排队」的计数（后端算好，避免前端再从任务数组里 filter 一遍正文）。 */
  counts?: { running: number; queued: number }
}

type McpResponse = {
  /** 全局 mcp.json 路径 */
  config_path?: string
  /** 项目级 `.coder/mcp.json` 路径；`null` = 当前没有工作区（此时只列全局层） */
  project_config_path?: string | null
  /** 本次解析用的工作目录（后端回显，便于排查「为什么看不到项目配置」） */
  cwd?: string
  servers: McpServerRow[]
}

export type PluginRow = {
  name: string
  url?: string
  /** 已配置的变量**键名**（值不回传，防 token 泄漏） */
  vars_keys?: string[]
  enabled: boolean
  /** `idle` / `connecting` / `connected` / `failed` */
  status: string
  error?: string | null
  tools?: string[]
  has_instructions?: boolean
}


/** 供 UI 用的「这是不是一次用户主动取消」判据（不该弹错误横幅）。 */
export const isAborted = (e: unknown): boolean =>
  e instanceof ApiError && e.code === 'aborted'

