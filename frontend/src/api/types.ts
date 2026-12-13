/**
 * 前端侧的类型定义：**与后端 DTO 逐字段对齐**。
 *
 * 为什么手写而不是从 Rust 生成：本仓没有 schema 导出（ADR-17 明确不为 UI 加聚合端点），
 * 而字段名是契约的一部分——`gates/apiContract.test.mjs` 用解析 Rust 源码的方式把守
 * 「前端用到的路径与方法都在后端路由表里」，字段级的一致性靠本文件顶部逐条注释指回代码。
 *
 * 取向：后端 `skip_serializing_if = "Option::is_none"` 的字段一律可选。
 * 把可选字段写成必填会让「字段缺失」在运行时变成 undefined 参与渲染（显示 "undefined"）。
 */

// ---- 会话（crates/app/src/routes/sessions.rs::list_sessions） ----

type ActiveRunBrief = {
  id: string
  status: string
  phase?: string | null
  /** 这个 run 是否有挂起的提问在等人作答（后端从进程内注册表补齐） */
  pending_ask?: boolean
  /** 挂起提问的第一个问题正文（已截断；没有提问时省略） */
  pending_ask_text?: string
}

export type SessionRow = {
  id: string
  cwd: string
  /** 工作区目录是否仍在（服务器侧 stat 的结果；浏览器无从判断） */
  cwd_exists: boolean
  title: string
  created_at: string
  updated_at: string
  /** 会话级模型（未指定时后端省略该键） */
  model?: string | null
  active_run?: ActiveRunBrief | null
  /** 队列里待执行的条数 */
  queued?: number
  /**
   * 派发者会话 id（`sessions.parent_session_id`）。缺席 = 顶层会话。
   *
   * 后端口径：**子代理会话也在列表里**（否则点开它时 cwd / 存在性读数会退化成
   * 「会话不存在」）。侧栏据此把它们过滤出「顶层项」，缩进/过滤是呈现决定。
   */
  parent_session_id?: string | null
}

/**
 * 一个队友（`GET /api/sessions/:id/subagents` 的一行）。
 *
 * 字段**全部由服务端算**：`status` 取 `runs.status`、`name` 取 `sessions.title`（如
 * `coder-0001`）、`role` 取该会话的角色绑定、`summary` 取最后一条 assistant 正文。
 * 前端不得自己推状态——两份判据会在「界面说在跑、库里已结束」这类分叉上互相矛盾，
 * 而且两边都返回成功。
 */
export type SubagentRow = {
  session_id: string
  name: string
  role: string
  created_at: string
  updated_at: string
  /** 子代理最新一条 run 的 id（还没建出来时为 null） */
  run_id?: string | null
  /** `pending` / `running` / `done` / `error` / `cancelled` / `interrupted`；null = 还没建 run */
  status?: string | null
  /** 运行相位（`thinking` / `tool` / `retrying`），仅运行中有意义 */
  phase?: string | null
  /**
   * 结论正文：**只有终态才给**。还在跑时服务端返回 null——那条「最后一条 assistant
   * 正文」是过程稿，把它当结论展示会让人读到一个半成品。
   */
  summary?: string | null
}

export type SubagentsResponse = {
  teammates: SubagentRow[]
  /** 正在跑（pending/running）的条数（服务端算，不是前端 filter 的长度） */
  active: number
  limits: { max_active: number; max_teammates: number; max_depth: number }
}

// ---- 会话目标（`/goal`） ----

/**
 * 目标状态（后端 `db::GOAL_STATUS_*`）。
 *
 * `budget_limited` / `usage_limited` 是**停下**而不是失败：预算或上游额度用完，
 * 用户提高预算/恢复后才继续。`complete` 是终态。
 */
export type GoalStatus =
  | 'active'
  | 'paused'
  | 'blocked'
  | 'usage_limited'
  | 'budget_limited'
  | 'complete'

/** 会话当前目标（`GET /api/sessions/:id/goal` 的 `goal` 字段）。 */
export type Goal = {
  session_id: string
  goal_id: string
  objective: string
  status: GoalStatus
  /** 未设预算时是 `null`（不是 0：0 的含义是「已用光」）。 */
  token_budget: number | null
  tokens_used: number
  time_used_seconds: number
  /** 硬轮次上限（Qoder `maxTurns`；`-1` = 不限）。本仓新建目标时取设置项 `goal_max_turns`。 */
  max_turns: number
  /** 已用轮次（Stop 判定每拒绝一次收尾记一轮）。 */
  turns_used: number
  /** 墙钟累计秒数（累加进 `time_used_seconds`，单独留一份便于对照）。 */
  run_seconds: number
  /** credits 预算 / 已用（Qoder 口径；本仓没有 credits 来源，通常为 `null` / `0`）。 */
  credits_budget: number | null
  credits_used: number
  created_at: string
  updated_at: string
}

export type GoalResponse = { goal: Goal | null }

/**
 * `POST /api/sessions/:id/goal`：Set 成功开跑时 `run` 非空（HTTP 202）。
 *
 * `notice` 是 Qoder 斜杠命令的原文回执（`Goal set: …` / `No active goal to pause.` …），
 * `replay` = Qoder `pFs`：只有 `clear` / `pause` 走它（提示已在服务端落进会话，响应体里的
 * `notice` 是同一句，供即时提示）。
 */
