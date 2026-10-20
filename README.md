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
Cargo.toml / Cargo.lock        workspace = crates/common + crates/app
build.ps1 check.ps1            构建部署 / 静态门禁（见上文用法）
AGENTS.md                      工作区级硬约束，每轮无条件生效
assets/app-icon.ico            前端桌面壳（Pake）图标

crates/common/                 跨 crate 共享类型：ToolDef、ExecuteResponse、ImagePart

crates/app/src/
  main.rs                      启动装配、周期维护、mcp/plugins 指纹热重载、
                               spec-kit 快照自动检查、局域网监听自愈、recover_runs 任务恢复
  agent/                       agent 循环（run_dispatch / run_exec / 工具轮执行）、
                               build_system_prompt、事件类型 chat_event、压缩 compaction
  system_prompt.rs             ContextBuilder：首轮 context 段（可用技能 / lazy MCP / 可用命令 / spec-kit 快照 / 工作区不存在）
  prompt_render.rs             系统提示词模板渲染：{{env}} / {{project_context}} 替换 + 缺失段补齐
  identity.rs                  外部身份与追加指令的加载（项目优先、全局兜底）
  resources/                   内置模板：prompt/mode|agent/*.md（每模式/类型完整提示词）、
                               rules/*.md（内置规则，按 frontmatter 区分注入；index 的落盘供按需读取）、
                               speckit/**（SDD 流程用的 spec-kit 快照：上游模板 + 流程细则，按指令引用注入，
                               由首轮上下文给路径后按需读取），均 include_str! 编译期内嵌
  llm/ context/ thinking/      上游流式调用与错误分类、自动压缩、思考等级收敛与格式
  settings/ session_models.rs subagent_models.rs   模型配置与用途解析链、按会话/按类型选模型
  model_catalog.rs             models.dev 模型目录缓存（设置页自动填充的上游事实源）
  runs/ db/                    任务生命周期（RunManager / RunSink）与 SQLite 存储、恢复查询
  routes/                      HTTP 面（含 runs / sessions / settings / tools / health 等）
  health/                      /api/health 的真实读数（探针失败即 503，不硬编码）
  tools/ tool_catalog.rs run_mode.rs modes.rs   内置工具分发；schema 缓存与装配；模式定义与
                               进缓存前的门禁（roster 白名单 + 只读模式，下发/执行共用一处判据）
  spec_kit.rs                  内置 spec-kit 快照：层叠读侧、启动落盘、自动周期检查（条件请求 + 退避）、
                               从上游手动刷新、首轮段正文
  commands.rs                  命令机制：人机双入口的流程指引（内置 + 全局 + 项目级；`when` 触发条件）
  rules/                       AGENTS.md + .coder/rules/ 采集；记忆与根目录索引
  agents.rs skills.rs subagent/   内置两类子代理（general/explore）与自定义；技能；派发、记录与恢复
  mcp/ plugins/                外部工具来源（MCP 走 JSON-RPC，插件走纯 REST 三端点）
  snapshots/ ask/ plan/ finish/   任务级文件快照与撤销；阻塞式提问；计划；结束任务
  goal/                        长期目标：跨多轮自动推进、finish_goal 完成出口、目标内提问短超时
  autopilot/                   无人值守任务与结果落盘、遗留任务回收
  workspaces.rs folders.rs pins.rs title.rs   工作区、目录、置顶别名、会话标题生成
  hot_reload.rs paths.rs state.rs text.rs frontmatter.rs auth.rs clock.rs win_dialog.rs
                               配置指纹监测、数据目录、共享状态、文本截断、元数据解析、
                               局域网口令与访问令牌、时钟、系统对话框
  logging.rs                   日志落盘：stdout + `<数据目录>/logs/coder.log` 双写，
                               按天轮转、按 LOG_KEEP_DAYS 由周期维护删除（磁盘有界）
  （各模块的 #[cfg(test)] mod tests 与 test_support.rs 为测试脚手架）

frontend/                      React 前端（JS/JSX，**没有编译期标识符检查**）
  src/                         界面与纯逻辑，同名 *.test.mjs / *.e2e.mjs 与之并排
                               （设置页两个分区共用的作用域件：settingsScope.jsx 控件 +
                                 scopeGroups.js 分层/可编辑判据，各分区不得再抄一份）
  scripts/                     静态检查：check-imports / check-unused-imports /
                               check-undefined / check-tdz（由 npm test 串联执行）
  dist/                        vite 产物，经 rust-embed 编进 exe（故已 gitignore）

docs/                          面向人的文档；索引与分层职责见 docs/README.md
.specify/                      本仓自己的 SDD 产物：memory/constitution.md（项目宪法，每轮注入）
                               + templates/（模板，项目拥有）
specs/                         特性规范过程稿（spec.md / plan.md / tasks.md）。**本仓已清空**：长期知识已转写进
                                .coder/rules/ 与 .coder/memory/；内置 spec-kit 快照仍按同一目录结构产出
.coder/rules/                  规则（祈使句，每轮注入）
.coder/memory/                 跨会话事实缓存（提示词里只注入介绍行，正文按需读）；archive/ 存历史转录
.coder/agents/                 本仓自定义子代理类型（如 reviewer）
.coder/modes/                  本仓自定义运行模式（项目级；全局层在数据目录 modes/）
```

`target/`、`dist/`、`.tmp/`、`node_modules/`、`*.db` 均由 `.gitignore` 排除，不要提交。

## 文档从哪儿读

- **改代码前先读**（代码怎么分层、一次任务怎么跑完、该往哪改）→ [`docs/DESIGN-architecture.md`](docs/DESIGN-architecture.md)
- **东西在哪**（模块清单）→ 本文件上面的「目录结构」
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
