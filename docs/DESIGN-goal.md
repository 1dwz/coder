# DESIGN-goal：持久目标（`/goal`，按 Qoder CN 复刻）

**时效定位**：**现状描述**（2026-11-26 起以 Qoder CN 的 Goal 系统为准；2026-11-22 的 codex 移植已被它取代）。

行为依据是 [`DESIGN-goal-qoder.md`](./DESIGN-goal-qoder.md)：七份提示原文、`nRo` Stop hook 的
分支表与 `zme` 遥测字段、`/goal` 各子命令的回执原文、阈值与接口清单，以及「与原文不一致的
地方」的差异报告（其 §八）。本文件只讲 Coder 侧的落点、取舍与验证；原文不在这里抄第二份。
可变的具体值（常量、端点字段、设置键）以代码与 `.coder/memory/目标系统.md` 为准；使用者用法见
[`CONFIGURATION.md`](./CONFIGURATION.md) §2.15。

> 复盘提示：codex 移植留下的三处行为（裸 `/goal` 读规格书开跑、`update_goal` 可设 paused、
> 重启后扫描恢复）在 Qoder 原文里**都不存在**，已于本次复刻中删除或改口径——见 §7.1。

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

状态机与写入只有一份实现（`platform::db::goals`）；`goal` 模块只决定「什么时候迁移」。

### 2.2 续跑挂在 run 终态之后，不在流式循环里套内循环

Qoder 有**两个**续跑入口（原文 §4.2 / §4.3），本仓各有一个落点：

1. **Stop hook**（`engine::goal::stop::stop_decision`）：一次请求要以 `finish_task`/正文收尾时判定——
   目标 active 就 `deny`，把续跑提示推成下一条 user 消息**继续同一个 run**（`run_exec` 的
   循环边界），不新建 run。
2. **idle 续跑**（`engine::goal::stop::kickoff_now` / `kickoff_or_defer` / `flush_pending_kickoff`）：
   设置/恢复目标之后立刻开一轮；收尾窗口（`finalize_run` 释放活跃 entry **之后**）再 flush
   挂起的那一条。

**队列优先**：`finalize_run` 先 `promote_queued_run`，它真的启动了任务就不续跑目标。
`continue_if_idle` 本身也看队列（与 Qoder `queuedUuids().length>0` 同一道让位）。

### 2.3 用户点停止 = 暂停目标（与原文一致）

与 Qoder 一致（原文 §4.4）：`POST /api/runs/:id/cancel` 在**这条 run 请求开头就在目标下**时
调 `pauseForInterrupt`，并向会话发原文提示 `Goal paused: <objective>. Use /goal resume to continue.`。

两处接线保证它不会落空：

- 请求开头是否在目标下由 `spawn_run` 记一次（`engine::goal::state::goal_at_start`，小槽本体是 `crate::platform::session_slot::GoalSlot`；Qoder `qEo` 的
  `goalActive`），取消先于执行也不丢；收尾时 `after_run` 再按同一份快照兜底（否则
  取消信号正好落在收尾窗口时会漏掉暂停）。
- 提示走 `engine::goal::engine::announce`：有活跃事件流就发 `ChatEvent::Notice`，没有就落一条
  `kind = "goal_notice"` 的会话行——刷新后仍在。

### 2.4 预算按真实 usage 记账，跨过即停下

每轮 LLM 调用结束、`persist_usage` 拿到真实 usage 时记账（`engine::goal::engine::account_round_usage`）；
**轮次与墙钟在同一处结账**（Qoder `recordTurn` + `updateTimeUsed`），且只在「请求开头就在
目标下」时记（`engine::goal::engine::counts_toward_goal`，原文 `qEo` 的 `goal_active`）——kickoff 那条
run 是「跑到一半才设上目标」，它的一轮由 Stop 判定记：

- 计数口径：`输入 - 缓存读 + 输出`（缓存写仍计入）。与底栏「实收」不同，后者减掉缓存写。
- `tokens_used >= token_budget` 的那一次把状态翻成 `budget_limited`，并在**下一个轮边界**
  注入一段收尾提示（不能就地插在 assistant(tool_calls) 与工具结果之间——上游会 400）。
