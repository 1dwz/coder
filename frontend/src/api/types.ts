/**
 * 后端契约类型（唯一来源：`crates/app/src/api/routes` 与 `crates/app/src/platform/db/types.rs` 的 serde 字段名）。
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

/** `GET /api/dirs` 的返回体（`api/routes/files.rs::list_dirs`）。 */
export type DirsView = {
  path: string
  is_root: boolean
  parent: string | null
  dirs: string[]
  files: string[]
  base: string
  drives: { label: string; path: string }[]
}

export type SessionRow = {
  id: string
  cwd: string
  cwd_exists: boolean
  title: string
  created_at: string
  updated_at: string
  model: string | null
  /** 会话级思考等级覆盖（`POST /api/sessions/:id/thinking`）；null = 跟随模型级 / 全局默认。 */
  thinking_level: string | null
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
  /** 已提交但尚未落成消息（`/messages` 的 `pending_inputs`，id 为负）。 */
  pending?: boolean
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

export type GoalStatus = 'active' | 'paused' | 'blocked' | 'usage_limited' | 'complete'
export type GoalActivity = 'idle' | 'running' | 'verifying'

/** 证据游标（`engine/goal/protocol.rs::TranscriptCursor`）。 */
export type GoalCursor = { recordId: string | null }

/** 目标记录（`engine/goal/protocol.rs::GoalRecord`，serde camelCase）。 */
export type GoalRecord = {
  goalId: string
  revision: number
  objective: string
  status: GoalStatus
  evidenceCursor: GoalCursor
  turnCount: number
  activeTimeMs: number
  tokensUsed: number
  tokenBudget?: number
  turnBudget?: number
  activeTimeBudgetMs?: number
  windDownTurnId?: string
  createdAt: number
  updatedAt: number
  noProgressTurns?: number
  lastReason?: string
  limitKind?: string
}

/** 清除后留下的旧目标引用（`GoalSnapshotV2.clearedGoal`）。 */
export type GoalOrder = { goalId: string; revision: number; updatedAt: number }

/** `GET /api/sessions/:id/goal` 的 `snapshot`（`engine/goal/protocol.rs::GoalSnapshotV2`）。 */
export type GoalSnapshotV2 = {
  v: number
  goal: GoalRecord | null
  activity: GoalActivity
  clearedGoal?: GoalOrder
}

/** 目标历史卡（`engine/goal/card.rs::GoalCard`）。 */
export type GoalCard = {
  kind: 'set' | 'achieved' | 'cleared' | 'failed' | 'aborted' | 'paused' | 'checking'
  condition: string
  iterations?: number
  setAt?: number
  durationMs?: number
  lastReason?: string
}

/** `GET /api/sessions/:id/goal` / `DELETE` 的返回体。 */
export type GoalView = {
  snapshot: GoalSnapshotV2
  cards: GoalCard[]
}

/** `POST /api/sessions/:id/goal` 的返回体（`notice` 为命令回执，无回执为 null）。 */
export type GoalCommandView = GoalView & { notice: string | null }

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
  /** 支持的思考等级白名单（`off,low,high` 或 `off=none,low`；空 = 未声明 = 默认 off..high）。 */
  thinking_map: string
  /** 思考参数的发送格式（`auto` / `openai` / `deepseek` …）。 */
  thinking_format: string
  /** `reasoning_effort` 三态（`auto` / `on` / `off`）。 */
  effort_mode: string
  source?: string
  /** 上游上一次报告的元数据快照（`discovery::SyncedMeta`）；缺省 = 从未同步过。 */
  synced?: SyncedMeta | null
}

/** `config/settings/discovery.rs::SyncedMeta`：上游读数的基线，只用于对照，不参与执行。 */
export type SyncedMeta = {
  name: string
  context_window: number
  max_tokens: number
  vision: boolean
}

/** 模型用途的解析结果（`routes/settings.rs::PurposeView`）。 */
export type ModelPurpose = {
  kind: string
  bound: string
  effective: string
  configured: boolean
  source?: string | null
  problems?: string[]
}

/** 思考配置的可选项与降级状态（`routes/settings.rs::ThinkingOptions`，后端下发）。 */
export type ThinkingOptions = {
  levels: string[]
  formats: string[]
  effort_modes: string[]
  /** 思考参数被上游 4xx 拒绝、已自动降级的**上游 model id**。 */
  degraded: string[]
}

