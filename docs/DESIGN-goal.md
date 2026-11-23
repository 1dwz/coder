# DESIGN-goal：持久目标（`/goal`，移植自 codex）

**时效定位**：**现状描述**（2026-11-22 实施）。可变的具体值（常量、端点字段、设置键）
以代码与 `.coder/memory/目标系统.md` 为准；使用者用法见
[`CONFIGURATION.md`](./CONFIGURATION.md) §2.15。

来源：codex `codex-rs/ext/goal`（`GoalExtension` / `GoalRuntimeHandle` / `GoalAccountingState`）、
`codex-rs/state/src/runtime/goals.rs`、`codex-rs/app-server/src/request_processors/thread_goal_processor.rs`、
`codex-rs/core/src/context/user_goal.rs`。移植范围见 §4；**宿主差异**集中在 §2.3 / §2.5 / §2.8。

## 1. 需求

一句话：**给会话一个持久目标；一轮结束而目标未完成时，宿主自动开下一轮。**

拆成四条可判定的约束：

1. 目标跨轮次、跨进程重启存活（服务端事实）。
2. 人能设/暂停/恢复/清除；模型只能在「完成 / 阻塞 / 用户要求的暂停」三个方向上改状态。
3. 每轮真实 token 消耗与占用时长记在目标上；预算耗尽即停下，不继续烧。
4. 自动续跑必须有界：任一「停下」条件成立就不再开新轮，且用户显式排队的工作优先。

## 2. 关键决策

### 2.1 目标是服务端事实，不是提示词约定

目标住 `session_goals` 表（一行一个会话），工具、用户命令、宿主判定三条入口都改**同一行**。
不采用「从最近一条目标工具结果反推」：状态会被**系统**改写（预算耗尽、轮次出错、用户暂停），
那些改写没有模型工具调用，从结果反推会把「系统事实」说成「模型决定」。

状态机与写入只有一份实现（`db::goals`）；`goal` 模块只决定「什么时候迁移」。

### 2.2 续跑挂在 run 终态之后，不在流式循环里套内循环

codex 的续跑是「线程空闲时起一轮新 turn」。本仓一一对应：`agent::finalize_run` 释放活跃
entry **之后**，若 `goal::engine::after_run` 报告目标仍 `active` 且队列为空，调
`goal::engine::continue_if_idle` 建下一轮 run。

为什么不在 `run_exec` 里循环：本仓的 run 是持久化一等公民（`runs` 表、事件日志、
取消信号、每会话一个活跃 run）。把第二轮塞进同一个 run 会让「一轮 = 一个用户输入」这条
贯穿事件契约、恢复与 UI 的假设失效；而新建 run 天然继承取消、SSE、重放与重启恢复。

**队列优先**：`finalize_run` 先 `promote_queued_run`，它真的启动了任务就不续跑目标。
用户显式提交比自动续跑更需要立刻执行；两者都由同一个活跃位约束，不能并行。

### 2.3 用户点停止 = 暂停目标（宿主差异）

codex 里 `Esc` 只中断当前轮，续跑会立刻再来一轮；要停下得 `/goal pause`。本仓的停止按钮
是用户唯一能停下任务的入口——如果它立刻又开一轮，按钮等于失效。因此 run 终态为
`cancelled` 时把 active 目标迁到 `paused`，用户可显式恢复。

### 2.4 预算按真实 usage 记账，跨过即停下

每轮 LLM 调用结束、`persist_usage` 拿到真实 usage 时记账（`goal::engine::account_round_usage`）：

- 计数口径：`输入 - 缓存读 + 输出`（缓存写仍计入）。与底栏「实收」不同，后者减掉缓存写。
- `tokens_used >= token_budget` 的那一次把状态翻成 `budget_limited`，并在**下一个轮边界**
  注入一段收尾提示（不能就地插在 assistant(tool_calls) 与工具结果之间——上游会 400）。
- `budget_limited` 优先于 `paused` / `blocked`：预算已烧完的事实不能被一次暂停洗掉；
  用户提高预算（或清除预算）后恢复才回到 `active`。

耗时按 run 的活跃时长（`RunSink::elapsed_secs`，entry 注册起算）在终态累加，含等待重试。
不做「墙钟总时长」：目标回答的是「它占用了多久」，等待也属于占用。

