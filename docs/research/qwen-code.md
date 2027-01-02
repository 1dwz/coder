# QwenLM/qwen-code 架构调研与可借鉴清单（外部对标存档）

**定位：外部项目的调研记录，不是本仓现状描述。** 文中出现的 `packages/core/src/...`、符号名
与行号均属于**被调研的项目**（QwenLM/qwen-code），不要当成本仓的模块读。

- **调研时间**：2026-12-28
- **取证对象**：<https://github.com/QwenLM/qwen-code>，commit `6f1878dd16f9a2b0c9ff9910a4b01c137a8a06f1`，
  版本 `0.32.0`，许可证 **Apache-2.0**（版权行含 Google LLC / Qwen）。
- **取证方式**：浅克隆到 `.tmp/qwen-code`（已 gitignore），**只做静态读取与检索**——未安装依赖、
  未跑构建/测试。全量取证报告另存 `.tmp/qwen-code-report.md`（不随仓发布）。上游是活跃仓库，
  行号只对上述 commit 成立；读到与上游现状冲突时以上游为准。

---

## 1. 结论先行

qwen-code 是体量很大的 TypeScript/Node monorepo（29 个 `packages/` 顶层目录、29,618 个跟踪文件、
8,877 个测试文件、5,054 份文档），值得 coder 借鉴的是**机制**而不是结构与生态：

1. **延迟工具面 + `tool_search` / `tool_call` 桥**：低频工具与 MCP 工具不 eager 声明，按需取 schema，
   并用 schema 指纹核对「看过的 schema」与「调用时的 schema」一致。
2. **旧工具结果 / 图片微压缩 + 压缩后回挂文件**：触发 LLM 摘要前先廉价清理旧结果与旧媒体。
3. **每轮文件级 checkpoint 与安全 rewind**：按 promptId 快照 + hash 链确认 + 原子写回。
4. **hooks 事件 / 类型矩阵**：24 个事件、4 种 hook 类型、失败熔断、并发上限、SSRF 防护、健康诊断。
5. **结构化记忆 + 自动提取 / 整理（可开关）**：索引之外有 type / category / keywords、`search_memory`。

**已应用（2026-12-28）**：

- §4 第 6 项「重复 / 停滞工具调用检测」的守卫版：`crates/app/src/engine/agent/stall_guard.rs`（见 §5）；
- 第 12 项 `includeTools` / `excludeTools`：`McpServerConfig::tool_visible`（`tool_defs` 与
  `call_by_full_name` 共用；改清单即重连）；
- 第 2 项微压缩：`engine/context/microcompact.rs`（`needs_compaction` 分支里、LLM 摘要之前先瘦身）；
- 第 10 项 Todo 系统完整移植（语义对照 `todoWrite.ts`）：`engine/todo.rs`（三态 `pending` / `in_progress` /
  `completed`、`blockedBy` 校验 + 依赖保留、no-op、`planId`、`changes` / `llmContent`）、活跃待办提醒
  （`ActiveTodoStore`，每 3 个工具轮注入一次）、`TodoCreated` / `TodoCompleted` hooks（Validation /
  PostWrite）；存储仍用 `session_todos` 表（不搬 qwen 的 per-session JSON 文件）；plan mode 未做；
- 第 13 项 Goal 系统**整套替换**为 qwen 版（不是「只借鉴可选点」）：`engine/goal/`（`protocol` /
  `reducer` / `runtime` / `verifier` / `evidence` / `continuation` / `tools` / `command` / `settings` /
  `persistence` / `card`）、`engine/agent/goal_host.rs`、`api/routes/goal.rs`、`platform/db/goals.rs`
  （`goal_state_records` journal）、schema v4（`messages` goal 三列）、前端 GoalBar / 卡片；独立 verifier
  证据裁决、三档预算 + wind-down、无进展暂停、blocked 审计、`get_goal` / `update_goal` / `propose_goal`、
  `/goal` 命令；旧 Qoder 复刻实现与文档（`session_goals` 表、`create_goal`、`turn_budget`、
  `DESIGN-goal-qoder.md`、`goal-templates.json`）已整份删除。差异与未移植清单见 `docs/DESIGN-goal.md` §11；
