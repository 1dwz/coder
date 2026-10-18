# 长期目标（Goal）：跨多轮自主推进，直到达成并交付报告

> **时效定位：现状描述。**
> 本文描述 goal 功能的现行设计与契约。可变的具体值（设置键名、常量数值、端点键名、
> 界面入口）以代码与 `.coder/memory/` 为准；本文只讲设计意图与不变量。
> 面向使用者的能力说明见 `CONFIGURATION.md`。

## 1. 这是什么

用户给一个**目标**，代理**跨多轮自动推进**，每轮做完实际工作后
自动开启下一轮，直到：

- 模型调用 `finish_goal` 提交最终报告 → **达成**；或
- 连续失败超限 / 轮数超限 / 续跑创建失败 → **失败**；或
- 用户停止 → **已停止**。

参考 `pi-goal-list-loop-audit`（GLLA）的 supervisor 概念，但**不引入第二套执行引擎**：
coder 已有「run + 轮次循环 + 工具 + 事件流 + 恢复」这套底座，goal 只是它上面的
一层**调度策略**——「本轮结束后要不要再开一轮」。

设计取舍：**一个 goal 轮 = 一个普通 run**。这样事件流、SSE 重放、取消、
进程重启恢复、子代理、压缩全部**零改动地复用**；goal 只负责「在 run 收尾时决定下一步」。

## 2. 为什么不是一个长 run

一个「跨 N 轮」的长 run 会同时毁掉三样东西：

1. **上下文**：所有轮次共享一个消息序列，几十轮后必然顶穿窗口（压缩只会让早期细节丢失）。
2. **可观测性**：用户看不到「跑到第几轮」，只有一个永远在转的圈。
3. **可恢复性**：进程重启后要从头重建一份巨大的历史。

拆成多个 run 后，每轮是一份**独立、可单独查看**的记录：「第 3 轮做了什么」直接点开
那一条 run 即可；上下文也只在**单个 run 内**增长，跨轮靠**续跑提示**接续（目标 + 完成
标准 + 上一轮收尾摘要），而不是把整段历史拖着走。

## 3. 状态与生命周期

状态落 `goals` 表（`crates/app/src/goal/mod.rs`），每会话**至多一个活跃目标**——
由部分唯一索引 `idx_goals_one_active` 兜底（与 `runs` 的 `idx_runs_one_active` 同一手法：
把「单活跃」从口头约定升级为**库级事实**）。

```
POST /api/sessions/:id/goal ─► active(turns=1, current_run_id=r1, token_budget 快照)
     r1 收尾（未调 finish_goal）─► supervise ─► active(turns=2, current_run_id=r2) …
     rN 内 finish_goal(outcome=complete, report) ─► supervise ─► completed（report 即最终报告）
     rN 内 finish_goal(outcome=blocked, blocker)（同一阻塞 <3 轮）
       ─► supervise ─► active 续跑（提示要求换实质不同的做法）…
     同一 blocker 连续 3 轮 ─► supervise ─► blocked（stop_reason 记阻塞条件）
     任一轮被取消 ─► supervise ─► cancelled
     连续 error 超限 / 轮数超限 / token 预算耗尽 / 续跑创建失败 ─► failed
     cancelled|failed|blocked 上 POST /api/goals/:id/resume ─► active(turns=1, 用量清零)…
```

`status`：`active` / `completed` / `failed` / `cancelled` / `blocked`。终态写 `finished_at`
与 `stop_reason`（`completed` 除外——它的「原因」就是 report 本身）。

**恢复**（§3.3）是唯一一条从未达成终态回到 `active` 的路径：它开的是**新周期**
（轮数与用量重算），不是「续上上一轮的计数」。

### 3.1 blocked：同一阻塞连续 3 轮才终止（对齐 trae update_goal）

`finish_goal` 带 `outcome`（`complete` 缺省 / `blocked`）与 `blocker`（一句话阻塞条件，
blocked 时必填）。blocked 不是「结束」的同义词：

