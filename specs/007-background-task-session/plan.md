# Implementation Plan: 后台任务归属会话——结束后回注、会话删除时终止

**Feature Branch**: `007-background-task-session`

**Created**: 2026-10-15

**Spec**: `specs/007-background-task-session/spec.md`

## 技术上下文（已查证的事实）

| 项 | 事实 | 位置 |
|---|---|---|
| 语言/运行时 | Rust（`crates/app`，tokio 异步），前端 React + Vite | `Cargo.toml`、`frontend/package.json` |
| 后台任务实现 | `TaskManager`：纯内存 `Arc<Mutex<HashMap<String, Arc<Task>>>>` + `seq` | `crates/app/src/tools/tasks/mod.rs:139-145` |
| 任务结构 | `Task { id, command, timeout, created_at, inner: Mutex<TaskInner>, done: watch::Sender<bool> }`；**无任何会话字段** | 同上 `:100-138` |
| 三个终态收敛点 | ① `launch` 内 `child.wait()` 结束回收（completed/failed）② 看门狗超时（timed_out）③ `kill()`（killed）；工具 `kill_task()` 另有一份等价实现 | `:355-430`、`:236-262`、`:571+` |
| 工具执行上下文 | `ToolContext { cwd, vision, cancel, ask, ask_timeout_secs }`，唯一生产构造点 `agent::execute_tool_round` | `crates/app/src/tools/mod.rs:40-69`、`crates/app/src/agent/mod.rs:1732` |
| 注入通道 | `RunManager::request_input(run_id, content, images)`：先落库 `run_inputs`，再进内存 inbox；轮边界 `inject_pending_inputs` 落成 `kind='input'` 的 user 消息 | `crates/app/src/runs/mod.rs:199-227`、`crates/app/src/agent/mod.rs:2469-2542` |
| 开新轮 | `RunManager::create_with_mode(session, content, mode, images)` + `agent::spawn_run(state, run_id, allow_subagents)`；前者内部 `create_run_if_idle` 单事务检查空闲 | `crates/app/src/runs/mod.rs:88-104`、`crates/app/src/agent/mod.rs:81-90`、`:371-426` |
| **`create_with_mode` 的 mode 语义** | 用的是**传入参数**（经 `parse_stored` 宽松解析），**不是** `sessions.mode`；队列路径传的是条目自带的 mode | `crates/app/src/runs/mod.rs:95-101`、`:384-390` |
| 会话锁定模式 | `Session.mode: Option<String>`（会话级，首次提交时写入） | `crates/app/src/db/mod.rs:197-199` |
| 消息 kind 标记 | 既有四种：`context` / `input` / `tool_image`（+ 无标记的普通消息）；前端按 `m.kind === 'input'` 区分补入气泡 | `crates/app/src/db/mod.rs:70-87`、`frontend/src/contextHistory.js:75` |
| 删会话入口 | `routes::delete_session`：`cancel_session_runs(&id)` → `db.delete_session(&id)` → `session_models::remove` | `crates/app/src/routes/mod.rs:471-485` |
| 常驻任务规范 | 后台循环一律经 `resident::drive`（panic 隔离 + 心跳读数）；`/api/health` 的 `residents` 段如实报停摆 | `.coder/rules/7x24服务器标准.md`、`crates/app/src/resident.rs` |
| 健康端点 | `health::snapshot` 汇总 `residents` 与 `tasks` 规模 | `crates/app/src/health/mod.rs` |

**依赖循环（本方案的核心约束）**：`TaskManager` 属于 `BuiltinTools`，`BuiltinTools` 是 `AppState` 的字段；
而注入需要 `AppState`（取 `db` 与 `runs`）。**`TaskManager` 不能持有 `AppState`**。
因此注入能力必须**回调注入**（登记制），而不是直接依赖。

## 结构决策

### 决策 1：归属信息放在 `Task` 上，经 `ToolContext` 传入（不落库）

- **选它**：`Task` 增 `session_id: Option<String>`、`run_id: Option<String>`；
  `ToolContext` 增 `session_id: Option<&str>` 字段，`run_background` 从 ctx 读出并写入 `Task`。
- **被否的备选 A**：落库（新建 `background_tasks` 表）。理由：注册表纯内存是既有刻意设计
  （`tasks.rs` 模块文档、`durable: false` 如实声明），落库会引入新的无界增长面与迁移，
  而需求不要求跨重启恢复。