- 第 9 项注入段前置：`engine/agent/augment.rs`（注入段在前、用户原文殿后）。

其余项按 §4 的优先级待做；第 4 项 hooks 事件在本仓 `docs/DESIGN-hooks.md` §7 是**明确不做**
（没有对应时机），不重开。

---

## 2. 仓库元信息与包结构

| 项 | 值 |
| --- | --- |
| 语言 / 运行时 | TypeScript ESM，Node `>=22.0.0`（`package.json:6-8`） |
| 包管理 | `pnpm@11.24.0`（`package.json:5`） |
| 工具链 | Vitest、esbuild、oxlint + ESLint、Prettier、tsc、React 19 / Ink 7、Zod（`package.json:130-137`） |
| 其它语言模块 | `managed-agent-server`（Java 21 / Maven）、`sdk-python`、`sdk-java`、`sdk-typescript` |
| 规模 | 29 个包目录；core 3,128 文件 / cli 2,618 / serve 2,689 / web-shell 4,471 |

```text
packages/
  core/          Agent 内核：主循环、工具、上下文/记忆、hooks、权限、MCP、子代理、会话服务
  cli/           TUI（Ink）+ 无头 CLI + 斜杠命令 + 配置
  serve/         daemon（配置/沙箱/会话支撑）
  web-shell/     Web UI；web-templates 可嵌入模板
  managed-agent-server/  Java 21 托管服务端；worker-gateway 为 NAT Worker 网关
  acp-bridge/ + acp-protocol/   ACP 桥与私有协议
  sdk-typescript/ sdk-python/ sdk-java/ sdk-protocol/   多语言 SDK 与中性会话协议
  settings/      版本化设置层（schema、迁移、JSONC、信任/作用域）
  channels/      IM / 事件渠道适配器（telegram、微信、钉钉、飞书、GitHub、邮件等）
  harness/ qwen/ qwen-live/ live-host/ audio-capture/   语音 / 实时宿主
  browser-use/ chrome-extension/ cua-driver/ node-repl/ mobile-mcp/ mobile-shell/ desktop/
  network-policy/ vscode-ide-companion/
integrations/external-context、external-context-mem0、test-failure-explorer、generated-ui
```

---

## 3. 关键子系统与设计点（qwen-code 侧）