- **计数在工具执行时落库**（`execute_finish`）：blocker 规范化（trim + 折叠空白）后与
  上一轮比较，相同则 `blocked_count += 1`，不同则重置为 1 并记录新条件。
  **计数按轮、不按工具调用**：`finish_claimed` 在 advance 时清零，天然标记「本 run 是否已
  声明过」——同一 run 内重复 finish_goal 同条件幂等（不重复 +1）、改写 blocker 从 1 重计；
  本 run 首次声明 complete 会清零历史计数（一次交付打断连续性）。
- **决策在收尾时**（`supervise → settle_claimed`）：`<3` 续跑，续跑提示带「连续第 n/3 轮」
  并要求换路径/降级/自行拍板；`=3` 才写 `blocked` 终态。
- 正常推进轮（done 且未声明阻塞）清零计数；基础设施 error 轮不动计数（它由独立的
  连续 2 轮 error 路径处理）。
- blocked 续跑时清掉 `finish_claimed/finish_outcome/report`（受阻报告不是最终交付物，
  只作为工具卡留在消息流），保留 `blocked_count/last_blocker`——判据跨轮存在。
- 前端结论卡按工具结果的 `outcome` 渲染：blocked 显示阻塞报告警告卡，副标题随次数变化——
  n<limit「第 n/3 次，目标继续」、n≥limit「第 n/3 次，达到连续上限，目标终止」
  （`blockedCardSubtitle`），**不得**挂「目标达成」。

### 3.2 token 预算

- 设置键 `goal_token_budget`（0 = 不设限，默认 0；正数钳至 10 亿），**开启时快照**进
  `goals.token_budget`（与轮数上限同口径）。
- `POST /api/sessions/:id/goal` 的请求体支持可选 `token_budget` **按本目标覆盖**
  （对齐 trae `create_goal(objective, token_budget?)`）：省略/null → 全局设置快照；
  显式数字 → 本目标单独值（0 = 不设限）；超上限钳制不报错，实际值以返回行准。
  UI 目前只用全局设置（`/goal` 输入模式保持单输入框），覆盖能力留在 API 层。
- 每轮收尾推进前，`tokens_used_since` 汇总会话内 `created_at >= goal.created_at` 消息的
  `total_tokens`（真实 LLM usage）写入 `tokens_used`，**并加上同期子代理子会话消耗**
  （按 `subagent_runs.parent_session_id + created_at` 聚合，口径同顶栏
  `subagent_token_totals`，只含直接子会话、按 goal 时间截断）——否则模型可借
  spawn_subagent 绕过预算。`budget>0 && used>=budget` 判 failed，
  不再建新 run。首轮与续跑提示都带「已用/剩余」预算行；`get_goal_status` 也返回这三项。
- goal 活跃期间拥有会话活跃位、队列顺延，因此创建后的 LLM 流量都属于该目标，按时间
  归因即可（messages 无 run_id 列）。

### 3.3 恢复：未达成终态 → 新周期（`POST /api/goals/:id/resume`）

用户对**未达成终态**（`cancelled` / `failed` / `blocked`）的目标点「恢复」：目标回到 `active`
并立即开一轮新 run。语义是**同一目标的新周期**，而不是「续上旧计数」：

- **重算**：`turns=1`、`tokens_used=0`、`finish_claimed=0`、`finish_outcome=None`、`report=None`、
  `stop_reason=None`、`finished_at=None`、`blocked_count=0`、`last_blocker=None`、
  `consecutive_errors=0`；`max_turns` 与 `token_budget` 按**恢复时刻**的设置重新快照。
  目标描述 / 会话归属 / `created_at` 不动，会话消息与旧结论卡全部保留。
- **计量起点前移**（本次引入的列 `goals.usage_since`）：`tokens_used` 由
  `tokens_used_since` 按时间窗口**全量覆盖**，窗口起点原本恒为 `created_at`——恢复时若只把
  `tokens_used` 清零，第一次推进就会把旧消耗重算回来，目标一恢复就立即再判 failed。
  故恢复写 `usage_since = now`，起点取值收在 `usage_since(goal)` 一处（`advance` 是唯一调用点）。
  **不改 `created_at`**：那会连带改变 `latest_for_session` 的排序口径（恢复旧目标会让它插队成「最近一条」）。
- **不重复劳动**：恢复轮的提示词由 `resume_prompt` 生成（与 `continuation_prompt` 并列的另一支，
  复用它共享的目标 / 预算行 / report 契约），带上上一周期的结局与原因、
  已执行轮数，并要求先核实当前实际状态再接着做。