- `budget_limited` 优先于 `paused` / `blocked`：预算已烧完的事实不能被一次暂停洗掉；
  用户提高预算（或清除预算）后恢复才回到 `active`。

墙钟分两段记（Qoder `updateTimeUsed` / `wallClockDeltaSeconds` 的对应）：`run_exec` 每轮请求
前把自上次记账以来走过的秒数累进库列 `run_seconds`（**本段 active 尚未结算**的部分）；
停下 / 恢复时结进 `time_used_seconds` 并清零。对外读数 = 两者之和（`time_used_display`）。

### 2.5 提示词逐字移植，只做两处宿主适配

七份文本（`N8l` full / `H8l` sparse / `J8l` wrap_up / `O8l` turn_limit / `G8l` 目标被改写 /
`Olo` 公共尾段 / `L8l`）与四处合成正文（`vwt` kickoff、`dud` 的 `/goal` 版、`pud` 的
`Goal resumed.`、`qne` 每轮 `goal_state` 附件）**逐字**取自 Qoder 原文，住在
`engine::goal::prompt` 的常量里；`prompt::tests::模板逐字等于原文` 逐字比对。

只做了两处宿主适配，都不改模型看到的原文：

1. 工具名占位符 `{{ update_goal_tool }}` 填的是本仓工具名 `update_goal`（Qoder 同名）。
2. `goal_state` 附件按 Qoder `Lmo` 的注入时机（**每轮**、仅 active）作为轮边界临时消息；
   Qoder 用附件通道，本仓用带前缀的 user 消息（前缀判据见 `engine::goal::is_goal_prompt`）。

渲染不做模板引擎：占位符只有 `{{ name }}` 一种，按值表顺序单次扫描替换，替换值不被二次扫描。
目标正文一律经 `escape_xml_text`（只转 `&`、`<`、`>`，与原文 `Vne` 一致）。

### 2.6 三个工具 + 用户命令共用同一份状态机

| 入口 | 能做什么 | 不能做什么 |
| --- | --- | --- |
| `create_goal`（模型） | 无未完成目标时新建；带可选预算 | 顶掉未完成目标（只有用户能替换） |
| `update_goal`（模型） | `complete` / `blocked` | 其它一切状态（`paused` 只能由用户/中断触发，`active`/`budget_limited`/`usage_limited` 归用户或系统） |
| `get_goal`（模型） | 只读 | — |
| `/goal …`（用户） | 任意状态，含替换与恢复、覆盖预算 | — |

「同一阻塞条件连续三轮」这条 `blocked` 门槛写在工具描述与续跑提示里，**宿主不做硬判**：
它无法替模型判断两个阻塞是不是同一个。宿主只在真正出错（重试耗尽）时、或目标处于
**active** 时上游限流（`rate_limit` → `usage_limited`）时直接写状态；其余 run 的错误不碰
目标（`error → blocked` 也只认请求开头就在目标下、且目标仍 active 的那条 run）。

总开关关闭后：**设置与恢复被拒**（400），但**暂停与清除仍然可用**——功能被关掉之后，
已有目标必须仍能停下来，否则它就是一个关不掉的自动续跑源。

### 2.7 目标中间轮静音（已整份移除）

目标可以连续跑几十轮；每轮结束都响提示音/计未读徽标等于噪声。**这整套提醒与静音逻辑已不存在**：

- 后端：原生通知与桌面壳联动已整份移除（`CONFIGURATION.md` §2.12），不再有「中间轮不弹通知」那条分支；
  目标的续跑判定（目标 active 且轮次未耗尽）仍负责决定「这一轮是不是真收尾」（是否继续）。
- 前端：当前 `frontend/src` 没有提示音、标题未读徽标或「没在看」信号，也没有 `goalStatus` 相关实现
  （见 `CONFIGURATION.md` §2.12），所以不存在「active 时静音、收尾轮才提醒」的分支。

### 2.8 启动恢复：不扫描、不自动续跑（与原文一致）