| 子系统 | 做了什么 | 关键文件 / 符号 |
| --- | --- | --- |
| 延迟工具面 | `ToolDef` 支持 `shouldDefer` / `alwaysLoad`；`getFunctionDeclarations` 过滤 deferred；`getDeferredToolSummary` 给名字 + 一句话；schema 预算内整批预载；`tool_search` 按 `select:Name` 或关键词返回完整 schema；`tool_call` 用 `deferredDeclarationFingerprint` 核对 schema 未变后调用 | `tools.ts:351-359`、`tool-registry.ts:1111-1131,1415-1441,1454-1511`、`tool-search.ts:8-20`、`tool-registry.ts:82-90`、`config.ts:1169-1200` |
| 微压缩 | `microcompactHistory`（force / idle / size / model 四种触发）清旧工具结果与旧媒体，保留最近 N 条；摘要后 `postCompactAttachments` 按总预算 50k token、单文件 5k、最多 5 文件 / 3 图回挂最近被触碰文件 | `services/microcompaction/microcompact.ts:1032-1096`、`postCompactAttachments.ts:35-39`、`retained-compaction-tail.ts:8-16` |
| 文件 checkpoint / rewind | 按 promptId 存文件快照（`MAX_SNAPSHOTS=100`）；`describeEdit` 用 before/after sha256 链检测过期备份；`undoWrites` 合并相邻写入、外部改动时只接受严格上下文逆向 patch；`planFileRewind` 提交前 `assertCanCommit` 再原子写回；worktree 级 tar.gz 快照 | `fileHistoryService.ts:96-106`、`file-rewind.ts:50-203`、`gitWorktreeService.ts` |
| hooks | 24 个事件（工具前后 / 会话起止 / 子代理 / 压缩 / 权限 / Todo / 文件变化…）、4 种类型（Command / HTTP / Function / Prompt）、`if` 复用权限规则、连续失败熔断、异步并发 10、HTTP hook SSRF 白名单、健康诊断 | `hooks/types.ts:32-78,243-266`、`hook-circuit-breaker.ts:22`、`asyncHookRegistry.ts:19-20`、`ssrfGuard.ts:8-30`、`hook-health.ts:12-25` |
| 结构化记忆 | `AutoMemory` 按 user / feedback / project / reference 类型与 project / user / team 作用域；frontmatter 含 type / category / keywords / usage_scenarios；`search_memory`（search / fetch / explore）；`manage_memory`（remember / forget）；后台 extract（最近 40 条、2 分钟超时）与 dream（24h / 5 sessions 合并去重）；召回 top5（fast 2、正文 ≤1200 字符） | `memory/types.ts:7-46`、`memory/prompt.ts:61-73`、`tools/search-memory.ts`、`tools/manage-memory.ts`、`extract-cadence.ts:24-29`、`manager.ts:341-342`、`recall.ts:39-47` |
| 停滞工具守卫 | `StalledToolGuard` 识别重复读未变区间 / 重复搜索无新结果 / 重复轮询已完成等待等模式；`WARNING_ROUNDS=6` 警告、`RECOVERY_ROUNDS=2` 恢复（压缩 + 续写 `/ stop`）；`tool-call-repeat-key` 用规范化参数 sha256 做稳定身份 | `core/stalled-tool-guard.ts:16-52,164,439-465`、`tools/tool-call-repeat-key.ts`、`llm-chat-stalled-recovery.ts` |
| 读缓存 / 先读后改 | `FileReadCache` 缓存读取指纹，文件未变返回 `file_unchanged` 占位；编辑前检查「本会话读过」且 mtime/size 未变，变了拒绝并提示重读 | `tools/read-file.ts:203-279`、`tools/priorReadEnforcement.ts:15-38` |
| 子代理 | `SubagentConfig` 支持 tools / disallowedTools / model / maxTurns / approvalMode / background / per-agent mcpServers / hooks；层级 session > project > user > extension > builtin；内置 Explore（只读）、review、claude-code、codex；fork 子代理继承上下文；后台并发上限 10 | `subagents/types.ts:71-196`、`subagent-manager.ts:345-408`、`fork-subagent.ts:16-47`、`background-tasks.ts:47-50` |
| 提示词排序 | `movePromptContextAheadOfUserText` 把注入块移到用户文本之前，只改发往模型的副本；主请求与压缩 side-query 共用同一排序以共享缓存前缀 | `prompts.ts:823-864`、`prompt-context-order.ts:37-66` |
| Todo / 计划模式 | `todo_write` 含 `blockedBy` + cycle 检测；规范提示「至多一个 `in_progress`」（`validateTodos` 不硬拒）；plan mode 由 `enter_plan_mode` / `exit_plan_mode` + 审批后存 plan 文件并从历史 redact | `todoWrite.ts:36-94,155-156`、`exitPlanMode.ts:43-76,289,454-456` |
| 小工具 | `prune_tool_result`（只允许当前轮、可 compact 的结果，替换为一行摘要，原结果留在用户 transcript）；`get_context_remaining`（窗口 / 已用 / 剩余 / 自动压缩阈值） | `prune-tool-result.ts:28-48`、`get-context-remaining.ts:39-100` |
| MCP 增强 | per-server `includeTools` / `excludeTools` / `trust` / `scope` / `discoveryTimeoutMs`；健康监控 30s / 3 次失败 / 5s 重连；OAuth token；resources / events / elicitation | `mcp-server-config.ts:138-196`、`mcp-client-manager.ts` |

---

## 4. 可借鉴要点清单（按价值排序，2026-12-28 现状）

工作量是静态阅读后的粗估：**S** ≤1 天、**M** 2–5 天、**L** 1–2 周（含测试与文档）。