- **拒绝路径**（都不产生副作用：不建 run、不改 goal 行）：目标不存在（404）；
  进行中（「正在运行中，无需恢复」）；已达成（正常终点，要接着做别的事请开新目标）；
  该会话已有另一个进行中的目标（显式检查，避免把底层唯一索引报错抛给用户）；
  会话忙（建 run 时被 `idx_runs_one_active` / `create_run_if_idle` 拦下）。
- **建 run 与写行的顺序**：先建 run、再写 goal 行；写行失败则把新 run 标 cancelled
  （与 `start_with_budget` 防幽灵 run 同一手法）。反过来先写行的话，建 run 失败（会话忙）时
  目标会变成 `active` 却没有轮在跑——卡死且要人工介入。
- **与 `supervise` 的关系**：恢复把 `current_run_id` 指向新 run，被取消的旧轮收尾时
  `supervise` 查不到匹配行（它只处理 `status='active' AND current_run_id=?`），不会误推进新周期。

## 4. 关键不变量

### 4.1 `supervise` 在 `finalize_run` 里、早于队列推进

收尾顺序（见 `DESIGN-architecture.md` §3.4）：

```
db.finish_run_or_log → runs.finish(run_id) → goal::supervise → promote_queued_run
```

- `runs.finish` 必须最先（释放内存活跃 entry，否则续跑 run 建不出来）。
- `supervise` 必须早于 `promote_queued_run`：goal 活跃期间它**拥有**会话的活跃位
  （`advance` 先建下一轮 run）。顺序反了，排队任务会抢占活跃位，goal 的下一轮永远建不出来。
- `supervise` **只处理**「活跃 goal 且 `current_run_id` 正是刚结束的那个 run」。
  其余情况（普通对话、已终态 goal、goal 的历史轮、会话队列推进产生的 run）一律不动。

### 4.2 `finish_goal` ≠ `finish_task`

- `finish_task` 结束的是**本轮 run**（goal 模式下等于结束这一轮，supervise 会再开下一轮）；
- `finish_goal` 声明目标的结局：`outcome=complete`（缺省）结束整个目标；`outcome=blocked`
  不立即结束——同一 blocker 连续 3 轮才判 blocked（§3.1），中间仍由 supervise 续跑。

两者可能在同一轮里都被调用，因此 `run_exec` 里**先判 `last_goal_report`、再判
`last_finish_summary`**——「目标声明结局」是更强的信号。抽取函数靠结果里的
`goal: true` 标记区分（而不是字段组合），改字段名不会误判。blocked 轮同样结束当前 run，
run_exec 无需感知 outcome——归档/续跑的分歧全部封装在 supervise。

### 4.3 提问：无人值守用短超时

goal 轮是无人值守场景（用户「开启后不管、等报告」）。因此：

- 续跑提示**明确要求不要调用 `ask_user_question`**，需要拍板的事项自行决策并写进报告的
  「未验证项与假设」；
- 真问了也只用 `goal_ask_timeout_secs`（默认 120s，远小于普通对话的 1800s），
  避免一个提问把整个目标卡住半小时。

解析唯一实现在 `goal::ask_timeout_secs`；`ToolContext.ask_timeout_secs` 由
`agent::execute_tool_round`（唯一构造点）每工具轮写入一次。

### 4.4 终止是有界的

- 连续 `MAX_CONSECUTIVE_ERRORS`（2）轮基础设施 error → `failed`。**首轮失败会带着失败
  原因续跑一次**（bounded recovery）。
- 同一阻塞条件连续 `MAX_CONSECUTIVE_BLOCKED`（3）轮 → `blocked`（§3.1）。
- 轮数上限（`goal_max_turns`，**开启时快照**）→ `failed`。
- token 预算耗尽（`goal_token_budget`，**开启时快照**；0 = 不限）→ `failed`（§3.2）。
- 续跑 run 创建失败（DB 故障 / 会话忙）→ `failed`（没有可恢复的执行载体）。

### 4.5 取消即停止整个目标

取消 goal 当前轮的 run（停止按钮）= 停止整个 goal。理由：goal 模式下单轮没有独立意义，
用户的「停」就是「别跑了」。想要**纠偏**（而不是停止）走运行中插入输入
（`POST /api/runs/:id/input`），不必打断。

