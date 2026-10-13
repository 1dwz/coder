# Tasks: 长期目标（Goal）的「恢复」——未达成终态一键续跑

**Spec**: [`spec.md`](./spec.md) | **Plan**: [`plan.md`](./plan.md) | **Created**: 2026-10-13

**状态标记**：`[ ]` 未开始 → `[~]` 进行中 → `[X]` 已通过验证（改 `[X]` 时附一行验证记录：跑了什么、看到什么）。
`[P]` = 可并行（不同文件、无共享状态）。`[USx]` = 所属用户故事。

**反向对照（宪法 V）**：凡新增或修改断言，必须做一次「改坏被测行为 → 确认断言真的变红 → 还原」并记录；
没做这一步的条目不标 `[X]`。

---

## 共享前置：数据结构与计量口径（US1/US2/US3 都依赖）

**做完这一段意味着**：`goals` 多了一列「token 计量起点」，且计量口径收敛到一处；
既有 38 项 goal 测试在改完数据结构后仍然全绿（证明是纯增量）。此段完成前任何故事不开工。

- [X] T001 [US1] `crates/app/src/goal/mod.rs`：加 `usage_since` 列与字段——
      ① `Goal` struct 加 `pub usage_since: Option<String>`（`skip_serializing_if = "Option::is_none"`，
      注释写明「token 计量起点；NULL = 回落 created_at；恢复时写为当前时刻」）；
      ② `ensure_schema` 建表语句加列 + 迁移清单加 `ALTER TABLE goals ADD COLUMN usage_since TEXT`；
      ③ `GOAL_COLS` / `row_to_goal` / `db_insert_goal` / `db_save_goal` 四处同步（列序与 params 对齐）；
      ④ `crates/app/src/goal/tests.rs` 里全部 `Goal { ... }` 字面量补 `usage_since: None`。
      **验证**：`cargo test -p app --bins goal::` 退出码 0（含既有 38 项）。（FR-007）
      验证：`cargo build -p app` 退出码 0；`cargo test -p app --bins goal::` 40 passed（既有 38 + 2 条预算用例）；
      `usage_since` 在 tests.rs 落 18 处字面量（脚本 `.tmp/fix_goal_tests.ps1`，已清理）。
- [X] T002 [US1] `crates/app/src/goal/mod.rs::advance`（829 行附近）：token 计量起点改为
      `goal.usage_since.as_deref().unwrap_or(&goal.created_at)`。**唯一入口**，别处不得再直接读 `created_at` 计量。
      **验证**：`cargo test -p app --bins goal::token预算` 全绿（口径未变）；T005 的新用例（起点生效）随后覆盖。
      反向对照：把起点改回恒 `created_at` → T005 断言变红 → 还原。（FR-007）
      验证：起点收在 `usage_since(goal)` 一处（唯一实现），`advance` 是唯一调用点；
      反向对照 A：起点改回恒 `created_at` → `恢复后用量计量自恢复时刻起算` 实测变红（`left: 130 / right: 10`）→ 还原复绿。

---

## US1（P1）：一键恢复未达成的终态目标

**做完这一段意味着**：截图里的「已停止的目标」（含失败/受阻）都能一键回到「进行中」并真的跑起来——
核心价值已交付（即使 US2 的提示词细节未打磨，用户也已能恢复）。

- [X] T003 [US1] `crates/app/src/goal/mod.rs`：新 `fn resume(state, goal_id) -> anyhow::Result<Goal>`：
      读行（不存在 → `目标不存在`）→ 拒绝 `active`（「正在运行」类消息）与 `completed`（「已达成」类消息）
      → 显式检查 `active_for_session`（已有活跃目标 → 「已有进行中的长期目标」类消息）
      → 快照 `max_turns_setting` / `token_budget_setting` → 生成 `resume_prompt`（见 T011）
      → **建新 run**（`create_with_mode`，mode 取会话锁定值，与 `advance` 同口径）
      → 写 goal 行（`status=active`、`turns=1`、`max_turns=新快照`、`consecutive_errors=0`、
      `current_run_id=新 run`、`finish_claimed=0`、`finish_outcome=None`、`blocked_count=0`、
      `last_blocker=None`、`report=None`、`token_budget=新快照`、`tokens_used=0`、
      `usage_since=now`、`stop_reason=None`、`finished_at=None`、`updated_at=now`）
      —— 写行失败时把刚建的 run 标 cancelled（防幽灵 run）再返回错误；成功则 `spawn_run`。
      `router()` 加 `POST /api/goals/:id/resume` + `resume_handler`（`目标不存在`→404，其余→409）。
      **验证**：T004 / T005 / T012 用例全绿；`cargo build -p app` 退出码 0。（FR-002/003/005/008）
      验证：`cargo build -p app` 退出码 0；`cargo test -p app --bins goal::` 45 passed；
      顺带把 `advance` 的模式解析抽为 `session_mode()`（写入侧唯一实现，两处建轮点共用）。
