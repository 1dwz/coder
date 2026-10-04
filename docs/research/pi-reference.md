# pi（earendil-works/pi）参考设计调研 — Rust 实现参考知识包

> **本文件是调研存档，不是本仓现状说明。**它记录的是第三方项目 pi（TypeScript monorepo）在
> main 分支上的做法，抓取自调研当时；本仓只**选择性吸收**了其中一部分（系统提示词分层、
> compaction 触发与替换语义、思考等级的单维度收敛等），其余明确未采纳（身份/模式声明、
> 笼统的「不推理归属」等，取舍理由见 `.coder/rules/系统指令构建.md`）。
> 判据：**本仓代码与本文件的描述不一致时，一律以本仓代码为准**，不要据本文推断某个端点或
> 常量的现行取值。日常查证请去 `docs/CONFIGURATION.md` 与 `.coder/memory/`。

> 调研对象：https://github.com/earendil-works/pi （TypeScript monorepo，MIT，~102k stars）
> 相关包：`packages/coding-agent`（CLI/会话/压缩/模式）、`packages/agent`（agent 循环）、`packages/ai`（统一 LLM API）
> 用途：为 Rust + axum + SQLite 的 Windows AI 编程服务器四个模块提供设计参考。
> 所有路径相对仓库根；抓取自 main 分支。

---

## 主题 1：系统提示词（System Prompt）组装

源码：`packages/coding-agent/src/core/system-prompt.ts`（主函数 `buildSystemPrompt(options: BuildSystemPromptOptions)`）、`src/core/prompt-templates.ts`、`docs/prompt-templates.md`

### 1.1 组装顺序（线性拼接，各段可选）

```
[customPrompt 完全替换默认模板]        ← 提供则跳过默认模板
├─ 默认模板：身份 + 能力说明
├─ "Available tools" 段
├─ 工具感知的使用准则（guidelines）
├─ pi 自身文档路径与阅读指引
├─ appendSystemPrompt（追加段）
├─ 项目上下文文件（AGENTS.md 等，包标签注入）
├─ 技能列表（formatSkillsForPrompt）
└─ 当前工作目录（cwd，\ 统一替换为 / 兼容 Windows）
```

### 1.2 动态上下文注入（7 类）

| 注入项 | 规则 |
|---|---|
| `customPrompt` | 完全替换默认系统提示词（`SYSTEM.md` / `--system-prompt`） |
| 工具列表 | 由 `selectedTools`（默认 `["read","bash","edit","write"]`）决定启用；**只有调用方提供了 `toolSnippets` 一行描述的工具才在提示词中可见**；空则显示 `(none)` |
| 工具感知准则 | 按实际启用工具生成：如有 `bash`/`powershell` 而无 `grep/find/ls` → 提示用 shell 做文件操作；恒追加 "Be concise"、"Show file paths clearly"；用 `Set` 去重 |
| 文档路径 | README / docs / examples 绝对路径 + 阅读指引 |
| `appendSystemPrompt` | 追加到末尾（`--append-system-prompt`） |
| 项目上下文文件 | 标题 "Project-specific instructions and guidelines:"，每个文件内容包在标签中注入 |
| 技能列表 | **能力依赖检查**：仅当工具集中含 `read`（优先）或 `bash`（能读文件）才注入技能，避免注入无法执行的指令 |

### 1.3 工具定义的描述方式（关键设计）