export type GoalCommandResponse = {
  goal: Goal | null
  run: RunRow | null
  notice: string | null
  replay: boolean
}

// ---- 右栏读数：工作区 git 状态 / 当前待办清单 ----
//
// 两个端点都按**会话**定位（`GET /api/sessions/:id/git` / `/todos`），因为工作区路径
// 是服务器的路径、浏览器无从 stat（与 `SessionRow.cwd_exists` 同一条理由）。

/**
 * 一条 git 改动（`git.rs::Entry` 的序列化形态）。
 *
 * `x` / `y` 是 porcelain v2 的两列状态字符（`.` = 无变化）：`x` 是暂存区、
 * `y` 是工作区。用两个字符而不是一句布尔，是因为「已暂存 + 又改了」这种
 * 双重状态真实存在，压成一个标记就再也还原不出来。
 */
export type GitChange = {
  path: string
  x: string
  y: string
  /** 重命名/复制的原路径（只有 `2` 行有） */
  orig?: string | null
  untracked: boolean
  conflicted: boolean
}

/**
 * 工作区 git 读数（`crates/app/src/git/mod.rs` 的 `report` 载荷）。
 *
 * **两种形态必须分开处理**（这是本端点的核心契约）：
 * - `ok:true, repo:false`：这个目录**不是** git 仓库 —— **事实**，界面照实说；
 * - `ok:true, repo:true, …`：正常读数。
 *
 * ⚠️ 后端还有第三种形态 `{ok:false, error}`（git 不在 / 超时 / 输出过大 / 目录不存在），
 * 但它**不会以数据形式到达消费方**：`api.request` 把「2xx + `{ok:false,error}`」统一
 * 归一成业务失败并**抛出** `ApiError`（client.ts 的「错误只归一化一次」）。
 * 所以这里不把它放进联合类型——放进来会让类型系统以为存在一条组件必须处理、
 * 而运行时永远走不到的分支（第一版就是这么写的，`tsc` 与运行时各错一半）。
 * 消费方用 `describeError(error)` 展示那条原因即可。
 *
 * 把「读不到」混成「没有改动」是本仓明令禁止的形态（读不到 ≠ 0）。
 */
export type GitReport =
  | { ok: true; repo: false; root: null; reason: string }
  | {
      ok: true
      repo: true
      root: string | null
      branch: string | null
      detached: boolean
      oid: string | null
      upstream: string | null
      /** 没设上游时是 `null`，**不是 0**（0 会被读成「与远端齐平」） */
      ahead: number | null
      behind: number | null
      /**
       * 裁剪范围：工作区相对仓库根的前缀（`""` = 工作区就是仓库根，读数覆盖整个仓库）。
       *
       * **它是这条读数的语义边界**：非空时「3 个改动」只统计这个子目录，
       * 仓库其它部分的改动不计入。不把它显示出来，用户会以为整个仓库只有 3 个改动
       * （2026-11 实测缺陷：工作区是大仓库的子目录，右栏报出 2301 个未暂存改动）。
       */
      scope: string
      /**
       * 仓库里**不属于本工作区**的改动条数。
       *
       * 它是「我藏起来了多少」的如实读数——藏而不说等于让用户以为仓库是干净的。
       */
      out_of_scope: number
      counts: {
        changed: number
        staged: number
        unstaged: number
        untracked: number
        conflicted: number
      }
      files: GitChange[]
      /** 被列表上限截掉的条数（`>0` 时必须显示出来，别让它静默消失） */
      more: number
    }

/** `repo:true` 的那一支（`GitDetail` 的入参类型；由组件内的收窄谓词得到）。 */
export type GitRepoReport = Extract<GitReport, { repo: true }>

/** 一条待办（`todo::execute` 的输出项）。 */
export type TodoItem = {
  id: string
  content: string
  /** `pending` / `in_progress` / `completed` / `cancelled` */
  status: string
}

/**
 * 会话当前待办清单（`GET /api/sessions/:id/todos`）。
 *
 * `todos:null` = 这个会话还没建过清单（**事实**，不是故障）。
 * `active` = 写这份清单的那次任务还在跑；`false` 时界面必须说「上次任务的清单」，
 * 否则用户会以为当前任务正按它推进。
 */
export type SessionTodosResponse = {
  ok: boolean
  todos: null | {
    ok?: boolean
    total: number
    completed: number
    cancelled: number
    todos: TodoItem[]
  }
  /** 写下这份清单的 run id */
  run_id?: string
  updated_at?: string
  active?: boolean
  /** 那次 run 的行还在不在（被回收后为 false：来源不可查，不是「正在跑」） */
  run_exists?: boolean
}

// ---- 定时任务（`db::ScheduledTask` 的序列化形状） ----

/** 排期种类：5 字段 cron 表达式，或固定间隔（`spec` 是秒数）。 */
export type ScheduleKind = 'cron' | 'interval'