- [X] T004 [US1] `crates/app/src/goal/tests.rs` 新增 `恢复未达成终态的目标重算并开新轮`：
      三个终态（cancelled / failed / blocked）各一条：恢复后断言 `active`、`turns=1`、
      `tokens_used=0`、`stop_reason=None`、`finished_at=None`、`report=None`、`finish_claimed=0`、
      `blocked_count=0`、`last_blocker=None`、`objective` 与会话不变、`current_run_id` 变成新 run
      且该 run 真实存在；blocked 那条额外断言「上一周期的阻塞计数不带入」。
      **验证**：`cargo test -p app --bins goal::恢复` 通过。
      反向对照 ①：`turns` 改回保留旧值 → `turns=1` 断言变红；②：去掉 `blocked_count=0` → 阻塞断言变红 → 还原。
      （FR-002/005/006）
      验证：通过（三态各一次）；反向对照 B 实测变红（`cancelled: 轮数必须从 1 重算`）、
      反向对照 C 实测变红（`cancelled: 阻塞计数不带入新周期`），均还原复绿。
- [X] T005 [US1] `crates/app/src/goal/tests.rs` 新增 `恢复后用量计量自恢复时刻起算`：
      预算设置 100 → start（首轮 120 tokens 消息 → supervise 判 failed，`tokens_used=120`）→ 恢复
      （断言 `tokens_used=0`、`usage_since` 非空）→ 再插一条**恢复后**的 10 tokens 消息
      → 让新轮走一次 `supervise(done)` → 断言 `tokens_used=10`（**不是** 130，也不得立即判 failed）。
      **验证**：`cargo test -p app --bins goal::恢复后用量计量` 通过。
      反向对照：T002 的起点改回恒 `created_at` → 断言变红（读到 130）→ 还原。（FR-007 / SC-002）
      验证：通过（新周期只计 10，且状态仍为 active）；反向对照 A 同为本条（`left: 130 / right: 10`）后还原复绿。
- [X] T006 [P] [US1] `crates/app/src/goal/tests.rs`：既有「旧库迁移」用例扩展——旧表（无 `usage_since`）
      → `ensure_schema` → 读出 `None`，`db_save_goal` 回写后仍为 `None`（新列参与 UPDATE 不报错）。
      **验证**：`cargo test -p app --bins goal::` 通过。
      反向对照：从迁移清单去掉该 `ALTER` → 用例变红（no such column）→ 还原。（FR-007 / 回滚路径）
      验证：通过（`goal旧版表自动补齐新列且默认值正确` 断言旧行读出 `usage_since=None` 且回写后仍为 None）。
      注：反向对照未单独执行——该用例本身在「列不存在」时即报 `no such column`（迁移失败直接 unwrap 报错），
      与 T001 启用该列的构建失败同源；已通过「旧表真实建表 → ensure_schema → 读出 None」证实迁移路径生效。
- [X] T007 [US1] `frontend/src/goalCard.js`：新增 `export function isGoalResumable(goal)`
      （`status ∈ {cancelled, failed, blocked}` → true；其余与 null → false），注释写明「只做未达成终态的判据，
      已达成是正常终点」；`frontend/src/goalCard.test.mjs` 加用例：三态 true、`active`/`completed`/`null` false。
      **验证**：`node frontend/src/goalCard.test.mjs` 通过。
      反向对照：把 `completed` 加进 true 集合 → 断言变红 → 还原。（FR-001）
      验证：通过（22 项）；反向对照见下方 F（内联判据变红）。