- **启用与展示解耦**：`selectedTools` 决定逻辑上可用；`toolSnippets`（`name -> 一行描述`）决定提示词中可见。提示词中格式：`- toolName: 一行描述`。
- 模板中预留兜底句："除上述工具外，视项目情况可能还有其他自定义工具可用"。
- **给 LLM 的结构化工具定义另走一条路**（见主题 3）：`AgentContext = { systemPrompt, messages, tools }`，工具以 `Tool { name, description, parameters(JSON Schema) }` 在 **LLM 调用边界** 作为 API 参数传递，而非只写进提示词。工具 schema 用 typebox（TS 生态）；Rust 侧可用 `schemars`/`jsonschema` 生成 JSON Schema。
- `AgentTool` 运行时接口（`packages/agent/src/types.ts`）：`{ name, description, parameters(TSchema), label, execute(toolCallId, params, signal?, onUpdate?) -> AgentToolResult, prepareArguments?, replay?: "never"|"safe" }`；约定：失败直接 throw（循环统一 catch 转为 isError 结果），错误不编码进 content。`AgentToolResult { content: Text|Image[], details, usage?, terminate? }`。

### 1.4 可落地 Rust 设计点（≥3 条）

1. **提示词构建器 trait/struct 化**：`BuildSystemPromptOptions { custom_prompt: Option<String>, selected_tools: Vec<String>, tool_snippets: HashMap<String,String>, prompt_guidelines: Vec<String>, append: Option<String>, cwd: PathBuf, context_files: Vec<(PathBuf,String)>, skills: Vec<Skill> }`，输出纯 String；启用与展示解耦（snippet 缺失则不列出）。
2. **工具感知准则生成**：按 `HashSet<String>` 已启用工具匹配规则表生成准则条目，`Set` 去重——避免为不支持的工具写死指令。
3. **能力依赖检查**：技能/上下文注入前检查所需工具是否启用（如需读文件则要求 read/bash），否则跳过注入。
4. **Windows 路径归一**：注入 cwd 时 `path.replace('\\', "/")`。
5. **双层工具描述**：提示词只放一行 snippet；完整 JSON Schema（name/description/parameters）在 LLM 请求体 tools 字段传递。

---

## 主题 2：上下文窗口统计与压缩（Compaction）

源码：`packages/coding-agent/src/core/compaction/`、`docs/compaction.md`、`src/core/agent-session.ts`、`src/core/settings-manager.ts`

### 2.1 触发阈值与检查时机

- **自动压缩触发**：`contextTokens > contextWindow - reserveTokens`
  - `reserveTokens` 默认 **16384**（为 LLM 响应预留）
  - `keepRecentTokens` 默认 **20000**（近期消息保留不压缩的 token 预算）
  - 可经 `~/.pi/agent/settings.json` 或项目 `/.pi/settings.json` 覆盖（键 `compaction.reserveTokens` / `compaction.keepRecentTokens` / `compaction.enabled` 默认 true）
- **检查时机（3 个）**：① 工具结果追加后、下一次助手响应前（若工具批次已终止且无排队消息则跳过）；② 新用户 prompt 提交前；③ 低层 agent run 结束后。
- **手动触发**：`/compact [instructions]`（可选指令聚焦摘要）。
- 三种触发 `reason`：`"manual"` / `"threshold"`（超阈值）/ `"overflow"`（API 报上下文溢出或输出截断可恢复）。

### 2.2 Token 统计方式

- **主用 provider 真实 usage**：`calculateContextTokens(usage)` 基于 API 返回的 usage 计算。
- **无 usage 时降级估算**：`estimateContextTokens(messages)` 返回 `{ tokens, lastUsageIndex }`；`lastUsageIndex` 用于校验 usage 是否来自压缩后的消息（**过期 usage 会导致误判，必须校验时间/位置**）。
- **`tokensBefore` 在写入压缩条目前基于重建后的上下文重算**，记录的是实际被替换的上下文大小，非估算值。
- 压缩后立即用 `estimateTokens` 产出 `estimatedTokensAfter`（启发式，明确注明非 provider 精确值）；在下一次真实 assistant 响应返回 usage 前，`contextUsage` 报 null。

### 2.3 压缩策略（五步流程）