| # | 项 | qwen-code 的做法 | coder 现状 | 建议落点 | 量级 | 状态 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 延迟工具面 + `tool_search` / `tool_call` 桥 | deferred + 指纹校验 + 按需取 schema | 全量下线（`tools/mod.rs::builtin_defs`）；MCP / 插件工具连上后全部进工具集 | `contracts::ToolDef` 标记 / `tools/catalog` eager 名单；两个协议工具；`apply_pipeline` / `apply_role_policy` 在桥调用时同样执行；先只 defer MCP 与低频内置 | M | 待做 |
| 2 | 旧结果 / 图片微压缩 + 压缩后回挂 | `microcompactHistory` 无 LLM 清理旧结果；摘要后按预算回挂最近文件 | `engine/context/mod.rs` 只有摘要 + 保留近期 + 硬裁 | **已落 `engine/context/microcompact.rs`**（读时投影：保护线外、可压缩工具、大 output → 占位并留 `stored` 路径；`run_loop` 在 `needs_compaction` 分支里摘要**之前**跑，瘦身后回到预算内就跳过摘要）。**未做**：旧图片清理与「摘要后回挂文件」 | M | **已应用（简化版）** |
| 3 | 文件级 checkpoint 与安全 rewind | promptId 快照 + sha256 链 + 冲突拒绝 + 原子写回 | `engine/file_edits.rs` 只做行级统计；`rewind_session` 只删消息不动文件 | 新 `engine/checkpoint.rs`；`rewind_session` 加可选 `rewind_files`（默认 false）；接维护轮回收 | M–L | 待做 |
| 4 | hooks 事件 / 类型矩阵 | 24 事件 + 4 类型 + 熔断 + 并发上限 + SSRF + 健康诊断 | 命令型 hooks、事件有限、http / prompt 进 `unsupported`；已有 `GET /api/hooks` | 先补事件（PreCompact / PostCompact / SubagentStart / Stop / SessionStart）；异步 hooks 与 health 字段；HTTP hook 另立项（SSRF 白名单） | M–L | 待做 |
| 5 | 结构化记忆 + 检索 + 可选后台提取 | type / category / keywords + `search_memory` + 后台 extract / dream | 两层静态索引（`prompt/memory.rs`），无检索、无整理 | 第一阶段：索引解析 keywords + 只读 `search_memory` 工具；第二阶段后台提取默认关闭（避免「默认开 + 自动写」） | M / L | 待做 |
| 6 | 重复 / 停滞工具调用检测 | `StalledToolGuard`：警告 → 恢复（压缩）→ 停 | run 循环只有空轮 / reasoning_only / 断流续写配额，无「同调用同结果反复出现」止损 | **已落 `engine/agent/stall_guard.rs`**（见 §5）：阈值 3 提醒 / 6 停止；豁免轮询 / 交互 / 协调工具；**未做** qwen 的「自动压缩恢复」与「读区间 / 搜索证据级判据」 | M（简化版 S） | **已应用（简化版）** |
| 7 | 读缓存 / 先读后改 | `FileReadCache` + `file_unchanged` 占位 + 编辑前 mtime / size 校验 | `read_file` 每次重读全量；`edit_file` 不校验是否读过 | 每 run 读缓存 + 未变占位；编辑前对「读过但磁盘已变」拒绝；先做「有缓存才拦截」 | S–M | 待做 |
| 8 | 子代理 frontmatter 扩展与外部执行器 | tools / model / maxTurns / background / per-agent hooks；fork 子代理 | 六个队友工具 + `tools` / `allowed_mcp_servers` / `dispatchable` / `model`（角色 frontmatter 指定队友模型，2026-12 落）；无 per-role tools 清单与 `max_turns` / `background` / per-agent hooks | `Agents/*.md` frontmatter 余项（`max_turns` / `background`）；外部执行器另立项 | M–L | 部分已应用（`model`） |
| 9 | 提示词上下文缓存友好排序 | 注入块移到用户文本之前，只改 wire 副本 | `engine/agent/augment.rs` 把 `/技能`、`@文件` 追加在用户正文后 | **已落**：`augment` 改为「注入段在前、用户正文殿后」（DB 仍存原文）；摘要请求的排序未动（coder 的摘要输入是 `messages` 原样回放，天然同序） | S–M | **已应用** |
| 10 | todo 系统（`todo_write`）+ 计划模式 | 三态 `pending` / `in_progress` / `completed` + `blockedBy` + cycle 检测 + 依赖保留 + no-op + `planId` + active 提醒 + `TodoCreated` / `TodoCompleted` hooks；plan mode 由 `enter_plan_mode` / `exit_plan_mode` + 审批后存 plan 文件并从历史 redact | 旧：四状态 + 条数上限，无依赖 | **已完整移植 `todo_write` 语义**（`engine/todo.rs`：三态、`blockedBy` 校验与依赖保留、no-op、`planId`、`changes` / `llmContent`、活跃提醒 `ActiveTodoStore`（`AppState.active_todos`，节流 3 个工具轮）、`TodoCreated` / `TodoCompleted` hooks；存储仍用 `session_todos` 表而非 per-session JSON）；**plan mode 未做**（需审批卡与 DB 行，另立项） | S / M–L | **已应用（plan mode 除外）** |
| 11 | `prune_tool_result` / `get_context_remaining` 小工具 | 模型主动裁当前轮结果；查询上下文余量 | 无 | `prune` 要改「当前 run 的模型上下文副本」不删 DB；`get_context_remaining` 复用 `context::stats_with_config` | S | 待做 |
| 12 | MCP `includeTools` / `excludeTools` 等 | per-server 工具过滤 + 健康监控 + resources | lazy / eager、`requestTimeoutMs`、extra 保留、热重载、按 cwd 解析 | **已落 `includeTools` / `excludeTools`**（`McpServerConfig::tool_visible`，`tool_defs` + `call_by_full_name` 共用；改清单即重连）；健康监控 / resources / OAuth 待做 | S–M | **已应用（部分）** |
| 13 | Goal 系统（`/goal`） | `goal-protocol` / `goal-reducer` / `goal-runtime` / `goal-verifier` / `goal-evidence` / `goal-persistence` / `goal-card` / `goal-tools` / `goal-continuation-prompt` / `goalCommand`：独立 verifier 证据裁决、三档预算 + wind-down、无进展暂停、blocked 审计、transcript journal、permit 轮次模型、三个模型工具 | 旧：Qoder CN 复刻（`session_goals` 单行表 + Stop hook 同 run 折返 + `create_goal` + `turn_budget`） | **整套替换为 qwen 版**（不是「只借鉴可选点」）：`engine/goal/`（protocol / reducer / runtime / verifier / evidence / continuation / tools / command / settings / persistence / card）、`engine/agent/goal_host.rs`、`api/routes/goal.rs`、`platform/db/goals.rs`（`goal_state_records` journal）、schema v4（`messages` goal 三列）、前端 GoalBar / 历史卡；差异与未移植清单见 `docs/DESIGN-goal.md` §11 | L | **已应用（整体替换）** |

