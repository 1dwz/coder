/**
 * 后端契约类型（补全面）：主表在 `types.ts`，这里放各功能面板用到的 DTO。
 *
 * 字段名一律按后端 serde / json! 键抄；只声明前端真的读写的字段。
 */
import type { ModelCfg } from './types'

export type RunListRow = {
  id: string
  session_id: string
  user_content: string
  status: string
  phase?: string | null
  error?: string | null
  created_at: string
  updated_at: string
  finished_at?: string | null
}

export type RunsView = {
  runs: RunListRow[]
  limit: number
  stats: { active: number; queued: number | null; active_entries: number }
}

export type RunStatusView = {
  id: string
  status: string
  phase?: string | null
  seq: number
  terminal: boolean
  error?: string | null
}

export type PromptView = {
  system: string
  context: string
  sections?: Record<string, unknown>
  role_source: string
  model_source?: string | null
  model_problems?: string[]
}

export type SkillRow = {
  name: string
  description: string
  globs: string[]
  path: string
  layer: string
}

export type SkillDirRow = {
  path: string
  layer: string
  exists: boolean
}

export type SkillsView = {
  dir: string
  dirs: SkillDirRow[]
  skills: SkillRow[]
}

export type WorkspaceName = { cwd: string; name: string }

export type FilePreview = {
  ok: boolean
  path: string
  line: number
  first: number
  last: number
  total_lines: number | null
  lines: { n: number; t: string }[]
  truncated: boolean
  encoding: string
}

export type AgentBody = {
  id: string
  name: string
  description: string
  when_to_use: string
  groups: string[]
  groups_declared: boolean
  allowed_mcp_servers: string[] | null
  file_restrictions: { group: string; regex: string; description: string }[]
  builtin: boolean
  entry: boolean
  selectable: boolean
  source: string | null
  body: string
}

export type AgentImportResult = { imported: string[]; overwritten: string[] }

export type AgentExport = { id: string; filename: string; yaml: string }

export type LocalDiscoveryResult = {
  ok: boolean
  endpoint: string
  total: number
  usable: number
  added: number
  refreshed: number
  ignored: number
  skipped: { id: string; reason: string }[]
  models: ModelCfg[]
  active: string
}

export type CompactPreview = {
  est_tokens: number
  context_window: number
  auto_threshold_reached: boolean
  message_count: number
  active_run: boolean
}

export type PluginUpsertBody = {
  name: string
  url: string
  vars?: Record<string, string>
  enabled?: boolean
  original_name?: string
  remove_vars?: string[]
}

export type AddToolBody = {
  name: string
  description?: string
  parameters?: unknown
}

export type AuthRotateResult = { ok: boolean; token: string }