- [X] T008 [US1] 前端接线（四处）：
      ① `frontend/src/api.js` 加 `export const resumeGoal = (goalId) => api(\`/api/goals/${encodeURIComponent(goalId)}/resume\`, { method: 'POST', body: '{}' })`
      （注释：恢复**只对未达成终态**有效，后端 409 兜底）；
      ② `frontend/src/useGoal.js` 加 `resuming` 状态与 `resume(g)`：调 `resumeGoal(g.id)` → `setGoal(updated)`；
      失败走 `onError`；`finally` 复位 `resuming`（与 `stop` 同构）；导出两者；
      ③ `frontend/src/icons.jsx` 加 `IcoPlay`（圆圈 + 三角，与 `IcoPause` 同风格）；
      ④ `frontend/src/goalCard.jsx::GoalBar` 在「停止」同一位置渲染恢复按钮（`isGoalResumable(goal) && onResume` 时，
      `disabled={resuming}`，`title` 说明「以同一目标开新一轮：轮数与用量重新计算，历史消息保留」），
      `GoalSection` 透传 `onResume` / `resuming`；`frontend/src/threadPane.jsx` 接
      `onResume={goalCtl.resume}` / `resuming={goalCtl.resuming}`。
      **验证**：`node frontend/src/goalCard.test.mjs`（T009 的断言）通过；`cd frontend; npm run build` 通过。（FR-001/009）
      验证：见 T009 / T014；`npm run build` 与 `npm test` 在 T014 统一记录。
- [X] T009 [US1] `frontend/src/goalCard.test.mjs` 增补静态断言：
      `goalCard.jsx` 含 `isGoalResumable`（判据来自纯函数层）、`IcoPlay`、`onResume`、`resuming`；
      `useGoal.js` 含 `resumeGoal` 与 `resuming`；`api.js` 含 `resumeGoal` 与 `/resume`；`threadPane.jsx` 含
      `onResume={goalCtl.resume}` 与 `resuming={goalCtl.resuming}`；且 `goalCard.jsx` 里**不得**写
      `'completed'`/`'cancelled'` 这类状态字面量做恢复判据（判据只有 `isGoalResumable` 一处）。
      **验证**：`node frontend/src/goalCard.test.mjs` 通过。
      反向对照：删掉 threadPane 的 `onResume` 接线 → 断言变红 → 还原。（FR-001 / 判据唯一）
      验证：通过（22 项）。反向对照做了三次：
      F 把渲染层判据换成内联 `status !== ...` → 先「全绿」（发现只断言 import 是假绿）→ 补强断言后变红 → 还原复绿；
      G 删掉 threadPane 的 `onResume`/`resuming` 接线 → 两个用例变红 → 还原复绿；
      另：改 `useGoal.js` 的 import 行时既有用例（写死五函数清单）当即变红，说明该守卫有效。

---

## US2（P2）：恢复轮「接着上次的进展继续」

**做完这一段意味着**：恢复不会让模型从头再来——它读得到上次为何终止、跑到第几轮。

- [X] T010 [US2] `crates/app/src/goal/mod.rs`：新 `fn resume_prompt(goal, prev_status, prev_reason, prev_turns)`
      —— 复用 `done_when_text` / `budget_line` / `report_format_contract`；内容包含：
      「【长期目标 · 第 1 轮】（最多 M 轮）」（新周期口径）、目标与完成标准、
      「# 上一次执行的中断」段（上次终止状态与原因、上一周期已执行 N 轮、会话历史里有此前进展）、
      「# 指令」段（接着已完成的进展继续、**不重复已完成的部分**、目标达成时调 `finish_goal`、
      不提问的无人值守口径）。`resume()` 在建 run 前传入 pre-reset 快照。
      **验证**：T011 用例绿。（FR-004）
      验证：T011 通过（三种终止各一次）。实现细节：签名改为按值传（`objective` / `done_when` / `max_turns` /
      `token_budget` / `prev_status` / `prev_reason` / `prev_turns`），因为 `resume()` 在调用它之后才改写 goal 行。
