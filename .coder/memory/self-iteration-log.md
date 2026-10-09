# 自迭代日志（索引）

> 本文件只保留「续跑所需的最小状态」与「结论索引」，**不得往里追加轮次过程**
> （`规则与记忆时效性.md`：禁止把记忆当追加式日志用）。历轮完整叙述已分两份归档：
>
> - `archive/self-iteration-log-history.md` —— 第 1~40 轮（2026-09-14~09-15）
> - `archive/self-iteration-log-history-2.md` —— 2026-09-16 ~ 2026-10-04 的各轮
>
> 两份都是归档，**日常不要读**——结论都已固化进下面表里的专门记忆文件。

## 循环目标

循环「改 → 构建 → 自动重启 → 恢复续跑」，每轮做一处**可验证的真实改进**。

## 续跑须知（重启后先读这里，只需看本节）

1. 若**最新一轮**标记为「进行中」，说明当前进程是被重启后由 `recover_runs` 恢复的
   → 继续完成该轮：跑测试确认 → 记录结果 → 判断是否还有下一轮。
2. 循环按「一个任务目标贯穿多轮重启」推进：进程重启**不是**任务失败，不要从头重来。
3. 构建与重启的正确姿势见 `.coder/rules/build-test.md` 与 `运行与部署.md`。
   **替换与重启由仓库外的 `RoboTask.exe` 看门狗自动完成**（详见 `运行与部署.md`），
   **不要手工替换/重启**，以免与看门狗争抢 `coder.exe`。

## 结论去哪查（权威入口，按主题）

| 主题 | 权威文件 |
|---|---|
| 长期运行 / 资源有界 | `7x24-long-running.md` |
| 任务生命周期 / 队列 / 侧栏标记 | `agent-run-lifecycle.md` |
| 侧栏置顶 / 工作区别名 / 会话重命名 | `sidebar-pins.md` |
| 后台任务计时 | `后台任务计时契约.md` |
| 插件 | `plugins-subsystem.md` |
| MCP | `mcp-config.md`、`mcp-handshake-and-namespace.md` |
| 数据库 schema / 回收 | `database-schema.md` |
| 数据丢失取证 | `数据库丢失取证.md` |
| 局域网对外访问 / 访问口令 | `局域网访问鉴权.md` |
| 运行模式 / 模式系统 / 只读回退（plan） | `运行模式与只读门禁.md` |
| 工具注册表 / 执行流水线 / 声明式 preset（施工图） | `docs/DESIGN-tool-registry-and-presets.md`（历史记录，其项目级那一道已随项目级工具开关删除） |
| 模式设置页 / 模式 tools 白名单（已取代项目级工具开关） | `模式设置与工具白名单.md` |
| 文件快照 / 撤销本次任务的改动 | `文件快照与撤销.md` |
| 任务何时算结束（finish_task） | `agent-run-lifecycle.md` |
| 任务结论卡（HTML 格式、正文折叠） | `agent-run-lifecycle.md`；用户文档见 `docs/CONFIGURATION.md` §6.4 |
| 构建与重启 | `.coder/rules/build-test.md`、`运行与部署.md` |
| 配置路径与生效方式 | `配置路径与生效方式.md` |
| 系统指令构建 / 三层架构 | `.coder/rules/系统指令构建.md` |
| 文档资产分层（docs / rules / memory 谁权威） | `docs/README.md`（仓库内文件，非记忆） |
| 代码搜索工具 `search_code` | `代码搜索工具.md` |
| `read_file` 行范围 / 编码探测与乱码成因 | `文件读取与编码探测.md` |
| 同轮工具调用（顺序 vs 并发） | `同轮工具执行模型.md` |
| 用户提问（`ask_user_question`） | `用户提问工具.md` |
| 长期目标（goal，跨多轮自动推进 + finish_goal） | `长期目标功能.md`；设计见 `docs/DESIGN-goal.md` |
| 前端可见性 / 激活感知 | `前端前台后台同步.md` |
| 前端渲染性能 / 长会话卡顿 | `前端渲染性能.md` |
| 流式输出闪屏 | `流式输出闪屏.md` |
| 设置页布局契约 | `设置页布局.md` |
| 模型配置与用途绑定 / 思考等级 | `模型配置与用途绑定.md` |
| 技能子系统 | `skills-subsystem.md` |
| 工作区卫生 / 临时产物 / git reset | `工作区卫生.md` |
| 代码质量基线与硬性不变量 | `代码质量基线.md` |
| 评审口径（缺陷优先 / P0-P3） | `评审规范.md` |
| 任务何时算结束 / 迭代上限取证 | `agent-iterations-and-终止取证.md` |
| 输入区附件与图片上传 | `输入区附件与图片上传.md` |
| 任务管理（run / 后台任务）总览 | `任务管理子系统.md` |
| 运行中补入输入 / 会话队列 | `run-input-and-queue.md` |
| 子代理派发与记录 | `子代理子系统.md` |
| 新建工作区目录规则 | `new-workspace.md` |
| 主界面视图拆分 / 搬迁口径 / vite dev 验界面 | `前端视图拆分.md` |
| 前端窄屏与宽度不变量（含目标条与输入区上方状态条） | `前端窄屏布局.md` |
| 提示/错误条（失联横幅・业务错误・状态提示） | `前端提示与错误条.md` |
| 面向人的文档入口 | 仓库根 `README.md` → `docs/README.md` → `docs/CONFIGURATION.md` |