export type Settings = {
  skills_dir: string
  llm_models: ModelCfg[]
  llm_active: string
  llm_title_model: string
  llm_polish_model: string
  thinking_level: string
  thinking: ThinkingOptions
  /** 模型周期同步间隔（秒；0 = 关闭；后端已钳到合法值）。 */
  model_sync_interval_secs: number
  /** 用户删掉、不再同步回来的模型引用（`(base_url, model)`）。 */
  model_sync_ignored: ModelRef[]
  /** 各用途（chat / title / polish）的解析结果，由后端算。 */
  model_purposes: ModelPurpose[]
  /** 模型显示名 → 引用它的用途描述（删除/改名前的提示）。 */
  model_references: Record<string, string[]>
  lan_enabled: boolean
  /** 非回环来源是否仍要求访问口令（缺省 true；显式关闭后同网段设备免口令访问）。 */
  lan_auth_enabled: boolean
  lan_urls: string[]
  lan_token: string
  ask_timeout_secs: number
  goal_enabled: boolean
  /** 单个目标 token 预算（默认 30000000；0 或 -1 = 无上限；上限 300000000）。 */
  goal_token_budget: number
  /** 单个目标最大轮次（0 或 -1 = 无上限；上限 10000）。 */
  goal_max_turns: number
  /** 单个目标最大活跃分钟（0 或 -1 = 无上限；上限 10080）。 */
  goal_max_active_minutes: number
  /** 模型可提议目标：alwaysAsk（每次询问）| disabled。 */
  goal_model_proposed: 'alwaysAsk' | 'disabled'
  /** Tavily 多 API 密钥（`settings` 表 `tavily_api_keys`；设置 → 扩展 → Tavily 密钥编辑）。 */
  tavily_api_keys: string[]
}

/** `PUT /api/settings` 的只写字段：`(base_url, model)` 引用（`discovery::ModelRef`）。 */
export type ModelRef = { base_url: string; model: string }

/**
 * 可提交的设置补丁。
 *
 * 只包含 `SettingsPut` 真的接收的键（后端 `deny_unknown_fields`，多传一个字段整份 422）。
 * 只读派生字段（`model_purposes` / `model_references` / `thinking` / `lan_urls` / `lan_token`）不在其中。
 * `model_sync_removed` 不在 `Settings` 里：它是「这次删了哪几条」的动作声明，不是可读状态。
 */
export type SettingsPatch = Partial<{
  skills_dir: string
  llm_models: ModelCfg[]
  llm_active: string
  llm_title_model: string
  llm_polish_model: string
  model_sync_interval_secs: number
  model_sync_ignored: ModelRef[]
  thinking_level: string
  lan_enabled: boolean
  lan_auth_enabled: boolean
  ask_timeout_secs: number
  goal_enabled: boolean
  goal_token_budget: number
  goal_max_turns: number
  goal_max_active_minutes: number
  goal_model_proposed: 'alwaysAsk' | 'disabled'
  tavily_api_keys: string[]
}> & { model_sync_removed?: ModelRef[] }

/** 角色行（`routes/agents.rs::row`）。`tools_declared=false` 才是「不限制」；`team_tools=false` 没有队友工具。 */
export type AgentRow = {
  id: string
  name: string
  description?: string
  when_to_use?: string
  tools?: string[]
  tools_declared?: boolean
  team_tools: boolean
  allowed_mcp_servers?: string[] | null
  selectable?: boolean
  entry?: boolean
  dispatchable?: boolean
  builtin?: boolean
  default?: boolean
  source?: string | null
}

export type AgentsView = {
  root: string
  selected: string
  agents: AgentRow[]
  /** 只有带 `session_id` 请求时才有：本会话角色已锁定（任务已开始过）。 */
  locked?: boolean
  session_selected?: string
}

/**
 * MCP server 的一行（`mcp/calling.rs::status(cwd)`）。
 *
 * 判「在不在线」看 `status === 'connected'`；`tools` 是**工具名数组**，不是数量。
 */
export type McpServerRow = {
  name: string
  transport?: string
  lifecycle?: string
  whenUse?: string
  enabled?: boolean
  source?: string
  configRoot?: string | null
  status?: string
  error?: string | null
  tools?: string[]
}

/** 原生插件的一行（`plugins/calling.rs::status()`）。 */
export type PluginRow = {
  name: string
  url?: string
  vars_keys?: string[]
  enabled?: boolean
  status?: string
  error?: string | null
  tools?: string[]
  has_instructions?: boolean
}

export type McpServersView = {
  config_path: string
  cwd: string
  project_config_path?: string | null
  servers: McpServerRow[]
}

export type PluginsView = { config_path: string; servers: PluginRow[] }

/** `GET /api/hooks` 的顶层读数（`hooks/mod.rs::describe()`）。`warning` 恒在场，正常为 null。 */
export type HooksView = {
  cwd: string
  shell: string
  enabled: boolean
  warning: string | null
  handlers: number
  supported_events: string[]
  events: HookEventRow[]
  sources: HookSourceRow[]
}

