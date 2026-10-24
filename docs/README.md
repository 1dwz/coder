# 文档索引

本目录是**面向人**的文档。另有几处文档资产分工不同，别混用：

| 位置 | 定位 | 写法要求 |
| --- | --- | --- |
| `docs/`（本目录） | 解释「为什么这样设计」「怎么配」，给人读 | 设计决策 + 契约，可较长 |
| `AGENTS.md` + `.coder/rules/` | 工作区**硬约束**，每轮无条件生效 | 祈使句，可判定「做到没有」 |
| `.coder/memory/` | 跨会话的**事实缓存**（端口、路径、常量、踩过的坑） | 「适用条件 + 结论」；**内容不进提示词**，按需 `read_file` |

三层载体的分工（谁压谁、各写什么）见 [`.coder/rules/规则与记忆时效性.md`](../.coder/rules/规则与记忆时效性.md) 的
「三层载体的分工」表；规则每轮注入。

**更早的特性**：本仓曾走过 SDD 流程（产物在 `specs/`），该流程与其 spec-kit 快照已于 2026-10-22
整体移除；更早的特性产物的形式是 `DESIGN-*.md`。
能长期复用的知识（设计决策、根因、护栏、验证判据）已全部转写进 `.coder/memory/` 的对应主题文件
与 `.coder/rules/`——记忆条目里指向「当时的取证」的句子就是它们留下的结论。

同一事实只保留一个权威位置。`docs/` 与 `.coder/memory/` 重叠时：
**会随改动漂移的具体值**（端点键名、常量数值、测试用例数、界面入口）以记忆/代码为准，
`docs/` 只留设计意图并指过去；反之，面向用户的完整能力说明以 `docs/CONFIGURATION.md` 为准。

## 阅读顺序

- 想知道**能配什么、怎么配** → [`CONFIGURATION.md`](./CONFIGURATION.md)（唯一入口，按 § 分主题）
- 想知道**代码怎么分层、一次任务怎么跑完、该往哪改** → [`DESIGN-architecture.md`](./DESIGN-architecture.md)（架构总览，**改代码前先读这篇**）
- 想改**主 agent 的 system** → `CONFIGURATION.md` 的「单系统提示词」一节（§2.9），即 `.coder/system.md` + `.coder/append_system.md`
- 想知道**人机都能触发的命令（/命令名 / `use_command`）怎么用、怎么自己加** → `CONFIGURATION.md` §5.5；设计与取舍见 `DESIGN-commands.md`
- 想知道**本仓某个特性当时要做什么 / 怎么验收的** → `.coder/memory/` 里对应主题文件（`specs/` 已不再保留过程稿）
- 想接一个**自己的插件** → [`PLUGIN-API.md`](./PLUGIN-API.md)（纯 REST 三端点契约 + 可跑参考实现）
- 想给 agent **加一种子代理类型** → [`USAGE-agents.md`](./USAGE-agents.md)
- 想看某块**为什么这么设计 / 当时否掉了什么** → `DESIGN-*.md`（见下表，注意各自的时效定位）

## DESIGN-\* 各篇的定位（现状描述 vs 历史记录）