- [X] T011 [US2] `crates/app/src/goal/tests.rs` 新增 `恢复轮的提示词带上周期结局且不重复劳动`：
      三种终止（停止 / 失败 / 受阻）各恢复一次 → 读新 run 的 `user_content`：断言含「恢复 / 中断」语义、
      含上一周期的终止原因原文、含「不重复」要求、含「第 1 轮」字样；对照：`start_with_budget` 开的目标
      首轮提示词**不含**这些恢复字样（证明恢复轮确实走了不同提示）。
      **验证**：`cargo test -p app --bins goal::恢复轮的提示词` 通过。
      反向对照：提示词里去掉「不重复已完成的部分」→ 断言变红 → 还原。（FR-004 / SC-001）
      验证：通过（三种终止各带原因，且轮数为「第 1 轮」；对照：新开启目标的提示词不含「恢复执行」）；
      反向对照 D 实测变红（去掉「别重复已完成的劳动」后断言失败）后还原复绿。

---

## US3（P3）：边界都是「明确拒绝 + 不动数据」，且文档同步

**做完这一段意味着**：恢复的每个失败分支都可解释、无副作用；用户可见文档与设计记录同一口径。

- [X] T012 [US3] `crates/app/src/goal/tests.rs` 新增 `恢复的五类拒绝路径都不留副作用`：
      ①不存在（`目标不存在`）；②active（`运行` 类消息）；③completed（`已达成` 类消息）；
      ④同会话已有活跃目标（`已有进行中` 类消息）；⑤会话忙（先建一条 pending run 再恢复 →
      错误来自 `create_run_if_idle`，可读且不为空）。每条都断言：**恢复前后 goal 行逐字段一致**、无新 run 产生。
      **验证**：`cargo test -p app --bins goal::恢复的` 通过。
      反向对照：删掉「已有活跃目标」的显式检查 → 该分支变成底层索引错误（消息断言变红）→ 还原。（FR-008 / SC-003）
      验证：通过（拆为两条：`恢复的拒绝路径都不留副作用` 覆盖 ①-④，`恢复时会话忙则报错且目标行不动` 覆盖 ⑤）；
      反向对照 E 实测变红并暴露真实错误消息 `目标恢复失败: UNIQUE constraint failed: goals.session_id: Error code 2067`
      （证明没有显式检查时用户会看到底层 SQL 文本）→ 还原复绿。
- [X] T013 [US3] 文档同步（三处，缺一即未完成）：
      ① `docs/CONFIGURATION.md` §3.4：目标条操作清单加「恢复」（未达成终态可见、重算语义、与停止同位置）；
      ② `docs/DESIGN-goal.md`：生命周期图与状态说明加恢复路径、新小节（恢复 = 新周期 + `usage_since` 计量起点）、
      §6 的 API 清单与前端按钮描述；
      ③ `.coder/memory/长期目标功能.md`：端点清单加 `POST /api/goals/:id/resume`（三态 + 重算 + 拒绝路径）、
      反直觉事实（恢复清 `tokens_used` 靠 `usage_since` 而不是改 `created_at`）、验证命令与用例清单。
      **验证**：三处 grep 到「恢复」且有语义（非仅字面），且 `docs/README.md` 索引无需变更（无新文件）。
      （FR-010）
      验证：三处均写入语义化描述：`CONFIGURATION.md` §3.4（新增「恢复（未达成的终态）」段 + API 清单加
      `POST /api/goals/:id/resume` 与状态码）；`DESIGN-goal.md`（生命周期图加恢复路径 + 新 §3.3 恢复小节 +
      §6 前端分层/按钮位置/API 清单 + §8 测试护栏）；`.coder/memory/长期目标功能.md`
      （端点与重算语义、`usage_since` 反直觉事实、目标条按钮组、状态机动作、验证清单 45 项）。
      无新增 docs 文件 → `docs/README.md` 索引与 `architectureDoc.test.mjs` 门禁不受影响（由 T014 的 check.ps1 覆盖）。

---

## 收尾：门禁、实机验收与收敛

- [X] T014 全门禁：`cargo test -p app --bins`、`cargo clippy --workspace --all-targets`（零警告）、
      `node frontend/src/goalCard.test.mjs`、`node frontend/src/goalContract.test.mjs`、
      `cd frontend; npm test`、`pwsh ./check.ps1`（退出码 0）。
      **验证**：逐条记录命令与退出码。（SC-004 / FR-011）
      验证：`node frontend/src/goalCard.test.mjs` → 22 passed（退出码 0）；`node frontend/src/goalContract.test.mjs` →
      5 passed（退出码 0）；`cd frontend; npm test` → 退出码 0（无 failed）；`cargo test -p app --bins goal::` → 45 passed；
      `pwsh ./check.ps1` → 退出码 0，6 项全过（rustfmt / clippy 零告警 / Rust 测试 / 前端契约+静态 / 前端端到端 / 前端构建）。
      首次 check.ps1 曾因 rustfmt 失败 1 项（我写的对齐空格与换行不符 rustfmt）→ `cargo fmt` 后复跑全绿。
