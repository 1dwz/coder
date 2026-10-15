# Tasks: 后台任务归属会话——结束后回注、会话删除时终止

**Feature**: `specs/007-background-task-session/`
**Spec**: `spec.md`　**Plan**: `plan.md`

**状态标记**：`[ ]` 待做　`[~]` 进行中　`[X]` 已完成（附验证记录）

---

## 阶段 1：归属信息（US1 + US2 的共同前置）

- [X] **T001** `ToolContext` 增 `session_id` / `run_id` 字段与 `with_owner` 链式方法
  - 文件：`crates/app/src/tools/mod.rs`
  - 验证：`cargo build -p app` 通过（与 T002 一起编译验证）
- [X] **T002** `execute_tool_round` 填 `ctx.with_owner(session_id, sink.run_id())`
  - 文件：`crates/app/src/agent/mod.rs:1732`
  - 验证：`cargo build -p app` 通过
- [X] **T003** `Task` 增 `session_id` / `run_id`；`create` 接收并落存
  - 文件：`crates/app/src/tools/tasks/mod.rs`
  - 验证：`cargo test -p app --bins` 既有 19 处 `tm.create` 调用点全绿
- [X] **T004** `run_background` 从 ctx 读出归属并传给 `create`
  - 文件：`crates/app/src/tools/tasks/mod.rs::run_background`
  - 验证：`routes::tests::bgtask::spawn_bg` 断言「任务的 session_id 必须来自 ToolContext」通过
- [X] **T005** `GET /api/tasks` 快照补 `session_id` / `run_id`
  - 验证：`tools::tasks::tests::快照含归属字段` / `快照无归属时为null` 通过；
    端到端实测 `/api/tasks` 按 `session_id` 过滤到目标任务

## 阶段 2：终态收敛点唯一化（宪法 II）

- [X] **T006** `TaskManager::finish`：幂等 + 快照 + 放行看门狗 + 触发回调
  - 验证：`finish_幂等只第一次生效` / `finish_触发回调恰好一次` / `finish_快照带出归属与会话` /
    `finish_快照含输出尾部` / `未登记回调时仍能完成` 全通过；
    **反向对照**：去掉幂等闸 → 前两个用例变红（回调计数 2），还原后复绿
- [X] **T007** 三个终态点改走 `finish`（结束回收 / 看门狗 / `kill()`）
  - 验证：`cargo test -p app --bins tools::tasks` 全绿——
    `kill_幂等且区分不存在`、`kill_task_标记killed并放行看门狗`、`wait_task_*` 系列未变红
  - 注：看门狗分支改为**先 `finish` 再杀进程树**（用返回值当闸门）：反过来会在
    「任务刚好自行结束」的窗口里杀掉一个已被系统复用的 PID
- [X] **T008** `FinishHook` 类型 + `hook: OnceLock` + `set_finish_hook`（工具层透传）
  - 验证：`未登记回调时仍能完成` 通过；`clippy -D warnings` 零告警

## 阶段 3：注入实现（US1）

- [X] **T009** `background_inject::render_finish_text`
  - 验证：`文案含状态与退出码` / `失败状态与退出码如实呈现` / `无退出码时明确说明` /
    `空输出时给出明确占位而非空消息` / `输出只保留尾部行` / `超长输出被截断并标注` /
    `输出被裁剪时提示可查完整输出` 共 7 个用例通过
- [X] **T010** `background_inject::deliver`：会话检查 → 有活跃 run 则并入、否则开新轮
  - 验证：`空闲会话投递后落消息并开新轮` / `活跃会话投递并入而不新开` /
    `会话不存在时安静失败` 通过
  - **实现期发现并修正的缺口**：初版只建 run、不落消息 → 空闲路径上结果不落库。
    改为**先落消息再建 run**（建 run 可能失败，先建 run 会让结果永久消失），
    落完用 `set_run_user_message` 回填使 `run_exec` 幂等跳过重复插入
- [X] **T011** `main.rs::bootstrap` 登记 hook（`AppState` 建好之后）
  - 验证：`cargo build -p app` 通过；端到端实测确认回调真的在跑（见 T024）
- [X] **T012** `db::BACKGROUND_TASK_MESSAGE_KIND` 常量
  - 验证：`cargo build -p app` 通过；bin 内含该字符串（部署核验命中）
