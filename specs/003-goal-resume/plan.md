# Implementation Plan: 长期目标（Goal）的「恢复」——未达成终态一键续跑

**Branch**: `003-goal-resume` | **Date**: 2026-10-13 | **Spec**: [`spec.md`](./spec.md)

**Input**: `specs/003-goal-resume/spec.md`

## Summary

给 goal 增加「恢复」：`POST /api/goals/:id/resume` 把 `cancelled` / `failed` / `blocked` 的目标
重新置为 `active` 并立即开一轮新的 run。按用户拍板的**重算**语义：`turns=1`、`tokens_used=0`、
轮数上限与 token 预算读**恢复时刻**的设置重新快照；上一周期的终止原因 / 报告 / 结局声明 /
阻塞与失败计数全部清除。前端在目标条上与「停止」同位置（互斥切换）加一个恢复按钮（`IcoPlay`）。

「重算」有一个必须处理的既有口径：token 计量按 `messages.created_at >= goal.created_at`
**全量覆盖** `tokens_used`（`advance` → `tokens_used_since`），把 `tokens_used` 清零后，
第一次推进就会把恢复前的消耗重算回来——目标一恢复就立即再次判 failed。因此新增
`goals.usage_since`（计量起点；空 = 回落 `created_at`），恢复时写为当前时刻，
计量唯一入口改为 `usage_since ?? created_at`。

## Technical Context

**Language/Version**：Rust（`crates/app`，axum）+ 前端 `frontend/`（Vite + React JSX）。

**已确认的既有实现（本次要碰的点）**：

| 位置 | 现状 |
|---|---|
| `goal/mod.rs::Goal` / `GOAL_COLS` / `row_to_goal` / `db_insert_goal` / `db_save_goal` | 一行 20 列；加字段要四处同步（加列 + 迁移） |
| `goal/mod.rs::ensure_schema` | 建表 + 部分唯一索引 `idx_goals_one_active`；旧库补列走 `ALTER TABLE ... ADD COLUMN` + `duplicate column name` 容错（现成迁移手法） |
| `goal/mod.rs::tokens_used_since(session_id, since)` | 会话内 `created_at >= since` 的 messages `total_tokens` 合计 + 同期子代理子会话；`advance`（829 行）调用后**覆盖** `goal.tokens_used` |
| `goal/mod.rs::advance` | 轮数 +1 → 超上限判 failed → 预算检查 → 清 claim/outcome（blocked 时清 report）→ 建续跑 run → 落库 → `spawn_run`；`mode` 取 `session_mode_lock`（locked 时用锁定值） |
| `goal/mod.rs::supervise` | 只处理 `status='active' AND current_run_id=?` 的行——恢复把 `current_run_id` 指向新 run 后，被取消的旧轮收尾不会误推进新周期 |
| `goal/mod.rs::cancel` / `edit` / `remove` | 终态拒绝的理由与错误消息（`目标不存在` / `终态` 关键字被 handler 用来分流 404/409） |
| `goal/mod.rs::start_with_budget` | 顺序：建 run → 插 goal 行；插行失败时把 run 标 cancelled 再返回错误（防幽灵 run）——恢复沿用同一防御思路 |
| `db/mod.rs::create_run_if_idle` | 会话忙（有 pending/running run）→ `Err`（消息面向用户，HTTP 409）；单事务 + `idx_runs_one_active` |
| `goal/mod.rs::router` | `/api/sessions/:id/goal`(POST/GET)、`/api/goals/:id/cancel`(POST)、`/api/goals/:id`(PATCH/DELETE) |
| 前端 `goalCard.js` | 纯函数层：`GOAL_STATUS` / `isGoalActive` / `isGoalTerminal` / `goalHeading` …（判据唯一来源） |
| 前端 `useGoal.js` | `{ goal, owner, stopping, refresh, start, stop, edit, remove, reset }`；错误统一走 `onError` |
| 前端 `goalCard.jsx::GoalBar` | 按钮组：编辑（active）/ 停止（active）/ 删除（两段式）/ 展开；`GoalSection` 是装配处 |
| 前端 `threadPane.jsx` | `<GoalSection onStop={goalCtl.stop} onEdit={…} onRemove={…} stopping={goalCtl.stopping} …>` |
| 前端 `api.js` | `startGoal` / `getGoal` / `cancelGoal` / `editGoal` / `deleteGoal` 五个封装 |
| 测试 | `crates/app/src/goal/tests.rs`（1609 行，38 项，helper：`state_and_dir` / `new_session` / `insert_goal` / `seeded_active_goal`）；`frontend/src/goalCard.test.mjs` + `goalContract.test.mjs` |