### 4.6 三支提示词的行为规则只有一个来源

首轮 / 续跑 / 恢复三支提示词（`first_round_prompt` / `continuation_prompt` / `resume_prompt`）
的差别**只在「怎么接上一轮」**；「什么时候算完成、怎么报告、被卡住怎么办、无人值守怎么
决策、本轮怎么留下可接续的进展」是同一套要求，因此各由一处函数提供：

- `goal_header` —— 目标段（只有目标描述：完成标准已于 2026-10-18 整体移除，见 §4.7）；
- `goal_rules` —— 行为规则段（进度接力三行、`get_goal_status` 自查、临近上限先收敛、
  token 预算行、`finish_goal` 完成出口、report 格式契约、blocked 三连语义、
  不调 `ask_user_question`）。

为什么必须收敛：各写一份时新增一条必然漏掉某一支，而**漏掉的那支完全静默**——模型只是
少收到一条要求，没有任何报错。典型症状是「进度接力」只加在首轮，于是续跑轮又开始写
「做了一些优化」这种下一轮无法接续的总结。

首轮与续跑/恢复的**一处实质差异**保留：续跑与恢复额外要求「动手前先确认上一轮改动的
实际状态（读文件 / 跑一次检查），不要只按上一轮的自述推断」。

### 4.7 完成标准（done_when）已整体移除

2026-10-18 用户拍板：界面上**从来没有**「完成标准」输入入口，而后端却留着 `done_when`
字段与一整段提示词分支，于是每一轮都往提示词里塞一句
「（用户未显式给出完成标准。按目标语义自行判断并从严把握…）」。那句话是**固定文字**——
不携带任何用户信息，只是把「本来就没有这条信息」写长了。

因此整体移除：`Goal.done_when` 字段、`goals.done_when` 列（新库不再建）、
三支提示词的完成标准段与 `done_when_text`、`StartGoalReq.done_when` 与 8000 上限校验、
`get_goal_status` 的 `done_when` 字段、前端 `goalDoneWhen` / `.goal-donewhen-input` /
目标条的「完成标准：」行。

**旧库残留列不删**：SQLite 删列要重建整表，不可逆且对本功能无收益；代码层已不再读写它，
旧库里那一列就只是一个不被引用的历史遗留。旧数据里用户填过的完成标准因此**不会**再出现在
提示词或界面上——这是移除该能力的必然结果（用户已确认）。

模型怎么判断「做完了」：由它按目标语义自行给出，并写进 `finish_goal` 的 report。
门禁：`frontend/src/goalCard.test.mjs` 的「完成标准（done_when）已整体移除，不得回潮」
逐层扫后端结构体 / SQL 列清单 / 提示词构造函数与前端 api·useGoal·goalCard·渲染层。

## 5. 重启恢复

- `recover_runs` 重新调度仍在 `pending`/`running` 的当前轮 → 其 `finalize_run` 正常触发
  `supervise`，无需特殊处理。
- `goal::recover_stale`（启动时）处理**当前轮已终态、但 supervise 没来得及跑**的情况
  （进程在两者之间被杀）：已声明结局 → 走同一个 `settle_claimed`（complete 归档 / blocked
  续跑或判终态）；`done` → 清零阻塞计数后推进；`error`/`interrupted`
  → 计入连续失败后推进或判 failed。

## 6. 工具集与前端

- `finish_goal` 由 `tool_catalog::append_conditional_defs(defs, …, goal_active)` **仅当
  本 run 是活跃目标的当前轮**时追加（同条件还追加只读的 `get_goal_status`：模型随时查
  轮次 / n-of-3 阻塞计数 / token 已用·预算·剩余，无参数、不改变状态，对齐 trae get_goal）。
  `goal_active` 在 `run_exec` 里读一次——goal 状态只在
  run 之间变化（supervise 在 finalize 推进），run 生命周期内恒定。