```
1. 找切点：从最新消息向前回溯，累计 token 估算至 keepRecentTokens(20k) 为止
2. 提取消息：收集上一保留边界（或会话开头）到切点的消息
3. 生成摘要：LLM 按结构化格式摘要；已有上一摘要则作为迭代上下文传入
4. 追加条目：持久化 CompactionEntry { summary, firstKeptEntryId, tokensBefore, usage, details }
5. 重建上下文：下次请求 = system + 摘要 + 从 firstKeptEntryId 起的消息
```

- **合法切点**：用户消息、助手消息、BashExecution、自定义消息（custom_message/branch_summary）。
- **禁止切点**：工具结果（必须与其 tool call 同侧保留）。
- **超大轮次（split turn）**：单轮 > keepRecentTokens 时切点落在轮次中间助手消息处，`messagesToSummarize = []`，切点前部分作为 `turnPrefixMessages` 单独生成"轮次前缀摘要"，最终合并两个摘要。
- **重复压缩边界**：下次摘要范围从上次保留边界（`firstKeptEntryId`）起算（找不到则回退上一压缩条目后一条），保证上次幸存消息也被纳入下次摘要。
- **消息序列化 `serializeConversation()`**：序列化为标注文本（`[User] / [Assistant thinking] / [Assistant] / [Assistant tool calls] / [Tool result]`）而非对话格式，防止模型把它当对话续写；**工具结果截断至 2000 字符**，超出标注截断量（read/bash 结果是膨胀主因）。
- **结构化摘要格式（两种机制共用）**：
  ```markdown
  ## Goal
  ## Constraints & Preferences
  ## Progress            (Done / In Progress / Blocked)
  ## Key Decisions
  ## Next Steps
  ## Critical Context    (关键数据 + 已读/已改文件路径)
  ```
- **累积式文件追踪**：从被摘要消息的 tool call 提取文件操作，并合并上一条压缩条目 `details`（默认 `{ readFiles, modifiedFiles }`）中的记录，跨多次压缩累积完整文件历史。

### 2.4 持久化（不删除历史）

```typescript
interface CompactionEntry {
  type: "compaction"; id; parentId; timestamp;
  summary: string;
  firstKeptEntryId: string;  // 重建上下文的起点
  tokensBefore: number;
  usage?: Usage;             // 生成摘要的 LLM 用量，计入会话总量
  fromHook?: boolean;
  details?: T;               // 默认 { readFiles, modifiedFiles }
}
interface BranchSummaryEntry { type: "branch_summary"; summary; fromId; usage?; details?; ... }
```
- 会话文件为**追加式（append-only）条目树**（session.jsonl，`session-manager.ts`）；压缩只追加条目，旧消息保留在文件中，只是重建 LLM 上下文时不再发送。
- 扩展钩子：`session_before_compact`（可取消/自定义摘要）、`session_compact_failed`、`session_before_tree`。

### 2.5 溢出恢复闭环（agent-session.ts）

- `isContextOverflow()` 或可恢复截断 `isRecoverableLength()` → 从 agent state 移除失败消息 → `_runAutoCompaction("overflow", willRetry=true)` → `agent.continue()` 重试该轮；**仅重试一次**（`_overflowRecoveryAttempted` 标记）。
- 防护：模型一致性检查（切换大窗口模型后旧模型的溢出错误不触发压缩）；assistant 消息时间戳早于最近 compaction 条目则跳过；错误/零 usage 消息用估算值。

### 2.6 可落地 Rust 设计点（≥3 条）

1. **阈值配置结构**：`CompactionConfig { enabled: bool = true, reserve_tokens: u32 = 16_384, keep_recent_tokens: u32 = 20_000 }`，触发条件 `ctx_tokens > context_window - reserve_tokens`；三个检查时机挂在工具循环/新 prompt/run 结束处。
2. **切点算法**：从尾部回溯累计 token 至 keep_recent_tokens，回溯时跳过工具结果消息（必须与 tool call 同侧）；单轮超预算时拆轮次双摘要。
3. **SQLite 持久化建模**：会话条目表 `(id, parent_id, type, timestamp, payload_json)` 追加式；`CompactionEntry { summary, first_kept_entry_id, tokens_before, usage_json, details_json }`；重建上下文 = system + 最新摘要 + `first_kept_entry_id` 起的条目，历史永不删除。
4. **序列化器**：消息转标注文本 + 工具结果截断 2000 字符；摘要 prompt 固定六节结构。
5. **usage 校验**：记录 `last_usage_index`，usage 早于最新压缩条目时降级为估算，避免误触发压缩。
6. **溢出重试只做一次**：布尔标志防死循环；压缩摘要生成失败复用与主循环相同的重试预算（见主题 3）。