**构建与验证命令**：`cargo test -p app --bins goal::`、`cargo clippy --workspace --all-targets`、
`node frontend/src/goalCard.test.mjs`、`node frontend/src/goalContract.test.mjs`、`cd frontend; npm test`、
`pwsh ./check.ps1`（全门禁）、`pwsh ./build.ps1`（部署）。

**真实验收入口**：`http://127.0.0.1:7610`（目标条 → 停止 → 恢复）；`POST /api/goals/:id/resume`
（curl/浏览器 fetch）；`GET /api/sessions/:id/goal` 读状态。

**约束**：恢复轮与普通目标轮**完全同构**（不新增执行路径）；恢复是**同步** HTTP 操作（建 run + 写行
都是 DB 操作，与 `start` 同级耗时）；goal 状态只在 run 之间变化的口径不变。

## 结构决策

| # | 决策 | 备选与否掉的理由 |
|---|---|---|
| D1 | 新端点 **`POST /api/goals/:id/resume`**（与 `/cancel` 对称） | 备选：复用 `POST /api/sessions/:id/goal` 加「恢复」参数（一个端点两种语义，前端要先查有无终态目标）；备选：`PATCH /api/goals/:id` 改 status（与「修改描述」的既有 PATCH 语义冲突）。对称端点最省心智 |
| D2 | 新增列 **`usage_since TEXT`**（token 计量起点；NULL = 回落 `created_at`）；`advance` 的计量改为 `goal.usage_since.as_deref().unwrap_or(&goal.created_at)` | 备选：恢复时改写 `created_at`（污染「创建时间」语义，且改变 `latest_for_session` 的 `ORDER BY created_at DESC` 排序口径——恢复一条旧目标会让它插队成「最近一条」）；备选：让 `advance` 只累加增量（没有「上轮结束时刻」字段，无处存基准） |
| D3 | 恢复的额度 = **当前设置的重新快照**（`max_turns_setting` / `token_budget_setting`）；轮数/用量清零 | 用户已拍板「重算」（见 spec 澄清答复）。备选：续期（保留已用 + 设置值）与「需先提高设置」都在澄清中被否 |
| D4 | 恢复提示词 = 新函数 **`resume_prompt(goal, prev_status, prev_reason, prev_turns, prev_report)`**，内部复用 `done_when_text` / `budget_line` / `report_format_contract` | 备选：给 `continuation_prompt` 加第四种分支——它的语义是「上一轮结束」，恢复是「上一周期已终止」，参数也不同（需要 prev_* 快照）；加分支会让一个函数背两套语义 |
| D5 | 顺序：**校验 → 生成提示词 → 建 run → 写 goal 行 → `spawn_run`**；写行失败时把刚建的 run 标 cancelled 并返回错误 | 备选：先写 goal（active）再建 run——建 run 失败（会话忙）时目标已成 active 却没有轮在跑，卡死且要人工干预。先建 run 失败则直接返回，goal 未动 |
| D6 | 恢复前**显式检查**「同会话已有活跃目标」并报可读错误；库级 `idx_goals_one_active` 仍兜底 | 备选：直接 UPDATE 吃索引错误——错误消息是底层 SQLite 文本，无法给用户看，也无法用关键字分流 404/409 |
| D7 | 前端可恢复判据 **`isGoalResumable(goal)`**（`goalCard.js`，唯一来源）：`cancelled`/`failed`/`blocked` → true | 备选：组件里写 `status !== 'active' && status !== 'completed'`——判据散落在 JSX，静态测试只能断言字面量，后端加状态时静默漂移 |
| D8 | 按钮位置：与「停止」**同位置互斥**（active 显停止 / 未达成终态显恢复）；新增图标 `IcoPlay`（圆圈+三角，与 `IcoPause` 同风格） | 备选：恢复与删除并列常显——终态时按钮组多到四个图标，窄屏挤压摘要（`narrowLayout` 守卫盯着 `.gb-actions` 的 flex 约束） |
| D9 | 恢复中状态 `resuming`（`useGoal`）→ 按钮 `disabled`；失败走既有 `onError`（notice） | 备选：按钮内联错误——本项目 goal 前端**没有**内联错误通道（既有分层约定：失败统一走 notice） |
| D10 | `get_goal_status` 工具 / 预算行 / 目标条预算文案**不改** | 它们读 `tokens_used` 同一列，重算语义经 `advance` 一处落地后全部自动正确；各自加判断只会多出第二处判据 |