| 文件 | 讲什么 | 时效 | 权威让给 |
| --- | --- | --- | --- |
| `DESIGN-architecture.md` | **架构总览**：分层与职责边界、一次任务从提交到收尾的完整链路、事件契约、启动与四个常驻任务、扩展点落点表、三条不变式 | **现状描述** | 全部可变具体值（端点键名、常量、用例数、界面入口）见代码与 `.coder/memory/`；配置用法见 `CONFIGURATION.md`；模块清单见根 `README.md`「目录结构」 |
| `DESIGN-task-persistence.md` | 任务与 SSE 连接解耦、F5 不杀任务、事件日志持久化 | 设计已实现；§9「实施步骤」与 §9.5 回顾段是**历史记录** | 表结构与回收策略见 `.coder/memory/database-schema.md`、`agent-run-lifecycle.md` |
| `DESIGN-frontend-foreground.md` | 页面可见性判定、事件流自愈、后台完成提醒 | 主体仍有效 | 可变契约（端点键名、用例数）见 `.coder/memory/前端前台后台同步.md` |
| `DESIGN-model-settings.md` | 模型用途绑定 + 思考配置 + 设置页重构的决策过程 | **需求与决策有效**；文内的界面快照与逐项行号已过期 | 思考等级与用途解析链见 `CONFIGURATION.md` §1.1.1 / §1.1.2 与 `.coder/memory/模型配置与用途绑定.md` |
| `DESIGN-dynamic-mcp-plugin-lifecycle.md` | 工具 schema 缓存与 MCP/插件运行期启停 | 缓存与生命周期语义有效；「整轮冻结」那条**已被推翻**，文内已就地标注现行做法 | 热重载与生效方式见 `.coder/rules/系统指令构建.md`、`mcp配置字段.md` |
| `DESIGN-system-instruction.md` | 单系统提示词：minijinja 模板编排六个变量（身份 / 行为契约 / 工程事实 / 规则 / 记忆 / 环境）、项目覆盖只换 `role`（`.coder/system.md` > `.pi/system.md`）+ `.coder/append_system.md`、内置正文全在 `prompt_builtin.rs`、子代理同模板换角色、规则/记忆注入、`/api/prompt`（带 `role_source`）与 `/api/prompt/preview` | **现状描述**（2026-10-23 起） | 权威实现：`crates/app/src/prompt_render.rs`、`prompt_builtin.rs`、`identity.rs`、`agent/mod.rs::render_system`；硬红线见 `.coder/rules/系统指令构建.md` |
| `DESIGN-goal.md` | 长期目标（goal）：一个 goal 轮 = 一个普通 run、`goals` 表与单活索引、`supervise` 续跑/终止决策与在 `finalize_run` 里的顺序、`finish_goal` vs `finish_task`、提问短超时、重启恢复、前端目标条/结论卡 | **现状描述** | 可变值（设置键名、常量、端点、界面入口）见代码与 `.coder/memory/`；架构链路见 `DESIGN-architecture.md` §3.4 / §3.5 |
| `DESIGN-commands.md` | **命令机制**：为什么与技能分开、`when` 触发条件为何是「主动路由」的全部依据、人机双入口怎么共用一份定义、同名时技能优先、`external` 闸门 | **现状描述** | 命令条数、常量与端点字段见代码与 `.coder/memory/命令机制.md`；使用者用法见 `CONFIGURATION.md` §5.5 |
| `DESIGN-codex-parity.md` | **codex 对标矩阵**：12 个机制的「codex 语义 vs 本仓现状（文件:行号）→ 差距 → 结论 → 落点工作项」；含「明确不做」两条（OS 级沙箱 / 网络默认禁用）的理由与重新评估条件、实施顺序与依赖链、未取证的假设清单 | **现状描述** | codex 侧事实唯一来源是 `.tmp/codex-mechanisms.md`（不随仓库发布，需重新取证时按该文件的克隆口径重做）；本仓可变值（行号、常量）以代码为准 |

`research/` 下的 `pi-reference.md`（pi 的分层提示词与压缩机制）是**外部项目调研存档**
（第三方实现的参考笔记），不是本仓现状说明：本仓若与之不同，以本仓代码为准。
模式系统的调研存档（`mode-system-survey.md` / `mode-systems-design-patterns.md`）已随模式系统
删除一并移除，避免用历史设计误导当前实现。

## 命名约定

- `CONFIGURATION.md` / `PLUGIN-API.md` / `USAGE-agents.md`：面向使用者的说明书，前缀表达读者意图。
- `DESIGN-<主题>.md`：设计记录。**新写的设计文档必须带 `DESIGN-` 前缀**，并在上表登记一行，
  同时写明它是「现状描述」还是「历史记录」——两者混在一起会让后来者把过期快照当事实。
- `research/`：外部调研存档，不参与现状判定。

**不要为了「名字整齐」重命名既有文件**：文件名与 §号同样是交叉引用锚点——
`AGENTS.md`、`.coder/rules/`、`.coder/memory/`、`crates/app/src/routes/mod.rs` 的注释，
以及 `frontend/src/uiCopy.test.mjs` / `runChanges.test.mjs` 里写死的
`../../docs/CONFIGURATION.md` 路径都按字面寻址。改名会让这些引用静默失效，
而断言存在性的测试不一定变红。

## 三篇的分工边界（避免重复表述）

同一件事不要写三遍；三处的职责是这样切的：

- **`README.md`「目录结构」** —— 回答「**东西在哪**」：文件/目录的清单与一句话说明。
- **`DESIGN-architecture.md`** —— 回答「**为什么这么切、运行时怎么连起来、该往哪改**」：
  跨模块的链路与不变式，不列逐个文件。
- **`CONFIGURATION.md`** —— 回答「**用户能配什么**」：面向使用者的能力说明。

新增模块时改 `README.md` 的清单；改变模块间的契约或顺序时改 `DESIGN-architecture.md`。

## 改代码时的文档同步义务

以下位置由**测试**钉住，改了对应行为而没改文档，门禁会红：

- `frontend/src/uiCopy.test.mjs`：`CONFIGURATION.md` §1.5 必须写明「工作目录不是沙箱」与「唯一的安全措施是访问口令」。
- `frontend/src/runChanges.test.mjs`：`snapshots.rs` 里每种 `kind` 都必须在 `CONFIGURATION.md` 出现。

其余无门禁的事实（端口、端点、常量、界面入口）靠自觉：改动后在本目录与 `.coder/rules/`、
`.coder/memory/` 内**检索旧值字面量**并同步，见 `.coder/rules/规则与记忆时效性.md`。