---

## 主题 3：LLM 调用封装

源码：`packages/ai/src/*`（README + 分层）、`packages/agent/src/agent-loop.ts`、`packages/agent/src/types.ts`、`packages/coding-agent/src/core/agent-session.ts`

### 3.1 分层架构

- **API 线协议层** `packages/ai/src/api/<api-id>`（anthropic-messages、openai-responses 等）：每模块只导出 `stream` / `streamSimple`，`.lazy` 包装器实现 SDK 懒加载/代码分割。
- **Provider 工厂层** `src/providers/<id>`：持有模型目录 + 认证 + API 引用。
- **Models 路由层**：按 `provider/id` 分发请求。
- **Agent 循环层** `packages/agent`：`AgentMessage` 贯穿循环，**仅在 LLM 调用边界**经 `transformContext` → `convertToLlm` 转为 `Message[]`（两个回调契约：不得抛异常）。

### 3.2 流式实现（统一事件模型）

```
start → updates*(text_*/thinking_*/toolcall_* 的 start/delta/end) → done | error
```
- 事件归一化到同一序列；`toolcall_delta` 含**部分解析的 JSON 参数**（渐进式 UI 可用）。
- **`contentIndex` 关联**：不同块 delta 可能交错，消费方按 `contentIndex` 定位，不能假设同块事件连续。
- `partial` 是活引用（Provider 可能原地变更），处理事件时即读。
- `AssistantMessageFrameEncoder`：把事件流编码为紧凑可持久化帧，`reduceAssistantMessageFrames()` 单遍还原（含乱序同步、去重）→ **流式过程可边跑边落盘**。
- 两种消费方式：`stream()`（全事件）/ `streamSimple()`（简化参数，如 `reasoning: 'medium'`）；非流式 `complete()/completeSimple()`。
- 跨 Provider 接续：中途切模型，其他 Provider 的 thinking 块自动转为 `<thinking>` 标签文本；Context 纯 JSON 可序列化。

### 3.3 错误分类与处理

- **流式 API 不抛异常（never throws）**：错误经 `error` 事件传递，`reason ∈ {"error","aborted"}`，事件携带含部分内容的 AssistantMessage。请求前失败 → 流中只有 error；生成中失败 → `start → updates → error`。
- **`stopReason` 六分类**：`stop / length / toolUse / error / aborted / pending`。
  - `error`/`aborted` → agent 循环终止本轮（发 turn_end + agent_end）。
  - `length`（输出截断）→ 不终止，但该消息**所有 tool call 一律判失败不执行**（流式参数经"尽力而为 JSON 修复"可能静默不完整），提示模型重发完整调用。
- **工具级错误不终止循环**：工具不存在/参数校验失败/钩子拦截/abort/执行抛异常 → 统一转 `isError: true` 的 ToolResult 回传给模型自我修正。
- **认证错误**：`ModelsError` 区分 `"oauth"/"auth"`；OAuth 刷新失败保留凭证供重新登录，**绝不静默降级到环境变量 key**。API key **每次调用前重新解析**（`getApiKey(provider)`，支持短命 token）。解析链：显式 apiKey > 存储凭证 > 环境变量 > OAuth。
- **中止续传**：AbortController 取消后 `stopReason === "aborted"` 的部分消息可直接 push 回 Context 继续对话（含部分内容与部分 token 计量）。
- 调试：`onPayload` 回调可查看原始请求体。