- **被否的备选 B**：让 `TaskManager` 直接持 `Arc<AppState>`。理由：循环依赖（见上），
  且会让「任务管理」与「会话/运行」两个子系统耦合。

### 决策 2：终态收敛点唯一化（宪法 II「判据唯一」）

现状是**三处各写一遍终态**（结束回收 / 看门狗 / kill）。本次新增「终态时必须注入」这个要求后，
三处各触发一次注入必然漂移——症状是「某种终态不注入」（不报错）。

- **选它**：新增唯一收敛函数 `TaskManager::finish(task, status, exit_code)`：
  在持锁内做幂等判定（已非 running 即直接返回，**不重复触发**）→ 置 `status`/`exit_code`/`ended_at`
  → 取输出尾部快照 → 释放锁 → `done.send_replace(true)` → 调注入回调。
  三个终态点全部改为调用它。
- **被否的备选**：在三处各自调一次 hook。理由：正是要消除的漂移形态。

### 决策 3：注入走回调登记，不在 TaskManager 里依赖 AppState

- **选它**：`TaskManager` 增 `hook: OnceLock<FinishHook>`（`Arc<dyn Fn(TaskFinish) + Send + Sync>`）；
  `bootstrap` 在 `AppState` 建好后调用 `tools.set_finish_hook(...)` 登记。
  登记前（单测、`--unattended` 早期）终态不注入，只记日志。
- **被否的备选 A**：把注入逻辑写进 `TaskManager`，用 `Weak<AppState>` 突破循环。
  理由：`Weak` 会引入「状态已销毁」的隐式失败分支，且判定分散。
- **被否的备选 B**：`Task` 完成时投递到一个 channel，由常驻任务消费。
  理由：多引入一个常驻任务与队列（还要考虑有界性），而回调是同步、无状态、易测的。

### 决策 4：注入内容与落库形态

注入文本（既是消息正文，也是模型读到的 user 消息）——**必须自证来源**，否则用户会把它误当成自己说的话：

```
[后台任务结束] t1792…-0185
命令: cd D:/x; python verify.py
状态: completed（退出码 0）
耗时: 38.0s（超时上限 600s）
输出尾部（末 40 行）:
…
```

- 落库 `kind='background_task'`（新增常量）：前端据此与普通消息区分，且**不复用** `input`
  （`input` 的语义是「用户中途补入」，混用会让它显示成「任务执行中插入」——陈述一件不实的事）。
- 有活跃 run → `runs.request_input(...)`（并入当前上下文，不另开轮）；
  无活跃 run → `runs.create_with_mode(session, text, session.mode.as_deref(), None)` + `spawn_run`。

### 决策 5：会话不存在时的安静失败

注入前先 `db.get_session(session_id)`：`Ok(None)` → 记 `warn` 日志后返回；
**不得**让 `create_run_if_idle` 因外键缺失而报错给用户。`Err`（DB 故障）同样只记日志。

### 决策 6：删会话终止——复用既有 `kill`，按会话过滤

- **选它**：`TaskManager::kill_by_session(&self, session_id) -> usize`：
  遍历注册表取「`session_id` 匹配且运行中」的 id，逐个复用 `kill()`（保证终态收敛点唯一、
  幂等、能放行看门狗）。`kill()` 会触发注入——但会话即将被删，注入路径的
  「会话存在性检查」会自然安静失败（决策 5），无需特判。
- **被否的备选**：在 db 删除**之后**终止。理由：`delete_session` 之后注入的会话检查失败是必然的，
  那就无法区分「会话原本不存在」与「刚好被删」；而**先杀后删**顺序下，
  若 kill 触发的注入恰好赶上会话仍在，会写进一个随即被删的会话（无害，级联会清掉）。
  采用**先杀任务、再取消 run、再删库**的顺序：杀任务在前的理由是它最慢（要杀进程树）。

### 决策 7：前端只做最小必要适配

- 新增 `kind='background_task'` 的**展示**：在既有消息渲染上加一个可辨识的来源标记
  （与 `kind='input'` 同一位置、同一手法），使刷新前后观感一致。
- **不做**：不为它加专用卡片、不加音效触发（终态音效已由「任务结束」通用路径覆盖）。

