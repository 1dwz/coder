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
pwsh ./check.ps1        # 静态门禁（10 步，见下）：fmt / clippy / Rust 测试 / tsc / 前端契约 / e2e / 构建 / audit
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
`npm test` / `npm run test:e2e` / `npm run build` / `cargo audit` / 供应链分流判据 /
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
tools/ui-hierarchy-probe.mjs   UI 层级探针（真实 Chrome）：命令卡折叠高度 / 诊断折叠 / placeholder 颜色
tools/theme-probe.mjs          主题入口探针（设置页切换 / 顶栏无主题控件 / 持久化）
tools/osc-probe.mjs            ANSI 净化探针（OSC 超链接 / OSC 标题 / CSI 必须剥净，正文不得被吞）
tools/make-osc-probe-file.py   造 osc-probe 需要的样本文件（含 OSC 8 / BEL / CSI）
tools/prune-target.ps1         构建缓存回收（见 `.coder/rules/长期维护规程.md` 七）
tools/e2e/coder-e2e.mjs        真实端到端：新产物 + mock LLM 走完整任务链路（build.ps1 自动跑）
tools/llm-mock/                内置 LLM 测试套件二进制（OpenAI/DeepSeek/Anthropic/Ollama + 场景注入）
AGENTS.md                      工作区级硬约束，每轮无条件生效
assets/app-icon.ico            前端桌面壳（Pake）图标

crates/mdtable/                独立小工具 `mdtable`：Markdown（GFM）表格 → CSV（CLI，不被 app 依赖）