### 3.4 重试策略（在会话层实现，非 ai 包内）

`packages/agent/src/agent-loop.ts` 本身**无自动重试**；重试在 `coding-agent/src/core/agent-session.ts`：

- 可重试判定 `_isRetryableError`：overloaded / rate limit / 5xx（`isRetryableAssistantError`）；**上下文溢出排除**（走压缩恢复路径）。
- 参数（`settings-manager.ts`，键 `retry.*`）：

| 配置键 | 默认值 |
|---|---|
| `retry.enabled` | `true` |
| `retry.maxRetries` | `3` |
| `retry.baseDelayMs` | `2000`（指数退避：2s → 4s → 8s，`delayMs = baseDelayMs * 2^(attempt-1)`） |
| `retry.provider.timeoutMs` | 无默认（SDK 级请求超时） |
| `retry.provider.maxRetries` | 无默认（SDK 级） |
| `retry.provider.maxRetryDelayMs` | `60000` |

- 流程：`agent_end` 时检查可重试 → 移除失败的 assistant 消息（session 历史保留）→ `sleep(delayMs, abortSignal)`（可中断）→ `agent.continue()`；任一消息成功即 `_retryAttempt = 0` 重置；超限发 `auto_retry_end { success: false, finalError }`。
- 事件：`auto_retry_start { attempt, maxAttempts, delayMs, errorMessage }` / `auto_retry_end { success, attempt }`。
- **摘要生成重试**：压缩/分支摘要失败复用同一套 retry 预算/退避（`summarization_retry_*` 事件）。

### 3.5 调用日志/用量

- 每次 assistant 消息携带 `usage { input, output, cacheRead, cacheWrite, cost{...} }`；工具可自带 `usage`（嵌套 LLM 工作，计入会话总量）。
- `usage-totals.ts`：`addUsageToTotals / createUsageTotals` 累计；SessionStats 含 tokens/cost/contextUsage（tokens, contextWindow, percent）。
- 事件流顶层 `usage` 字段实时上报最新累计；provider 完成时才报用量则中途为 0（正常）。

### 3.6 Agent 循环停止条件（参考）

双层 while：内层 `hasMoreToolCalls || pendingMessages`；整体停止 = ① stopReason error/aborted；② `shouldStopAfterTurn` 钩子 true；③ 一批工具结果**全部** `terminate: true`；④ 无 follow-up 消息。工具执行默认 `"parallel"`（顺序准备、并发执行）；steering 消息每轮前后轮询注入。工具并行时 `tool_execution_end` 按完成序发出，但工具结果消息按调用源顺序入栈。

### 3.7 可落地 Rust 设计点（≥3 条）

1. **事件驱动流式抽象**：`enum StreamEvent { Start(AssistantMessage), TextStart/Delta/End{content_index, delta}, Thinking*, Toolcall{..}, Done{stop_reason, message}, Error{reason, message} }`；LLM 客户端函数签名 `fn stream(model, ctx) -> Receiver<StreamEvent>`，**错误走事件不走 Err**，`stop_reason` 做顶层分类。
2. **重试在会话层包装**：`RetryConfig { enabled: true, max_retries: 3, base_delay_ms: 2000 }`，指数退避 + `tokio::time::sleep` 可被 CancellationToken 打断；只重试 overloaded/429/5xx，溢出错误分流到压缩恢复；成功即重置计数。
3. **截断防护**：`stop_reason == Length` 时拒绝执行该消息全部 tool call（参数可能静默不完整），返回 isError 结果要求模型重发。
4. **边界转换**：内部统一消息类型（如 `AgentMessage` 枚举），仅在调用 provider 前 `convert_to_llm()` + 可选 `transform_context()`（窗口裁剪钩子）。
5. **用量记账**：`Usage { input, output, cache_read, cache_write, cost }` 全链路累加（含工具嵌套用量、摘要生成用量），SQLite 存会话统计表。
6. **部分响应可续传**：abort 后保留部分内容与部分 usage，允许直接回填上下文继续对话。
7. **API key 每次调用前解析**（支持 OAuth 短命 token），认证失败分类（oauth/auth），绝不静默降级。