/**
 * 一条定时任务（`GET /api/schedules` 的 `tasks[]`）。
 *
 * 三条来自服务端的约定，界面不要自己推翻：
 * - `next_run_at` / `last_run_at` / `last_skip_at` 是**整数纪元秒**（不是 ISO 字符串，
 *   也不是本地时间文本）：显示时自己格式化成当地时间，别把毫秒乘错；
 * - `last_run_status` / `last_run_error` 是 `runs` 表的**投影**（后端现取），
 *   不是这个任务自己的字段——所以「最近一次跑成没成」永远与任务历史一致；
 * - `session_id` 是服务端为它开的那条会话（首触发时创建）。它可能因为用户删了会话
 *   而暂时为空，下一次触发会自动重建，界面不需要猜。
 */
export type ScheduledTask = {
  id: string
  title: string
  /** 任务的工作目录（会话 cwd） */
  cwd: string
  /** 每次到点提交的任务指令 */
  prompt: string
  kind: ScheduleKind
  /** cron 表达式（`kind==='cron'`）或间隔秒数字符串（`kind==='interval'`） */
  spec: string
  enabled: boolean
  next_run_at: number
  session_id?: string
  last_run_at?: number
  last_run_id?: string
  /** 最近一次**触发**失败的原因（建会话/建 run 失败、排期无法解析） */
  last_error?: string
  last_skip_at?: number
  last_skip_reason?: string
  run_count: number
  created_at: string
  updated_at: string
  last_run_status?: string
  last_run_error?: string
}

/** `GET /api/schedules`：全部任务 + 服务端给的条数上限（界面不硬编码）。 */
export type SchedulesResponse = {
  tasks: ScheduledTask[]
  limit: number
}

/** 新建/更新时提交的字段（服务端 `deny_unknown_fields`：多带字段会 422）。 */
export type ScheduleDraft = {
  title: string
  cwd: string
  prompt: string
  kind: ScheduleKind
  spec: string
  enabled: boolean
}

/** `POST /api/schedules/:id/run` 的回执（202）。 */
export type ScheduleRunResponse = {
  ok: boolean
  run_id: string
  session_id: string
}

/**
 * `POST /api/schedules/preview` 的回执：**只算不存**。
 *
 * `valid:false` 是**正常结果**（用户正在打字），不是请求失败——所以它用 `message`
 * 而不是 `error` 字段：`api/client.ts` 会把带 `error` 的非 GET 响应当成业务失败抛出，
 * 那会让「正在输入」变成一片红横幅。
 *
 * `next_runs` 是**服务端**算的下三次时刻（纪元秒），界面只负责格式化：
 * 同一份 cron 判断绝不在这里重算一遍。
 */
export type SchedulePreviewResponse = {
  valid: boolean
  message?: string
  kind?: ScheduleKind
  spec?: string
  next_runs?: number[]
}

// ---- 消息（db::Message 的序列化形状） ----

/**
 * 消息角色。后端 `messages.role` 实际会写入 `summary`（压缩检查点），
 * 早先这里漏了它，`cut.ts` 于是只能把它当「其它角色」丢掉——压缩后对话流里
 * 什么都不出现（实测缺陷）。类型补齐后那条分支才写得出来。
 */
type MessageRole = 'user' | 'assistant' | 'tool' | 'system' | 'summary'

export type ChatMessage = {
  id: number
  session_id: string
  role: MessageRole
  content?: string | null
  /** assistant 消息的 tool_calls 原始 JSON 字符串 */
  tool_calls?: string | null
  tool_call_id?: string | null
  tool_name?: string | null
  /** 工具参数的 JSON 字符串（不是对象） */
  tool_args?: string | null
  /** 工具结果**字符串**（ADR-22：不解析成对象） */
  tool_result?: string | null
  /**
   * 这一行的**呈现意图**（服务端权威，`agent::message_view` 读时投影）。
   *
   * 是**声明**，不是建议：客户端拿到就直接照做，不得再从内容反推工具名
   * （归一化只能有一份实现，而依据全在服务端）。
   *
   * 整段缺失 = 这一行没有任何特殊呈现，走普通渲染。
   */
  render?: RenderIntent | null
  kind?: string | null
  /** user 消息附带的图片 JSON（`[{mime,data}]` 字符串） */
  images?: string | null
  /**
   * assistant 消息的**思考过程原文**（后端 `reasoning_content` 落库的那一列）。
   *
   * 为什么单独一列而不是并在 `content` 里：思考与正文在界面上是两个块
   * （思考是默认折叠的 `<details>`），拼在一起就再也拆不开。
   * `null/undefined` = 本轮模型没吐思考。
   */
  reasoning?: string | null
  prompt_tokens?: number | null
  completion_tokens?: number | null
  total_tokens?: number | null
  cache_read_tokens?: number | null
  cache_write_tokens?: number | null
  superseded_by?: number | null
  compacted_at?: string | null
  created_at: string
  /** 仅 `pending_inputs` 里有：已提交、尚未落成消息 */
  pending?: boolean
}

export type MessagesResponse = {
  messages: ChatMessage[]
  pending_inputs: ChatMessage[]
}

/**
 * 一行的**呈现意图**（后端 `agent::message_view::RenderIntent` 的镜像）。
 *
 * 2026-11：过程折叠（`folded`）与结论回声（`echo`）随后端判据一起删除——正文一律
 * 原样显示。旧数据里可能还带着这两个键，前端**不读**它们。
 *
 * 键缺席 = 该意图不成立（后端只下发有值的键）。
 */
