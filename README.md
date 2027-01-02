# coder 1.0

Windows 上的自托管 AI 编程服务器：Rust（axum + SQLite）后端 + React 前端，前端经 rust-embed
编译进单个 `coder.exe`，浏览器打开 `http://127.0.0.1:7610` 即用。任务在**服务端**执行并全程落库，
刷新页面 / 切会话 / 断网都不会杀任务；进程重启后未完成任务自动续跑。

- 版本：`coder --version`（唯一来源 `Cargo.toml`），或 `GET /api/health` 的 `version` 字段。
- 发版记录：[`CHANGELOG.md`](CHANGELOG.md)。
- **数据库升级走逐级迁移，不做归档重建**：`data.db` 的 `user_version` 低于代码的 `SCHEMA_VERSION`
  时，先落 `data.db.premigrate-<时间戳>` 快照（回滚点，不按数量回收），再逐级迁移；每级一个事务，
  失败回滚、库停在上一步，数据完好。版本比程序新或文件不是 SQLite 时拒绝启动并保留原文件。
  旧编号世代（v16/v17）不识别，只允许一次性人工归档重置。见 `docs/CONFIGURATION.md` §8.1。

## 快速开始

```powershell
pwsh ./check.ps1        # 静态门禁（10 步，见下）：fmt / clippy / Rust 测试 / tsc / 前端契约 / 构建 / audit / 供应链
pwsh ./build.ps1        # 云端编译（GitHub Actions）+ 下载 + 部署到 dist\coder（本机不跑 cargo）
cd dist\coder; .\coder.exe
```

- 打开 `http://127.0.0.1:7610`。未配置模型时进入 **mock 模式**（回复列出已注册工具），开箱可跑。
- 配模型：设置 → 模型，填 Base URL / API Key / 模型 ID（详见 `docs/CONFIGURATION.md` §1）。
- **默认编译在云端**（`build.ps1` → `tools/cloud-build.ps1`）：本地 release 编译会吃满 12 核、桌面卡顿，
  所以只推送与下载。`pwsh ./build.ps1 -WithGates` 连同门禁一起在云端跑（3 分片并行）；
  `pwsh ./build.ps1 -Local` 退回本机编译（诊断用，可配 `-SkipFrontend`）。
- 自动化：通过 HTTP API 提交任务（见 `docs/CONFIGURATION.md` §3）；进程只有一个入口（服务端）。

**门禁步骤只有一份实现**（`gates.ps1`，`check.ps1` 与本地编译路径都 dot-source 它）：
fmt / clippy / `cargo test -p app --lib` / `cargo test -p mdtable` / `npm run typecheck` /
`npm test`（前端 17 道门禁）/ `npm run build` / `cargo audit` / 供应链分流判据 /
`npm run test:audit`（清单与各步守什么见 `docs/CONFIGURATION.md` §9）。
云端门禁（`.github/workflows/gates.yml`）**直接调用 `check.ps1 -Shard N/M`**，不是另写一套——
两处各写一份必然漂移，而漂移的症状是「CI 绿、本地红」。
`pwsh ./build.ps1 -Local` 开工第一件事就是跑这份表（只排除「前端构建」——随后自己会跑一次），
**任一失败即中止，不编译**。所以 `check.ps1; build.ps1 -Local` 不会把测试跑两遍。

常用开关（`check.ps1`）：`-Fast` 只跑 fmt+clippy、`-Backend` 只跑 Rust、`-Frontend` 只跑前端、
`-E2E` 追加要打本地 LLM 网关的端到端用例（默认不跑，避免把「环境没准备好」混进退出码）。
退出码 = 失败步骤数，0 为全绿。

## 端口与数据

| 项 | 值 |
| --- | --- |
| HTTP 监听 | 默认 `127.0.0.1:7610`，`CODER_PORT` 覆盖；`lan_enabled` 打开后绑 `0.0.0.0` 并要求访问口令 |
| 会话 cwd（工作区根） | 每个会话自己的目录；规则 / 记忆 / 技能 / **项目级 `.coder/mcp.json`** 都按它解析（`CODER_PROJECT_DIR` 已不参与任何解析）；工具子进程 CWD 由调用方指定——两个根不要混用 |
| 数据目录 | 默认 `%APPDATA%\coder`，`CODER_DATA_DIR` 覆盖；数据库是该目录下的 **`data.db`**（不是 `coder.db`） |
| 健康读数 | `GET /api/health`（全部真实探测；降级时返回 503 但响应体仍是完整读数） |

