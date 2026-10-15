# Tasks: 后台任务归属会话——结束后回注、会话删除时终止

**Feature**: `specs/007-background-task-session/`
**Spec**: `spec.md`　**Plan**: `plan.md`

**状态标记**：`[ ]` 待做　`[~]` 进行中　`[X]` 已完成（附验证记录）

---

## 阶段 1：归属信息（US1 + US2 的共同前置）

- [ ] **T001** `ToolContext` 增 `session_id: Option<String>` 字段与 `with_session` 链式方法
  - 文件：`crates/app/src/tools/mod.rs:40-99`
  - 判据：`cargo build -p app` 通过；`ToolContext::new(cwd, vision).session_id == None`
- [ ] **T002** `execute_tool_round` 填 `ctx.session_id`（唯一生产构造点）
  - 文件：`crates/app/src/agent/mod.rs:1732`
  - 判据：`cargo build -p app` 通过；`rg 'with_session' crates/app/src/agent/mod.rs` 有命中
- [ ] **T003** `Task` 增 `session_id` / `run_id` 字段；`create` 接收并落存
  - 文件：`crates/app/src/tools/tasks/mod.rs`（`Task` 结构 + `create`）
  - 判据：`cargo test -p app --bins tools::tasks` 全绿（既有用例不破）
- [ ] **T004** `run_background` 从 ctx 读出归属并传给 `create`
  - 文件：`crates/app/src/tools/tasks/mod.rs::run_background`
  - 判据：新增单测断言「带 session_id 的 ctx 启动的任务，其 `Task.session_id` 非空」；
    `cargo test -p app --bins tools::tasks` 通过
- [ ] **T005** `GET /api/tasks` 快照补 `session_id` / `run_id`
  - 文件：`crates/app/src/tools/tasks/mod.rs::list_snapshots`
  - 判据：`GET /api/tasks` 返回项含该两字段（实测 curl）

## 阶段 2：终态收敛点唯一化（宪法 II）

- [ ] **T006** 新增 `TaskManager::finish(task, status, exit_code) -> Option<TaskFinish>`：
      幂等（非 running 直接返回 `None`）、持锁内置字段、取输出尾部、放行看门狗、返回快照
  - 文件：`crates/app/src/tools/tasks/mod.rs`
  - 判据：新增单测「重复调用 `finish` 只第一次返回 `Some`」（反向对照：去掉幂等判定即红）
- [ ] **T007** 三个终态点改走 `finish`：① `launch` 内结束回收 ② 看门狗超时 ③ `kill()`
  - 文件：`crates/app/src/tools/tasks/mod.rs`
  - 判据：`cargo test -p app --bins tools::tasks` 全绿——尤其
    `kill_幂等且区分不存在`、`kill_task_标记killed并放行看门狗`、`wait_task_*` 系列不得变红
- [ ] **T008** 新增 `TaskFinish` 结构与 `hook` 登记（`OnceLock`）+ `set_finish_hook`
  - 文件：`crates/app/src/tools/tasks/mod.rs`、`crates/app/src/tools/mod.rs`
  - 判据：未登记 hook 时 `finish` 不 panic、只记日志（单测覆盖）

## 阶段 3：注入实现（US1）

- [ ] **T009** 新建 `crates/app/src/background_inject.rs`：文案生成 `render_finish_text(&TaskFinish) -> String`
  - 内容：task_id / 命令 / 状态 + 退出码 / 耗时 + 超时上限 / 输出尾部（无输出时写「（无输出）」）
  - 判据：单测断言含退出码与状态；空输出时含「无输出」且**非空字符串**
- [ ] **T010** `background_inject::deliver(state, finish)`：走会话存在性检查 → 有活跃 run 则
      `request_input`、否则 `create_with_mode` + `spawn_run`（沿用 `session.mode`）
  - 文件：同 T009
  - 判据：单测（含假 state）断言三条分支：会话不存在 → 不写任何消息；有活跃 run → 不新建 run；
    无活跃 run → 新建 run 且 `mode` 与会话一致
- [ ] **T011** `main.rs::bootstrap` 登记 hook（`AppState` 建好之后）
  - 文件：`crates/app/src/main.rs`（`let state = Arc::new(AppState {...})` 之后）
  - 判据：`cargo build -p app` 通过；启动日志无错误
- [ ] **T012** `db` 新增 `BACKGROUND_TASK_MESSAGE_KIND = "background_task"`
  - 文件：`crates/app/src/db/mod.rs:70-88` 附近
  - 判据：`cargo build -p app` 通过
- [ ] **T013** 集成测试：空闲会话 → 注入后自动开新 run；有活跃 run → 并入不新开
  - 文件：`crates/app/src/agent/tests.rs`（或 `background_inject.rs` 内 `#[cfg(test)]`）
  - 判据：`cargo test -p app --bins background` 通过
- [ ] **T014** 反向对照：不登记 hook 时，T013 的断言必须变红（手工执行一次并记录）
  - 判据：留痕（命令 + 输出）

## 阶段 4：删会话终止（US2）

- [ ] **T015** `TaskManager::kill_by_session(&self, session_id) -> usize`：按会话精确匹配、复用 `kill`
  - 文件：`crates/app/src/tools/tasks/mod.rs`
  - 判据：单测「两个会话各一个任务，杀 A 只影响 A」
- [ ] **T016** `BuiltinTools` 暴露 `kill_background_tasks_of_session`
  - 文件：`crates/app/src/tools/mod.rs`
  - 判据：`cargo build -p app` 通过
- [ ] **T017** `routes::delete_session` 在取消 run **之前**终止该会话的后台任务
  - 文件：`crates/app/src/routes/mod.rs:471-485`
  - 判据：集成测试「删会话后该任务 status 非 running」
- [ ] **T018** 集成测试：删会话不误杀其它会话的任务（反向对照）
  - 文件：`crates/app/src/routes/tests.rs`
  - 判据：断言另一会话任务仍 `running`

## 阶段 5：前端与文档

- [ ] **T019** `App.jsx` 为 `kind='background_task'` 加来源标记（与 `kind='input'` 同位置同手法）
  - 判据：`cd frontend; npm test` 全绿；`npm run build` 通过
- [ ] **T020** 更新 `docs/DESIGN-architecture.md`（后台任务 ↔ 会话归属）
  - 判据：`frontend/src/architectureDoc.test.mjs` 绿（引用的符号必须在源码存在）
- [ ] **T021** `.coder/memory/` 记新机制（归属 + 回调登记制 + 终态收敛点）
  - 判据：文件存在且写在既有相关文件内（不新建重复主题）

## 阶段 6：门禁与部署

- [ ] **T022** `pwsh ./check.ps1` 退出码 0
- [ ] **T023** `pwsh ./build.ps1` 部署；`/api/health` 的 `status` 为 `ok`
- [ ] **T024** 按 plan 的 quickstart 端到端实测（后台任务结束注入 + 删会话终止）

---

## 依赖关系

- T001–T005（归属）**先于** T006–T008（终态）与 T011（hook 登记）——没有归属就无所谓「送到哪」。
- T006–T008（终态收敛）**先于** T009/T010（注入）——注入挂在收敛点上。
- T015（kill_by_session）依赖 T003（`session_id` 必须存在）。
- T019–T021（前端/文档）可与后端并行，但 T022 门禁必须在全部改完之后。

## 并行机会

- 阶段 1 的 T001/T002（工具层+agent）与 T005（快照字段）可并行。
- 阶段 5 的 T019（前端）与 T020/T021（文档）可并行。