### 2.5 提示词逐字移植，只做两处宿主适配

三份模板（续跑 / 预算耗尽 / 目标被改写）逐字来自 codex `ext/goal/templates/goals/*.md`：

1. `update_plan` → `todo_write`：本仓的计划工具叫这个名字；留着 codex 的工具名会让模型
   去调一个不存在的工具。
2. 目标正文随续跑提示以 `<objective>` 块下发：codex 走结构化附加上下文（`goal_objective`），
   本仓没有那条通道。它是用户数据，不是更高优先级的指令；正文做 XML 转义。

渲染不做模板引擎：占位符只有 `{{ name }}` 一种，单次扫描替换，替换值不被二次扫描。
三份模板与截断/转义都有单测（`goal::prompt::tests`）。

### 2.6 三个工具 + 用户命令共用同一份状态机

| 入口 | 能做什么 | 不能做什么 |
| --- | --- | --- |
| `create_goal`（模型） | 无未完成目标时新建；带可选预算 | 顶掉未完成目标（只有用户能替换） |
| `update_goal`（模型） | `complete` / `blocked` / `paused` | `active` / `budget_limited` / `usage_limited`（用户或系统控制） |
| `get_goal`（模型） | 只读 | — |
| `/goal …`（用户） | 任意状态，含替换与恢复、覆盖预算 | — |

「同一阻塞条件连续三轮」这条 `blocked` 门槛写在工具描述与续跑提示里，**宿主不做硬判**：
它无法替模型判断两个阻塞是不是同一个。宿主只在真正出错（重试耗尽）时直接 `blocked`。

总开关关闭后：**设置与恢复被拒**（400），但**暂停与清除仍然可用**——功能被关掉之后，
已有目标必须仍能停下来，否则它就是一个关不掉的自动续跑源。

### 2.7 目标中间轮静音

目标可以连续跑几十轮；每轮结束都响提示音/弹通知/计未读徽标等于噪声。判据：

- 后端：`goal::engine::will_continue`（目标 active 且预算未耗尽）→ `finish_task` 不弹原生通知；
  `/api/notify/event` 对这类收尾回 `sent:false, reason:"goal_active"`。
- 前端：`live.goalStatus === 'active'` 且本轮 `done` → 不响完成音、不发「没在看」信号。

收尾那一轮（`complete` / `paused` / `blocked` / 预算耗尽）照常提醒。

### 2.8 没有可用模型就不续跑

`run_exec` 在未配置模型时走 mock 分支、返回一句「未配置 LLM」并按完成收尾。若此时续跑，
`after_run` 会看到目标仍 active 再开一轮——无限 mock 循环，每轮还往会话里写一条消息。
因此 `continue_if_idle` 先查模型解析（`settings::active_model_for_session`），没有就
把目标标成 `blocked` 并留日志。

### 2.9 启动恢复：续 active 目标

`boot::recover_after_restart` 在 `recover_runs` **之后**调 `goal::engine::resume_active_goals`：
被中断的 run 已重新排队，续跑会因活跃 run / 排队任务让位；真正需要续的是
「上一轮已正常结束、进程随即重启」的目标。

## 3. 契约面

| 面 | 内容 |
| --- | --- |
| 表 | `session_goals`（主键 `session_id`，删会话级联） |
| 状态 | `active` / `paused` / `blocked` / `usage_limited` / `budget_limited` / `complete` |
| 工具 | `get_goal` / `create_goal` / `update_goal`（`goal::tool::tool_defs`，随总开关追加） |
| 端 | `GET` / `POST` / `DELETE /api/sessions/:id/goal`（`Set` 成功开跑回 202） |
| 命令 | `/goal <目标>`、`/goal pause|resume|clear|view`（解析唯一实现 `goal::parse_command`） |
| 事件 | `ChatEvent::GoalUpdated { goal }`（`null` = 清除） |
| `messages.kind` | `goal_continuation`（宿主续跑提示；前端渲染 notice，不是用户气泡） |
| 设置 | `goal_enabled`（缺省开）、`goal_max_token_budget`（0 = 不限） |
| 前端 | `features/goal/GoalBar.tsx`（目标条）、`goalModel.ts`（纯判据） |

## 4. 边界与未做