## 数据与契约

### 数据

- `goals` 表新增 **`usage_since TEXT`**（可空）：
  - 建表语句加列；旧库走 `ALTER TABLE goals ADD COLUMN usage_since TEXT`（幂等，`duplicate column name` 容错）。
  - **语义**：`tokens_used` 的累计起点；**NULL = 回落 `created_at`**（旧库与未恢复过的目标与现状逐字节同行为）。
  - 恢复时写 `usage_since = now`，同时 `tokens_used = 0`。
  - 四处 SQL 同步：`GOAL_COLS` / `row_to_goal` / `db_insert_goal` / `db_save_goal`。
- `Goal` DTO 新增 `usage_since: Option<String>`（`skip_serializing_if = "Option::is_none"`，与 `stop_reason` 同风格）。
  前端**不消费**它 → `goalContract.test.mjs` 的「前端消费字段」清单不新增（契约是单向的：清单里的字段必须存在）。
- **回滚路径**（宪法 IV）：迁移是可逆的非破坏性加列——回退代码后旧版本用显式列清单查询，多出的列不影响任何读写；
  DB 无需回滚。以 `.tmp/` 副本先验迁移，再对真库生效（真库在服务重启时由 `ensure_schema` 自动迁移）。

### 契约

| 契约 | 变化 |
|---|---|
| `POST /api/goals/:id/resume` | **新增**。成功 → `200` + 恢复后的 goal JSON（`status=active`、`turns=1`、`tokens_used=0`、`current_run_id` 为新 run）。错误：`404`（目标不存在）、`409`（进行中 / 已达成 / 已有活跃目标 / 会话忙），消息可读 |
| goal JSON | 新增可选字段 `usage_since`（纯新增，既有消费方不受影响） |
| 恢复轮提示词 | 新格式（恢复语义：上一周期结局 + 「不重复已完成部分」）；目标条显示的轮数（1）与提示词里的轮数**同值** |
| `POST /api/goals/:id/cancel` | 不变（cancelled 的恢复经由 resume） |
| 前端 `api.js` | 新增 `resumeGoal(goalId)` 封装 |
| 前端 `GoalBar` | 参数新增 `onResume` / `resuming`；按钮渲染规则：`isGoalResumable(goal) && onResume` |

## 变更面清点（宪法 VI：前端 ↔ 后端 ↔ 契约 ↔ 数据 ↔ 配置 ↔ 测试 ↔ 文档）

| 面 | 要动什么 |
|---|---|
| 后端写 | `goal/mod.rs`：`ensure_schema`（加列 + 迁移）、`Goal` struct、四处 SQL、`tokens_used_since` 调用点（advance）、新 `resume()`、新 `resume_prompt()`、`router()` + `resume_handler` |
| 后端读（被调用方） | `advance` 的计量口径（唯一入口）；`supervise` / `recover_stale` / `cancel` / `edit` / `remove` **不改**（终态行为不变） |
| 前端写 | `goalCard.js`（`isGoalResumable`）、`goalCard.jsx`（按钮 + props）、`useGoal.js`（`resume` + `resuming`）、`api.js`（`resumeGoal`）、`icons.jsx`（`IcoPlay`）、`threadPane.jsx`（接线）；`styles.css` 仅在复用现有类不足时才动 |
| 前端读 | `GoalBar` 的按钮可见性判据走 `isGoalResumable`（不得再写内联条件） |
| 接口契约 | 新端点 + 新字段（见上表）；`goalContract.test.mjs` 是否需要新增断言在实现时按「前端是否消费 usage_since」定 |
| 数据读写点 | `goals.usage_since`（写：恢复 + 插入；读：`row_to_goal`）；`tokens_used_since` 的 `since` 来源 |
| 配置项 | **无新增**；恢复读既有 `goal_max_turns` / `goal_token_budget`（快照） |
| 测试 | `goal/tests.rs`（新增恢复用例 + 计量起点用例 + 旧库迁移用例；`Goal{...}` 字面量补字段）、`goalCard.test.mjs`（可恢复判据 + 接线断言） |
| 文档 | `docs/DESIGN-goal.md`（生命周期图 / 新小节 / API / 前端）、`docs/CONFIGURATION.md` §3.4（目标条操作清单）、`.coder/memory/长期目标功能.md`（端点与语义、验证清单） |

