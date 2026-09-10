# Coder 项目索引

## 概览
Rust/Axum 后端 + React/Vite 前端的本地 AI 编程工具。文件与 shell 工具已直接编译进 `crates/app`，不再运行外部插件进程；应用 memory 功能已删除。

## MCP 集成（2026-09-10 新增）
- **MCP 客户端**（`crates/app/src/mcp.rs`）：coder 作为 MCP client 连接外部 server（stdio 子进程 / streamable HTTP），工具以全名 `<server>__<tool>` 注入 agent 循环。配置 `data/mcp.json`（格式兼容 pi/Claude Desktop 的 mcp.json：command/args/env 或 url/headers、enabled、lifecycle eager|lazy、requestTimeoutMs）。
- 生命周期：eager 启动连接 / lazy 首次任务连接；任一失败标记 Failed 不阻塞启动，`ensure_all_connected` 每任务重试。**握手双策略**：Auto 失败 → 重建 transport 二级回退纯 Initialize（github server 必需）。
- 管理 API：`/api/mcp/servers`（状态+工具）、`/api/mcp/servers/:name/reconnect|stop`、`/api/mcp/servers/:name/enabled`（写回 mcp.json）。设置页 MCP 分区 + 输入框模型切换器（独立下拉，直接切 llm_active 不弹设置页）。

## 常用命令
- 后端检查：`cargo check --workspace`
- 后端测试：`cargo test --workspace`
- Release 构建：`cargo build --release --workspace`
- 前端构建：在 `frontend/` 执行 `npm run build`
- 完整发布：`pwsh ./build.ps1`

