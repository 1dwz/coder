# 文档索引

本目录是**面向人**的文档。另有几处文档资产分工不同，别混用：

| 位置 | 定位 | 写法要求 |
| --- | --- | --- |
| `docs/`（本目录） | 解释「为什么这样设计」「怎么配」，给人读 | 设计决策 + 契约，可较长 |
| [`../CHANGELOG.md`](../CHANGELOG.md) | 面向使用者的**发版记录** | 只写用户能感知的事；重构细节看 git 历史 |
| `AGENTS.md` + `.coder/rules/` | 工作区**硬约束**，每轮无条件生效 | 祈使句，可判定「做到没有」 |
| `.coder/memory/` | 跨会话的**事实缓存**（端口、路径、常量、踩过的坑） | 「适用条件 + 结论」；**内容不进提示词**，按需 `read_file` |

三层载体的分工（谁压谁、各写什么）见 [`.coder/rules/规则与记忆时效性.md`](../.coder/rules/规则与记忆时效性.md) 的
「三层载体的分工」表；规则每轮注入。

同一事实只保留一个权威位置。`docs/` 与 `.coder/memory/` 重叠时：
**会随改动漂移的具体值**（端点键名、常量数值、测试用例数、界面入口）以记忆/代码为准，
`docs/` 只留设计意图并指过去；反之，面向用户的完整能力说明以 `docs/CONFIGURATION.md` 为准。

## 按问题找文档

- 想知道**能配什么、怎么配** → [`CONFIGURATION.md`](./CONFIGURATION.md)（唯一入口，按 § 分主题）
- 想知道**代码怎么分层、一次任务怎么跑完、该往哪改** → [`DESIGN-architecture.md`](./DESIGN-architecture.md)（**改代码前先读这篇**）
- 想改**主 agent 的 system / 内置 Default 身份** → `CONFIGURATION.md` §2.9 + [`DESIGN-system-instruction.md`](./DESIGN-system-instruction.md)
- 想**直接读懂内置 Default 身份正文写了什么**（不想读英文）→ [`REFERENCE-Default-zh.md`](./REFERENCE-Default-zh.md)
  （中文翻译，**只供阅读**：生效的是 `crates/app/src/prompt_builtin/Default.md`）
- 想知道**命令机制（`/命令名` / `use_command`）** → `CONFIGURATION.md` §5.5 + [`DESIGN-commands.md`](./DESIGN-commands.md)
- 想知道**持久目标 `/goal`** → `CONFIGURATION.md` §2.15 + [`DESIGN-goal.md`](./DESIGN-goal.md)
  （复刻依据与原文：[`DESIGN-goal-qoder.md`](./DESIGN-goal-qoder.md)）
- 想接一个**自己的插件** → [`PLUGIN-API.md`](./PLUGIN-API.md)（纯 REST 三端点契约 + 可跑参考实现）
- 想用**现成的 claude / codex hook 脚本**（`PreToolUse` 拦命令、写文件后格式化、收尾前跑测试）→
  `CONFIGURATION.md` §3 + [`DESIGN-hooks.md`](./DESIGN-hooks.md)
- 想把文档里的 Markdown 表格转成 CSV → [`USAGE-mdtable.md`](./USAGE-mdtable.md)（`cargo build -p mdtable` 产出 `mdtable.exe`）
- 想知道**模型改完 `.ahk` 为什么会自动报语法错误** → [`DESIGN-ahk-lsp.md`](./DESIGN-ahk-lsp.md)
- 想知道**这一轮审计发现了什么、接下来按什么顺序改、每步怎么验** →
  [`PLAN-2026-12-architecture-quality-audit.md`](./PLAN-2026-12-architecture-quality-audit.md)（**待执行计划**，不是现状描述）
- 想看某块**为什么这么设计** → 下表里对应那篇 `DESIGN-*.md`
- 想看**同类项目（cline / Cherry Studio / LibreChat / LobeHub 等）的前端怎么做** →
  [`research/peer-frontends.md`](./research/peer-frontends.md)（**外部调研存档**，不是本仓现状）

## 设计文档一览

每篇都必须在这里登记一行，并写明它是**现状描述**还是**设计依据**。
`frontend/gates/architectureDoc.test.mjs` 把守「新写的 DESIGN 必须登记」与「表里无死链」。