---

## 主题 4：无人值守 / Headless / 自动任务执行

源码：`packages/coding-agent/src/modes/`（`print-mode.ts`、`json-event.ts`、`rpc/`）、`docs/json.md`、`docs/rpc.md`、`docs/sdk.md`

### 4.1 三种非交互模式（入口统一）

| 模式 | 入口 | 定位 |
|---|---|---|
| Print（text） | `pi -p "prompt"` | 单次执行→输出最终 assistant 文本→退出；脚本/管道集成 |
| JSON 事件流 | `pi --mode json "prompt"` | stdout 输出 JSONL 事件流，程序化消费 |
| RPC | `pi --mode rpc` | stdin 收命令 / stdout 出事件+响应的长驻双向协议，嵌入 IDE/自定义 UI |

核心解耦思想：**交互层与核心 agent 逻辑分离**，同一 AgentSession 支撑三种模式；模式层只做 I/O 转接与清理。

### 4.2 Print 模式闭环（print-mode.ts，`runPrintMode(runtimeHost, options)`）

- 参数：`{ mode: "text"|"json", initialMessage?, initialImages?, messages: string[] }`（可多条 prompt 顺序执行）。
- 流程：注册信号处理器（SIGTERM/SIGHUP）→ json 模式先输出 session header → 绑定扩展 → 逐条 `session.prompt(...)` → 取最后一条 assistant 消息输出 text 段 → 返回 exitCode。
- **退出码约定**：0 正常；1 助手 error/aborted 或主流程异常；143 SIGTERM（128+15）；129 SIGHUP（128+1，非 Windows）。
- 清理：`finally` 中移除信号处理器、`disposeRuntime()`（防重入 disposed 标志）、`flushRawStdout()`；信号到来先 `killTrackedDetachedChildren()` 杀跟踪的子进程再退出 → **无孤儿进程**。
- json 模式订阅 stdout 背压（`waitForRawStdoutBackpressure`）防写爆；输出用 `writeRawStdout` 绕过常规输出保护，错误走 stderr。

### 4.3 JSON 事件流协议（docs/json.md）

- 第一行 session header：`{"type":"session","version":3,"id","timestamp","cwd"}`；后续为事件。
- 事件类型：`agent_start/agent_end(含 messages)、turn_start/turn_end、message_start/update/end、tool_execution_start/update/end(含 isError)、queue_update、compaction_start/compaction_end`。
- `message_update` 为**纯增量**（省略累积快照），实时组装靠 `contentIndex`+delta；`message_end.message` 为最终权威消息。
- 终止判定：收到 `agent_end` 即任务完成（含完整消息历史）。

### 4.4 RPC 协议（docs/rpc.md，无人值守核心）

