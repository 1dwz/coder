/**
 * HTTP 层：一个 `req` 函数 + 按领域分组的端点包装。
 *
 * 三条纪律：
 * 1. **错误只有一种形状**：非 2xx 一律抛 `ApiError`，消息取后端 `{error}`（后端的文案
 *    已经带路径与原因，前端不重写）；401 额外派发一个全局事件，由口令门接住。
 *    例外只有显式声明的 `okStatuses`：`/api/health` 的 503 本身带完整降级快照，
 *    当成功读数解析；500/504 等未放行的状态码仍抛错。
 * 2. **不缓存、不重试**：所有重试都在调用方（轮询 / 用户点重试），否则一个万次轮询会
 *    在断网时变成重试风暴。
 * 3. **类型只写后端确实下发的字段**（见 `types.ts` 的注释）。
 */
import type {
  AgentsView,
  CommandCfg,
  DirsView,
  GitView,
  Goal,
  Health,
  HooksView,
  Msg,
  QueueItem,
  RulesView,
  Run,
  SchedulePreview,
  ScheduleRow,
  McpServersView,
  PluginsView,
  SessionRow,
  Settings,
  SettingsPatch,
  SubagentsView,
  TasksView,
  TodosView,
  Tokens,
  ToolsView,
} from './types'
import type {
  AddToolBody,
  AgentBody,
  AgentExport,
  AgentImportResult,
  AuthRotateResult,
  CompactPreview,
  FilePreview,
  LocalDiscoveryResult,
  PluginUpsertBody,
  PromptView,
  RunStatusView,
  RunsView,
  SkillsView,
  WorkspaceName,
} from './types.extra'

export class ApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

/** 401 的全局信号（口令门订阅它）。 */
export const AUTH_REQUIRED = 'coder:auth-required'

type ReqOpts = {
  /** 这些非 2xx 状态码也按成功读数解析（目前只有 `/api/health` 的 503）。 */
  okStatuses?: number[]
}

async function req<T>(method: string, url: string, body?: unknown, opts?: ReqOpts): Promise<T> {
  const init: RequestInit = { method, headers: {} }
  if (body !== undefined) {
    init.headers = { 'content-type': 'application/json' }
    init.body = JSON.stringify(body)
  }
  let res: Response
  try {
    res = await fetch(url, init)
  } catch (e) {
    throw new ApiError(0, `网络错误：${(e as Error).message}`)
  }
  if (res.status === 401) {
    window.dispatchEvent(new CustomEvent(AUTH_REQUIRED))
    throw new ApiError(401, '需要口令')
  }
  const text = await res.text()
  const accepted = (opts?.okStatuses ?? []).includes(res.status)
  if (!res.ok && !accepted) {
    let msg = text
    try {
      const v = JSON.parse(text) as { error?: string; message?: string }
      if (v.error) msg = v.error
      else if (v.message) msg = v.message
    } catch {
      /* 非 JSON 错误体：原样用文本 */
    }
    throw new ApiError(res.status, msg || `HTTP ${res.status}`)
  }
  if (!text) return undefined as T
  try {
    return JSON.parse(text) as T
  } catch {
    return text as unknown as T
  }
}

const get = <T>(url: string, opts?: ReqOpts) => req<T>('GET', url, undefined, opts)
const post = <T>(url: string, body?: unknown) => req<T>('POST', url, body)
const put = <T>(url: string, body?: unknown) => req<T>('PUT', url, body)
const del = <T>(url: string) => req<T>('DELETE', url)
const q = (o: Record<string, string | number | boolean>) =>
  Object.entries(o)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
    .join('&')

export type ImagePart = { mime: string; data: string }

/** 新建定时任务的请求体（`routes/schedules.rs::ScheduleCreateReq`，`deny_unknown_fields`）。 */
export type ScheduleDraft = {
  title: string
  cwd: string
  prompt: string
  kind: string
  spec: string
  enabled?: boolean
}