export type RenderIntent = {
  /** 工具行的展示器键（已归一化：`read_file` / `mcp__server__tool`）。 */
  view?: string
}

/** 会话 token 汇总（`routes/sessions.rs::session_tokens`）。 */
export type SessionTokens = {
  prompt_tokens: number
  completion_tokens: number
  /** 实收输入（已扣掉缓存命中与缓存写） */
  prompt_tokens_billed: number
  cache_read_tokens: number
  cache_write_tokens: number
  /** 最后一轮的输入 token（≈ 当前上下文占用；旧会话可能为 0） */
  current_prompt_tokens: number
  /**
   * 当前生效模型的上下文窗口（tokens）。
   *
   * **0 = 未知 / 不限制**（与后端全部 `context_window > 0` 的判据同口径）。
   * 为 0 时前端**不渲染占用率** —— 显示 `0/0` 或假的 100% 比不显示更误导。
   * 它按**会话**解析（会话可单独指定模型，不同模型窗口实测差 5 倍）。
   */
  context_window: number
  /**
   * 缓存命中率，**千分比整数**（875 = 87.5%）——不是百分比，别直接加 %。
   */
  cache_hit_permille: number
  /** 与前五个字段同值的明细对象（底栏按它取值） */
  main: TokenBreakdown
}

type TokenBreakdown = {
  prompt_tokens: number
  completion_tokens: number
  prompt_tokens_billed: number
  cache_read_tokens: number
  cache_write_tokens: number
}

/**
 * `ask_user_question` 的一个问题（后端 `ask::AskQuestion`）。
 *
 * ⚠️ 参数里的键是 **camelCase `multiSelect`**，不是结构体字段名 `multi_select`：
 * 后端那个类型没有 `Deserialize`，参数是手工解析的，读的就是 `item.get("multiSelect")`，
 * 工具 JSON Schema 里声明的也是 `multiSelect`。按结构体字段名写会让真实数据
 * 全部解析失败、卡片退化成裸工具行（本轮实测踩过）。
 */
export type AskQuestion = {
  question: string
  header: string
  options: AskOption[]
  multiSelect: boolean
}

type AskOption = {
  label: string
  description: string
  /** 选中该选项时展示的 Markdown（仅单选问题有效） */
  preview: string
}

/** 卡片内的作答草稿（纯前端状态，不发给后端）。 */
export type AskDraft = {
  answers: { selected: string[]; custom: string }[]
  note: string
}

/**
 * 提交给 `POST /api/runs/:id/answer` 的载荷（后端 `ask::Submission`）。
 *
 * 注意后端上下两层都叫 `AnswerReq`，但形状不同：
 * 外层 `routes::runs::AnswerReq` = `{ call_id, cancelled, note, answers }`，
 * 内层 `ask::AnswerReq` = `{ question_index, selected, custom }`。
 */
export type AskSubmission = {
  cancelled: boolean
  note: string
  answers: { question_index: number; selected: string[]; custom: string }[]
}

// ---- 运行（db::Run 的序列化形状 + 路由视图） ----