Qoder 没有任何「进程重启后自动续跑」的代码路径（原文 §4.5）：重启后只能由 Stop 判定
（用户再发一句话）或显式 \`/goal resume\` 驱动。因此 \`boot::recover_after_restart\` 在
\`recover_runs\` 之后调用的 \`engine::goal::engine::resume_active_goals\` 是**空实现**（函数只为
「这里查过、结论如此」留痕）。仍 active 的目标在会话里如实显示，用户点「恢复」即续跑。

> 被 codex 移植误加进来的「启动扫描续 active 目标」已删除：它会在用户没有意图时
> 自动开轮，正是原文明确没有的行为。

### 2.9 没有可用模型与宿主错误

- \`run_exec\` 的 mock 分支（未配置 LLM）在目标模式下会以 error 收尾；\`after_run\` 按
  「请求开头在目标下」把目标标 \`blocked\`，不会无限 mock 循环。
- 其余 error（重试耗尽等）同样只在这条 run 头上带 active 目标时迁 \`blocked\` /
  \`usage_limited\`；与目标无关的失败不碰目标。

## 3. 契约面

| 面 | 内容 |
| --- | --- |
| 表 | \`session_goals\`（主键 \`session_id\`，删会话级联；列含 \`max_turns\` / \`turns_used\` / \`credits_budget\` / \`credits_used\` / \`run_seconds\`） |
| 状态 | \`active\` / \`paused\` / \`blocked\` / \`usage_limited\` / \`budget_limited\` / \`complete\` |
| 工具 | \`get_goal\` / \`create_goal\` / \`update_goal\`（\`engine::goal::tool::tool_defs\`，随总开关追加；描述与参数逐字来自原文） |
| 端 | \`GET\` / \`POST\` / \`DELETE /api/sessions/:id/goal\`（\`Set\` 成功开跑回 202；\`POST\` 体带 \`notice\` / \`replay\`） |
| 命令 | \`/goal <目标> [--turns N]\`、\`/goal pause\|resume\|clear\|view\|status\`、裸 \`/goal\`（= 查看，Qoder \`fFs\`）；`--turns` 非法 / 只有参数无正文 / \`set\` 弃用都按原文回执（`engine::goal::USAGE_TEXT` / `invalid_turns_text` / `DEPRECATED_SET_TEXT`）；解析唯一实现 \`engine::goal::parse_command\` |
| Stop hook | \`engine::goal::stop::stop_decision\`（\`deny\` 注入续跑提示继续本轮；\`allow\` 收尾） |
| 事件 | \`ChatEvent::GoalUpdated { goal }\`（\`null\` = 清除）、\`ChatEvent::Notice { text }\`（clear/pause 回执与停止提示） |
| \`messages.kind\` | \`goal_continuation\`（续跑/设置/改写提示）、\`goal_resumed\`（\`Goal resumed.\`）、\`goal_notice\`（状态提示行）、\`goal_objective\`（运行中改写目标的 steering） |
| 设置 | \`goal_enabled\`（缺省开，宿主扩展）、\`goal_max_turns\`（默认轮次上限，可选 \`5/10/15/20/50/100/-1\`）、\`goal_max_token_budget\`（0 = 不限，宿主扩展） |
| 前端 | \`frontend/src/features/chat/Chat.tsx\`（GoalBar 内联：目标正文 / 状态 / 轮次 \`turns/max_turns\` + 「刷新」按钮；旧树的 tokens/耗时与暂停·恢复·清除按钮已随 2026-12 重写删除） |

## 4. 边界与未做

- **没有会话分叉**：\`DESIGN-codex-parity.md\` §1 ⑦ 明确未做；目标不随分叉复制。
- **硬上限是「轮次」而不是时间**（与原文一致）：\`turnsUsed >= maxTurns\`（\`maxTurns=-1\` 不限）
  时自动 \`paused\`（safety_limit），只有 \`/goal resume\` 能续轮（\`grantFreshTurnBudget\`）。
  目标表规模 = 会话数；每次续跑都是一条普通 run（或同 run 的下一迭代），受
  \`idx_runs_one_active\` 约束。
- **\`blocked\` 三轮门槛是提示词级承诺**，不是宿主硬门禁（见 §2.6）。
- **没有审批/沙箱联动、没有 SDK 门面与计划模式入口**：对应触发器
  （\`sdk_set\` / \`sdk_resume\` / \`exit_plan_mode\`）未实现；状态迁移本身已由
  \`/goal\`、工具与 Stop hook 覆盖（差异报告 D6）。
- **没有目标草稿审批**：\`/goal\` 直接设置并开跑（与原文一致）。
- **运行中改目标**：会话忙碌时先按原文顺序把 `G8l` 经补入通道送进当前 run 的轮边界
  （前端显示为「目标更新」折叠条），再走 `continueGoalIfIdle()` 等价的 kickoff——
  会话真有活跃 run 时让位给收尾挂起（差异报告 D12）。
- **credits 只有字段没有写入方**（差异报告 D4）。
- **重启后当前轮的墙钟会丢**：\`Instant\` 存内存；目标总耗时不会倒退，只少记被中断那段。

## 5. 验证与守护

每条用例都写明「把哪一行改坏会红」（反向对照）；没有反向对照的断言在本仓视为未验证。

| 用例 | 守什么 |
| --- | --- |
| \`engine::goal::tests::新建目标字段与计数归零\` / \`正文变了就替换并清零计数\` | S1 / S2（新 id、计数归零） |
| \`engine::goal::tests::只改状态时保留计数与耗时\` | S3（只改状态不动计数） |
| \`engine::goal::tests::只有active才计轮次\` / \`停下时结算运行时长\` | \`recordTurn\` 只认 active；停下结算 \`run_seconds\` |
| \`engine::goal::tests::暂停只从active出发\` / \`阻塞只从active出发\` / \`恢复只认暂停与阻塞\` | S4 / S6 / S8 的守卫 |
| \`engine::goal::tests::恢复时按用满与否续轮次预算\` | \`grantFreshTurnBudget\`（用满 → \`turnsUsed + 默认轮次\`；不限保持 -1） |
| \`engine::goal::tests::token预算恰好用光即停下\` / \`credits预算触顶即停下\` | \`>=\` 边界与 \`budget_limited\` 优先级 |
| \`engine::goal::tests::stop判定_*\` | \`nRo\` 的每个分支与 cadence 五档 |
| \`engine::goal::tests::stop遥测字段按qoder逐分支取值\` / \`stop遥测_暂停在触顶时标记turnLimitReached\` | \`zme\` 的 \`status\` / \`reason\` / \`turnLimitReached\`，以及无目标不发事件 |
| \`engine::goal::tests::取消任务暂停目标并发原文提示\` | 取消 = \`pauseForInterrupt\` + 原文提示；非目标 run 不碰目标 |
| \`engine::goal::tests::记账只算请求开头就在目标下的轮次\` / \`engine::goal::state::tests::类型表往返\` | \`qEo\` 的 \`goalActive\` 快照 |
| \`engine::goal::tests::裸goal命令只查看不建run\` | \`fFs\`：裸 \`/goal\` 只看状态 |
| \`engine::goal::tests::暂停恢复清除的回执\` / \`恢复回执用恢复前的turn计数\` / \`清除与暂停回执走重播\` | \`dud\`/\`pud\`/\`fud\`/\`gud\`/\`pFs\` 的回执原文与重播标记 |
| \`engine::goal::tests::idle续跑建轮与让位\` / \`收尾窗口内的续跑被挂起后再放行\` | \`continueGoalIfIdle\` 的四道让位与 \`onTurnSettled\` 的 flush |
| \`engine::goal::tests::忙碌时改目标补入当前任务\` | 运行中改目标注入 \`G8l\` |
| \`engine::goal::tests::关闭开关时不下发目标工具\` / \`关闭功能后仍可暂停与清除\` | 总开关的边界 |
| \`engine::goal::prompt::tests::*\` | 七份模板逐字、cadence、占位符口径、XML 转义、恢复正文单空格 |
| \`routes::tests::清除目标的提示落进会话\` / \`默认轮次预算只接受可选项\` | HTTP 面的回执落点与设置写入 |
| \`frontend/src/features/chat/Chat.tsx\`（GoalBar 内联） | 当前只读展示目标正文 / 状态 / 轮次与「刷新」按钮（旧树 \`canResume\` / 暂停·恢复·清除按钮组合已随重写删除；重构后无独立单测） |
| \`frontend/gates/sse.test.mjs\`（直接 import \`frontend/src/api/sse.ts\`） | \`notice\` 按 SSE seq 幂等不重复；\`retry\` / \`streamError\` 横幅清理、\`done\` / \`cancelled\` 不残留；\`openRun\` 把 SSE id 当 seq 传入 |
| \`frontend/gates/routes.test.mjs\` / \`contract.test.mjs\` | 端点有前端调用点、DTO 字段由后端下发（\`schemaVersion\` / \`archAcyclic\` 已随旧门禁删除） |

## 6. 当时否掉的方案

- **在 \`run_exec\` 里新建 run 续跑**：续跑由 Stop 判定在**当前 run 内**继续（原文 \`retryAsStopHook\`），
  另起 run 需要把「停止按钮 = 暂停」放在 run 结束之后，用户点一次停会先看到新 run 起来。
- **目标存成一条消息、靠历史回放**：系统改写没有模型工具调用，重建不出「谁改的」（§2.1）。
- **把轮次 / token 计数放内存**：重启即丢；它们是用户可核对的事实，必须落库。
- **忙碌时让 \`/goal\` 排队**：队列条目只会被当普通消息执行，目标不会设置（端点明确 400）。
- **重启后自动续 active 目标**（codex 语义）：原文没有这条路径，会在用户没有意图时开轮（§2.8）。
- **裸 \`/goal\` 读 \`.coder/goal.md\` 开跑**（codex 移植的扩展）：原文 \`mFs.action\` 是查看状态，
  一次性开跑会变成「用户想看一眼，宿主却起了任务」。
- **目标中间轮照常提醒**：目标可以连跑几十轮，提醒会变成噪声（§2.7）。

## 7. 与原文的偏差

完整清单（D1–D24，逐条原因）见 [\`DESIGN-goal-qoder.md\`](./DESIGN-goal-qoder.md) §八。最常被问到的三条：

- **D1** 宿主提示的「不计为消息」：Qoder \`isMeta\`，本仓按正文前缀打 \`messages.kind\`。
- **D4** \`credits\` 只有字段：本仓没有 credits 来源；\`usage_limited\` / \`budget_limited\` 由宿主按
  \`rate_limit\` / token 预算写入。原文 V3 已结案：worker 里只有状态入参，没有「credits 触顶 → 改状态」的写入方，真正的写入在服务端。
- **D9** 轮次粒度（已消除）：一轮 = 一次模型回答 + 它发起的工具调用，`turns_used` 只由 Stop hook
  的 `record_turn` 记；`account_round_usage` 只结 token。

### 7.1 本次删除 / 改口径的 codex 遗产

| 旧行为 | 现在 | 依据 |
| --- | --- | --- |
| 裸 \`/goal\` 读工作区规格书并开跑 | 只看状态（\`fFs\`），规格书读取代码已删除 | 原文 \`mFs.action\` |
| \`update_goal\` 可设 \`paused\` | 只收 \`complete\` / \`blocked\` | 工具描述与 \`fjn\` 的枚举 |
| 启动时扫描并续跑 active 目标 | \`resume_active_goals\` 空实现 | 原文 §4.5 |
| 目标条把 \`usage_limited\` / \`budget_limited\` 当可恢复 | 只有 \`paused\` / \`blocked\` 可恢复 | \`activateAfterResume\` 的判据 |
| 设置页没有轮次上限 | \`goal_max_turns\` 设置键（5/10/15/20/50/100/-1；旧设计的下拉在当前前端未实现） | \`chatSession.goalMaxTurns\` |