- **目标轮里这两个工具越过两层白名单**（`2026-10-19` 修；判据唯一实现在
  `tool_catalog::is_goal_tool`，早退在 `pipeline::Pipeline::check` 开头）：模式 `tools`
  roster 与子代理类型 `tools` 都**不**裁它们。
  缺陷形态（用户报「我用 minimal 开启目标，模型说没有 finish_goal」）：追加确实发生了，
  但紧接着 `apply_pipeline` 用模式 roster 过滤，而 `preset::MINIMAL_TOOLS` 里没有这两个名字
  → 它们被**静默裁掉**；执行期同一个 `Pipeline` 再拒一次。于是模型照目标提示词去调只会拿到
  「不允许调用 finish_goal」，目标永远无法以 complete 收尾，只能烧到轮数上限判 failed。
  判据是「目标完成出口不是能力」：roster 回答「这个工作方式能用哪些能力」，而汇报目标结局
  是宿主强加的**协议动作**。豁免**只在 `goal_active` 为真时**生效（普通对话照旧被 roster 裁），
  且**不溢出**到能力类工具。
  `goal_active` 必须从 `build_tool_defs` → `apply_pipeline` → `Pipeline` 与
  `run_exec` → `execute_tool_round` → `Pipeline` **两条链各自逐层传下来**（都做成必填参数，
  不设默认值：漏传的后果就是上面那个缺陷，且不报错）。
  `build_initial_context` 内传 `false` 是**有意**的：它只判 `use_skill` / `use_command` /
  `mcp_reconnect` 这三个能力类工具，与 goal 工具不相交。
  守卫：`pipeline.rs::goal工具在目标轮越过模式白名单` / `…越过子代理类型白名单`、
  `tool_catalog.rs::goal工具名单与实际追加的定义一致`、
  `agent/tests.rs::极简模式开启目标后finish_goal仍可下发并调用`（端到端：下发 + 执行 + 归档）、
  `agent/tests.rs::普通对话不下发finish_goal`（反向）。
- 前端分三层，**状态机 / 纯函数 / 视图分开**：
  - `goalCard.js`：纯函数（状态判定（含 blocked）/ **可恢复判据 `isGoalResumable`** /
    进度文案 / 标题措辞 `goalHeading` / 预算文案 `goalBudgetText` / blocked 卡副标题 / 输入校验 /
    `GOAL_TEXT_LIMIT` / `GOAL_TOOL` / **提示音判据 `goalRoundContinues`**），有单测；
    工具名与状态字面量**只有这一处**来源。
  - `goalPrompt.js`：goal 轮提示词消息的解析（`GOAL_ROUND_KIND` + `parseGoalPrompt` +
    `goalPromptHeading`），纯函数、有单测。**必须住在这里而不是 `messages.jsx`**：`.mjs`
    单测导不进 JSX，放进去就只能抄一份实现来测（抄的副本拦不住线上回归）。
  - `useGoal.js`：会话级状态机（拉取 / 开启 / 停止 / **恢复** / 修改 / 删除 / 复位），带会话代际守卫；
    `refresh` 返回 `Promise<Goal|null>`（提示音判据依赖它拿到**推进后**的状态）；
    宿主（`App.jsx`）只负责把它接到会话上下文上。
  - `goalCard.jsx`：`GoalSection`（目标条 + 修改对话框的**唯一装配处**，含归属判据）、
    `GoalBar`（靶心 / 状态标题 / 目标摘要 / 编辑 / 停止 / **恢复** / 两段式删除 / 展开详情）、
    `GoalEditDialog`（修改目标描述的模态：Esc 取消、Ctrl+Enter 确认）。
  - `toolCards.jsx::GoalConclusionCard`：按工具结果 `outcome` 渲染——complete 是「目标达成」
    卡，blocked 是「阻塞报告（第 n/3 次，目标继续）」警告卡；与 `FinishCard` 同一套 HTML
    渲染与截断提示。
  - `messages.jsx::GoalPromptCard`：每一轮注入的提示词消息（`kind='goal_round'`）渲染成
    **默认折叠**卡片。折叠态一行（标题 + 上一轮结果摘要），展开态按 `# ` 分段渲染。
