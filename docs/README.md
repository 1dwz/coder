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
- 想知道**有哪些运行模式** → `CONFIGURATION.md` 的「运行模式：多模式」一节（§2.9），或 `GET /api/modes`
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
| `DESIGN-system-instruction.md` | 系统提示词：模式/类型完整模板（`resources/prompt/**`，宿主替换 `{{env}}`/`{{project_context}}` 两处占位符，模板没写的段补在正文之后）、内置规则 index/full 分层注入与落盘、首轮 context 消息、`/api/prompt/preview`；工具专属规则下沉到工具 description；末节是**默认模式指令该写什么的逐条对照矩阵**（外部商业 agent 的每条行为条款 → 采纳 / 改造 / 不采纳 / 已有 + 落点） | 有效（矩阵已全部落地；门禁 `prompt_render.rs::空工作区默认system覆盖行为契约`） | 现行模型、载体清单与硬红线见 `.coder/rules/系统指令构建.md`；指令正文在 `crates/app/resources/{prompt,rules}/**` |
| `DESIGN-tool-registry-and-presets.md` | 工具注册表 / 执行流水线 / 声明式 preset（含 `minimal` 极简模式）的目标契约与迁移步骤 | **历史记录**：那次施工的流程与当时的目标；`preset.rs::Preset` / `RunMode::Preset` 已被多模式系统取代；**项目级工具开关（`.coder/tools.json`）也已被删除** | 现状以 `docs/DESIGN-modes.md` 与 `.coder/memory/运行模式与只读门禁.md` / `模式设置与工具白名单.md` 为准 |
| `DESIGN-modes.md` | 模式系统：多模式（内置 + 工作区 **容器** `.coder/modes/<模式名>/` + **设置页编辑**）、**模式专属技能与 `skills` 三态开关**、模式模板即完整 system、极简的 `external = false`、会话级锁定、只支持容器布局、指令来源单一、三段边界 | **现状描述** | 可变值（模式表、roster、端点、常量）见代码与 `.coder/memory/运行模式与只读门禁.md` / `模式设置与工具白名单.md` / `skills-subsystem.md`；调研出处见 `research/mode-system-survey.md` / `research/mode-systems-design-patterns.md` |
| `DESIGN-goal.md` | 长期目标（goal）：一个 goal 轮 = 一个普通 run、`goals` 表与单活索引、`supervise` 续跑/终止决策与在 `finalize_run` 里的顺序、`finish_goal` vs `finish_task`、提问短超时、重启恢复、前端目标条/结论卡 | **现状描述** | 可变值（设置键名、常量、端点、界面入口）见代码与 `.coder/memory/`；架构链路见 `DESIGN-architecture.md` §3.4 / §3.5 |
| `DESIGN-commands.md` | **命令机制**：为什么与技能分开、`when` 触发条件为何是「主动路由」的全部依据、人机双入口怎么共用一份定义、同名时技能优先、`external` 闸门 | **现状描述** | 命令条数、常量与端点字段见代码与 `.coder/memory/命令机制.md`；使用者用法见 `CONFIGURATION.md` §5.5 |
| `DESIGN-codex-parity.md` | **codex 对标矩阵**：12 个机制的「codex 语义 vs 本仓现状（文件:行号）→ 差距 → 结论 → 落点工作项」；含「明确不做」两条（OS 级沙箱 / 网络默认禁用）的理由与重新评估条件、实施顺序与依赖链、未取证的假设清单 | **现状描述** | codex 侧事实唯一来源是 `.tmp/codex-mechanisms.md`（不随仓库发布，需重新取证时按该文件的克隆口径重做）；本仓可变值（行号、常量）以代码为准 |

`research/` 下的文件（`pi-reference.md`：pi 的分层提示词与压缩机制；`mode-system-survey.md`：
codex / claude-code / gemini-cli / pi 四家的模式与 profile 系统对照；`mode-systems-design-patterns.md`：
按设计问题横向对比的模式表组织 / 锁定语义 / prompt 合成与六条反模式）是**外部项目调研存档**
（第三方实现的参考笔记），不是本仓现状说明：本仓若与之不同，以本仓代码为准。
调研存档里对无法读到源码、只能据文档推断的条目按 `[读源码]` / `[片段]` / `[文档]` / `[未找到]`
分级标注——引用这些文件时按同一分级决定可信度，不要把 `[文档]` 当实现事实读。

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