/** 每个支持的事件一组（即使没有 handler，后端也会列出事件）。 */
export type HookEventRow = {
  event: string
  handlers: HookMatcherRow[]
}

/** 事件下一个 matcher 组（`matcher` 为 null 表示任意）。 */
export type HookMatcherRow = {
  matcher: string | null
  items: HookItemRow[]
}

/** 一条实际装配的 handler。 */
export type HookItemRow = {
  command: string
  /** 直接执行形态的参数数组（非空时不经 shell；orca 等外部工具生成的配置）。 */
  args?: string[]
  timeout_ms: number
  async: boolean
  onFailure: string
  layer: string
  source: string
}

/** 一个配置来源：坏文件与不支持的项由后端点名（配了没生效）。 */
export type HookSourceRow = {
  path: string
  layer: string
  handlers: number
  disableAllHooks: boolean | null
  errors: string[]
  unsupported: string[]
}

/** `GET /api/health` 的失败明细项：插件只有 `{name,error}`，MCP 多一个 `kind`。 */
export type HealthFailure = {
  name: string
  error: string
  kind?: string
}

/** 最近一次已结束的 LLM 调用（`model/llm/record.rs::LastLlmCall`）。 */
export type HealthLlmCall = {
  at_unix_ms: number
  ok: boolean
  mode: string
  model: string
  attempts: number
  error: string | null
}

/** 常驻后台任务的一行（`platform/resident.rs::ResidentStatus`）。 */
export type HealthResident = {
  name: string
  interval_secs: number
  age_secs: number
  panics: number
  last_panic?: string | null
  failed_rounds: number
  last_failure?: string | null
  stalled: boolean
  last_round_ms: number
}

/** `GET /api/health`（`api/health/mod.rs::snapshot` 的 json! 键；降级时 HTTP 503 仍带完整快照）。 */
export type Health = {
  status: string
  degraded_because: string[]
  version: string
  frontend_build?: string
  uptime_secs: number
  /** Windows 可取 RSS；取不到为 null（不是 0）。 */
  rss_bytes: number | null
  db: {
    ok: boolean
    integrity_ok: boolean | null
    main_bytes: number
    wal_bytes: number
    shm_bytes: number
    total_bytes: number
    wal_dominant: boolean
    main_created_ms: number
    wal_exists: boolean
    last_snapshot_stamp: string | null
    schema_version: number | null
    active_runs: number
  }
  mcp: {
    connected: number
    total: number
    idle: number
    failed: number
    failed_permanent: number
    failed_transient: number
    failed_detail: HealthFailure[]
  }
  plugins: {
    connected: number
    total: number
    idle: number
    failed: number
    failed_detail: HealthFailure[]
  }
  runs: { active_entries: number; queued_total: number | null }
  tasks: { running: number; total: number }
  messages: {
    total: number | null
    superseded: number | null
    bytes: number | null
    images_bytes: number | null
  }
  ask: { pending: number; answered_total: number }
  logging: {
    disk_ok: boolean
    degraded_since_ms: number | null
    failed_writes: number
    reopens: number
    retry_after_secs: number
  }
  llm: { last_call: HealthLlmCall | null; age_secs: number | null }
  residents: {
    total: number
    omitted: number
    list: HealthResident[]
  }
}

/** 待办状态（`engine/todo.rs::STATUSES` 三态；无 cancelled）。 */
export type TodoStatus = 'pending' | 'in_progress' | 'completed'

/** 待办一项（`engine/todo.rs::TodoItem`：`id` / `content` / `status` / `blockedBy?`）。 */
export type TodoItem = {
  id: string
  content: string
  status: TodoStatus
  blockedBy?: string[]
}

/** `todo_write` 的变更集（`engine/todo.rs::execute` 的 `changes`）。 */
export type TodoChanges = { created?: TodoItem[]; completed?: TodoItem[] }

/** `todo_write` 回执 / 持久化载荷（`engine/todo.rs::execute` 的 json 键）。 */
export type TodosPayload = {
  todos?: TodoItem[]
  total?: number
  completed?: number
  planId?: string
  changes?: TodoChanges
  unchanged?: boolean
}

/** `GET /api/sessions/:id/git`（`workspace::git::report` 的三种形状，消费方必须分流处理）。 */
export type GitCounts = {
  changed: number
  staged: number
  unstaged: number
  untracked: number
  conflicted: number
}

export type GitFile = {
  path: string
  x: string
  y: string
  orig?: string | null
  untracked?: boolean
  conflicted?: boolean
}