- **开启入口是输入框的 `/goal` 斜杠命令**（`mention.js::BUILTIN_SLASH_COMMANDS`），
  不再有内联开启面板：
  - 输入 `/` 弹出命令菜单（「最近使用 / 命令 / 技能」三个分组），选中 Goal 后输入框进入
    **Goal 输入模式**（彩色 `Goal` 徽标 + 短占位符「输入你的任务。」），直接写任务发送即开启；
    手打 `/goal 任务内容` 直接发送也能开启（`parseLeadingSlashCommand` 兜底）。
  - Esc（或点徽标 ×）退出 Goal 模式；会话忙时该模式只提供停止按钮（目标不能排队/插入，
    后端对忙碌会话回 409，前端同口径不放行）。Goal 模式不跨会话存活，模式中的文本不进草稿。
  - **Goal 模式只关掉 `/`，`@` 文件引用照常**：判据是 `detectMention(text, pos, { allowSlash })`
    的单一开关，`@` 在开关判定**之前**就返回（`allowSlash: false` 只是不认行首 `/`）。
    理由：`/` 是宿主自己的控制命令、与目标描述无关，而「把 `src/a.rs` 改成 X」恰恰是最
    常见的目标写法。修前 `onChange` 在 Goal 模式下整份 `setMention(null)` 直接返回，
    于是按 `@` 什么也弹不出来。同一处还有一条顺序不变量：**补全弹层开着的 Esc 只关弹层**，
    不得直接退出 Goal 模式并清空草稿（用户本意只是关候选框）。
  - **完成标准没有前端入口，能力已整体移除**（2026-10-18，见 §4.7）：Goal 模式下只有
    一个目标描述输入框。旧版后端留着 `done_when` 分支，导致每轮提示词里多一句不携带任何
    用户信息的固定说明。
  - **图片与文本附件随目标一起提交**：两处开启入口（Goal 模式分支、手打 `/goal` 兜底）都走
    `composeContent()` 取 `{ contentWithRefs, images }`，再 `goalCtl.start(objective, images)`。
    修前只发正文，输入区里的图被**静默丢弃**（缩略图还在、模型看不到、无任何报错）。
    文本附件以 `@路径` 追加在目标描述末尾（agent 侧的 `@引用` 展开对首轮 user 消息同样生效）。
    提交成功后必须清空 `images`/`pastes`，否则下一条消息会把它们重复带上。
- 渲染位置：目标区属于会话线程（`threadPane.jsx` 里的 `<GoalSection>`），位于消息区之下、
  输入区之上——目标是**会话级持续状态**，放进消息流会随滚动消失。
- **恢复按钮与停止按钮同位置互斥**：`active` 显示停止（`IcoPause`）；未达成终态
  （`isGoalResumable`：已停止 / 失败 / 已受阻）显示恢复（`IcoPlay`）；已达成两者都不显示
  （只有编辑/删除/展开）。可恢复判据只在 `goalCard.js` 一处，渲染层不得再写状态字面量
  （有静态门禁盖住）。恢复在途时按钮 `disabled`，失败走既有 notice 链路。
- **首轮 run 由后端创建，前端必须主动「认领 + 订阅」**（2026-10-17 修，用户报
  「/goal 之后不会自动刷新，要手动 F5 或切会话再换回来才出现」）：`POST /api/sessions/:id/goal`
  内部 `spawn_run` 后只返回 goal DTO，前端**拿不到 run.id**。若只 `setBusy(true)`，
  两条自愈路径会同时早退（`resyncFromServer` 要 runId、`adoptRunningRunForCurrentSession`
  要空闲），界面永久停在空态。修法是 `App.jsx::adoptStartedRun(s)`：置忙后取
  `GET /api/sessions/:id/active-run` + 消息页，活跃则复用 `restoreRun`（`since=0` 重放，
  与「切到运行中会话」同一条路径），已瞬间终态则按 DB 重建，**失败必须复位 busy**
  交回列表轮询。goal 的两处入口（Goal 模式分支、手打 `/goal <任务>` 兜底）都调它。
- 判据的两条不变量（都有静态门禁）：工具名不得在渲染层再写一遍字面量；
  Goal 模式忙态必须拦截发送（与后端「会话忙 ⇒ 409」同口径）；每一处 `goalCtl.start(`
  之后必须出现 `adoptStartedRun(`（只置忙 = 永久空态）。
