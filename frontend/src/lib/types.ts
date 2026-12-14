/**
 * 后端契约类型（唯一来源：`crates/app/src/routes` 与 `db/types.rs` 的 serde 字段名）。
 *
 * 这里**只**声明前端真的读写的字段。后端多给的字段一律忽略（`serde_json` 少读字段不会
 * 报错，多读一个不存在的字段才会让屏幕上出现 `undefined`）——所以宁可少写。
 */

export type RunBrief = {
  id: string
  status: string
  pending_ask: boolean
  pending_ask_text?: string | null
}

export type SessionRow = {
  id: string
  cwd: string
  cwd_exists: boolean
  title: string
  created_at: string
  updated_at: string
  model: string | null
  parent_session_id: string | null
  active_run: RunBrief | null
  queued: number
}

export type RenderIntent = { view?: string | null }

export type Msg = {
  id: number
  session_id: string
  role: 'user' | 'assistant' | 'tool' | 'system' | 'summary' | string
  content?: string | null
  tool_calls?: string | null
  tool_call_id?: string | null
  tool_name?: string | null
  tool_args?: string | null
  tool_result?: string | null
  images?: string | null
  kind?: string | null
  reasoning?: string | null
  superseded_by?: number | null
  surface_seq?: number | null
  created_at: string
  render?: RenderIntent | null
}

export type Run = {
  id: string
  session_id: string
  status: string
}

export type QueueItem = {
  id: number
  content: string
  created_at?: string
}

export type Goal = {
  objective?: string
  status?: string
  turns?: number
  max_turns?: number
  tokens?: number
  token_budget?: number
  [k: string]: unknown
}

export type Tokens = {
  prompt_tokens: number
  completion_tokens: number
  prompt_tokens_billed: number
  cache_read_tokens: number
  cache_write_tokens: number
  current_prompt_tokens: number
  context_window: number
  cache_hit_permille: number
}

export type FileEntry = { path: string; [k: string]: unknown }
export type CommandCfg = { name: string; description?: string; source?: string; [k: string]: unknown }

export type ModelCfg = {
  name: string
  base_url: string
  api_key: string
  model: string
  context_window: number
  max_tokens: number
  vision: boolean
  thinking_level: string
  source?: string
}

export type Settings = {
  skills_dir: string
  llm_models: ModelCfg[]
  llm_active: string
  llm_title_model: string
  llm_polish_model: string
  thinking_level: string
  lan_enabled: boolean
  lan_urls: string[]
  lan_token: string
  ask_timeout_secs: number
  goal_enabled: boolean
  goal_max_turns: number
  goal_max_token_budget: number
}

export type AgentRow = {
  id: string
  name?: string
  description?: string
  builtin?: boolean
  when_to_use?: string
  [k: string]: unknown
}

export type McpServer = {
  name: string
  status?: string
  connected?: boolean
  enabled?: boolean
  tools?: number
  error?: string | null
  [k: string]: unknown
}

export type Health = {
  status: string
  version: string
  frontend_build?: string
  uptime_secs: number
  rss_bytes: number
  db: { ok: boolean; main_bytes: number; schema_version: number; integrity_ok: boolean }
  mcp: { connected: number; total: number; failed: number; idle: number }
  plugins: { connected: number; total: number }
  runs: { active_entries: number; queued_total: number }
  tasks: { running: number; total: number }
  messages: { total: number; images_bytes: number }
  residents: { list: { name: string; age_secs: number; stalled: boolean; panics: number }[] }
}

export type TodoItem = { id?: string; content?: string; text?: string; status?: string; [k: string]: unknown }
export type GitView = {
  branch?: string
  ahead?: number
  behind?: number
  clean?: boolean
  changes?: { xy?: string; path?: string }[]
  [k: string]: unknown
}
export type SubagentRow = {
  id?: string
  name?: string
  title?: string
  status?: string
  summary?: string
  [k: string]: unknown
}
export type ScheduleRow = {
  id: number
  cwd: string
  instruction: string
  cron?: string
  enabled?: boolean
  next_run?: string | null
  last_run?: string | null
  [k: string]: unknown
}

/** 运行期块（SSE 归约后的投影；与后端 `BlockStart/Delta/Done` 的 data 字段同名） */
export type LiveBlock =
  | { kind: 'text'; id: string; text: string; done: boolean }
  | { kind: 'reasoning'; id: string; text: string; done: boolean; elapsedMs?: number }
  | {
      kind: 'tool'
      id: string
      callId?: string
      runId?: string
      tool: string
      view?: string
      args?: unknown
      result?: string
      status: 'running' | 'ok' | 'error'
      card?: string
      elapsedMs?: number
      error?: string
    }
  | { kind: 'notice'; id: string; text: string }
