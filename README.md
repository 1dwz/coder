# coder

本地 AI 编程助手：Rust/Axum 后端 + React/Vite 前端。

核心能力：

- **Agent 循环**：多轮工具调用，文件与 shell 工具直接编译进 `crates/app`（无外部插件进程）。
- **任务一等公民**：`runs` 表 + `run_events` 事件日志，`POST /api/chat` 立即返回 202，后台执行；前端用 EventSource 订阅事件（DB 重放 + 内存广播，断点续传）；F5/切会话/断网/服务器重启均不影响任务（自动续跑）。
- **子代理**：`spawn_subagent` 并发派发独立子任务，独立会话与工具，主会话通过事件窗口观察子代理工具调用。
- **多角色指令扮演**：`.coder/roles/<角色名>.md` 定义角色的通用/专属指令；主 agent 注入通用指令（末尾 user 消息 + 指纹标记），子代理注入完整指令。
- **MCP 客户端**：连接外部 MCP server（stdio 子进程 / streamable HTTP），工具以 `<server>__<tool>` 注入 agent 循环。
- **上下文压缩**：摘要 + 替换语义（`superseded_by`），前缀复用命中上游 KV cache。

## 环境要求

- Rust（stable，edition 2021）
- Node.js / npm（构建前端）
- PowerShell 7（发布脚本）

## 构建与运行

```pwsh
# 完整发布（前端 + 后端 + 组装 dist/coder）
pwsh ./build.ps1

# 仅后端
cargo build --release --workspace

# 前端
cd frontend; npm install; npm run build
```

启动后访问 http://127.0.0.1:7610 。数据目录为全局 `%APPDATA%\coder`（data.db / mcp.json / skills / roles）。

## 开发命令

```pwsh
cargo check --workspace
cargo test  --workspace
```

## 目录结构

| 路径 | 说明 |
| --- | --- |
| `crates/app/src/agent.rs` | Agent 循环与工具分发（run_chat/run_subagent + resume） |
| `crates/app/src/runs.rs` | 任务持久化核心（RunManager + RunSink 事件出口） |
| `crates/app/src/subagent.rs` | 子代理执行器（subagent_runs 表） |
| `crates/app/src/roles.rs` | 多角色指令扮演与注入边界 |
| `crates/app/src/mcp.rs` | MCP 客户端管理器 |
| `crates/app/src/routes.rs` | HTTP API |
| `crates/app/src/db.rs` | SQLite：runs/run_events/消息/会话/设置 |
| `crates/app/src/tools/` | 内置文件与 shell 工具 |
| `frontend/src/` | React 前端 |
| `docs/` | 设计与使用文档 |
| `.coder/roles/` | 角色定义 |

## 文档

- `AGENTS.md`：项目索引与约定
- `docs/CONFIGURATION.md`：配置说明
- `docs/USAGE-roles.md`：角色使用说明
- `docs/DESIGN-task-persistence.md`：任务持久化设计

## 致谢

LLM 调用基于 [async-openai](https://github.com/64bit/async-openai)。
