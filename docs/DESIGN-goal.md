# 长期目标（Goal）：跨多轮自主推进，直到达成并交付报告

> **时效定位：现状描述。**
> 本文描述 goal 功能的现行设计与契约。可变的具体值（设置键名、常量数值、端点键名、
> 界面入口）以代码与 `.coder/memory/` 为准；本文只讲设计意图与不变量。
> 面向使用者的能力说明见 `CONFIGURATION.md`。

## 1. 这是什么

用户给一个**目标**（可附「完成标准」），代理**跨多轮自动推进**，每轮做完实际工作后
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
POST /api/sessions/:id/goal ─► active(turns=1, current_run_id=r1)
     r1 收尾（未调 finish_goal）─► supervise ─► active(turns=2, current_run_id=r2) …
     rN 内调用 finish_goal(report) ─► finish_claimed=1 ─► run done
     ─► supervise ─► completed（report 即最终报告）
     任一轮被取消 ─► supervise ─► cancelled
     连续 error 超限 / 轮数超限 / 续跑创建失败 ─► failed
```

`status`：`active` / `completed` / `failed` / `cancelled`。终态写 `finished_at` 与
`stop_reason`（`completed` 除外——它的「原因」就是 report 本身）。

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
- `finish_goal` 结束的是**整个目标**，`report` 是最终交付结论。

两者可能在同一轮里都被调用，因此 `run_exec` 里**先判 `last_goal_report`、再判
`last_finish_summary`**——「整个目标完成」是更强的信号。抽取函数靠结果里的
`goal: true` 标记区分（而不是字段组合），改字段名不会误判。

### 4.3 提问：无人值守用短超时

goal 轮是无人值守场景（用户「开启后不管、等报告」）。因此：

- 续跑提示**明确要求不要调用 `ask_user_question`**，需要拍板的事项自行决策并写进报告的
  「未验证项与假设」；
- 真问了也只用 `goal_ask_timeout_secs`（默认 120s，远小于普通对话的 1800s），
  避免一个提问把整个目标卡住半小时。

解析唯一实现在 `goal::ask_timeout_secs`；`ToolContext.ask_timeout_secs` 由
`agent::execute_tool_round`（唯一构造点）每工具轮写入一次。

### 4.4 失败是有界的

- 连续 `MAX_CONSECUTIVE_ERRORS` 轮以 error 收尾 → `failed`。**首轮失败会带着失败原因
  续跑一次**（bounded recovery：让模型自己修，而不是一次失败就整体判死）。
- 轮数上限（`goal_max_turns`，**开启时快照**，改设置不影响进行中的目标）→ `failed`。
- 续跑 run 创建失败（DB 故障 / 会话忙）→ `failed`（没有可恢复的执行载体）。

### 4.5 取消即停止整个目标

取消 goal 当前轮的 run（停止按钮）= 停止整个 goal。理由：goal 模式下单轮没有独立意义，
用户的「停」就是「别跑了」。想要**纠偏**（而不是停止）走运行中插入输入
（`POST /api/runs/:id/input`），不必打断。

## 5. 重启恢复

- `recover_runs` 重新调度仍在 `pending`/`running` 的当前轮 → 其 `finalize_run` 正常触发
  `supervise`，无需特殊处理。
- `goal::recover_stale`（启动时）处理**当前轮已终态、但 supervise 没来得及跑**的情况
  （进程在两者之间被杀）：`finish_claimed=1` → 归档；`done` → 推进；`error`/`interrupted`
  → 计入连续失败后推进或判 failed。

## 6. 工具集与前端

- `finish_goal` 由 `tool_catalog::append_conditional_defs(defs, …, goal_active)` **仅当
  本 run 是活跃目标的当前轮**时追加。`goal_active` 在 `run_exec` 里读一次——goal 状态只在
  run 之间变化（supervise 在 finalize 推进），run 生命周期内恒定。
- 前端分三层，**状态机 / 纯函数 / 视图分开**：
  - `goalCard.js`：纯函数（状态判定 / 进度文案 / 标题措辞 `goalHeading` / 输入校验 /
    `GOAL_TEXT_LIMIT` / `GOAL_TOOL`），有单测；工具名与状态字面量**只有这一处**来源。
  - `useGoal.js`：会话级状态机（拉取 / 开启 / 停止 / 修改 / 删除 / 复位），带会话代际守卫；
    宿主（`App.jsx`）只负责把它接到会话上下文上。
  - `goalCard.jsx`：`GoalSection`（目标条 + 修改对话框的**唯一装配处**，含归属判据）、
    `GoalBar`（靶心 / 状态标题 / 目标摘要 / 编辑 / 停止 / 两段式删除 / 展开详情）、
    `GoalEditDialog`（修改目标描述的模态：Esc 取消、Ctrl+Enter 确认）。
  - `toolCards.jsx::GoalConclusionCard`：`finish_goal` 的成功调用渲染成「目标达成」结论卡，
    与 `FinishCard` 同一套 HTML 渲染与截断提示。
- **开启入口是输入框的 `/goal` 斜杠命令**（`mention.js::BUILTIN_SLASH_COMMANDS`），
  不再有内联开启面板：
  - 输入 `/` 弹出命令菜单（「最近使用 / 命令 / 技能」三个分组），选中 Goal 后输入框进入
    **Goal 输入模式**（彩色 `Goal` 徽标 + 短占位符「输入你的任务。」），直接写任务发送即开启；
    手打 `/goal 任务内容` 直接发送也能开启（`parseLeadingSlashCommand` 兜底）。
  - Esc（或点徽标 ×）退出 Goal 模式；会话忙时该模式只提供停止按钮（目标不能排队/插入，
    后端对忙碌会话回 409，前端同口径不放行）。Goal 模式不跨会话存活，模式中的文本不进草稿。
- 渲染位置：目标区属于会话线程（`threadPane.jsx` 里的 `<GoalSection>`），位于消息区之下、
  输入区之上——目标是**会话级持续状态**，放进消息流会随滚动消失。
- 判据的两条不变量（都有静态门禁）：工具名不得在渲染层再写一遍字面量；
  Goal 模式忙态必须拦截发送（与后端「会话忙 ⇒ 409」同口径）。
- API：`POST /api/sessions/:id/goal`（开启）、`GET /api/sessions/:id/goal`（读最近一条）、
  `POST /api/goals/:id/cancel`（停止）、`PATCH /api/goals/:id`（修改进行中目标的描述，
  仅 active；下一轮续跑生效）、`DELETE /api/goals/:id`（删除；活跃目标先取消当前轮再删行）。

## 7. 与既有机制的关系

- **队列**：goal 活跃期间拥有会话活跃位，队列任务顺延到目标结束后执行（不会丢）。
- **模式**：goal 首轮与普通任务同口径（未锁定会话锁定为默认全能力），续跑沿用会话锁定值。
- **子代理 / 压缩 / 快照**：逐轮各自独立生效，无需感知 goal 的存在。

## 8. 测试护栏

- 后端 `crates/app/src/goal/tests.rs`：持久层（单活跃索引）、推进/终止决策、轮数上限、
  失败退避、取消、重启恢复、提问时限分流、工具结果标记、修改/删除目标。
- 前端 `frontend/src/goalCard.test.mjs`：状态字面量契约、进度文案不编造数字、输入校验上限、
  卡片确实接上 API 与 `App.jsx`、`/goal` 命令与 Goal 模式接线、忙态拦截、修改对话框与目标条守卫。
- 前端 `frontend/src/mention.test.mjs`：内置命令分组（最近使用 / 命令 / 技能）、
  最近记录去重截断、手打 `/goal` 的命令解析。
