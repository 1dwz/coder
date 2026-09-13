# coder

本地 AI 编程助手：Rust/Axum 后端 + React/Vite 前端。

核心能力：

- **Agent 循环**：多轮工具调用，文件与 shell 工具直接编译进 `crates/app`（无外部插件进程）。
- **任务一等公民**：`runs` 表 + `run_events` 事件日志，`POST /api/chat` 立即返回 202，后台执行；前端用 EventSource 订阅事件（DB 重放 + 内存广播，断点续传）；F5/切会话/断网/服务器重启均不影响任务（自动续跑）。
- **子代理**：`spawn_subagent` 并发派发独立子任务；内置 `general`（通用）/ `research`（研究分析）两类，并支持 `.coder/agents/<类型名>.md` 自定义类型（frontmatter 元数据）。
- **身份定制**：`.coder/system.md` 替换内置角色段（身份与目标），`.coder/system_append.md` 追加「自定义指令」段；内置系统指令固定文案收敛于单一 XML（见下）。
- **外部工具**：MCP 客户端（stdio / streamable HTTP，工具全名 `<server>__<tool>`）+ HTTP 工具插件（纯 REST 三端点，任意语言可实现，工具全名 `<plugin>__<tool>`），与内置工具并列注入 agent 循环。
- **上下文压缩**：摘要 + 替换语义（`superseded_by`），摘要请求前缀复用命中上游 KV cache。
- **图片输入**：输入框拖拽 / `Ctrl+V` 粘贴图片，经 `POST /api/chat` 的 `images` 字段投喂视觉模型。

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

启动后访问 http://127.0.0.1:7610 。

## 配置与数据目录

配置与数据分两处：

**1. 全局数据目录**（默认 `%APPDATA%\coder`，即 `C:\Users\<用户名>\AppData\Roaming\coder`）：

```text
%APPDATA%\coder\data.db            SQLite（会话 / 消息 / 任务 / 设置）
%APPDATA%\coder\mcp.json           MCP server 配置
%APPDATA%\coder\plugins.json       HTTP 工具插件配置
%APPDATA%\coder\skills\            技能目录（每技能一个子目录，含 SKILL.md）
%APPDATA%\coder\system.md          全局默认身份文件
%APPDATA%\coder\system_append.md   全局系统指令追加段
%APPDATA%\coder\agents\            全局子代理类型（每类型一个 <类型名>.md）
%APPDATA%\coder\autopilot\         无人值守产物
```

可用环境变量 `CODER_DATA_DIR` 覆盖为任意目录（测试 / 多实例隔离）。类 Unix 平台默认为 `$XDG_DATA_HOME/coder`（未设置则 `~/.local/share/coder`）。

**2. 项目级配置** `<工作区>/.coder/`：

```text
<工作区>/.coder/system.md            项目级默认身份（优先于全局 system.md）
<工作区>/.coder/system_append.md     项目级系统指令追加段（优先于全局）
<工作区>/.coder/agents/<类型名>.md   项目级子代理类型（优先于全局 agents）
<工作区>/.coder/rules/              项目级规则（目录下全部文件按名排序载入）
```

工具插件的连接上下文经请求头 `X-Coder-Session-Id` / `X-Coder-Cwd` / `X-Coder-Var-<key>` 主动发送，模型不构造这些参数。

> 本项目自身的 `.coder/` 与 `.pi/memory/` 不纳入版本控制（见 `.gitignore`）。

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
| `crates/app/src/agents.rs` | 子代理类型注册表（内置 general/research + `.coder/agents` 自定义） |
| `crates/app/src/system_instruction.rs` | `system-instruction.xml` 手写解析器（version 2 契约） |
| `crates/app/src/system_prompt.rs` | 系统提示词组装（身份段 + 行为规范分段 + 上下文段预算） |
| `crates/app/src/identity.rs` | 身份与追加段载入（`.coder/system.md` / `system_append.md`） |
| `crates/app/src/mcp.rs` | MCP 客户端管理器 |
| `crates/app/src/plugins.rs` | HTTP 工具插件管理器 |
| `crates/app/src/routes.rs` | HTTP API |
| `crates/app/src/db.rs` | SQLite：runs/run_events/消息/会话/设置 |
| `crates/app/src/tools/` | 内置文件与 shell 工具 |
| `frontend/src/` | React 前端 |
| `docs/` | 设计与使用文档 |

## 文档

- `AGENTS.md`：项目索引与约定
- `docs/CONFIGURATION.md`：配置说明（LLM / 压缩 / 无人值守 / 子代理 / 规则 / 工具 / MCP 与插件 / 环境变量 / 构建）
- `docs/DESIGN-system-instruction.md`：内置系统指令（version 2）设计
- `docs/DESIGN-task-persistence.md`：任务持久化设计
- `docs/USAGE-agents.md`：子代理类型使用说明
- `docs/PLUGIN-API.md`：HTTP 工具插件契约

## 致谢

LLM 调用基于 [async-openai](https://github.com/64bit/async-openai)。