- API：`POST /api/sessions/:id/goal`（开启；体含 `objective` / `token_budget?` / `mode?` / `images?`；
  `GET /api/sessions/:id/goal`（读最近一条）、  `POST /api/goals/:id/cancel`（停止）、`POST /api/goals/:id/resume`（恢复未达成终态，§3.3）、
  `PATCH /api/goals/:id`（修改进行中目标的描述，
  仅 active；下一轮续跑生效）、`DELETE /api/goals/:id`（删除；活跃目标先取消当前轮再删行）。

## 7. 与既有机制的关系

- **队列**：goal 活跃期间拥有会话活跃位，队列任务顺延到目标结束后执行（不会丢）。
- **模式**：goal 首轮与普通任务同口径（未锁定会话锁定为默认全能力），续跑沿用会话锁定值。
- **子代理 / 压缩 / 快照**：逐轮各自独立生效，无需感知 goal 的存在。
- **提示音**：推进中的中间轮**不响**，只有目标进入终态（达成 / 失败 / 被停止 / 受阻）才响一次。
  判据唯一实现是 `goalCard.js::goalRoundContinues`，且必须在 `useGoal.refresh` 的响应
  **之后**求值——后端顺序是 `emit(Done)` → `runs.finish` → `supervise`，前端收到终态事件时
  goals 行还是本轮开始前的快照，据其求值会把「目标达成的最后一轮」判成继续而静音。
- **提示词消息的可见形态**：宿主每轮注入的 goal 提示词是一条 `role='user'` 的消息，
  带 `messages.kind='goal_round'`（判据唯一在 `goal::is_current_goal_round`：
  `goals.current_run_id == 本 run`）。前端据此渲染成默认折叠卡片；它**仍是本轮的「用户输入」**
  （`turnCut.js::historyEndIndex` 的切点不受影响，与 `⟦ctx⟧` 那种「不是本轮输入」的注入段不同）。
  改动前落下的历史行由启动时的一次幂等回填补齐（判据是两个正文前缀常量的组合）。

## 8. 测试护栏

- 后端 `crates/app/src/goal/tests.rs`：持久层（单活跃索引 + 旧列迁移幂等 + 真旧版表迁移）、
  推进/终止决策、轮数上限、token 预算耗尽与按目标覆盖、失败退避、
  blocked 三连判据（同条件累加/换条件重置/推进清零/参数校验/**同 run 重复调用不重复计数**/
  complete 打断连续性/**最后一轮 blocked 仍受轮数上限与 token 预算约束，不绕过续跑**）、
  `get_goal_status` 只读工具（字段/门控/清单同源）、取消、重启恢复、
  提问时限分流、工具结果标记、修改/删除目标、
  **恢复**（三态重算与清场、计量起点前移、五类拒绝路径无副作用、恢复提示词带上周期结局）、
  **三支提示词同源**（`finish_goal`/`blocked`/不提问/进度接力/`get_goal_status` 五条必须同时
  出现在三支里；反向对照：删掉 `goal_rules` 里的一条 → 三支同时变红）、
  **目标首轮透传图片**（`runs.images` 有值 / 无图时落 `None` 而非空数组）。
- 前端 `frontend/src/goalCard.test.mjs`：状态字面量契约（5 态含 blocked）、预算文案不编造、
  blocked 卡片分流、进度文案、输入校验上限、卡片确实接上 API 与 `App.jsx`、`/goal` 命令与
  Goal 模式接线、忙态拦截、修改对话框与目标条守卫、**可恢复判据与恢复按钮四层接线**、
  **`/goal` 首轮 run 的认领与订阅**（两处入口都断言，反向对照 5 方向全红）、
  **Goal 模式下 `@` 文件引用可用**（只关 `/`；含「补全弹层 Esc 先于 Goal 退出」的顺序断言）、
  **图片/附件不被静默丢弃**（两处入口都断言第三个参数、`useGoal`→`api` 字段收敛、后端
  共用 `validate_input`）。
- 前端 `frontend/src/goalContract.test.mjs`：直接解析 Rust 常量/DTO/上限，五态集合、
  blocked/预算字段、blocker=1000 与文本=8000 双上限逐项对齐。
- 前端 `frontend/src/mention.test.mjs`：内置命令分组（最近使用 / 命令 / 技能）、
  最近记录去重截断、手打 `/goal` 的命令解析。