export type RunRow = {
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

export type RunStatus = {
  id: string
  status: string
  phase?: string | null
  /** 事件游标：SSE 断线重连要带它（I4） */
  seq: number
  terminal: boolean
  error?: string | null
}

// ---- 健康（routes/health.rs + ADR-19） ----

export type Health = {
  /**
   * 进程可用性，不是「一切是否完美」。`degraded` 只由「这个进程能不能对外服务 /
   * 该不该重启它」的判据触发（DB 探针失败 / 完整性失败 / 常驻任务停摆）；
   * 外部能力（MCP / 插件）连不上**不**降级，它们的失败看下面的 `mcp` / `plugins` 读数。
   */
  status: 'ok' | 'degraded' | string
  /** 触发 `status: degraded` 的判据码（`ok` 时恒为空数组） */
  degraded_because: string[]
  /** 构建标识：与前端 `__BUILD__` 比对（ADR-19） */
  frontend_build?: string
  /** 服务端版本（`Cargo.toml` 的 `version`）。旧后端不提供时为 `undefined` */
  version?: string
  uptime_secs: number
  rss_bytes?: number | null
  db?: { ok: boolean; integrity_ok: boolean | null; total_bytes: number }
  runs?: { active_entries: number; queued_total: number }
  /**
   * 消息规模读数。
   *
   * 四个字段都是 **`Option<i64>`**（`health/mod.rs:221-228`：DB 读失败时是 `null`，
   * 不是 0）。写成非空 `number` 会让 `Runtime` 直接插值渲染出「null 条」、
   * 让 `Panels` 的 `bytes / 1024` 把 `null` 算成 `0 KB` —— 后者正是本仓明令禁止的
   * 「把读不到显示成 0」。消费处必须自己做 `?? '—'`。
   */
  messages?: {
    total: number | null
    superseded: number | null
    bytes: number | null
    images_bytes: number | null
  }
  snapshots?: { count: number | null; bytes: number | null }
  tasks?: { running: number; total: number }
  mcp?: { total: number; connected: number; failed: number; idle: number }
  plugins?: { total: number; connected: number; failed: number; idle: number }
  /**
   * 日志落盘状态。
   *
   * `disk_ok: false` = 当前没有可写的日志文件（目录建不出来 / 文件被别的程序独占 /
   * 目录只读 / 写失败后正在退避重试），此时日志只走 stdout，`<数据目录>/logs/coder.log`
   * 不再增长——看门狗拉起的进程 stdout 无处可去，这段时间的日志会全丢。
   *
   * **不参与 `status`**：日志是辅助设施，落不了盘不代表进程不能服务，重启也修不好
   * 一个被占用的文件。所以要判断「日志到底还在不在写」只能看这条读数。
   */
  logging?: {
    disk_ok: boolean
    /** 降级起点（毫秒时间戳）；从未降级时为 `null` */
    degraded_since_ms: number | null
    /** 累计失败写入次数（每条丢掉的日志都会计数） */
    failed_writes: number
    /** 累计成功重新拿到文件句柄的次数（含降级恢复与跨天轮转） */
    reopens: number
    /** 降级时每次重试开文件的间隔 */
    retry_after_secs: number
  }
  /**
   * 常驻后台任务的存活读数（周期维护 / MCP 热重载 / 插件热重载 / 局域网监听 / 模型周期同步）。
   *
   * 为什么前端必须读它：后端已经把它算进 `degraded_because`（`resident_stalled`），
   * 但只给一个判据码回答不了「**哪个**任务停摆了、panic 了几次」。缺这一段时，
   * 「服务活着但后台已经不干活」在界面上只剩一行 `resident_stalled`。
   *
   * `omitted > 0` 表示列表被截断——必须说出来，读数面板上「少一行」最容易骗人。
   */
  residents?: {
    total: number
    omitted: number
    list: {
      name: string
      interval_secs: number
      age_secs: number
      panics: number
      last_panic?: string
      stalled: boolean
      /**
       * 最近一次**成功**轮次花了多少毫秒（旧后端没有这个字段）。
       *
       * 为什么前端必须读它：`stalled` 只说「最近没有成功完成」，而
       * `boot` 的验收条件是「单轮最坏耗时 < `interval × 3`」——没这个读数就只能告诉你「停了」，
       * 告诉不了你「它是不是一直很慢」。缺字段时显示 `—`，**不得**显示 0。
       */
      last_round_ms?: number
      /**
       * 「本轮跑了但没干成」的累计次数（旧后端没有这个字段）。
       *
       * 与 `panics` 分两回事：panic 是循环被打断（本仓缺陷，重启可能就好），
       * 失败是循环跑了、外部条件没允许它成事（端口被占用、这一轮库空间回收不完整）。
       * 失败轮**不**算停摆，所以它不会进 `degraded_because`——要发现「一直在失败」，
       * 只能看这个计数与 `last_failure`。
       */
      failed_rounds?: number
      /** 最近一次失败轮次的原因（旧后端没有这个字段） */
      last_failure?: string
    }[]
  }
  [key: string]: unknown
}

// ---- 工具（GET /api/tools） ----

/**
 * 一条工具（`routes/catalog.rs::list_tools`）。
 *
 * `group` 只在内置条目上必现（MCP / 插件条目是 `{name, description, mcp|plugin: true}`），
 * 所以声明为可选——写必填会让 `group_of` 的兜底分支在类型层被掩盖。
 *
 * `dynamic` 只在内置清单里的**动态注册**工具上出现（`obj.insert("dynamic", true)`）。
 */
type ToolMetaRow = {
  name: string
  group?: string
  description?: string
  /** MCP 来源标记（只有 mcp_tools 的条目有） */
  mcp?: boolean
  /** 插件来源标记（只有 plugin_tools 的条目有） */
  plugin?: boolean
  /** 动态注册（只有内置清单里的那几条有） */
  dynamic?: boolean
}

/**
 * `GET /api/tools` 的响应。
 *
 * 三处**必须**按后端真实形状声明（2026-11 逐字段核对，旧声明三处全错）：
 * - `builtin` 是**布尔**（`"builtin": true`），不是 `string[]`；
 * - `dynamic_tools` 是**工具名字符串数组**（`state.tools.dynamic_tool_names()`），
 *   不是对象数组；
 * - 真正的内置清单在 `tools` 里（而且是 `{name, group, description, …}` 的对象）。
 *
 * 旧声明让「内置 N 项」读成 `undefined`（`builtin?.length`）而回落成 `tools.length`——
 * 数字碰巧对得上，所以没人发现类型是错的。这类「碰巧对」最危险：换一天布局就会
 * 显示成 `undefined 项`。
 */
export type ToolsResponse = {
  tools: ToolMetaRow[]
  /** 恒 true（保留字段：这一族端点只列内置 + 扩展，来源由各数组区分） */
  builtin?: boolean
  mcp_tools?: ToolMetaRow[]
  plugin_tools?: ToolMetaRow[]
  /** 动态注册的工具名（字符串，不是对象） */
  dynamic_tools?: string[]
}

// ---- 设置（GET /api/settings，字段见 routes/settings.rs） ----

/**
 * 上游读数快照（`ModelCfg::synced`，`settings/discovery::SyncedMeta` 的投影）。
 *
 * 字段只包含上游 `/models` 真的会给、且会变的那几个；思考相关参数不在里面
 * （那是用户对本网关的适配决定，上游从不给出可信答案）。
 */
export type ModelSyncedMeta = {
  /** 上游给的展示名（本地名可被改，两者独立）。 */
  name?: string
  context_window?: number
  max_tokens?: number
  vision?: boolean
}

/** 一条「某个端点上的某个上游模型」的引用（忽略清单元素）。 */
export type ModelRef = {
  base_url: string
  model: string
}

export type LlmModel = {
  name: string
  base_url: string
  api_key: string
  model: string
  context_window?: number
  max_tokens?: number
  vision?: boolean
  thinking_level?: string
  thinking_map?: string
  thinking_format?: string
  effort_mode?: string
  /**
   * 来源标记：缺省 = 手工添加；`local_gateway` = 由「发现本机模型」自动导入。
   *
   * 界面按它分组/打徽标。**不要用 base_url 推断**：用户完全可能手填同一个网关，
   * 而「这条删了以后还会不会被自动加回来」是写入方才知道的事实。
   */
  source?: string
  /**
   * 轮次预算档位表（可选）。配了它，模型在每次回答后会看到
   * `You have N turns left to complete the task.`；不配 = 不发提醒。
   * 与 `/goal` 的轮次上限无关（Qoder 的 turn budget 取 run 级上限，Coder 没有）。
   */
  turn_budget_limits?: number[]
  /**
   * 上游上一次报告的读数快照（服务端写的事实，**不在表单里**）。
   *
   * 它不参与任何执行路径：生效的永远是上面那几个字段（用户手填的值）。
   * 两者放在一起只为一件事——把「上游报 1,000,000 / 你填 400,000」摆到界面上，
   * 并在上游变了的时候给你一个「按上游」的按钮。
   *
   * 缺席 = 这条从未被同步过（手工添加）。
   */
  synced?: ModelSyncedMeta
}

export type ModelPurpose = {
  kind: string
  bound: string
  effective: string
  configured: boolean
  source?: string | null
  /**
   * 该用途链条上被跳过的绑定（已删 / 已停用）。
   *
   * 后端 `PurposeView.problems`（`skip_serializing_if = "Vec::is_empty"`）：空数组时
   * 这个键**根本不在响应里**，所以声明为可选且读处必须 `?? []`。
   *
   * 为什么要展示它：执行期会**静默跳过**失效绑定并回落上一层——任务照跑，
   * 界面上完全看不出「你为这个用途配的模型一个字段都没用上」。
   */
  problems?: string[]
}

export type Settings = {
  skills_dir: string
  llm_models: LlmModel[]
  llm_active: string
  /**
   * 会话标题生成专用的模型名（空 = 跟随默认模型）。
   *
   * 后端字段名就是 `llm_title_model`（`routes/settings.rs::SettingsDto`），与
   * `llm_active` 并列：标题生成是辅助调用，可以单独指一个更便宜的模型。
   */
  llm_title_model?: string
  /**
   * 「优化指令」（输入区那个按钮）专用的模型名（空 = 跟随默认模型）。
   *
   * 后端字段名就是 `llm_polish_model`（`routes/settings.rs::SettingsDto`）：改写是一次
   * 短输出辅助调用，不该被迫跑在主对话那个最大最慢的模型上。
   */
  llm_polish_model?: string
  model_purposes: ModelPurpose[]
  model_references: Record<string, string[]>
  /**
   * 模型周期同步间隔（秒；`0` = 关闭）。
   *
   * 后端已钳到 `0 | 300..=86400`，这里拿到的就是**生效值**——不在前端再钳一次：
   * 两份判据必然漂移（「界面显示 5 秒、实际跑 5 分钟」就是这么来的）。
   */
  model_sync_interval_secs: number
  /**
   * 用户在设置页删掉、不再同步回来的模型引用。
   *
   * 写入方是**服务端**（`PUT /api/settings` 推导出来自己落库）；前端只用它回答
   * 「已忽略 N 个」并提供「全部恢复」。清单的增删不由前端上报（见 `model_sync_removed`）。
   */
  model_sync_ignored: ModelRef[]
  /**
   * 全局默认思考等级（`settings::THINKING_LEVEL_KEY`；空串 = 未指定 = 不发送任何思考参数）。
   *
   * 与模型条目里同名的 `thinking_level` 的区别只在**层级**：模型级非空时它胜出，
   * 否则用这一条。生效链唯一实现是后端 `settings::thinking_plan_for`。
   */
  thinking_level?: string
  thinking: {
    levels: string[]
    formats: string[]
    effort_modes: string[]
    degraded: string[]
  }
  lan_enabled: boolean
  lan_urls: string[]
  lan_token: string
  ask_timeout_secs: number
  /** `/goal` 持久目标总开关（生效值）。关闭时目标工具不下发、续跑停止。 */
  goal_enabled?: boolean
  /** 单个目标的 token 预算上限（`0` = 不设上限）。 */
  goal_max_token_budget?: number
  /** 新建目标的默认轮次上限（Qoder `chatSession.goalMaxTurns`；取值 `5/10/15/20/50/100/-1`，`-1` = 不限）。 */
  goal_max_turns?: number
  /**
   * 本次**被用户删掉**的条目（**只写字段**：`GET /api/settings` **不返回它**）。
   *
   * 为什么需要它（与 `model_sync_ignored` 的分工）：`llm_models` 的差集分不清
   * 「删了这条」与「改了这条的名字」——两者在新列表里一模一样，而后果完全不同：
   * 前者要记忽略（否则下一轮同步把它加回来），后者绝不能记（否则改完名，旧 id 的条目
   * 永远同步不回来）。**这个终态是怎么来的**只有做动作的那一侧知道，所以删除行时前端说一句。
   *
   * 不传时后端退回差集推断（兼容旧前端与直连 API）。
   */
  model_sync_removed?: ModelRef[]
}

/** PUT /api/settings 只接受这些字段（其余字段会被 422 拒收，见 `SettingsPut` 的 `deny_unknown_fields`）。
 *
 * `model_sync_removed` 是**只写字段**（`GET` 不返回它）——它是一条命令（「这次删的是这几条」）
 * 而不是一条读数；它必须出现在 `Settings` 上只是因为 `Pick` 只接受 `keyof Settings`。
 * 不写进字段列表的**行间注释**：`frontend/gates/settingsContract.test.mjs` 的解析器
 * （乐观的 `[^>]+` + 逐行取字段）读不到带注释行里那个 `| '…'`，于是它会把
 * 「后端能写、前端发不出」报成真实缺陷——而实现其实是对的。契约清单只许一处，注释搬到头部。
 */
export type SettingsPatch = Partial<
  Pick<
    Settings,
    | 'skills_dir'
    | 'llm_models'
    | 'llm_active'
    | 'llm_title_model'
    | 'llm_polish_model'
    | 'thinking_level'
    | 'lan_enabled'
    | 'ask_timeout_secs'
    | 'goal_enabled'
    | 'goal_max_token_budget'
    | 'goal_max_turns'
    | 'model_sync_interval_secs'
    | 'model_sync_removed'
    | 'model_sync_ignored'
  >
>

/**
 * 本地网关模型发现结果（`POST /api/models/discover-local`）。
 *
 * `usable` 是「有真实元数据的条目数」，`total` 是上游返回的全部条目数——
 * 两者不等是常态（占位行没有上下文/输出，无法调用）。`skipped` 给出每条被跳过的原因，
 * 界面据此解释「为什么少了这些」而不是让用户以为发现失败。
 */
export type LocalDiscoveryResponse = {
  ok: boolean
  /** 实际请求的 models 端点（回显，便于确认打到了哪个地址）。 */
  endpoint: string
  total: number
  usable: number
  /** 本次实际新增的条数（已存在的按 `(base_url, model)` 判重跳过）。 */
  added: number
  /** 已有条目的**上游基线被刷新**的条数（上游读数变了；生效字段一个没动）。 */
  refreshed?: number
  /** 因在「已忽略」清单里而被跳过的条数（用户删过它）。 */
  ignored?: number
  skipped: { id: string; reason: string }[]
  /** 发现到的模型配置（已含 base_url / api_key）。 */
  models: LlmModel[]
  /** 发现后的默认模型名（空 = 未设置）。 */
  active: string
}

// ---- 后台任务（GET /api/tasks） ----

/**
 * 后台任务快照（`tools/tasks/mod.rs::list` 的序列化形状，逐字段对齐）。
 *
 * 2026-11 实测缺陷：旧类型把四个字段名写错了（`elapsed_ms`←`duration_ms`、
 * `log_bytes`←`stdout_bytes`、`finished_at`←`ended_at`、`cwd`←后端从不发）。
 * 后果是设置页「运行」分区里**耗时与输出体积永远是空的**——而那两个读数正是
 * 用户判断「它是在干活还是卡住了」的唯一依据。没有任何报错，TypeScript 也拦不住
 * （类型是手写的）。
 */
export type BackgroundTask = {
  id: string
  status: string
  command?: string
  /** 进程 id（运行中才有） */
  pid?: number | null
  /** 超时上限（秒） */
  timeout?: number
  /** 创建时刻（毫秒时间戳） */
  created_at?: number
  /** 真正开始执行的时刻（毫秒时间戳；排队中为 null） */
  started_at?: number | null
  /** 结束时刻（毫秒时间戳；运行中为 null） */
  ended_at?: number | null
  /** 已运行时长（毫秒）。运行中取「现在 − 开始」，结束后取固定值。 */
  duration_ms?: number
  active?: boolean
  exit_code?: number | null
  stdout_bytes?: number
  stderr_bytes?: number
  /** 尾部若干行（展开用） */
  stdout_tail?: string
  /**
   * stderr 的尾巴。**与 `stdout_tail` 同等重要**：最常见的一类失败是
   * 「stdout 为空、错误全在 stderr」（`cargo build 2>&1 >/dev/null`、git 报错、
   * PowerShell Write-Error）。后端 `TaskManager::list_snapshots` 两条流都给。
   */
  stderr_tail?: string
  /** stdout **或** stderr 任一被截断（面板据此标注「已截断」） */
  output_truncated?: boolean
  session_id?: string | null
  run_id?: string | null
}

export type TasksResponse = {
  tasks: BackgroundTask[]
  stats: { total: number; running: number }
  /** 恒 false：任务注册表是纯内存的，进程重启即丢 */
  durable: boolean
}

// ---- 任务历史（GET /api/runs） ----

export type RunListRow = RunRow

export type RunsResponse = {
  runs: RunListRow[]
  limit: number
  stats: { active: number; queued: number | null; active_entries: number }
}

// ---- SSE 事件（crates/app/src/event.rs，tag="type"） ----

export type ChatEvent =
  | {
      type: 'block_start'
      block_id: string
      block_type: string
      parent_id?: string | null
      status: string
      data: Record<string, unknown>
    }
  | { type: 'block_delta'; block_id: string; data: Record<string, unknown> }
  | {
      type: 'block_done'
      block_id: string
      block_type: string
      status: string
      data: Record<string, unknown>
      error?: string | null
    }
  /**
   * 这些块的内容**已经落成消息行**（`messages.id = message_id`）。
   *
   * 「哪个 live 块对应哪一行」**只由这条事件声明**：前端曾用「历史里有一条内容完全相同的行」
   * 去猜，而 DB 与 live 的内容来源不同（截断续写拼接、`finish_task` 存 headline、
   * 压缩取代让行消失），猜错的症状就是「插入的气泡跑到更早的内容之前」。
   */
  | { type: 'block_persisted'; message_id: number; block_ids: string[] }
  /**
   * 订阅起点快照：`since=0` 重放**之前**先到的「已经落库的块」聚合表
   * （`block_id → messages.id`）。
   *
   * 它与后续逐条到达的 `block_persisted` 同源，但到达顺序不同：重放按日志顺序先发
   * `block_start`、后发声明，客户端逐帧渲染会把早已落库的历史工具块先画成「运行中」，
   * 声明到达后再摘掉——正是「一大堆等待的命令瞬间出现又瞬间消失」。本快照让这些块
   * 从第一帧起就被判为历史（见 `live/reduce.ts` 的 `persistedAtSubscribe`）。
   */
  | { type: 'blocks_persisted'; blocks: Record<string, number> }
  | { type: 'compacted'; dropped_count: number; tokens_before: number; tokens_after: number; summary_id?: number | null }
  | { type: 'cancelled' }
  | { type: 'session_title'; session_id: string }
  | {
      type: 'retry'
      scope: string
      attempt: number
      max_attempts: number
      delay_ms: number
      next_at: string
      kind: string
      message: string
    }
  | { type: 'error'; message: string }
  | { type: 'context_injected'; session_id: string; message_id?: number | null }
  | {
      type: 'input_inserted'
      message_id: number
      input_id: number
      content: string
      images?: string
      kind: string
    }
  | { type: 'done'; text: string }
  /**
   * 会话目标状态变化（创建 / 改状态 / 记账 / 清除）。
   *
   * `goal` 与 `GET /api/sessions/:id/goal` 同形；`null` = 目标被清除。
   * 前端据此即时刷新目标条，不靠轮询等 5 秒。
   */
  | { type: 'goal_updated'; goal: Goal | null }
  /**
   * 一条用户可见的状态提示（后端 `ChatEvent::Notice`）：`/goal clear|pause` 的 Qoder `pFs`
   * 重播，或点停止时的 `Goal paused: … Use /goal resume to continue.`。
   */
  | { type: 'notice'; text: string }
  | {
      type: 'usage'
      prompt_tokens: number
      completion_tokens: number
      prompt_tokens_billed: number
      cache_read_tokens: number
      cache_write_tokens: number
      current_prompt_tokens: number
      reasoning_tokens?: number
    }

/** 服务端在终态之后合成的收尾事件（`routes/runs.rs::terminal_event_payload`）。 */
export type TerminalEvent = {
  type?: 'done' | 'cancelled' | 'error' | string
  status?: string
  message?: string
  text?: string
  error?: string
  /**
   * 服务端声明的「收到它就不该再重连」（`event.rs::stream_error_payload` /
   * `terminal_payload` 都写 `terminal:true`）。`isTerminalEvent` 必须认它，
   * 否则自终止错误帧会被当成可重连断线。
   */
  terminal?: boolean
  /**
   * 服务端声明的「这是本机瞬时故障，可以重连」（`event.rs::stream_retryable_error_payload`）。
   *
   * 出现在 DB 读失败这类「这条流读不到 run」的情形：run 本身可能仍在跑。
   * `reduce` 必须保持 `status` 不变（不触发终态收尾/清 live），由 SSE 的 `onEnd`
   * 走既有退避重连；`/status` 确认真正终态时才收尾。
   */
  retryable?: boolean
}

/**
 * 文件预览（`GET /api/file`）。
 *
 * 只带目标行附近的一个窗口：`lines` 的 `n` 是**原文绝对行号**（从 1 起），
 * 渲染侧直接按它标号，不要用数组下标冒充行号——`first` 不是 1 时那样会全错位。
 */
export type FilePreview = {
  ok: true
  path: string
  /** 请求定位到的行（缺省 1） */
  line: number
  first: number
  last: number
  /** 全文行数；只读到窗口时为 null（不臆造） */
  total_lines: number | null
  lines: { n: number; t: string }[]
  /** 窗口读到了字节上限 / 扫描上限 */
  truncated: boolean
  encoding: string
}