## 数据与契约

### 数据结构变更（仅内存，无迁移）

| 结构 | 字段 | 语义 |
|---|---|---|
| `Task` | `session_id: Option<String>` | 启动它的会话；`None` = 无会话上下文（单测 / 无 run 的调用） |
| `Task` | `run_id: Option<String>` | 启动它的 run（用于日志与追溯；不参与路由决策） |
| `ToolContext` | `session_id: Option<String>` | 由 `execute_tool_round`（唯一构造点）按会话写入 |
| `TaskFinish`（新） | 见决策 3 的快照字段 | 传给 hook 的终态快照，避免 hook 反查锁 |
| `TaskManager` | `hook: OnceLock<FinishHook>` | 注入回调（登记制） |

### 消息 kind（新）

`pub const BACKGROUND_TASK_MESSAGE_KIND: &str = "background_task";`（`crates/app/src/db/mod.rs`）

### HTTP 契约

**无新增端点**。既有端点行为变化：

- `GET /api/tasks`：返回项**新增** `session_id` / `run_id` 字段（便于运维核对归属；
  前端不依赖它）。
- `DELETE /api/sessions/:id`：行为扩展——除取消 run 外，还终止该会话的后台任务。
  响应仍为 `204 No Content`（不改变契约形状）。
- `POST /api/tasks/:id/cancel`：行为不变。

## 测试策略

| 层级 | 覆盖什么 | 命令 |
|---|---|---|
| 单元（`tools/tasks/tests.rs`） | `finish` 幂等：重复置终态只触发一次 hook；三个终态点都走它 | `cargo test -p app --bins tools::tasks` |
| 单元（`tools/tasks/tests.rs`） | `kill_by_session` 只杀匹配会话的任务；已终态不重复杀 | 同上 |
| 单元（`background_inject.rs`） | 文案含状态/退出码/耗时；空输出时给「无输出」而非空消息 | `cargo test -p app --bins background_inject` |
| 集成（`agent/tests.rs`） | 会话空闲 → 注入后自动开了新 run；会话有活跃 run → 并入而不开新轮 | `cargo test -p app --bins` |
| 集成（`routes/tests.rs`） | `DELETE /api/sessions/:id` 终止该会话任务、且不影响其它会话 | 同上 |
| 反向对照 | 关掉注入（不登记 hook）时，上述断言必须变红 | 手工执行一次并留痕 |

**关键回归风险**：`TaskManager` 的既有测试（`wait_task` / `kill` 幂等 / `retain_recent`）
大量直接操作 `Task`。改动终态写入路径时必须保持它们的断言不变——
尤其 `kill_task_标记killed并放行看门狗` 断言 `inner.status == "killed"` 与 `done` 已置位。

## 变更面清点

| 面 | 要不要动 | 动哪里 |
|---|---|---|
| 后端（任务层） | ✅ | `tools/tasks/mod.rs`：`Task` 加字段、`finish` 收敛、`kill_by_session`、hook 登记 |
| 后端（工具层） | ✅ | `tools/mod.rs`：`ToolContext.session_id`、`run_background` 传归属、`kill_background_task` 旁路新方法 |
| 后端（注入） | ✅ 新建 | `crates/app/src/background_inject.rs`：文案生成 + 路由（并入 or 开轮） |
| 后端（agent） | ✅ | `agent/mod.rs`：`execute_tool_round` 填 `ctx.session_id` |
| 后端（路由） | ✅ | `routes/mod.rs::delete_session` 加一步终止；`routes/tasks.rs` 快照补字段 |
| 后端（state/main） | ✅ | `main.rs::bootstrap` 登记 hook（须在 `AppState` 建好之后） |
| 后端（db） | ✅ | 新增 `BACKGROUND_TASK_MESSAGE_KIND` 常量（**无表结构迁移**） |
| 前端 | ✅ 最小 | `App.jsx` 消息渲染加 `background_task` 来源标记 |
| 配置 | ❌ | 不新增设置项（无开关） |
| 测试 | ✅ | 上表 |
| 文档 | ✅ | `docs/DESIGN-architecture.md`（后台任务与会话的归属关系）+ `docs/CONFIGURATION.md` 若涉及设置（本次无新增设置，故只改架构文档） |
| 规则/记忆 | ✅ | `.coder/memory/` 记「后台任务归属与注入」这一新机制（含 `TaskFinish` 回调登记制的理由） |