---

## 5. 已应用：`engine/agent/stall_guard.rs`（第 6 项的守卫版）

**判据**（`crates/app/src/engine/agent/stall_guard.rs` 模块文档即唯一说明）：

- 每轮工具执行后，把本轮新落进 `messages` 的 tool 结果与 `calls` 按 `tool_call_id` 配对，对每条
  **非豁免**调用算 `调用签名 = sha256(规范工具名 + 规范化参数 JSON)` 与
  `结果摘要 = sha256(规范化结果 JSON，摘掉 duration_ms / stored)`。
- `(签名, 摘要)` 之前见过 = 无新证据；整轮非豁免调用全部无新证据则 `streak += 1`，否则清零；
  整轮全是豁免调用则不推也不清；**助手写了正文（旁白）不清零**——判据是「有没有拿到新证据」，
  叙述本身不是新证据（qwen 原实现在 `hasText` 时清零；我们刻意去掉：否则爱在每次工具调用前写
  一句旁白的模型可以靠旁白把 streak 永远清零，守卫等于不存在）。
- `streak == WARN_AFTER(3)` → 注入一条宿主临时 user 提醒（不落库）；`streak == STOP_AFTER(6)` →
  `ChatEvent::error` + 结束本轮（`runs.error` 说清是这一类停止并点名工具）。