export const api = {
  /** 503 也是读数：后端在降级时返回完整快照（`status:'degraded'` + `degraded_because`）。 */
  health: () => get<Health>('/api/health', { okStatuses: [503] }),

  // ---- 会话 ----
  sessions: (limit?: number) =>
    get<SessionRow[]>(limit ? `/api/sessions?${q({ limit })}` : '/api/sessions'),
  createSession: (cwd: string) => post<SessionRow>('/api/session', { cwd }),
  deleteSession: (id: string) => del<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}`),
  renameSession: (id: string, title: string) =>
    post<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/rename`, { title }),
  regenerateTitle: (id: string) =>
    post<{ title?: string }>(`/api/sessions/${encodeURIComponent(id)}/title`),
  setSessionModel: (id: string, model: string) =>
    post<{ ok: boolean; model?: string | null }>(`/api/sessions/${encodeURIComponent(id)}/model`, {
      model,
    }),
  /** 会话级思考等级覆盖；空串 = 清除（回退模型级 / 全局默认）。 */
  setSessionThinking: (id: string, level: string) =>
    post<{ ok: boolean; level?: string | null }>(
      `/api/sessions/${encodeURIComponent(id)}/thinking`,
      { level },
    ),

  /** `includeSuperseded` 恒显式传递：后端缺省 true（全量），默认 false 只看压缩点之后的可见集。 */
  messages: (id: string, includeSuperseded = false) =>
    get<{ messages: Msg[]; pending_inputs?: Msg[] }>(
      `/api/sessions/${encodeURIComponent(id)}/messages?${q({ include_superseded: includeSuperseded })}`,
    ),
  tokens: (id: string) => get<Tokens>(`/api/sessions/${encodeURIComponent(id)}/tokens`),
  git: (id: string) => get<GitView>(`/api/sessions/${encodeURIComponent(id)}/git`),
  todos: (id: string) =>
    get<TodosView>(`/api/sessions/${encodeURIComponent(id)}/todos`),
  subagents: (id: string) =>
    get<SubagentsView>(`/api/sessions/${encodeURIComponent(id)}/subagents`),
  goal: (id: string) => get<{ goal: Goal | null }>(`/api/sessions/${encodeURIComponent(id)}/goal`),
  goalCommand: (id: string, line: string) =>
    post<{ goal: Goal | null; run?: Run | null }>(
      `/api/sessions/${encodeURIComponent(id)}/goal`,
      { command: line },
    ),
  clearGoal: (id: string) =>
    del<{ goal: Goal | null }>(`/api/sessions/${encodeURIComponent(id)}/goal`),
  polish: (id: string, instruction: string, images: ImagePart[] = []) =>
    post<{ instruction: string; has_context?: boolean; repaired?: boolean }>(
      `/api/sessions/${encodeURIComponent(id)}/polish`,
      { instruction, images },
    ),
  compactPreview: (id: string) =>
    get<CompactPreview>(`/api/sessions/${encodeURIComponent(id)}/compact`),
  prompt: (cwd: string | null, sessionId: string | null) =>
    get<PromptView>(
      `/api/prompt?${q({
        ...(cwd ? { cwd } : {}),
        ...(sessionId ? { session_id: sessionId } : {}),
      })}`,
    ),
  compactNow: (id: string) =>
    post<{
      compacted: boolean
      dropped_count?: number
      tokens_before?: number
      tokens_after?: number
      summary_id?: number | null
      reason?: string
    }>(`/api/sessions/${encodeURIComponent(id)}/compact`),
  activeRun: (id: string) =>
    get<{ run: { id: string; status: string } | null; max_seq: number }>(
      `/api/sessions/${encodeURIComponent(id)}/active-run`,
    ),
  rewind: (id: string, messageId: number) =>
    post<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/rewind`, {
      message_id: messageId,
    }),

  // ---- 任务 ----
  chat: (sessionId: string, content: string, images: ImagePart[] = []) =>
    post<Run>('/api/chat', { session_id: sessionId, content, images }),
  cancel: (runId: string) => post<{ ok: boolean }>(`/api/runs/${runId}/cancel`),
  retryRun: (runId: string) => post<{ ok?: boolean }>(`/api/runs/${runId}/retry`),
  inputToRun: (runId: string, content: string, images: ImagePart[] = []) =>
    post<{ ok: boolean }>(`/api/runs/${runId}/input`, { content, images }),
  answer: (runId: string, body: unknown) => post<{ ok: boolean }>(`/api/runs/${runId}/answer`, body),
  runStatus: (runId: string) =>
    get<RunStatusView>(`/api/runs/${runId}/status`),

  queue: (id: string) => get<{ queue: QueueItem[] }>(`/api/sessions/${encodeURIComponent(id)}/queue`),
  enqueue: (id: string, content: string, images: ImagePart[] = []) =>
    post<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/queue`, { content, images }),
  dequeue: (id: string, qid: number) =>
    del<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/queue/${qid}`),
  /** 只改正文：图片由服务端原样保留（后端 `PATCH` 只收 content）。 */
  editQueue: (id: string, qid: number, content: string) =>
    req<QueueItem>('PATCH', `/api/sessions/${encodeURIComponent(id)}/queue/${qid}`, { content }),

  // ---- 目录 / 补全 ----
  /** 返回裸字符串数组（`api/routes/files.rs::list_files` 的 `Json(files)`）。 */
  files: (sessionId: string, query: string) =>
    get<string[]>(`/api/files?${q({ session_id: sessionId, q: query })}`),
  commands: (cwd: string) => get<{ commands: CommandCfg[] }>(`/api/commands?${q({ cwd })}`),
  /** 目录浏览（网页内工作区选择弹窗）：空路径 → 后端默认基础目录。 */
  dirs: (path: string) => get<DirsView>(`/api/dirs?${q({ path })}`),
  pickWorkspace: () => post<{ cwd?: string | null }>('/api/pick-workspace'),
  newWorkspace: () => post<{ cwd?: string | null }>('/api/new-workspace'),
  pins: () => get<{ pins: string[] }>('/api/pins'),
  togglePin: (cwd: string) =>
    post<{ pinned: boolean; pins: string[] }>('/api/pins/toggle', { cwd }),
  workspaceNames: () => get<{ names: WorkspaceName[] }>('/api/workspaces/names'),
  renameWorkspace: (cwd: string, name: string) =>
    post<{ names: WorkspaceName[] }>('/api/workspaces/rename', { cwd, name }),
  /** 大文本粘贴落盘（`<cwd>/.coder/tmp/paste*.txt`），返回相对路径与字节数。 */
  paste: (sessionId: string, content: string) =>
    post<{ path: string; abs_path: string; bytes: number }>('/api/paste', {
      session_id: sessionId,
      content,
    }),

  // ---- 设置 / 目录 ----
  settings: () => get<Settings>('/api/settings'),
  saveSettings: (body: SettingsPatch) => put<{ ok: boolean }>('/api/settings', body),
  agents: (sessionId?: string | null) =>
    get<AgentsView>(sessionId ? `/api/agents?${q({ session_id: sessionId })}` : '/api/agents'),
  selectAgent: (id: string, sessionId?: string | null) =>
    post<{ selected: string }>(
      '/api/agents/select',
      sessionId ? { id, session_id: sessionId } : { id },
    ),
  /** MCP 的项目级配置按会话 cwd 解析：带 cwd 才看得见/改得到 `.coder/mcp.json`。 */
  mcpServers: (cwd?: string | null) =>
    get<McpServersView>(
      `/api/mcp/servers?${q({ ...(cwd ? { cwd } : {}) })}`,
    ),
  mcpReload: (cwd?: string | null) =>
    post<{ ok: boolean; added: string[]; changed: string[]; removed: string[] }>(
      `/api/mcp/reload?${q({ ...(cwd ? { cwd } : {}) })}`,
    ),
  mcpAction: (
    name: string,
    action: 'reconnect' | 'stop' | 'enabled',
    enabled?: boolean,
    cwd?: string | null,
  ) =>
    post<{ ok: boolean }>(
      `/api/mcp/servers/${encodeURIComponent(name)}/${action}?${q({ ...(cwd ? { cwd } : {}) })}`,
      action === 'enabled' ? { enabled } : undefined,
    ),
  plugins: () => get<PluginsView>('/api/plugins/servers'),
  pluginReload: () =>
    post<{ ok: boolean; added: string[]; changed: string[]; removed: string[] }>(
      '/api/plugins/reload',
    ),
  pluginUpsert: (body: PluginUpsertBody) =>
    post<{ ok: boolean; servers: unknown[] }>('/api/plugins/servers', body),
  pluginRemove: (name: string) =>
    del<{ ok: boolean; servers: unknown[] }>(
      `/api/plugins/servers/${encodeURIComponent(name)}`,
    ),
  pluginAction: (name: string, action: 'reconnect' | 'stop' | 'enabled', enabled?: boolean) =>
    post<{ ok: boolean }>(
      `/api/plugins/servers/${encodeURIComponent(name)}/${action}`,
      action === 'enabled' ? { enabled } : undefined,
    ),
  /** 有会话带 `session_id`；否则有 cwd 带 `cwd`；都没有则空查询（后端降级并回 warning）。 */
  hooks: (sessionId?: string | null, cwd?: string | null) =>
    get<HooksView>(
      `/api/hooks?${q(sessionId ? { session_id: sessionId } : cwd ? { cwd } : {})}`,
    ),
  // ---- 定时任务（时间字段是 Unix 秒，见 `types.ts`）----
  schedules: () => get<{ tasks: ScheduleRow[]; limit: number }>('/api/schedules'),
  createSchedule: (body: ScheduleDraft) => post<ScheduleRow>('/api/schedules', body),
  updateSchedule: (id: string, body: Partial<ScheduleDraft>) =>
    req<ScheduleRow>('PATCH', `/api/schedules/${encodeURIComponent(id)}`, body),
  previewSchedule: (kind: string, spec: string) =>
    post<SchedulePreview>('/api/schedules/preview', { kind, spec }),
  runSchedule: (id: string) =>
    post<{ ok: boolean; run_id?: string; session_id?: string }>(
      `/api/schedules/${encodeURIComponent(id)}/run`,
    ),
  deleteSchedule: (id: string) => del<void>(`/api/schedules/${encodeURIComponent(id)}`),
  /** 技能清单：带会话（或 cwd）才看得到工作区 `.coder/skills` 那一层。 */
  skills: (sessionId?: string | null) =>
    get<SkillsView>(
      `/api/skills?${q({ ...(sessionId ? { session_id: sessionId } : {}) })}`,
    ),

  // ---- 全局任务 ----
  runs: (opts: { sessionId?: string | null; status?: string; limit?: number } = {}) =>
    get<RunsView>(
      `/api/runs?${q({
        ...(opts.sessionId ? { session_id: opts.sessionId } : {}),
        ...(opts.status ? { status: opts.status } : {}),
        ...(opts.limit ? { limit: opts.limit } : {}),
      })}`,
    ),

  // ---- 模型发现（只补不覆盖地并入模型列表）----
  discoverLocal: (opts: { baseUrl?: string; apiKey?: string } = {}) =>
    post<LocalDiscoveryResult>('/api/models/discover-local', {
      base_url: opts.baseUrl ?? '',
      api_key: opts.apiKey ?? '',
    }),

  // ---- 后台任务（只反映本次进程启动以来的任务）----
  tasks: (status?: string, limit?: number, sessionId?: string | null) =>
    get<TasksView>(
      `/api/tasks?${q({
        limit: limit ?? 20,
        ...(status ? { status } : {}),
        ...(sessionId ? { session_id: sessionId } : {}),
      })}`,
    ),
  cancelTask: (id: string) =>
    post<{ ok: boolean; id: string; message: string }>(
      `/api/tasks/${encodeURIComponent(id)}/cancel`,
    ),

  // ---- 清单（设置 → 能力）----
  tools: (sessionId: string | null) =>
    get<ToolsView>(`/api/tools?${q({ session_id: sessionId ?? '' })}`),
  rules: (sessionId: string) => get<RulesView>(`/api/rules?${q({ session_id: sessionId })}`),
  addTool: (body: AddToolBody) => post<{ ok: boolean; name: string }>('/api/tools', body),
  removeTool: (name: string) =>
    del<{ ok: boolean; name: string }>(`/api/tools?${q({ name })}`),

  // ---- 角色（导入/导出/正文/删除）----
  agentBody: (id: string) =>
    get<AgentBody>(`/api/agents/${encodeURIComponent(id)}/body`),
  importAgents: (yaml: string, overwrite = false) =>
    post<AgentImportResult>('/api/agents/import', { yaml, overwrite }),
  exportAgent: (id: string) =>
    get<AgentExport>(`/api/agents/${encodeURIComponent(id)}/export`),
  deleteAgent: (id: string) =>
    del<{ deleted: string }>(`/api/agents/${encodeURIComponent(id)}`),

  /** 文件预览（结论卡 `path:line` 点开的那一眼，后端切好窗口）。 */
  filePreview: (sessionId: string, path: string, line?: number) =>
    get<FilePreview>(
      `/api/file?${q({ session_id: sessionId, path, ...(line ? { line } : {}) })}`,
    ),

  // ---- 口令 ----
  login: (token: string) => post<{ ok: boolean }>('/api/auth', { token }),
  rotateAuth: () => post<AuthRotateResult>('/api/auth/rotate'),
}
