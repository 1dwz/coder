# coder

Windows 上的自托管 AI 编程服务器：Rust（axum + SQLite）后端 + React 前端，前端经 rust-embed
编译进单个 `coder.exe`，浏览器打开 `http://127.0.0.1:7610` 即用。任务在**服务端**执行并全程落库，
刷新页面 / 切会话 / 断网都不会杀任务；进程重启后未完成任务自动续跑。

## 快速开始

```powershell
pwsh ./check.ps1        # 静态门禁：fmt / clippy / Rust 测试 / 前端契约 / 前端 e2e / 前端构建
pwsh ./build.ps1        # 构建并组装 dist/coder（前端 vite + 后端 release）
cd dist\coder; .\coder.exe
```

- 打开 `http://127.0.0.1:7610`。未配置模型时进入 **mock 模式**（回复列出已注册工具），开箱可跑。
- 配模型：设置 → 模型，填 Base URL / API Key / 模型 ID（详见 `docs/CONFIGURATION.md` §1）。
- 只想改后端时跳过前端：`pwsh ./build.ps1 -SkipFrontend`。
- 无人值守（headless）：`coder --unattended --cwd <dir> --task <text>`；HTTP 侧见 §3。

常用开关（`check.ps1`）：`-Fast` 只跑 fmt+clippy、`-Backend` 只跑 Rust 三项、`-Frontend` 只跑前端、
`-E2E` 追加要打本地 LLM 网关的端到端用例（默认不跑，避免把「环境没准备好」混进退出码）。
退出码 = 失败步骤数，0 为全绿。

## 端口与数据

| 项 | 值 |
| --- | --- |
| HTTP 监听 | 默认 `127.0.0.1:7610`，`CODER_PORT` 覆盖；`lan_enabled` 打开后绑 `0.0.0.0` 并要求访问口令 |
| 工作区根 | 进程工作目录，`CODER_PROJECT_DIR` 覆盖 |
| 数据目录 | 默认 `%APPDATA%\coder`，`CODER_DATA_DIR` 覆盖；数据库是该目录下的 **`data.db`**（不是 `coder.db`） |
| 健康读数 | `GET /api/health`（全部真实探测；降级时返回 503 但响应体仍是完整读数） |

## 目录结构

```text
crates/common/        工具定义与共享类型（ToolDef 等）
crates/app/src/       后端主体
  main.rs             启动、周期维护、mcp/plugins 热重载、局域网监听自愈、任务恢复调度
  agent/              agent 循环、系统提示词组装、事件与工具轮执行
  core_directives.rs  「核心指令」段（行为内核，代码固化，外部不可覆盖）
  hard_facts.rs       「工程事实」段（路径/上限/生效方式，代码固化）
  system_prompt.rs    SystemPromptBuilder：system 段与首轮 context 段
  llm/ context/ thinking/ settings/   上游调用、压缩、思考等级、模型配置
  runs/ db/ snapshots/ ask/ plan/ finish/  任务生命周期、存储、撤销、交互工具
  tools/ rules/ agents/ skills/ subagent/  内置工具、规则/记忆、子代理类型、技能、派发
  mcp/ plugins/ tool_catalog.rs tool_policy.rs run_mode.rs   外部工具与两道闸门
  routes/ health/ autopilot/ workspaces/ identity/ title/    HTTP、自省、无人值守
crates/app/resources/system-instruction.xml   内置身份 `<role>`（改它必须重新构建）
frontend/             React 前端（JS/JSX，无编译期标识符检查）
  src/                界面与逻辑 + 同名 *.test.mjs / *.e2e.mjs
  scripts/            静态检查：check-imports / check-unused-imports / check-undefined / check-tdz
docs/                 面向人的文档，索引见 docs/README.md
AGENTS.md             工作区级硬约束（每轮无条件生效）
.coder/rules/         规则（祈使句）；.coder/memory/ 跨会话事实缓存
assets/app-icon.ico   前端桌面壳（Pake）图标
build.ps1 check.ps1   构建 / 静态门禁
```

`target/`、`dist/`、`.tmp/`、`node_modules/`、`*.db` 均由 `.gitignore` 排除，不要提交。

## 文档从哪儿读

- **能配什么、怎么配** → [`docs/README.md`](docs/README.md)（索引）→ [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md)
- **写自己的工具插件**（纯 REST 三端点，任何语言）→ [`docs/PLUGIN-API.md`](docs/PLUGIN-API.md)
- **加一种子代理类型** → [`docs/USAGE-agents.md`](docs/USAGE-agents.md)
- **为什么这样设计** → `docs/DESIGN-*.md`（注意每篇顶部的时效定位）
- **构建 / 自迭代 / 7x24 约束** → `.coder/rules/`

同一事实只保留一个权威位置：会漂移的具体值（端口、端点、常量、界面入口）以代码与
`.coder/memory/` 为准，`docs/` 只留设计与契约。改完代码要回工作区检索旧值并同步，
见 `.coder/rules/规则与记忆时效性.md`。

## 运行与部署的特别注意

本仓库的部署走「外部看门狗」：`build.ps1` 只编译并写出 `dist/coder/coder.exe.new`，
**替换 `coder.exe` 与重启进程由仓库外的 `RoboTask.exe` 看门狗自动完成**。不要手工替换或重启
`coder.exe`（会与看门狗争抢文件）；重启会中断正在跑的任务，而 `recover_runs` 会把它们接着跑完。
细节见 `.coder/rules/build-test.md`。