- 豁免：`background_*`、`ask_user_question`、`todo_write`、`finish_task`、`use_skill`、
  `use_command`、`mcp_reconnect`、目标三工具、六个队友工具（按常量取，名字改了会跟着走）。
- 有界：`seen` 是 `VecDeque`，上限 `SEEN_MAX = 256`（FIFO 淘汰）。

**相对 qwen 的简化**：不做「读区间 / 搜索证据」级判据（只按「同调用 + 同结果」），不做自动压缩恢复
（coder 的压缩只在轮边界按窗口触发），不做「已完成的轮询」特判（直接豁免轮询类工具），也不把
「助手写了正文」当进展（见上）。

**落点**：`crates/app/src/engine/agent/stall_guard.rs`（新）、`run_loop.rs` 在 `execute_tool_round`
之后调用、`agent/mod.rs` 声明 `mod stall_guard;`；测试在 `stall_guard.rs` 的 `#[cfg(test)] mod tests`
与 `engine/agent/tests/stall.rs`（`tests.rs` 声明 `mod stall;`）。

**反向对照**（已实测，2026-12-28）：
- 删 `result_digest` 里 `duration_ms` 摘除 → `参数键序与易变字段不影响判等` 与
  `同一调用同结果连续三轮才提醒_持续到阈值则停止` 变红；
- 把 `run_loop` 的 `observe_round` 调用换成空操作 → `tests::stall` 两个端到端用例变红；
- 还原后 7 条用例与 `cargo clippy -p app --lib --tests -- -D warnings` 全绿。

---

## 6. 明确不借鉴 / 不适用

| 项 | 不借鉴的理由 |
| --- | --- |
| 29-package monorepo / pnpm workspaces / esbuild + vitest | coder 是 Rust 单二进制 + 内嵌前端，搬结构只抬高构建与发布复杂度 |
| IM 渠道、桌面 / 移动壳、语音、worker-gateway、Java managed-agent-server | 平台生态不是单用户 HTTP 服务核心，安全 / 运维面巨大 |
| AUTO 自动审批分类器（两阶段 LLM classifier） | coder 没有审批交互通道；先做确定性规则，不上模型分类器 |
| Linux / macOS 内核沙箱（bwrap / landlock / sandbox-exec） | coder 主目标是 Windows；与 `.coder/rules/` 的「不做 OS 级沙箱」结论一致 |
| `mods` 中间件与 `followup / speculation`（overlay 预执行） | 复杂且绑定 qwen 的 TUI / Web 模型；投机执行有真实副作用 |
| Workflow DSL 与文件式团队 | coder 已有 DB 持久化队友 / exactly-once 交付，照搬会出现两套编排 |
| 把记忆追加进 `QWEN.md` / `save_memory` | 与 coder 规则 / 记忆载体（`AGENTS.md` + `.coder/rules` + `.coder/memory`）冲突，制造第二来源 |
| todo 的 per-session JSON 文件存储（`todos/<sid>.json`） | 语义（三态 / `blockedBy` / no-op / `planId` / active 提醒 / hooks）已完整移植；存储仍用 coder 的 `session_todos` 表（一会话一行、接右栏读数），不搬文件布局与存储路径 |
| team-memory 自动 git commit / push | 超出工作区可写边界，agent 不应自主改 Git 状态 |
| Omni 媒体工具 / image_gen / video_gen / browser-use / CUA | 与编码任务核心无关，需要时走 MCP / 插件 |
| qwen 的 8,877 测试文件 / 15k 行 Config 单文件 | 规模不是优点；coder 保持小而可逆、单文件上限 |
| settings 多作用域 hardening 迁移链 | coder 无项目级 settings.json，痛点尚未出现 |

---

## 7. 未验证项

1. qwen-code 侧全部结论为**静态读码**：未安装依赖、未跑 vitest / typecheck / lint。
2. 只读了关键源码与设计文档的抽样，未读完 5,054 份 docs 与 8,877 个测试。
3. 行号只对 2026-12-28 的 `6f1878dd…` 成立，上游改动后需重新对行。
4. coder 侧的「现状」为 2026-12-28 的粗查（按关键词 + 目录 + 模块文档）；实施前按模块再确认一次。