## 当前状态

**无进行中轮次**。历轮均已完成。

2026-10-09 轮（第二段）：goal UI 宽度对齐输入区 + 重写提示/错误条。
前者（`.goal-bar` / `.goal-start-panel` 必须与 `.composer` 同列同宽）的不变量与实测读数在
`前端窄屏布局.md`，goal 侧入口在 `长期目标功能.md`；
后者（提醒/错误两级、位置、关闭与复制方式）的契约在 `前端提示与错误条.md`，
硬约束在 `.coder/rules/7x24服务器标准.md` 的「前端渲染一致性」段。
本文件不重述过程与计数（数字会失真）。

2026-10-09 轮：修 goal 界面 + 拆 `App.jsx`。
第二部分（拆分）的**口径、现状与剩余待拆项**在 `前端视图拆分.md`；goal 前端的契约与
不变量在 `长期目标功能.md`；窄屏证据在 `前端窄屏布局.md`。
本文件不重述过程与计数（数字会失真）。

历轮明细（各轮改了什么、当时的实测数字）全在 `archive/self-iteration-log-history.md` 与
`archive/self-iteration-log-history-2.md`，**不要在本文件重述轮次过程或固化测试计数**
（数字会失真；验证要求见 `.coder/rules/7x24服务器标准.md`）。

2026-10-06 轮：分两批做。
第一批：常驻任务自愈与存活读数（新增 `crates/app/src/resident.rs` + `AppState.residents`）、
DB 维护两处健壮性（`maintain_storage` 逐项独立成败、`reclaim_free_pages_on` 无条件截断 WAL）。
第二批：`read_file` 改有界读（不再整份载入内存）+ 修「截断 UTF-8 被判成 windows-1252」、
LLM 错误两档恢复配额拆分（`RecoveryBudget`）。
结论已固化进 `7x24-long-running.md`、`agent-run-lifecycle.md`、`.coder/rules/7x24服务器标准.md`、
`代码质量基线.md` 与 `docs/CONFIGURATION.md` §2.7，**本文件不重述**。

一轮做完后的习贯动作：结论写进对应主题的专门记忆文件，过轮叙述**追加到归档那份文件末尾**，
本文件只改「当前状态」与（必要时）「结论去哪查」表。

## 尚未做的候选（按优先级）

1. **设置页 JSX 从 `App.jsx` 拆出**（约 340 行、约 70 个依赖）：先按「每个分区一个组件」
   分解，别产出一个 70 props 的巨组件；口径与做法见 `前端视图拆分.md`。
2. `App.jsx` 里的会话/流式状态机（约 1500 行的 handler 区）尚未按域拆 hook
   （队列 / 撤销 / 草稿 / 压缩都已是自洽状态簇，可照 `useGoal.js` 的手法再抽）。

（曾列为候选的「队列任务被提升时后端不广播事件」已判定**不应做**：
前端 `App.jsx::adoptRunningRunForCurrentSession`（约 2203 行，理由注释见 1605-1609 行）
已用「按会话认领活跃 run」的方式覆盖了该场景；再补一条后端事件等于重复实现一个**有意为之**
的机制，违反 KISS/DRY。若将来前端那份逻辑被删，才需要重新评估。）