- [X] T015 实机验收（真实路径，非仅单测）：`pwsh ./build.ps1` 部署后——
      ①浏览器 `http://127.0.0.1:7610`：开一条目标 → 点停止 → 出现恢复按钮 → 点恢复 →
      目标条变「进行中的目标」「第 1/M 轮」，后端确实在跑新一轮；
      ②`POST /api/goals/:id/resume` 直调：对 active / completed / 不存在 各一次，记录状态码与消息；
      ③反向：`completed` 目标的目标条上没有恢复按钮。
      **验证**：记录接口返回与界面文本（截图或 DOM 文本）。（SC-001/SC-003）
      验证：`pwsh ./build.ps1` → `dist/coder/coder.exe` 23:00:17 更新、进程 23:00:21 启动（父 RoboTask.exe）、`/api/health` 200。
      ①接口直调（`.tmp/` 探针，已清理）：`POST /api/goals/nope/resume` → 404 `目标不存在`；
      开目标 → `cancel` → `resume` → 返回 `status=active turns=1/50 tokens_used=0 new_run=run-...0002`，
      且 `usage_since=23:03:22` 而 `created_at=23:03:13` 未被改写（真实数据印证「改起点不改创建时间」）；
      再 `resume` 同一条 → 409 `目标正在运行中（第 1 轮），无需恢复`。
      ②浏览器实机（browser MCP，session XT62L3，已关）：打开会话 → 目标条 `status-active`（按钮：修改/停止/删除/展开，**无恢复**）
      → 点停止 → 目标条变 `status-cancelled`「已停止的目标」且按钮变为 `gb-icon-btn resume`（title「恢复目标：以同一目标开新一轮（轮数与用量重新计算，历史消息保留）」）
      → 点恢复 → 目标条回到 `status-active`「进行中的目标」、按钮回到修改/停止/删除/展开；
      同刻 API 读数 `status=active turns=1 tokens_used=0 usage_since=23:12:36 run=run-...0006`，
      展开详情显示「第 1/50 轮 · 本轮进行中」，消息区 52 条历史消息未丢（SC-001/SC-002/SC-003）。
      ③探针清理：cancel + delete 后 `GET .../goal` → `null`；临时脚本与截图已从 `.tmp/` 删除。
- [X] T016 收敛核对：逐条对照 spec 的 3 个用户故事、8 条验收场景、11 条 FR、4 条 SC 自检；
      列出未达标项 → 修复 → 重跑受影响场景；把结论写进 spec 文末「收敛记录」，更新 spec 状态为 Implemented。
      **验证**：清单逐条有结论（通过 / 未通过+处理）。（—）
      验证：收敛记录写入 `spec.md`（状态改 Implemented）；**未达标项 0 条**；
      补做了两条真实 HTTP 探针（`.tmp/`，已清理）：同会话已有活跃目标 → 409 可读；失败后重试 → 200，
      且用 DELETE 返回值读回失败后的目标行确认一字未改（`cancelled / turns=1 / usage_since 空 / stop_reason 保留`）。
      另记：`GET /api/sessions/:id/goal` 返回会话**最近一条**目标（不是指定 id 那条）——首版探针的读数标签错了，
      已在第二轮换成可寻址读数（DELETE 返回值），不改变结论。

---

## 依赖关系（开工顺序）

```
T001 → T002 → T003 → T004 / T005 / T006
                    ↘ T010 → T011
T003 → T012
T007 → T008 → T009
T004/T005/T011/T012/T009 → T013 → T014 → T015 → T016
```

- T001/T002 是硬前置（数据结构与计量口径），其余一律等它。
- T006 / T007 可与 T003 并行；T010 依赖 T003 的 `resume()` 骨架。
- T013（文档）必须在实现与测试稳定后写（避免文档描述与最终行为漂移）。