## 关键路径
- `crates/app/src/roles.rs`：多角色指令扮演（`.coder/roles/<name>.md` 的通用指令 / 子代理专属指令；注入边界以 allow_subagents 为判据，主 agent 走末尾 user 消息 + `⟦role:名|指纹⟧` 标记，子代理走 system）
- `crates/app/src/agents.rs`：**子代理类型注册表**（内置 `general` 通用 / `research` 研究分析 + `.coder/agents/<类型名>.md` 与全局 `<数据目录>/agents/`；frontmatter 元数据 `name`/`description`/`when_to_use`/`tools`，正文即类型系统指令；`render_catalog` 注入主 agent）
- `crates/app/src/tools/`：内置文件与 shell 工具；`edit.rs` 提供增强编辑能力（批量/多文件/模糊匹配/occurrence/原子预览/编码与行尾保留）
- `crates/app/src/agent.rs`：Agent 循环与工具分发（run_chat/run_subagent + resume；ChatEvent 含 Cancelled/SubagentStart|Done）
- `crates/app/src/mcp.rs`：MCP 客户端管理器（连接/工具拉取/调用转发/状态/启停，工具全名 `<server>__<tool>`）
- `crates/app/src/subagent.rs`：子代理执行器（SubagentRunner + subagent_runs 表；SubagentEvent::Start 带 session_id，前端订阅子 run 渲染工具调用窗口）
- `crates/app/src/runs.rs`：任务持久化核心（RunManager 活跃注册表 + RunSink 事件出口：先写 run_events 落库拿 seq → 注入 seq 回写 → 广播）
- `crates/app/src/routes.rs`：HTTP API（含 /api/runs/* SSE/取消/active-run、/api/mcp/*、/api/dirs 网页文件夹选择器、/api/bookmarks 目录书签）
- `crates/app/src/db.rs`：runs/run_events 表 + 消息/会话/设置
- `frontend/src/`：React 前端（api.js 基于 EventSource 订阅 run 事件；输入框模型切换器、子代理执行窗口、设置页 MCP/模型/通用分区、网页文件夹选择器）
- `.pi/memory/`：Agent 私有项目事实与会话快照（不提交）
- `.coder/roles/<角色名>.md`：角色定义（frontmatter name/description + `## 通用指令` / `## 子代理专属指令`）
- `.coder/agents/<类型名>.md`：子代理类型定义（frontmatter `name`/`description`/`when_to_use`/`tools`，正文即类型系统指令）

## 约定
- 会话 cwd 是文件和命令工具的执行隔离目录。
- **任务模型**：任务是一等公民（runs 表 + run_events 事件日志）；`POST /api/chat` 创建 run 立即返回 202（同 session 活跃 run 返回 409），后台任务执行；前端用 EventSource 订阅 `/api/runs/:id/events`（DB 重放 + 内存广播，event id=seq，Last-Event-ID 断点续传）；取消走 `POST /api/runs/:id/cancel`（协作式，工具跑完边界停止）。F5/切会话/断网不影响任务；**服务器重启自动续跑**（recover_runs 重建上下文）。
- `/api/tools` 返回内置工具 + MCP 外部工具清单（mcp_tools 字段）。
- **子代理执行窗口**：主 run 事件 `subagent_start`（带子会话 session_id）→ 前端轮询该子会话 active-run 拿子 run id → EventSource 订阅其 tool_start/tool_result 渲染到右侧滚动面板；回合结束/切会话清理。
- **网页文件夹选择器**：`GET /api/dirs?path=`（空 path → 文档目录；响应含 base/drives/bookmarks；跳隐藏与 node_modules/target 等大目录），替换系统目录对话框；书签增删走 `POST /api/bookmarks`、`POST /api/bookmarks/remove`（存 settings 表 ws_bookmarks，逻辑在 `crates/app/src/folders.rs`）。
## 上下文压缩（2026-09-10）
- **摘要请求前缀复用**：摘要调用回放 `[原 system, 被压缩区域原样消息, 工具 schema]` + 末尾 user 压缩指令，与最近一次已路由请求构成真前缀 → 命中上游 KV cache（实测 cache_read_tokens=4992）。
- **压缩＝替换语义**：`messages.superseded_by` 标记被遮蔽行（`surface_seq` 保原位），`load_history` 只取未取代行 → 重启重建天然得到 `[检查点 + 保留尾部]`，不再双重膨胀。
- 摘要缩小校验失败（摘要 ≥ 被替换区域）→ 拒绝提交并降级 `trim_hard`；`trim_hard` 同样落库。
- `ChatEvent::Compacted` → 前端刷新消息并重渲染 `SummaryCard`。

## 多角色指令扮演（2026-09-10）
- 角色定义于 `.coder/roles/<角色名>.md`：frontmatter `name`/`description`，正文用 `## 通用指令` 与 `## 子代理专属指令`。
- **注入边界**：主 agent 只拿「通用指令」（专属指令正文绝不进主上下文，仅以角色清单的名称+描述体现）；**子代理**拿「通用 + 专属」完整指令。
- 主 agent 在输入框角色切换器选角色（随 `/api/chat` 的 `role` 落 `runs.role`）；子代理经 `spawn_subagent` 的 `role` 字段指定。
- 清单 API `GET /api/roles?cwd=|session_id=`（只返回元数据，无正文）。
- **缓存感知（关键）**：主 agent 的 system 提示词**逐字节稳定**，角色正文**绝不进 system**，改为注入一条末尾 user 消息
  （标记 `⟦role:<名>|<FNV-1a 指纹>⟧`，`roles::notice_text`/`parse_mark`）。真实网关实测：角色放 system 首位切换命中 **0%**、
  末位 **3%**，作末尾 user 消息 **98.9%**。**子代理仍走 system**（一次跑完，无中途切换代价）。
- 注入判据 `agent::role_notice_decision`：可见历史最后一条角色标记 == 当前 `(名, 指纹)` 则不重注；否则注入。
  由此自愈——**改角色文件立即生效**（指纹变）、**压缩折叠后自动重注最新定义**（标记不可见即重解析磁盘）。
- system 提示词**不含任何时间戳**（分钟级时间戳会让命中率跨分钟掉到 0%），已加测试锁定「同输入逐字节相同」。
- 前端 `RoleNoticeCard`（`parseRoleNotice` 正则提取标记）渲染为「角色指令」卡片，标记不显示为原始文本。

## 子代理类型（2026-09-10）
- 类型定义于 `crates/app/src/agents.rs`：**内置两类** `general`（通用子代理）/ `research`（研究分析子代理，只读+证据链）；
  **自定义** `.coder/agents/<类型名>.md`（工作区优先）与 `<数据目录>/agents/`（全局）。
- 文件用 **frontmatter 元数据**：`name`（缺省回退文件名）/ `description` / `when_to_use` / `tools`（可选白名单）；正文即类型系统指令。
- `spawn_subagent` 的 `agent` 字段选类型（缺省 general），与 `role`（角色）正交；类型不存在回落 general 并 warn。
- 系统提示注入「可用子代理类型」清单（仅元数据）；类型指令正文只在子代理运行时置于其任务前。
- 清单 API `GET /api/agents?cwd=|session_id=`（只返回元数据）。
- 全局角色目录兼容单数别名 `<数据目录>/role/`（`paths::roles_dir_alias`，优先级低于 `roles/`）。

- 详细项目事实见 `.pi/memory/facts.md`。

项目使用的外部库 https://github.com/64bit/async-openai