crates/app/src/
  lib.rs                       库根：全部模块声明与 `run`（转调 boot::run）；60+ 个测试模块随 lib 编译，
                               `cargo test -p app --lib` 是单测入口
  main.rs                      进程入口薄壳（bin）：只有 `#[tokio::main]` + 调 `coder_app::run`
  app.rs                       http_app（路由合并 + 中间件）、请求体上限（MAX_REQUEST_BODY_BYTES）、
                               抽取器错误 JSON 化（jsonify_extractor_errors）、
                               serve_swappable（可换监听的 accept 循环）、监听地址/端口、防火墙放行
  boot.rs                      run（进程主体：日志/panic hook/参数分流）、bootstrap、recover_after_restart、
                               周期维护（spawn_maintenance /
                               maintenance_round）、长期目标轮级重试、常驻任务名与间隔常量
  watch.rs                     mcp / plugins 指纹热重载、局域网监听自愈（LanListener / lan_listener）
  runner.rs                    启动恢复：上次中断遗留的 running/pending 任务重新调度
  cli.rs                       CLI 参数（--version / --help；已删参数报错退出）
  agent/                       agent 循环（run_dispatch / run_exec / 工具轮执行）、
                               build_system_prompt、压缩 compaction；子模块按关心点切：
                               round_support（续写提示 / 收尾结果判定与 carry 落库 / 注入标记）、
                               system_assembly（system 与首轮上下文的装配入口）、
                               context_assembly（历史重建 / 上下文段与插入消息注入）
  system_prompt.rs             上下文段（Section + render_sections）：技能 / lazy MCP / 命令三段
                               每轮进 <capabilities>，工作区不存在提示走首轮 user 消息
  prompt_render.rs             system 装配：minijinja 模板渲染 + env 段生成 + 模型热切换时的 env 刷新
  prompt_builtin.rs            内置提示词与内置正文（身份 DEFAULT_ROLE / TEMPLATE）；
                               身份正文住同目录的 prompt_builtin/Default.md（include_str! 内嵌），
                               内置模式正文住 prompt_builtin/roles/*.md（一角色一份）
  rules/builtin/base/          基础规则 BaseSystemRules（记忆 / 规则引擎 / AGENTS.md / 子代理 /
                               工具协议 / 执行纪律），进 system 的 base 段，先于角色
  event.rs                     前后端事件契约（ChatEvent）与终态帧构造——跨层契约，
                               不依赖任何业务实现（从 agent/ 迁出，见 lib.rs 的模块注释）
  http_respond.rs              HTTP 响应构造与错误出口（auth 与 routes 共用）
  llm/ context/ thinking/      上游流式调用与错误分类、自动压缩、思考等级收敛与格式；
                               llm/tokens.rs 是启发式 token 估算的唯一实现
  settings/ session_models.rs   模型配置与用途解析链、按会话选模型
  runs/ db/                    任务生命周期（RunManager / RunSink）与 SQLite 存储、恢复查询
  subagent.rs                  队友（持久子会话）：request_teammate / assign_task / wait_teammate /
                               list_teammates / dismiss_teammate + 终态回注。队友就是独立会话里的
                               普通 run，续接在同一子会话里再建 run，派发经
                               RunManager 登记的启动回调（不直接依赖 agent/，否则成环）
  routes/                      HTTP 面（含 runs / sessions / settings / tools / health 等）
  health/                      /api/health 的真实读数（探针失败即 503，不硬编码）
  tools/ tool_catalog.rs        内置工具分发；schema 缓存与装配；下发/执行共用一处门禁
                               （工作区只读回退）。tasks/ 内部按关心点切：
                               生命周期（注册表 / 看门狗 / 终态）、tools（四个工具入口）、
                               view（渲染与输出窗口切分）
  pipeline.rs                  工具能力门禁（工作区不存在⇒只读）：装配期与执行期共用的
                               唯一判据（装配期在 tool_assembly::apply_pipeline）
  encoding.rs / glob.rs / tool_schema.rs   通用小工具：编码探测与转换、Glob 匹配、
                               工具参数 schema DSL——纯函数，不依赖任何业务模块
  tool_assembly.rs             工具集合装配（条件性追加 / 下发闸门）：认识每个工具定义
                               所在的模块；目录只管命名空间与 schema 缓存
  identity.rs                  主 agent 身份正文：角色（Agents/<id>.md 或 Zoo-Code customModes YAML）
                               / 内置 Coder（id coder）
  roles.rs                     角色 / 模式池：12 个内置模式、Agents 目录装载、解析层别名、
                               groups 能力组（ToolPolicy 在装配期与执行期共用一份判据）
  roles/import.rs              Zoo-Code `customModes` YAML 的解析（roleDefinition / whenToUse /
                               description / customInstructions / groups / fileRegex /
                               allowedMcpServers）
  roles/manage.rs              角色文件生命周期：Zoo-Code YAML 导入 / 单模式导出 / 外部角色删除
  commands.rs                  命令机制：人机双入口的流程指引（全局 + 项目级两层；`when` 触发条件）
  rules/                       AGENTS.md + .coder/rules/ 采集；记忆与根目录索引。
                                全局层是 <数据目录>/rules/（只有用户自己的规则）；旧版释放到
                                那里的 coder-*.md 副本由 rules/legacy.rs 启动时清掉
  memory.rs                    记忆库：跨会话的事实缓存，两层（工作区 `.coder/memory/` / 全局）
  skills.rs                    技能（两层：工作区 .coder/skills / 全局）
  mcp/ plugins/                外部工具来源（MCP 走 JSON-RPC，插件走纯 REST 三端点）
  ask/ finish/ todo.rs         阻塞式提问；结束任务；结构化待办（右栏「待办」块的数据源）
  goal/                        /goal 持久目标（移植自 codex）：状态机、自动续跑、预算记账、
                               get_goal / create_goal / update_goal 三个工具；表在 db/goals.rs
  schedule/                    定时任务：「路径 + 指令 + 排期」到点开一轮普通任务。
                               cron/ 是 5 字段表达式的解析与下一次时刻（含单测），
                               run_due 到点建会话 + 建 run（经 RunManager 派发）；
                               常驻循环在 boot.rs，表在 db/scheduled.rs
  workspaces.rs folders.rs pins.rs title.rs   工作区、目录、置顶别名、会话标题生成
  git/                         工作区 git 读数（右栏「Git」块的数据源，只读、有界、不写盘）
  polish.rs                    指令优化：输入区「优化指令」按钮的后端（一次非流式调用，
                               上下文 = AGENTS.md + 规则 + 记忆索引 + 最近对话尾段）
  resident.rs                  常驻后台任务的自愈与存活观测（panic 接管 + 停摆判据）
  panic_guard/                 线程级 panic 隔离（一个任务炸掉不得带走整个进程）
  tempfiles.rs                 临时落盘的按时间窗回收（唯一实现）
  hot_reload.rs paths.rs state.rs text.rs frontmatter.rs auth.rs clock.rs win_dialog.rs
                               配置指纹监测、数据目录、共享状态、文本截断、元数据解析、
                               局域网口令与访问令牌、时钟、系统对话框
  logging.rs                   日志落盘：stdout + `<数据目录>/logs/coder.log` 双写，
                               按天轮转、按 LOG_KEEP_DAYS 由周期维护删除（磁盘有界）
  tools/ahk_lsp/               AHK v2 静态诊断（内置语言服务）：assets 解包随仓分发的产物，
                               client 是 LSP 会话，mod 是工具定义与「写完 .ahk 自动报诊断」
  （各模块的 #[cfg(test)] mod tests 与 test_support.rs 为测试脚手架）

crates/app/resources/          不在 src 里的随二进制分发的运行时资源
  ahk-lsp/                     第三方产物（thqby 的 AutoHotkey v2 语言服务，LGPL-3.0）：
                               来源 / 提交号 / 校验值与义务见其中 NOTICE.md

frontend/                      React 19 + TypeScript 前端（vite）——**唯一**前端树
  src/app/                     应用外壳（App.tsx）与路由（routes.ts：URL 是唯一真相）
  src/ui/                      原子件（Box / Row / Bar / Badge / Button / Field / Modal /
                               Toolbar / ErrorBoundary）——**只接受 props**
  src/features/                按特性分：thread / composer / sidebar / panels / settings / goal
  src/api/                     唯一出网层（client.ts 的类型与路径契约 / sse.ts / types.ts）
  src/state/                   Query（服务端事实）/ Zustand（纯 UI）/ notify（提示条写入）
  src/styles/                  tokens.css（颜色唯一来源）+ base.css + feature/ 七片（@layer feature）
  src/**/*.test.ts(x)          vitest 用例（组件与纯逻辑）
  gates/                       门禁（`node gates/run-all.mjs`）+ 真实浏览器验收 dom-check.mjs
  dist/                        vite 产物，经 rust-embed 编进 exe（故已 gitignore）

旧前端树 `frontend-legacy/`（JS/JSX）已于 2026-10-29 整份删除，不要按它改代码。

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
