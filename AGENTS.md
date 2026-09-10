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
- `crates/app/src/tools/`：内置文件与 shell 工具
- `crates/app/src/agent.rs`：Agent 循环与工具分发（run_chat/run_subagent + resume；ChatEvent 含 Cancelled/SubagentStart|Done）
- `crates/app/src/mcp.rs`：MCP 客户端管理器（连接/工具拉取/调用转发/状态/启停，工具全名 `<server>__<tool>`）
- `crates/app/src/subagent.rs`：子代理执行器（SubagentRunner + subagent_runs 表；SubagentEvent::Start 带 session_id，前端订阅子 run 渲染工具调用窗口）
- `crates/app/src/runs.rs`：任务持久化核心（RunManager 活跃注册表 + RunSink 事件出口：先写 run_events 落库拿 seq → 注入 seq 回写 → 广播）
- `crates/app/src/routes.rs`：HTTP API（含 /api/runs/* SSE/取消/active-run、/api/mcp/*、/api/dirs 网页文件夹选择器、/api/bookmarks 目录书签）
- `crates/app/src/db.rs`：runs/run_events 表 + 消息/会话/设置
- `frontend/src/`：React 前端（api.js 基于 EventSource 订阅 run 事件；输入框模型切换器、子代理执行窗口、设置页 MCP/模型/通用分区、网页文件夹选择器）
- `.pi/memory/`：Agent 私有项目事实与会话快照（不提交）

## 约定
- 会话 cwd 是文件和命令工具的执行隔离目录。
- **任务模型**：任务是一等公民（runs 表 + run_events 事件日志）；`POST /api/chat` 创建 run 立即返回 202（同 session 活跃 run 返回 409），后台任务执行；前端用 EventSource 订阅 `/api/runs/:id/events`（DB 重放 + 内存广播，event id=seq，Last-Event-ID 断点续传）；取消走 `POST /api/runs/:id/cancel`（协作式，工具跑完边界停止）。F5/切会话/断网不影响任务；**服务器重启自动续跑**（recover_runs 重建上下文）。
- `/api/tools` 返回内置工具 + MCP 外部工具清单（mcp_tools 字段）。
- **子代理执行窗口**：主 run 事件 `subagent_start`（带子会话 session_id）→ 前端轮询该子会话 active-run 拿子 run id → EventSource 订阅其 tool_start/tool_result 渲染到右侧滚动面板；回合结束/切会话清理。
- **网页文件夹选择器**：`GET /api/dirs?path=`（空 path → 文档目录；响应含 base/drives/bookmarks；跳隐藏与 node_modules/target 等大目录），替换系统目录对话框；书签增删走 `POST /api/bookmarks`、`POST /api/bookmarks/remove`（存 settings 表 ws_bookmarks，逻辑在 `crates/app/src/folders.rs`）。
- 详细项目事实见 `.pi/memory/facts.md`。

项目使用的外部库 https://github.com/64bit/async-openai