| 文件 | 讲什么 | 定位 |
| --- | --- | --- |
| `DESIGN-architecture.md` | **架构总览**：分层与职责边界、一次任务从提交到收尾的完整链路、事件契约、启动与四个常驻任务、扩展点落点表、三条不变式 | 现状描述 |
| `DESIGN-system-instruction.md` | 系统指令架构：三类内容的放置判据（常驻身份 + 内置规则纪律 + env / 项目覆盖只换身份 / 按需技能）、身份正文 `prompt_builtin/Default.md`、模板与变量、内置 Default（id `worker`）来源优先级、预览端点 | 现状描述 |
| `DESIGN-commands.md` | 命令机制：为什么与技能分开、`when` 触发条件、人机双入口共用一份定义、同名时技能优先、`external` 闸门 | 现状描述 |
| `DESIGN-goal.md` | 持久目标：目标是服务端事实、Stop hook 驱动续跑、停止=暂停、轮次/预算记账口径、三个模型工具与用户命令共用状态机、边界 | 现状描述 |
| `DESIGN-goal-qoder.md` | Qoder CN Goal 系统的逆向记录（复刻依据）：七份提示原文、`nRo` Stop hook 分支表与 `zme` 字段、`/goal` 命令回执原文、阈值与接口清单、待验证项、与 Coder 的差异 | 设计依据 |
| `DESIGN-model-settings.md` | 模型用途绑定 + 思考配置的**决策依据**（为什么单维度等级、为什么不发预算、为什么按用途分解析链） | 现状描述 |
| `DESIGN-task-persistence.md` | 任务与 SSE 连接解耦、F5 不杀任务、事件日志持久化 | 现状描述 |
| `DESIGN-frontend-foreground.md` | 页面可见性判定、三条回前台对齐路径、seq 比对发现静默失效、重启窗口横幅自愈、后台完成提醒 | 现状描述 |
| `DESIGN-right-panel.md` | 右栏四块读数（待办 / 子代理 / Git / 运行）：为什么工作面在前、待办为什么落表、git 读数为什么在后端、子代理为什么必须在这里有可见面、上游重试横幅的归约级修法 | 现状描述 |
| `DESIGN-subagent.md` | 子代理（实验性）：为什么是「独立会话里的普通 run」、两个工具与有界等待、三个出口与 exactly-once 认领、深度与并发上限、服务端读数端点、前端三处呈现、刻意不做的四件事 | 现状描述 |
| `DESIGN-dynamic-mcp-plugin-lifecycle.md` | 工具 schema 缓存与 MCP/插件运行期启停 | 现状描述 |
| `DESIGN-prompt-modularization.md` | system 骨架化：六标签骨架 + 内置文档下沉的判据（哪些内容该常驻、哪些该下沉） | 设计依据 + 实施记录（现状口径在 §8.1） |
| `DESIGN-prompt-docs-format.md` | 释放文档的物理布局与文件格式：为什么只释放到 `<数据目录>/docs/`、YAML frontmatter `description` 约定、`coder-` 前缀与启动覆盖语义 | 现状描述 |
| `DESIGN-prompt-injection-extract.md` | 规则与记忆的注入提取：frontmatter 键、四档短路判定、`render_for_prompt` 的实际拼装顺序与行形态、上限与静默淘汰 | 现状描述 |
| `DESIGN-codex-parity.md` | codex 对标矩阵：12 个机制的差距分析与落点、两条「明确不做」的理由 | 设计依据 |
| `DESIGN-db-upgrade.md` | **数据库升级（迁移链）**：为什么逐链而非直跳、版本号即结构指纹、单步一事务、哪些变更必须走重建、`premigrate-*` 与 `rebuild-*` 的分工、门禁与用例清单 | 现状描述（2026-11-26 落地） |
| `DESIGN-ahk-lsp.md` | **AHK 静态诊断**：为什么内置语言服务而不是用机器上已装的扩展、为什么必须还原扩展的目录布局（少一个文件就静默误报）、协议层三条实测细节、一文件一进程、自动挂载点与上限 | 现状描述（2026-12-05 落地） |
| `DESIGN-hooks.md` | **生命周期钩子（claude / codex 兼容）**：四个时机各能改变什么、配置形状与六个落点、多条 handler 的折叠判据、工具名与参数的**双向**翻译、有界性与整层开关、`GET /api/hooks` 观测、五件明确不做的事 | 现状描述（2026-12-07 落地） |

## 命名约定

- `CONFIGURATION.md` / `PLUGIN-API.md` / `USAGE-mdtable.md`：面向使用者的说明书，前缀表达读者意图。
- `DESIGN-<主题>.md`：设计记录。新写的设计文档必须带 `DESIGN-` 前缀，并在上表登记一行。
- `REFERENCE-<主题>.md`：**给人读的参考件**（翻译、速查、对照表）。它**不是生效配置也不进提示词**，
  开头必须写明「生效的那份在哪」——原文一改，它就是过时的副本，所以开头还要写同步依据。
- `PLAN-<主题>.md`：**待执行计划**。写清每步的验收判据与回滚方式；执行完毕后删除，
  或把结论并入对应的 `DESIGN-*.md`。命名约定新增于 2026-12（本次审计计划是第一个使用它的文件）。
- `research/<主题>.md`：**外部项目调研存档**，定位是「不要当本仓现状读」。它按设计引用上游仓库的
  路径与符号，因此 `refIntegrity` 对它跳过代码符号与仓库路径两项校验（相对链接仍校验）。
  上游会改，存档里的结论带调研日期；**读到与上游现状冲突时以上游为准**。

**不要为了「名字整齐」重命名既有文件**：文件名与 § 号是交叉引用锚点——
`AGENTS.md`、`.coder/rules/`、`.coder/memory/`、`crates/app/src/routes/mod.rs` 的注释，
以及 `frontend/gates/uiCopy.test.mjs` 里写死的 `../../docs/CONFIGURATION.md` 路径都按字面寻址。
改名会让这些引用静默失效，而断言存在性的测试不一定变红。

## 三篇的分工边界（避免重复表述）

- **`README.md`「目录结构」** —— 回答「**东西在哪**」：文件/目录的清单与一句话说明。
- **`DESIGN-architecture.md`** —— 回答「**为什么这么切、运行时怎么连起来、该往哪改**」。
- **`CONFIGURATION.md`** —— 回答「**用户能配什么**」。

新增模块时改 `README.md` 的清单；改变模块间的契约或顺序时改 `DESIGN-architecture.md`。

## 改代码时的文档同步义务

以下位置由**测试**钉住，改了对应行为而没改文档，门禁会红：

- `frontend/gates/uiCopy.test.mjs`：`CONFIGURATION.md` §1.5 必须写明「工作目录不是沙箱」与「唯一的安全措施是访问口令」。

其余无门禁的事实（端口、端点、常量、界面入口）靠自觉：改动后在本目录与 `.coder/rules/`、
`.coder/memory/` 内**检索旧值字面量**并同步，见 `.coder/rules/规则与记忆时效性.md`。