- 传输：JSONL over stdin/stdout，**严格按 `\n` 分帧**（`Node readline` 因还会按 U+2028/U+2029 分行而不合规——Rust 侧按字节读行即可）；命令带可选 `id` 做请求/响应关联。
- 关键命令：`prompt（流式中必须带 streamingBehavior: "steer"|"followUp" 否则报错）、steer、follow_up、abort、abort_retry、clear_queue、new_session、switch_session、fork、clone、get_state、get_messages、get_entries(since 游标)、get_tree、get_session_stats、set_model、set_thinking_level、compact{customInstructions?}、set_auto_compaction、set_auto_retry、bash（输出流式 bash_execution_update + 最终结果，截断时给 fullOutputPath）、export_html、get_commands`。
- **状态/结果查询**：`get_session_stats` 返回 `{ tokens{...}, cost, contextUsage{tokens, contextWindow, percent} }`；`get_last_assistant_text` 直取结果文本。
- **事件终止语义（无人值守关键）**：`agent_end` = 一次低层 run 完成（后面可能还有 retry/压缩/排队续跑）；**`agent_settled` = 完全结算（无 retry、无压缩重试、无排队消息）才是真正的任务完成信号**。
- **异常恢复机制**：
  - 自动重试：`auto_retry_start { attempt, maxAttempts:3, delayMs, errorMessage }` → `auto_retry_end { success, attempt, finalError? }`；可 `abort_retry` 中途取消。
  - 溢出：`compaction_end { reason:"overflow", willRetry:true }` → 自动重试原 prompt；压缩失败 `result:null, errorMessage`。
  - 摘要重试：`summarization_retry_scheduled/attempt_start/finished`。
  - 扩展/工具错误：`extension_error { extensionPath, event, error }`；命令失败 `response { success:false, error }`（接收后的运行时失败走事件流，不再补发 response）。
  - Extension UI 子协议：`extension_ui_request/response`（select/confirm/input/editor 可带 `timeout` 超时自动解析默认值，fire-and-forget 方法 notify/setStatus/setWidget 等）→ **无人值守时可设 timeout 自动放行或拒绝**。
- `get_entries` 的 `since` entry-id 游标：客户端重启后可增量续读，`leafId` 一次往返可知活动分支是否移动。

### 4.5 可落地 Rust 设计点（≥3 条）

1. **会话内核 + 模式层分离**：核心 `AgentSession`（prompt/abort/compact/set_model/状态查询）独立于任何 I/O；headless 模式只是薄适配层（print=一次性，json=单向事件流，rpc=双向命令通道）。axum 服务器场景下内核常驻，每任务一个 session。
2. **JSONL 协议 + id 关联 + 游标**：命令/响应/事件三类消息都走一行一 JSON；`id` 字段做请求关联；条目级 `since` 游标支持断线续读（天然映射到 SQLite 条目 id）。
3. **退出码与清理规范**：0/1/143/129 语义化退出码；`finally` 式清理（CancellationToken + Drop）保证子进程收割、缓冲刷新；SIGTERM（Windows 上对应 CTRL_CLOSE/console handler）触发 `kill children → dispose → flush → exit`。
4. **settled 语义**：区分 `run_end` 与 `settled`（无 pending retry/压缩重试/排队消息），无人值守调度器以 settled 为任务完成信号，避免误判提前收割。
5. **自动恢复三件套内置**：set_auto_retry（3 次指数退避）、set_auto_compaction（溢出压缩+单次重试）、可中断 sleep；调度器无需自建重试。
6. **无 UI 交互降级**：需要确认的操作带 `timeout` 自动默认值，或 headless 下预配置策略（approve/deny），参考 extension_ui_request 的 fire-and-forget + dialog 二分。

---

## 附：关键参数速查表

| 参数 | 默认值 | 来源 |
|---|---|---|
| compaction.reserveTokens | 16384 | settings-manager.ts |
| compaction.keepRecentTokens | 20000 | settings-manager.ts |
| compaction.enabled | true | settings-manager.ts |
| retry.enabled | true | settings-manager.ts |
| retry.maxRetries | 3 | settings-manager.ts |
| retry.baseDelayMs | 2000（指数 2^n） | settings-manager.ts / agent-session.ts |
| retry.provider.maxRetryDelayMs | 60000 | settings-manager.ts |
| 压缩序列化工具结果截断 | 2000 字符 | docs/compaction.md |
| 溢出压缩重试次数 | 1 | agent-session.ts |
| 默认思考级别 | medium（off/minimal/low/medium/high/xhigh/max） | defaults.ts |
| 默认启用工具 | read, bash, edit, write | system-prompt.ts |
| 工具执行模式 | parallel（默认） | packages/agent types.ts |
| thinking token 预留 | reserveTokens 同一池 | docs/compaction.md |