export type GitView = {
  ok: boolean
  repo?: boolean
  root?: string | null
  branch?: string | null
  detached?: boolean
  oid?: string | null
  upstream?: string | null
  ahead?: number | null
  behind?: number | null
  scope?: string
  scope_known?: boolean
  out_of_scope?: number
  counts?: GitCounts
  files?: GitFile[]
  more?: number
  reason?: string
  error?: string
}
/**
 * 队友名册的一行（`subagent::report::list` 的 `teammates[]`）。
 *
 * **导航键是 `session_id`**，不是 `id`：队友就是一条普通会话，后端不给 `id` 别名。
 */
export type SubagentRow = {
  session_id: string
  name: string
  role?: string
  created_at?: string
  updated_at?: string
  run_id?: string | null
  status?: string | null
  phase?: string | null
  summary?: string | null
  /** 该行这一轮 run 的失败原因（`runs.error`）；非失败或读库失败时为 null。 */
  error?: string | null
}

/**
 * 定时任务（`db/scheduled.rs::ScheduledTask`）。
 *
 * 字段时间**全是 Unix 秒**（`next_run_at` / `last_run_at`），不是 ISO 串；
 * 标题字段叫 `title`、指令字段叫 `prompt`、排期表达式叫 `spec`——没有
 * `instruction` / `cron` / `next_run` 这几个名字（2026-12 曾按旧前端那样猜过一次，
 * 结果整块列表只剩空白行）。`contract` 门禁现在钉着这层对应关系。
 */
export type ScheduleRow = {
  id: string
  title: string
  cwd: string
  prompt: string
  kind: string
  spec: string
  enabled: boolean
  next_run_at: number
  // 最近一次触发新建的会话（每次触发都会新建一条；旧会话不续写）
  session_id?: string
  last_run_at?: number
  last_run_id?: string
  last_error?: string
  last_skip_at?: number
  last_skip_reason?: string
  run_count: number
  created_at: string
  updated_at: string
  last_run_status?: string | null
  last_run_error?: string | null
}

/** 排期预览（`POST /api/schedules/preview` 的返回体）。 */
export type SchedulePreview = {
  valid: boolean
  message?: string
  kind?: string
  spec?: string
  next_runs?: number[]
}

/** 后台任务（`tools/tasks/mod.rs::list_snapshots` 的一行）。时间字段是 Unix 秒。 */
export type TaskRow = {
  id: string
  command: string
  status: string
  exit_code?: number | null
  pid?: number | null
  timeout: number
  created_at: number
  started_at?: number | null
  ended_at?: number | null
  duration_ms: number
  active: boolean
  stdout_bytes: number
  stderr_bytes: number
  stdout_tail: string
  stderr_tail: string
  output_truncated: boolean
  session_id?: string | null
  run_id?: string | null
}

export type TasksView = {
  tasks: TaskRow[]
  stats: { total: number; running: number }
  durable: boolean
  /** 过滤回显：传了 `session_id` 就是该会话，未传为 null（全局）。 */
  session_id?: string | null
}

/** 工具清单的一行（`tool_catalog` + MCP/插件工具；`group` 由服务端给）。 */
export type ToolRow = {
  name: string
  description: string
  group?: string
  dynamic?: boolean
  mcp?: boolean
  plugin?: boolean
}

export type ToolsView = {
  tools: ToolRow[]
  mcp_tools: ToolRow[]
  plugin_tools: ToolRow[]
  dynamic_tools?: string[]
}

/** 规则清单的一行（`rules::collect` 的投影，`layer` 是「全局 / 工作区 / 对话」）。 */
export type RuleRow = {
  name: string
  description: string
  apply: string
  alwaysApply: boolean
  globs: string[]
  layer: string
  source: string
  bytes: number
  preview: string
}

export type RulesView = { cwd: string; rules: RuleRow[] }

/** 待办清单（`GET /api/sessions/:id/todos`）。`todos:null` = 这个会话还没建过清单。 */
export type TodosView = {
  ok: boolean
  todos: TodosPayload | null
  active?: boolean
  run_exists?: boolean
  run_id?: string
  updated_at?: string
}

/** 队友名册（`GET /api/sessions/:id/subagents`）。 */
export type SubagentsView = {
  teammates: SubagentRow[]
  active: number
  limits: { max_active: number; max_teammates: number; max_depth: number }
}

/** 运行期块（SSE 归约后的投影；与后端 `BlockStart/Delta/Done` 的 data 字段同名） */
export type LiveBlock =
  | { kind: 'text'; id: string; text: string; done: boolean }
  | { kind: 'reasoning'; id: string; text: string; done: boolean; elapsedMs?: number; startedAtMs?: number }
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
      /** 块出现时刻（Unix 毫秒，`block_start.data.started_at_ms`）：进行中卡片的实时计时起点。 */
      startedAtMs?: number
      error?: string
    }
  | { kind: 'notice'; id: string; text: string }
