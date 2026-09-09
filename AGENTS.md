# Coder 项目索引

## 概览
Rust/Axum 后端 + React/Vite 前端的本地 AI 编程工具。文件与 shell 工具已直接编译进 `crates/app`，不再运行外部插件进程；应用 memory 功能已删除。

## 常用命令
- 后端检查：`cargo check --workspace`
- 后端测试：`cargo test --workspace`
- Release 构建：`cargo build --release --workspace`
- 前端构建：在 `frontend/` 执行 `npm run build`
- 完整发布：`pwsh ./build.ps1`

## 关键路径
- `crates/app/src/tools/`：内置文件与 shell 工具
- `crates/app/src/agent.rs`：Agent 循环与工具分发（run_chat/run_subagent + resume；ChatEvent 含 Cancelled）
- `crates/app/src/runs.rs`：任务持久化核心（RunManager 活跃注册表 + RunSink 事件出口：先写 run_events 落库拿 seq → 注入 seq 回写 → 广播）
- `crates/app/src/routes.rs`：HTTP API（含 /api/runs/* SSE/取消/active-run）
- `crates/app/src/db.rs`：runs/run_events 表 + 消息/会话/设置
- `frontend/src/`：React 前端（api.js 基于 EventSource 订阅 run 事件）
- `.pi/memory/`：Agent 私有项目事实与会话快照（不提交）

## 约定
- 会话 cwd 是文件和命令工具的执行隔离目录。
- **任务模型**：任务是一等公民（runs 表 + run_events 事件日志）；`POST /api/chat` 创建 run 立即返回 202（同 session 活跃 run 返回 409），后台任务执行；前端用 EventSource 订阅 `/api/runs/:id/events`（DB 重放 + 内存广播，event id=seq，Last-Event-ID 断点续传）；取消走 `POST /api/runs/:id/cancel`（协作式，工具跑完边界停止）。F5/切会话/断网不影响任务；**服务器重启自动续跑**（recover_runs 重建上下文）。
- `/api/tools` 返回内置工具清单，不存在插件注册接口。
- 详细项目事实见 `.pi/memory/facts.md`。

项目使用的外部库 https://github.com/64bit/async-openai