## 目录结构

```text
Cargo.toml / Cargo.lock        workspace = crates/app + crates/mdtable
build.ps1                      默认云端编译 + 下载 + 部署（-Local 退回本机；-WithGates 云端门禁）
check.ps1                      静态门禁一键检查（步骤表与判据在 gates.ps1）
gates.ps1                      门禁步骤表与判据的**唯一实现**（本地脚本与云端 workflow 共用）
tools/cloud-build.ps1         云端编译驱动：推送 → 触发/等待 → 下载 → 三层校验 → 可选部署
.github/workflows/
  build-windows.yml           云端编译：frontend(ubuntu) → build(windows) → 冒烟 → artifact
  gates.yml                   云端门禁：frontend(ubuntu) → gate(windows) × 3 分片并行（check.ps1 -Shard）
tools/audit-branch-check.ps1   供应链扫描五分支判据的自检（七条真实输出，含事故原样）
tools/cdp-shot.mjs             真 Chrome 截图 + 页内执行 JS（CDP，不装 Playwright）：视觉验收与造多步操作的取证样本
tools/osc-probe.mjs            ANSI 净化探针（OSC 超链接 / OSC 标题 / CSI 必须剥净，正文不得被吞）
tools/make-osc-probe-file.py   造 osc-probe 需要的样本文件（含 OSC 8 / BEL / CSI）
tools/prune-target.ps1         构建缓存回收（见 `.coder/rules/长期维护规程.md` 七）
tools/e2e/coder-e2e.mjs        真实端到端：新产物 + mock LLM 走完整任务链路（build.ps1 自动跑）
tools/llm-mock/                内置 LLM 测试套件二进制（OpenAI/DeepSeek/Anthropic/Ollama + 场景注入）
AGENTS.md                      工作区级硬约束，每轮无条件生效
assets/app-icon.ico            前端桌面壳（Pake）图标

crates/mdtable/                独立小工具 `mdtable`：Markdown（GFM）表格 → CSV（CLI，不被 app 依赖）

crates/app/src/                后端：按子系统分目录；每个目录的 mod.rs 写职责与依赖方向
  main.rs                      bin 薄壳：#[tokio::main] + 调 coder_app::run
  lib.rs                       模块根：12 个子系统目录的 mod 声明 + run 入口；测试随 lib 编译
  boot/                        进程装配：app（HTTP 接线 / 请求体边界 / 监听 / 防火墙）、
                               启动编排与维护轮（mod.rs）、CLI、重启恢复、MCP/插件/监听巡检
  api/                         HTTP 面：routes/（一个关心点一个文件 + table 装配点）、
                               respond（状态码与错误出口）、health/（真实读数）
  contracts/                   跨层契约：ToolDef / ExecuteResponse / ImagePart、ChatEvent 与终态帧
  engine/                      任务执行：agent（轮次 / 工具轮 / 压缩 / 消息投影）、runs（活跃注册表 /
                               事件出口）、context、subagent、goal、schedule、ask / finish / todo、
                               background_inject、verification、file_edits
  prompt/                      模型看到什么：builtin（Default.md / mechanism.md / roles/*.md）/
                               rules（含 builtin/base/）/ memory / skills / commands / roles /
                               identity / system / render / touched
  model/                       模型调用：llm（流式 / 重试 / 错误分类 / token 估算）、thinking、
                               title（会话标题）、polish（指令优化）
  config/                      配置：settings（含模型发现）、session_models、session_roles
  integrations/                外部能力：mcp（JSON-RPC）、plugins（REST 三端点）、hooks（生命周期脚本）
  tools/                       内置工具与装配：fs / edit / search / exec / tasks / ahk_lsp / tavily / spill /
                               limit / presentation / registry / mcp_reconnect；catalog（schema 缓存）/
                               assembly（下发闸门）/ schema（DSL）/ pipeline（能力门禁）/ protocol
  workspace/                   工作区元数据：workspaces / folders / pins / git（只读）
  platform/                    基础设施：db（SQLite / 迁移）、logging、paths、clock、text、glob、
                               encoding、frontmatter、tempfiles、panic_guard、hot_reload、state、
                               session_slot、resident、win_dialog
  security/                    局域网口令与鉴权门（auth）、本地秘钥虚拟标识（tokens）
  test_support.rs              测试脚手架（#[cfg(test)]）
crates/app/resources/          随二进制分发的运行时资源
  ahk-lsp/                     第三方产物（thqby 的 AutoHotkey v2 语言服务，LGPL-3.0）：
                               来源 / 提交号 / 校验值与义务见其中 NOTICE.md

frontend/                      React 19 + TypeScript 前端（vite）——**唯一**前端树
  src/app/                     外壳：App.tsx（路由 / 主题 / 抽屉 / 设置弹窗）+ router / prefs / Gate
  src/api/                     出网层：client（唯一 fetch）/ sse（事件归约）/ types（DTO）
  src/state/                   hooks（轮询 / SSE 订阅与重拉）
  src/text/                    纯函数：fmt（格式化 / diff）/ md（Markdown 净化渲染）
  src/components/              kit.tsx（纯控件，只看 props）
  src/features/                chat（Chat / AskCard / Message / ToolCard / ReportCard / Composer / rows）/ sidebar /
                               panels（Aside）/ settings（Settings + sections/ + schedule-draft）
  src/styles/                  tokens.css（颜色唯一来源）+ base / shell / chat / tools / report /
                               composer / panels / settings 八片
  gates/                       17 道门禁（`node gates/run-all.mjs`；`audit.mjs` 单独跑，需网络）
  dist/                        vite 产物，经 rust-embed 编进 exe（故已 gitignore）

旧前端树 `frontend-legacy/`（JS/JSX）已删除；2026-12 重写把旧 `src/ui|live|lib` 与旧 `features`
子目录整体替换为上面的五层。`features` / `state` / `app` 等**目录名相同但内容不同**，
不要按旧树的文件名找代码；回滚点是 git tag `pre-frontend-rewrite`。

docs/                          面向人的文档；索引与分层职责见 docs/README.md
.coder/rules/                  规则（祈使句，每轮注入）
.coder/memory/                 跨会话事实缓存（提示词里只注入介绍行，正文按需读）
.coder/append_system.md        追加在 system 末尾（只作用于主 agent）
```