## Constitution Check

| 条款 | 结论 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | 本方案全部输入来自逐文件查证（见技术上下文表的路径） |
| II. 判据唯一 | 符合 | 决策 2 把三处终态写入收敛为唯一函数；`kill_by_session` 复用 `kill` 而不另写一份终止逻辑 |
| III. 长期存活的资源必须有界 | 符合 | `Task` 仍由 `retain_recent` 双规则（1 小时窗口 + `MAX_TASKS=400`）回收；`hook` 是 `OnceLock`（单值）；注入不开新集合 |
| IV. 破坏性改动先确认回滚 | 符合 | 无表结构迁移、无文件搬迁；回滚 = 不登记 hook（行为退回今天） |
| V. 门禁改动必做反向对照 | 待执行 | 测试策略表已列「反向对照」行，实现阶段执行并留痕 |
| VI. 改动完整性 | 符合 | 变更面清点表覆盖前后端/契约/数据/测试/文档七类 |
| VII. 验证分级如实标注 | 待执行 | 交付说明分「已通过（附命令）」与「未验证（附原因）」两段 |

无违背条款，Complexity Tracking 为空。

## 风险与回滚

| 风险 | 缓解 | 回滚 |
|---|---|---|
| 自动开轮消耗 token（用户已确认接受） | 只在**任务真正结束时**触发一次；会话已有活跃 run 时并入而不开新轮 | 不登记 hook 即停用注入（一行） |
| 注入消息刷屏（批量任务） | 逐个任务各自注入（不与既有 `MAX_INPUTS_PER_RUN=100` 冲突）；`retain_recent` 限制同时存在的任务数 | 同上 |
| 删会话误杀别的会话的任务 | `kill_by_session` 用 `session_id` 精确匹配；测试用例 3 专测 | 去掉 terminate 调用 |
| 终态写入路径改动破坏既有测试 | 保持 `status` 字符串与 `done` 置位语义不变；先跑既有 `tools::tasks` 用例 | `git revert` |

## quickstart（端到端验证剧本）

```powershell
# 0. 前置：构建部署
pwsh ./build.ps1

# 1. 起一个空闲会话，让它启动一个 ~4 秒的后台任务
$sid = (Invoke-RestMethod -Uri 'http://127.0.0.1:7610/api/session' -Method Post `
  -ContentType 'application/json' -Body '{"cwd":"D:/MyFiles/workspace/rust/coder"}').id
# 提交一句让它 run_background 一个 4 秒任务的话（不用等它跑完）
Invoke-RestMethod -Uri 'http://127.0.0.1:7610/api/chat' -Method Post -ContentType 'application/json' `
  -Body (@{ session_id=$sid; content='用 run_background 跑 `Start-Sleep -Seconds 4; echo BG-DONE`，拿到 task_id 后立刻结束这一轮，不要 wait_task。' } | ConvertTo-Json)

# 2. 等任务结束（轮询 /api/tasks 直到该任务不是 running）
# 3. 看会话消息里是否出现 kind=background_task 的记录，且含 BG-DONE 输出与退出码 0
Invoke-RestMethod "http://127.0.0.1:7610/api/sessions/$sid/messages?limit=5" |
  ConvertTo-Json -Depth 4

# 4. 判断是否自动开了新一轮（/api/sessions 里该会话应有新的 active_run）
Invoke-RestMethod 'http://127.0.0.1:7610/api/sessions' | Where-Object { $_.id -eq $sid }

# 5. 删会话终止：起一个 60 秒任务，记录 PID，删会话，确认进程消失
Invoke-RestMethod -Uri "http://127.0.0.1:7610/api/sessions/$sid" -Method Delete
Invoke-RestMethod 'http://127.0.0.1:7610/api/tasks' | ConvertTo-Json -Depth 3   # 该任务应为 killed
Get-Process -Id <记录的 pid> -ErrorAction SilentlyContinue                      # 应已消失
```

**通过判据**：第 3 步有 `kind='background_task'` 记录且含真实退出码；第 4 步该会话出现新的 active_run；
第 5 步目标进程消失、且**另一个会话**的任务仍在 running（反向对照）。