- **没有会话分叉**：codex 的 fork 会复制目标；本仓 `DESIGN-codex-parity.md` §1 ⑦ 明确未做。
- **没有「最多续跑 N 轮」的硬上限**：与 codex 一致，停下由六个状态负责。每一次续跑都是
  普通 run，受「每会话至多一个活跃 run」与 `idx_runs_one_active` 约束；目标表规模 = 会话数。
- **不做审批/沙箱联动**：codex 侧权限机制不在本移植范围（对标矩阵 §2 的既定结论）。
- **不做目标草稿审批**：旧长期目标子系统的草稿与人工确认流程**没有**移植——
  codex 的 `/goal` 是「直接设置并开跑」，本仓对齐后者。
- **`blocked` 三轮门槛是提示词级承诺**，不是宿主硬门禁（见 §2.6）。
- **空轮 / 执行不可用的三轮门槛按本仓形态收紧**：codex 要「连续三轮空响应」或「连续三轮
  exec 全失败」才把目标标 `blocked`；本仓的 `run_exec` 对空轮先追问一次，仍空即以 error
  收尾，`after_run` 随即 `blocked`。停下更早、消耗更少，不会更吵。
- **运行中改目标**：会话忙碌时 `/goal <新目标>` 不会新建 run，而是把「目标已更新」经
  既有补入通道送进当前 run 的轮边界（前端显示为「运行中插入」）；codex 用的是隐藏的
  `objective_updated` steering。语义相同，呈现形态不同（本仓不造假隐藏消息）。
- **耗时在重启时丢失当前轮已走的部分**：`Instant` 存内存，重启后新 run 重新计时；
  目标总耗时不会倒退，只是少记被中断那一段。

## 5. 验证与守护

| 用例 | 守什么 |
| --- | --- |
| `goal::tests::目标的插入与覆盖语义` | 未完成目标不能被工具顶掉；删会话级联 |
| `goal::tests::预算恰好用光即停下且之后不记账` | `>=` 边界；`budget_limited` 仍可记账但不复活 |
| `goal::tests::预算耗尽优先于暂停且可提高预算恢复` | 状态优先级与恢复路径 |
| `goal::tests::目标工具的创建与完成语义` | 默认预算取设置上限；`active` 不可由工具设置；完成回执带预算报告 |
| `goal::tests::终态迁移` | done / cancelled / error / rate_limit 四条去向 |
| `goal::tests::无模型时续跑被拒并标记阻塞` | mock 无限循环的结构性防线 |
| `goal::tests::活跃任务存在时不续跑` | 每会话一个活跃 run |
| `goal::tests::空闲时续跑使用专用提示` | 续跑轮正文前缀与目标正文 |
| `goal::tests::用户命令全链路` | Set/Pause/Resume/Clear 改同一行 |
| `goal::prompt::tests::*` | 前缀判据、预算读数、XML 转义、单次替换 |
| `routes::goal::tests::裸参数归一成斜杠命令` | 前端/直连 API 两种入口 |
| `frontend/src/features/goal/goalModel.test.ts` | 命令识别、状态文案、读数格式化、按钮可用性 |
| `frontend/src/features/goal/GoalBar.test.tsx` | 无目标不渲染；三态下的按钮组合 |
| `frontend/gates/routeCoverage.test.mjs` | 三个新端点都有前端调用点 |
| `frontend/gates/schemaVersion.test.mjs` | 新表升版本 + 迁移链登记 |
| `frontend/gates/archAcyclic.test.mjs` | `tool_catalog` 不得反向依赖 `goal`（分组映射用字面量） |

## 6. 当时否掉的方案

- **在 `run_exec` 里内循环续跑**：破坏「一轮 = 一条 run」的持久化/取消/重放假设（§2.2）。
- **目标存成一条消息、靠历史回放**：系统改写没有模型工具调用，重建不出「谁改的」（§2.1）。
- **把 token 计数放内存**：重启即丢；预算是用户可核对的事实，必须落库。
- **忙碌时让 `/goal` 排队**：队列条目只会被当普通消息执行，目标不会设置（端点现在明确 400）。
- **停止按钮后仍自动续跑**（codex 原语义）：按钮会等于失效（§2.3）。
- **目标中间轮照常提醒**：目标可以连跑几十轮，提醒会变成噪声（§2.7）。