`target/`、`dist/`、`.tmp/`、`node_modules/`、`*.db` 均由 `.gitignore` 排除，不要提交。

## 文档从哪儿读

- **改代码前先读**（代码怎么分层、一次任务怎么跑完、该往哪改）→ [`docs/DESIGN-architecture.md`](docs/DESIGN-architecture.md)
- **东西在哪**（模块清单）→ 本文件上面的「目录结构」
- **能配什么、怎么配** → [`docs/README.md`](docs/README.md)（索引）→ [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md)
- **写自己的工具插件**（纯 REST 三端点，任何语言）→ [`docs/PLUGIN-API.md`](docs/PLUGIN-API.md)
- **为什么这样设计** → `docs/DESIGN-*.md`（注意每篇顶部的时效定位）
- **构建 / 自迭代 / 7x24 约束** → `.coder/rules/`

同一事实只保留一个权威位置：会漂移的具体值（端口、端点、常量、界面入口）以代码与
`.coder/memory/` 为准，`docs/` 只留设计与契约。改完代码要回工作区检索旧值并同步，
见 `.coder/rules/规则与记忆时效性.md`。

## 第三方组件

| 组件 | 版本 / 提交 | 许可证 | 用途与义务 |
| --- | --- | --- | --- |
| [thqby/vscode-autohotkey2-lsp](https://github.com/thqby/vscode-autohotkey2-lsp) | `v3.1.2`（`67c53b2`） | **LGPL-3.0** | `ahk_diagnostics` 与「写完 `.ahk` 自动诊断」用的语言服务产物，原样分发、未修改。许可证全文随仓分发；来源、校验值、重建命令与 LGPL 义务的履行方式见 [`crates/app/resources/ahk-lsp/NOTICE.md`](crates/app/resources/ahk-lsp/NOTICE.md) |

Rust / npm 依赖的许可证由各自的清单与锁文件给出，不在此表逐条罗列。

## 运行与部署的特别注意

本仓库的部署走「外部看门狗」：`build.ps1` 只编译并写出 `dist/coder/coder.exe.new`，
**替换 `coder.exe` 与重启进程由仓库外的 AutoHotkey 看门狗（`hotkey.ahk`，跑在
`AutoHotkey64.exe` 里）自动完成**。不要手工替换或重启
`coder.exe`（会与看门狗争抢文件）；重启会中断正在跑的任务，而 `recover_runs` 会把它们接着跑完。
细节见 `.coder/rules/build-test.md`。