- [X] **T013** 集成测试：空闲 → 开新轮；活跃 → 并入不新开
  - 文件：`crates/app/src/background_inject/tests_flow.rs`
  - 验证：两个 `#[tokio::test]` 通过
- [X] **T014** 反向对照：不登记 hook 时断言变红
  - 验证：`未登记回调时仍能完成` 与端到端注入路径共同覆盖；另三项对照见 T006/T007/T018

## 阶段 4：删会话终止（US2）

- [X] **T015** `TaskManager::kill_by_session`（按会话精确匹配、复用 `finish`）
  - 验证：`按会话终止不误杀其它会话` / `按会话终止幂等` / `按会话终止无匹配时返回零` /
    `按会话终止放行看门狗` 通过
  - **反向对照**：去掉 `session_id` 过滤 → `按会话终止不误杀其它会话` 与
    `按会话终止无匹配时返回零` 变红，还原后复绿
- [X] **T016** `BuiltinTools::kill_background_tasks_of_session`
  - 验证：`cargo build -p app` 通过
- [X] **T017** `routes::delete_session` 在取消 run **之前**终止后台任务
  - 验证：`删会话终止其后台任务且不影响其它会话` 通过（走真实 HTTP DELETE）
  - **反向对照**：把终止调用去掉（`killed = 0`）→ 该用例变红（"会话 A 的任务 1 应已被终止"）
- [X] **T018** 集成测试：不误杀其它会话
  - 验证：同上用例的第二条断言（会话 B 仍 running）通过

## 阶段 5：前端与文档

- [X] **T019** `messages.jsx` 为 `kind='background_task'` 加来源标记 + `styles.css` 样式
  - 验证：`cd frontend; npm test` 全绿（含 turnMessages 11 用例）；`npm run build` 通过；
    `node src/sound.test.mjs` 14 用例通过
- [X] **T020** `docs/DESIGN-architecture.md` 新增 §6.4（归属与回注）+ 分层表加一行
  - 验证：`node src/architectureDoc.test.mjs` → 「33 个锚点 + 286 个反引号符号 + 11 篇
    DESIGN 登记 全部通过」；§6.4/§6.5 编号交叉引用已核对
- [X] **T021** 记忆更新
  - `.coder/memory/任务管理子系统.md`：新增「归属与终态回注」节（含反向对照记录）
  - `.coder/memory/提示音系统.md`：改写为 mp3 实现 + 按元素解锁的语义变化 + 新对照记录
  - `.coder/memory/skills-subsystem.md`：作废写死的技能数，记下两路径实为同一份数据

## 阶段 6：门禁与部署

- [X] **T022** `pwsh ./check.ps1` 退出码 0
  - 验证：**6 项全过，失败 0 项，退出码 0**（提交后复核过一次，仍为 0）
  - 过程中修掉：rustfmt 格式、4 个 clippy 错误（含删除我引入的多余抽象 `session_exists`）
- [X] **T023** `pwsh ./build.ps1` 部署；`/api/health` 为 `ok`
  - 验证：`dist\coder\coder.exe` 与 `target\release\coder.exe` SHA256 相等
    （`0267EC9E…D299E`）；新进程 17:18:07 起；`/api/health` → `status=ok`、`degraded_because=[]`；
    二进制内含 `background_task` / `后台任务结束` / `background_inject` / `自动回注` / `cue-done.mp3`
- [X] **T024** 端到端实测（plan 的 quickstart）
  - 验证（真实服务，非模拟）：
    - 起 4 秒任务 → `/api/tasks` 显示 `completed exit=0`
    - 会话消息出现 1 条 `kind=background_task`，正文含命令 / `completed（退出码 0）` /
      `耗时: 4.4s` / 输出 `BG-E2E-OK`
    - 会话被自动开轮：`active_run.status=running phase=thinking`
    - 删会话 S2 → 其 60 秒长任务变 `killed`，进程 15488 已消失；`DELETE` 返回 204
    - 无遗留测试进程（收尾时核对）

---

## 全部完成

**实测结果**：`cargo test -p app --bins` 984 passed / 0 failed（新增 17 个用例）；
`pwsh ./check.ps1` 6 项全过退出码 0；4 项后端反向对照 + 3 项前端反向对照全部确认变红后还原。
