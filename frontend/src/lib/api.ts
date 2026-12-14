/**
 * HTTP 层：一个 `req` 函数 + 按领域分组的端点包装。
 *
 * 三条纪律：
 * 1. **错误只有一种形状**：非 2xx 一律抛 `ApiError`，消息取后端 `{error}`（后端的文案
 *    已经带路径与原因，前端不重写）；401 额外派发一个全局事件，由口令门接住。
 * 2. **不缓存、不重试**：所有重试都在调用方（轮询 / 用户点重试），否则一个万次轮询会
 *    在断网时变成重试风暴。
 * 3. **类型只写后端确实下发的字段**（见 `types.ts` 的注释）。
 */
import type {
  AgentRow,
  CommandCfg,
  FileEntry,
  GitView,
  Goal,
  Health,
  McpServer,
  Msg,
  QueueItem,
  Run,
  ScheduleRow,
  SessionRow,
  Settings,
  SubagentRow,
  TodoItem,
  Tokens,
} from './types'

export class ApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

/** 401 的全局信号（口令门订阅它）。 */
export const AUTH_REQUIRED = 'coder:auth-required'

async function req<T>(method: string, url: string, body?: unknown): Promise<T> {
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
  if (!res.ok) {
    let msg = text
    try {
      const v = JSON.parse(text) as { error?: string }
      if (v.error) msg = v.error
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

const get = <T>(url: string) => req<T>('GET', url)
const post = <T>(url: string, body?: unknown) => req<T>('POST', url, body)
const put = <T>(url: string, body?: unknown) => req<T>('PUT', url, body)
const del = <T>(url: string) => req<T>('DELETE', url)
const q = (o: Record<string, string | number | boolean>) =>
  Object.entries(o)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
    .join('&')

export type ImagePart = { mime: string; data: string }

export const api = {
  health: () => get<Health>('/api/health'),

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

  messages: (id: string) =>
    get<{ messages: Msg[]; pending_inputs?: Msg[] }>(
      `/api/sessions/${encodeURIComponent(id)}/messages`,
    ),
  tokens: (id: string) => get<Tokens>(`/api/sessions/${encodeURIComponent(id)}/tokens`),
  git: (id: string) => get<GitView>(`/api/sessions/${encodeURIComponent(id)}/git`),
  todos: (id: string) =>
    get<{ todos?: TodoItem[] }>(`/api/sessions/${encodeURIComponent(id)}/todos`),
  subagents: (id: string) =>
    get<{ subagents?: SubagentRow[] }>(`/api/sessions/${encodeURIComponent(id)}/subagents`),
  goal: (id: string) => get<{ goal: Goal | null }>(`/api/sessions/${encodeURIComponent(id)}/goal`),
  goalCommand: (id: string, line: string) =>
    post<{ goal: Goal | null; run?: Run | null }>(
      `/api/sessions/${encodeURIComponent(id)}/goal`,
      { command: line },
    ),
  polish: (id: string, instruction: string, images: ImagePart[] = []) =>
    post<{ instruction: string; has_context?: boolean; repaired?: boolean }>(
      `/api/sessions/${encodeURIComponent(id)}/polish`,
      { instruction, images },
    ),
  compactPreview: (id: string) =>
    get<{ dropped?: number }>(`/api/sessions/${encodeURIComponent(id)}/compact`),
  compactNow: (id: string) =>
    post<{ ok?: boolean; dropped?: number }>(`/api/sessions/${encodeURIComponent(id)}/compact`),
  activeRun: (id: string) =>
    get<{ run: { id: string; status: string } | null }>(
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
    get<{ status: string; pending_ask?: boolean }>(`/api/runs/${runId}/status`),

  queue: (id: string) => get<{ queue: QueueItem[] }>(`/api/sessions/${encodeURIComponent(id)}/queue`),
  enqueue: (id: string, content: string, images: ImagePart[] = []) =>
    post<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/queue`, { content, images }),
  dequeue: (id: string, qid: number) =>
    del<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(id)}/queue/${qid}`),

  // ---- 目录 / 补全 ----
  files: (sessionId: string, query: string) =>
    get<{ files: FileEntry[] }>(`/api/files?${q({ session_id: sessionId, q: query })}`),
  commands: (cwd: string) => get<{ commands: CommandCfg[] }>(`/api/commands?${q({ cwd })}`),
  previewFile: (sessionId: string, path: string, line?: number) =>
    get<{ path: string; text?: string; lines?: { no: number; text: string }[] }>(
      `/api/file?${q({ session_id: sessionId, path, ...(line ? { line } : {}) })}`,
    ),
  pickWorkspace: () => post<{ cwd?: string | null }>('/api/pick-workspace'),
  newWorkspace: () => post<{ cwd?: string | null }>('/api/new-workspace'),
  pins: () => get<{ pins?: string[] }>('/api/pins'),
  togglePin: (cwd: string) => post<{ ok: boolean }>('/api/pins/toggle', { cwd }),

  // ---- 设置 / 目录 ----
  settings: () => get<Settings>('/api/settings'),
  saveSettings: (body: Partial<Settings>) => put<{ ok: boolean }>('/api/settings', body),
  agents: () => get<AgentRow[] | { agents: AgentRow[] }>('/api/agents'),
  selectAgent: (id: string) => post<{ ok: boolean }>('/api/agents/select', { id }),
  mcpServers: () => get<McpServer[] | { servers: McpServer[] }>('/api/mcp/servers'),
  mcpReload: () => post<{ ok: boolean }>('/api/mcp/reload'),
  mcpAction: (name: string, action: 'reconnect' | 'stop' | 'enabled', enabled?: boolean) =>
    post<{ ok: boolean }>(
      `/api/mcp/servers/${encodeURIComponent(name)}/${action}`,
      action === 'enabled' ? { enabled } : undefined,
    ),
  plugins: () => get<McpServer[] | { servers: McpServer[] }>('/api/plugins/servers'),
  pluginAction: (name: string, action: 'reconnect' | 'stop' | 'enabled', enabled?: boolean) =>
    post<{ ok: boolean }>(
      `/api/plugins/servers/${encodeURIComponent(name)}/${action}`,
      action === 'enabled' ? { enabled } : undefined,
    ),
  schedules: () => get<ScheduleRow[] | { schedules: ScheduleRow[] }>('/api/schedules'),
  runSchedule: (id: number) => post<{ ok: boolean }>(`/api/schedules/${id}/run`),
  deleteSchedule: (id: number) => del<{ ok: boolean }>(`/api/schedules/${id}`),
  skills: () => get<{ skills?: unknown[] }>('/api/skills'),

  // ---- 口令 ----
  login: (token: string) => post<{ ok: boolean }>('/api/auth', { token }),
}