## 测试策略

**反向对照（宪法 V）：每条新增/修改的断言都要做一次「改坏被测行为 → 确认真的变红 → 还原」并记录。**

| 层级 | 用例 | 覆盖 | 反向对照做法 |
|---|---|---|---|
| Rust `goal/tests.rs` | `恢复已停止的目标重算并开新轮`：cancelled（带旧 run）→ resume → `active` / `turns=1` / `tokens_used=0` / `stop_reason=None` / `finished_at=None` / `report=None` / `finish_claimed=0` / `current_run_id` 变化 / 新 run 存在且 `user_content` 含恢复语义 | FR-002/003/006 | 把 `turns=1` 改成保留旧值 → 断言变红 |
| 同上 | `恢复失败与受阻目标同样重算`：failed 与 blocked（`blocked_count=3` / `last_blocker`）→ resume → 计数与阻塞字段清零 | FR-006 | 去掉 `blocked_count=0` 一行 → 断言变红 |
| 同上 | `恢复后用量计量自恢复时刻起算`：恢复前插 120 tokens 消息、`tokens_used=0`；恢复后插 10 tokens 并让新 run 走一次 supervise → `tokens_used=10`（不是 130） | FR-007 / SC-002 | 计量改回只用 `created_at` → 断言变红（130） |
| 同上 | `恢复拒绝进行中已达成不存在的目标`：active → Err 含「运行」；completed → Err 含「已达成」；不存在 → Err 含「目标不存在」；三者都不得建新 run | FR-008 | 去掉 completed 分支 → 断言变红 |
| 同上 | `恢复拒绝同会话已有活跃目标`：cancelled + active 两条并存 → 对 cancelled 恢复 → Err 含「已有进行中」 | FR-008 | 去掉显式检查 → 断言变成底层索引错误（变红） |
| 同上 | 旧库迁移用例扩展：建旧表（无 `usage_since`）→ `ensure_schema` → 读出 `usage_since=None`，且回写正常 | FR-007 / 回滚 | 从迁移清单去掉该列 → 用例变红 |
| 前端 `goalCard.test.mjs` | `isGoalResumable` 三态 true、active/completed/null false | FR-001 | 把 completed 加进 true 集合 → 断言变红 |
| 同上 | 接线断言：`goalCard.jsx` 有恢复按钮（`IcoPlay` / `onResume` / `resuming`）、`useGoal.js` 有 `resume`、`api.js` 有 `resumeGoal`、`threadPane.jsx` 传 `onResume`/`resuming` | FR-001/009 | 删掉 threadPane 的接线 → 断言变红 |
| 浏览器实机 | 真实会话：开目标 → 停止 → 点恢复 → 目标变「进行中」且新轮开始；对 completed 目标确认没有恢复按钮 | SC-001 | —（人工断言，记录文本/截图） |

## 宪法检查

- **I 代码与实测是唯一事实源**：spec 背景表与本文「已确认的既有实现」逐条指向代码位置（行号为写时快照，
  实现时以符号名定位）；恢复语义的三处口径（重算 / 计量起点 / 拒绝路径）都有实测用例。
- **II 判据唯一**：可恢复判据 `isGoalResumable`（前端唯一）；计量起点 `usage_since ?? created_at`
  （`advance` 是唯一调用点）；恢复前置校验只在 `resume()` 一处；轮数/额度快照复用既有
  `max_turns_setting` / `token_budget_setting`。
- **III 长期资源有界**：不新增长期结构 / 循环 / 句柄；恢复只是两个 DB 写加一次 `spawn_run`
  （与 `start` 同级）。`usage_since` 是行内列，无回收需求。
- **IV 破坏性改动先确认回滚**：唯一的数据结构改动是**加列**（非破坏、幂等、旧代码兼容）；
  回滚 = 回退代码，DB 无需动作。迁移先在 `.tmp/` 副本上验证，再让 `ensure_schema` 对真库生效。
- **V 门禁改动做反向对照**：本表「反向对照做法」列逐条给出，实现时逐条执行并记录。
- **VI 改动完整性**：「变更面清点」七类逐项列出（含「不改」的项与理由）；交付前从 spec 倒推一次。
- **VII 验证分级如实标注**：交付说明分开列「已通过验证（附命令）」与「未验证（附原因）」；
  浏览器实机与真实 goal 恢复为最终验收关。

**结论**：无违背条款；无需 Complexity Tracking。
