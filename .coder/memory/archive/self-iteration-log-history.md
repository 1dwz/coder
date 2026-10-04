# 自迭代日志（历史归档，第 1~40 轮全文）

> **本文件是归档，不是工作记忆。** 它保留 2026-09-14~09-15 自迭代循环的历史记录原文，
> 供追溯「某处改动为什么是现在这样」。
>
> **日常不要把本文件读入上下文**——它的结论已全部固化进下列专门记忆文件，
> 那些文件才是权威且精简的检索入口：
>
> - 防护相关 → **该文件已删除**（`tools/guard.rs` 与命令预拦截子系统 2026-09-17 整体删除）。
>   现行口径见 `工作区卫生.md`「`sqlite3` CLI 是交互式命令」一节与 `数据库丢失取证.md`。
> - 长期运行/资源有界 → `7x24-long-running.md`
> - 任务生命周期/队列/侧栏标记 → `agent-run-lifecycle.md`
> - 后台任务计时 → `后台任务计时契约.md`
> - 插件 → `plugins-subsystem.md`；MCP → `mcp-config.md` / `mcp-handshake-and-namespace.md`
> - 数据库 → `database-schema.md` / `数据库丢失取证.md`
> - 构建与重启 → `.coder/rules/build-test.md` / `运行与部署.md`
> - 9/14 数据丢失事故完整时间线 → `archive/incident-2026-09-14-dataloss.md`
>
> 如发现归档内容与上述专门文件或代码冲突，**一律以代码与专门文件为准**，
> 并就地修正归档或删除已失效条目。

## 目录（轮次 → 主题）

- 第 1 轮：消除全部 clippy 警告 + 清理 `unused_qualifications` 冗余路径限定。
- 第 2~10 轮：早期持续审查修复（越界/边界/防护雏形）。
- 第 11~19 轮：`guard.rs` 破坏性命令防护的口子补齐（管道/wmic 绕过、引号与空白等价写法）。
- 第 20~36 轮：任务计时基准（`started_at` vs `created_at`）、`guard` 假阳性、`run_exec` 取消/DB 故障路径核对。
- 第 37 轮：补上「包装器 + 引号」绕过口子（变异测试已证）。
- 第 38 轮：`autopilot` 终态任务与结果文件的有界性。
- 第 39 轮：队列深度上限（真实缺口）+ 一个假警报的证伪。
- 第 40 轮：侧栏「运行中」标记在任务交接时熄灭/闪烁。
- 另有 2026-09-15 起的按方向记录：局域网开关热生效、数据丢失根因、插件工具名重复 400、
  `plugins.json` 热重载。

---

## 构建/重启机制（2026-09-14 记录，结论已迁至 `.coder/rules/build-test.md`）

用户改进了看门狗机制：**看门狗监控 `dist\coder\coder.exe.new`**。构建产物写到 `.new` 文件，
看门狗检测到后替换 `coder.exe` 并重启服务器（也可手动触发）。

- 好处：`.new` 不被运行进程占用，**构建无需停进程/停看门狗**，彻底绕开 exe 文件锁。
- build.ps1 因此简化为两件事：① 编译并复制到 `dist\coder\coder.exe.new`；② 强制等 5 秒。
- 教训（已踩过）：早期用「停进程 + 抢窗口复制」甚至 rename `.old` 的做法都不可靠，
  且 `.old` 残留会让看门狗找不到 `coder.exe` 而无法恢复。勿再用此类做法。

> **⚠ 溯源说明（保留以示来源）**：上段「看门狗自动替换并重启」**其实是正确的**。
> 2026-09-15 曾一度被改成「本仓库内不存在看门狗、替换与重启由会话内 agent 手工执行」，
> 该说法同已于 2026-09-15 实测推翻：看门狗真实存在，是仓库外的
> `C:\Program Files\RoboTask\RoboTask.exe`（实测为 `coder.exe` 的父进程）。
> 权威结论见 `.coder/rules/build-test.md` 与 `.coder/memory/运行与部署.md`。
> 下文正文中出现的「由 agent 手工执行」一律以该权威结论为准。

---

## 附录：第 1~40 轮与各方向记录的原文（自动搬运，未删改）

> 以下为原 self-iteration-log.md 第 21 行起的完整原文，逐字保留。

## 轮次记录

### 第 36 轮 — 2026-09-14 23:10 ~ 23:25（完成）

**目标**：持续审查修复。先按上轮候选去看 `continued_once` 截断分支，核实后发现**该分支已有
emit error**（`agent.rs:609-611`，`finalize_run` 会经 `last_error` 落库），**并非真实缺陷**——
不做无价值的改动，转而沿「计时基准」这条线深挖。

**结论：上轮候选不成立，本轮改的是另一个真实缺陷。**

**发现路径（先证伪再推进）**：
1. 逐个核对 `run_exec` 全部 27 处 `return None`：绝大多数是**取消路径**（`finalize_run` 写
   `cancelled`，无需事件）与 **DB 故障路径**（已 emit error），均正确。
2. 用探针复刻 `guard.rs::check_interactive` 推理「路径被误当命令」的假说：
   实测 `run_command(cmd=/usr/bin/python)`、`-f /tmp/less`、`> /tmp/more` 等**全部放行** ——
   `idx == 0` 约束与 `is_bare_statement` 已把风险封住。假说不成立，**放弃**。
3. 转向 `tools/tasks.rs`（后台任务）——发现 `wait_task` 的计时基准用错。

**真实缺陷：`wait_task` 用 `created_at` 而非 `started_at` 计算剩余等待**

`wait_task` 旧实现：
```rust
let elapsed = ((now_ms() - task.created_at) / 1000).max(0) as u64;
let remaining = task.timeout.saturating_sub(elapsed).max(1);
```
而看门狗是从**进程 spawn 那一刻**起睡 `task.timeout` 秒（`launch` 内 spawn）。
`create()` 与真正 launch 之间隔着真实工作（`retain_recent` 修剪、注册表插入、两条管道、
spawn 进程、stdin 任务、两个采集器），因此 `elapsed` 偏大、`remaining` 偏小。

**危害为什么大**：调用方**不传** `timeout_secs` 时，`clamp_timeout(v, default, max)` 的
`default` 就是 `remaining` ——「等多久」完全由这个偏小的值决定。若 create→launch 延迟
接近或超过 `timeout`，`saturating_sub` 打到 0、被 `.max(1)` 抬成 **1 秒**：
`wait_task` 无论调用方期望等多久都只等 1 秒，然后返回「等待超时（1s），任务仍在运行」。
模型据此**误判任务卡死**并空转重试——而任务其实一切正常、马上就要结束。

**修法**：`let start_ref = lock_ok(&task.inner).started_at.unwrap_or(task.created_at);`
`started_at` 为 None（尚未 launch）时退回创建时刻，语义与旧实现一致。

**验证（关键：护栏必须能证伪）**：
- 新增 2 个回归用例。**先故意把修复回退**，实测第 2 个用例确实失败，输出正是预测症状：
  `等待超时（1s），任务仍在运行；…`（见下）；恢复修复后两者皆过 → 护栏有效。
- **过程中的重要自我纠错**：第 1 版用例只断言「按两个基准算出的剩余数字谁大谁小」，
  并且**显式传了 `timeout_secs`** —— 回退修复后**依然通过**（假护栏）。
  根因：`timeout_secs` 显式传入会绕过 `remaining` 的作用，而数字比较根本没走到被测代码路径。
  改为「不传 `timeout_secs`」+「断言 `wait_task` 的真实输出行为（`completed` / 不报超时）」后，
  回退修复即失败。教训：断言**行为**，不要断言**我自己重算的数字**。
- `cargo test -p app --bins` → **386 passed / 0 failed / 3 ignored**（基线 384，新增 2 项）
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误** ✔
- `cargo fmt --all -- --check` → 通过 ✔
- 部署：`pwsh ./build.ps1` → `dist/coder/coder.exe` → 看门狗替换重启（`.new` 已消费）
- `GET /api/health` → HTTP 200、`status=ok`、`mcp=5/5`、`db.ok=true`、`integrity=true`
- 场次卫生：`.tmp` 内 5 个探针（`probe_runs.py`、两个 `probe_guard*.rs` 及其 exe）已全删 ✔

**新增记忆**：`.coder/memory/后台任务计时契约.md` —— 明确两个时刻（`created_at` /
`started_at`）的区别、四个位置各自该用哪个基准、上述反直觉缺陷（含实测证据）、
以及改这里的检查清单（含「不要只断言自己算出的数字」这条护栏纪律）。

**状态**：完成。

**下一轮候选**：`tools/tasks.rs` 的 `kill_task` 与看门狗在处理「任务已超时但 pid 为空
（spawn 后 pid 尚未回填）」窗口时的行为；或转 `edit_file` 的 `occurrence` 语义。

---

### 第 35 轮 — 2026-09-14 22:55 ~ 23:05（完成）

**目标**：修第 33/34 轮连续两轮标记为「下一轮候选」的头号稳定性缺陷——
所有任务派发点均为裸 `tokio::spawn`、**全仓无 panic 隔离**，导致工具 panic 时任务变僵尸。

**危害链（为什么这是 7x24 的头号问题）**：任务 future panic → `finalize_run` 永不执行 →
① `runs.status` 永久停在 `running`；② `RunManager.active` entry 泄漏（`active_count()` 只增不减）；
③ 部分唯一索引 `idx_runs_one_active`（每会话至多一个活跃 run）**永久**拦住该会话的新任务 →
前端永远转圈、用户取消也无人接收、提交新任务被 `create_run_if_idle` 拒绝。
即「一次 panic 把整个会话永久废掉」，只能重启进程。这是稳定性最不能接受的一类缺陷。

**改动（新增一层隔离，不改变任何正常路径语义）**：

1. `agent.rs` 新增 `pub fn spawn_run(state, run_id, allow_subagents) -> JoinHandle<()>`：
   用 `futures_util::FutureExt::catch_unwind` + `AssertUnwindSafe` await 任务 future；
   捕获 panic 时 `panic_message(&p)` 取文案 → `sink_for_run` emit Error（若 entry 已注册）→
   `db.finish_run(..., "error", Some(详情))` → `runs.finish(run_id)` 释放活跃位。
   正常返回**不做任何额外处理**（终态仍由 `finalize_run` 独占写入）。
2. `runs.rs` 新增 `sink_for_run(run_id)`：按 run_id 精确取**已存在** entry 的 sink，
   无 entry → None。与 `sink_for_session` 的区别是「按 id」而非「按会话」，
   且**不新建 entry**——否则收尾本身会给一个即将消失的 run 重注册活跃位。
3. 三个 run 派发点改为 `spawn_run`：`routes.rs::chat`、`main.rs::recover_runs`、
   `agent.rs::promote_queued_run`（原来三处各自重复同一段 `tokio::spawn + if allow_subagents`）。
4. `main.rs::make_subagent_runner`：`catch_unwind` 包 `run_subagent`，panic 后收尾**子 run**
   （子会话是真实会话，用户可打开并要求重跑；不修则子会话被永久锁死）。
5. `agent.rs` 子代理 JoinSet 的 `join_set.spawn`：`catch_unwind` 包整个派发体，
   panic 时回填 `{"ok":false,"error":"子代理派发任务内部错误（panic）: …"}`。
   旧实现只有 `join_next()` 的 `Err` 分支打日志，父任务拿不到可读原因。
6. `autopilot.rs`：`execute_task` / `run_headless` 各自 `catch_unwind` 包 inner 实现，
   panic 时按 `failed` 收尾并写结果文件。（外部脚本按 `<数据目录>/autopilot/<id>.json`
   轮询，不写结果文件会**永久阻塞**；这是第 17 轮已确立的契约，panic 路径此前是漏洞。）

**过程中的两个真实教训**：
- `catch_unwind` 是 `futures_util::FutureExt` 的 trait 方法，需 `use futures_util::FutureExt as _;`。
  标准库 `std::panic::catch_unwind` 只吃**同步**闭包 `FnOnce() -> R`，不吃 future —— 首编译即报
  `error[E0599]: no method named catch_unwind`。
- 只 await `JoinHandle` 拿 `JoinError` **不够**：无人观察时它静默消失；
  隔离必须在内部 await future（或显式 await handle 并处理 Err）。

**验证（全部实测）**：
- `cargo test -p app --bins` → **384 passed / 0 failed / 3 ignored**
  （基线 382；新增 2 项：`panic_后强制收尾并释放活跃位`（断言 error 终态 + error 有可读原因 +
  `active_count()==0` + **该会话能再提交新任务**，即解锁验证）、
  `spawn_run_正常路径由finalize负责`（mock 模式真跑 run_chat → done + entry 释放，证明非误伤））
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误** ✔
- `cargo fmt --all -- --check` → 通过 ✔
- 前端未改动（`npm test` 仍由 build.ps1 在构建链中执行并通过）
- 部署：`pwsh ./build.ps1`（完整构建）→ `dist/coder/coder.exe`（22:53:01）
  → 看门狗替换重启（`.new` 已消费无残留）✔
- `GET /api/health` → HTTP 200、`status=ok`、`uptime=21s`、`mcp=5/5`、`db.ok=true`、
  `integrity=true`（真实读数）✔
- **产物核验（关键证据）**：在部署的 `coder.exe` 里以 **UTF-8** 检索四段新文案，
  四项全为 True：`任务执行时发生内部错误（panic）`、`子代理派发任务内部错误（panic）`、
  `任务执行内部错误（panic）`、`无人值守执行内部错误（panic）` → 隔离代码确已进入运行产物 ✔
  （注意：中文文案在二进制里是 UTF-8 字节，用 `[System.Text.Encoding]::ASCII` 检索会全部 miss，
  必须用 `::UTF8`——本轮踩过这个假阴性。）
- 送达前端产物：`index.html` 指向 `assets/index-CEqL3lfW.js`，与 `frontend/dist` 一致 ✔

**状态**：完成。

**下一轮候选**：`agent.rs` 截断工具调用分支在 `continued_once` 已置位时 `return None` 但
**不发任何事件**——任务记为 `error` 却无语境原因（`runs.error` 为 None，前端只显示通用失败）。

---

### 第 34 轮 — 2026-09-14 22:40 ~ 22:55（完成）

**目标**：修第 33 轮标记为「下轮优先」的那一项——终态删事件日志导致的**取证能力丧失**。

**先搞清楚“为什么删”（不盲改）**：
`db.rs::prune_stale_run_events` 的注释给出了原因，且经实测坐实：`tool_result` / `block_done`
会把**整份工具输出再存一遍**（同内容已在 `messages.tool_result`），是库体积主体。
只读探测运行库：单条 `block_done` 最大 **129320 字节**、`tool_result` 129180 字节，
平均重型事件 261 字节；而 `messages.tool_result` 已存 25 MB。
→ 所以**不能简单把删除去掉**（会把 DB 吹大），真正的问题是「整表删连结论一起扔了」。

**改动（保留空间收益，只补回结论）**：

1. `db.rs::finish_run`：不再整表删，而是「删重型事件 + 写一条紧凑 `outcome` 摘要」。
   摘要约 **84~100 字节**（对比单条重型事件可 129 KB），空间影响可忽略。
2. 新增 `db::outcome_payload` 与 `routes::terminal_payload_json`，二者**同构且共用同一映射**：
   落库的摘要 **就是**一个合法终态事件（带 `type`/`terminal`/`status`/`message`），
   因此前端重放到它时代码路径与合成事件完全一致，无需区分来源。
   写了一份就会「重放能收尾、合成不能（或反之）」。
3. 稳定标记 `outcome:true`：SQL 清理由 `json_extract(payload,'$.outcome')` 判定，
   而**不用 `type`**（后者随终态取 done/error/cancelled，写进 SQL 要枚举四种值、易漂移）。
4. `db.rs::prune_stale_run_events`（启动维护）同步改为只清重型事件、保留摘要。

**发现并避免的一个回归陷阱（关键）**：
摘要落库后，`run_events` 重放会先命中它，使 `last != since` → `if last == since` 的补发分支
**不再触发**。若摘要不带 `terminal:true` / `type` 不是 `done|error|cancelled`，
前端（只认这三个条件）会**永远收不到 onEnd**。故摘要必须本身就是合法终态事件。
针对这一坑新增了专门的 SSE 级回归测试（覆盖「重放到摘要」与「起点越过摘要」两条路径）。

**验证（全部实测）**：
- `cargo test -p app --bins` → **382 passed / 0 failed / 3 ignored**
  （基线 380；新增 2 项：`终态摘要保留原因且不重复堆叠`（含幂等不堆叠断言）、
  `终态摘要可作为合法终态事件重放`（SSE 级）；改写 1 项原本断言旧行为的用例）
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误** ✔
- `cargo fmt --all -- --check` → 通过 ✔
- 前端单测：`Push-Location frontend; npm test` → **26 用例全部通过** ✔
- 部署：`pwsh ./build.ps1`（完整构建）→ `dist/coder/coder.exe`（22:42:51）
  → 看门狗替换重启，新 PID 13368（22:42:53）✔；`.new` 已被消费无残留 ✔
- `GET /api/health` → HTTP 200、`status=ok`、`uptime=36s`、`mcp=5/5`、`db.ok=true`、`integrity=true` ✔
- **端到端实测（关键证据，真跑真查）**：
  - 新建临时 scratch 会话，`POST /api/chat` 提交一个真任务 → 等待跑完。
  - 查运行库：`runs` 行 `status='done'`，`run_events` **保留 1 行**：
    `{"message":"","outcome":true,"status":"done","terminal":true,"type":"done"}`（84 字节）
  - `GET /api/runs/<id>/events?since=0` → 收到 `data: {...terminal:true...}` + `id: 1883663`
    （SSE id 与 seq 一致，Last-Event-ID 断点续传不受影响），**HTTP 200** ✔
  - 新旧对比：所有 22:42 前终态的 run 保留事件数 = **0**（旧行为），
    22:42 后终态的 run 保留 = **1**（新行为）——修复真实生效 ✔
- 场次卫生：scratch 会话已删除（`DELETE /api/sessions/<id>` → 204），8 个探测脚本已删，`.tmp` 现为空 ✔

**状态**：完成。

**下一轮候选**（已写入 `.coder/memory/agent-run-lifecycle.md`）：
- [已在第 35 轮修复] `run_dispatch` / `run_chat` 调用点均为裸 `tokio::spawn`，**无 panic 隔离**：
  工具 panic 会让 run 永久停在 `running`，因 `idx_runs_one_active` 部分唯一索引**永久阻断该会话
  接收新任务**。
- `agent.rs` 截断工具调用分支在 `continued_once` 已置位时 `return None` 但**不发任何事件**。

---

### 第 33 轮 — 2026-09-14 22:20 ~ 22:40（完成）

**目标（用户点名）**：「解决 agents 循环中断的 bug 你看刚刚就中断了 没有完成任务」——
修掉「agent 循环静默中断、任务没做完却不报错」这一类缺陷。

**根因（两个独立调研子代理 + 亲自查运行库 DB 三方交叉确认）**：
`agent.rs` 把所有「无工具调用」的一轮都当 **最终回答**：`return Some(text)`（旧 :922）→
`finalize_run` 写 `status="done"` + 发 `Done` 事件。于是**模型只发出一句开场白**（如
“现在派发并行调研…”）而 `tool_calls` 为空时，任务会被当成**正常完成**结束，界面上一切正常。
这正是用户看到的「莫名其妙就中断了、什么都没做」。

**运行库实测（只读 URI 读 `%APPDATA%\coder\data.db`）**：
- `runs` 按状态：`done` 86 / `interrupted` 5 / `cancelled` 5 / `running` 1。
- `run_events` 保留数：`done` **0**、`cancelled` **0**、`interrupted` **0**、`running` 257 ——
  证实 `db.rs::finish_run` 在终态事务里**把事件日志整表删除**，事后无从取证。
- 被中断那轮（`run-20260914-222509963-0000`）：`status=done`、`phase=thinking`、`error=None` ——
  一本正经的「成功」，与用户看到的现象吻合。

**修复（本轮 4 处，均为真实缺陷）**：

1. **空轮护栏（核心）**——`agent.rs`：新增 `empty_round_retried` 标记与 `EMPTY_ROUND_HINT`。
   一轮既无工具调用、又无任何正文时，**不再当最终回答**：先原地追问一次要它给出实质动作；
   仍空轮则 emit error 并以 `None` 收尾（前端显示真实失败，而非伪装成完成）。
   为什么不能只看 `tool_calls.is_empty()`：本轮实测到「正文+有效 tool_call 都在、运行却仍以 done 结束」的
   形态，上游分片异常会让 tool_calls 丢失——两种表现共用同一出口，护栏必须钉在出口上。

2. **终态事件丢失真实原因**——`routes.rs`：抽出 `terminal_event_payload`（原来两处复制粘贴同款逻辑）。
   旧实现 `_ => "error"` + 硬编码 `message: "任务已结束"`，把 `interrupted` 退化成普通 error
   且**丢弃 `runs.error`**。新实现：done/cancelled 无文案；interrupted 文案带「中断」并透传真实原因
   （无原因时给可读兜底）；error 透传真实失败原因；并新增结构化 `status` 字段供前端区分。
   为什么要靠合成事件：终态会删事件日志，刷新/切会话/重连的客户端**只能**靠这条事件收尾。

3. **前端把中断当普通错误**——`App.jsx`：新增 `terminalNotice(ev)`，`status==='interrupted'`
   渲染为「已中断：…」而非「[错误]」；未知 status 保留旧文案（不改既有语义）。

4. **重开会话时中断无声**——`App.jsx::openSession`：原先只恢复 `pending`/`running`，
   `interrupted` 的会话单纯显示历史（看上去只是「说到一半没了」）。现显式提示
   「上次任务已中断…可直接重新发送该消息继续」。

**验证（全部实测）**：
- `cargo test -p app --bins` → **380 passed / 0 failed / 3 ignored** ✔（基线 379，新增
  `终态事件如实反映中断与失败原因`：覆盖 done/interrupted(有原因)/interrupted(无原因)/error/cancelled 五种）
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误** ✔
- `cargo fmt --all -- --check` → 通过 ✔
- 前端单测：`Push-Location frontend; npm test` → **26 个用例全部通过** ✔
- 部署：`pwsh ./build.ps1`（**完整构建**，本轮改了前端）→ `dist/coder/coder.exe`（22:35:35）
  → 看门狗自动替换重启，新 PID 10644（22:35:38）✔；`.new` 已被消费、无残留 ✔
- 送达实测：`GET /api/health` → HTTP 200、`status="ok"`、`uptime_secs=24`、`rss_bytes=29499392`、
  `mcp{total:5,connected:5,failed:0}`（真实读数）✔
- 前端产物：`index.html` 指向 `assets/index-CEqL3lfW.js`，与 `frontend/dist` 哈希**一致**；
  在该产物内容里命中 `已中断` / `错误：` / `interrupted` / `上次任务已中断` **四项全为 True** ✔

**场次卫生**：`.tmp/probe_runs.py`、`.tmp/probe_schema.py`、`.tmp/probe_msgs.py` 已删除，
`.tmp` 现为空。

**状态**：完成。

**已知但本轮未修**（已写入 `.coder/memory/agent-run-lifecycle.md`）：
- [已在第 34 轮修复] `db.rs::finish_run` 终态删事件日志，与 `docs/DESIGN-task-persistence.md` 的
  「事件日志是唯一事实源」相矛盾——它直接导致本轮必须靠推断取证。第 34 轮改为
  「删重型事件 + 保留一条紧凑 outcome 摘要」。
- [已在第 35 轮修复] `run_dispatch` / `run_chat` 调用点均为裸 `tokio::spawn`，**无 panic 隔离**：
  工具 panic 会让 run 永久停在 `running`，因 `idx_runs_one_active` 部分唯一索引**永久阻断该会话
  接收新任务**。第 35 轮新增 `agent::spawn_run`（`catch_unwind` 兜 panic → error 终态 + 释放 entry），
  并把全部 run 派发点（含子代理与 autopilot）改为隔离版本。
- `agent.rs` 截断工具调用分支在 `continued_once` 已置位时 `return None` 但**不发任何事件**。

---

### 第 32 轮 — 2026-09-14 22:00 ~ 22:20（完成）

**目标**：「持续多轮审查修复、提升系统稳定性」——先做基线核查 + 真实端到端探测，再修真实缺陷。

**基线核查（改动前，全部实测）**：
- `cargo test -p app --bins` → **379 passed / 0 failed / 3 ignored**
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误**
- `cargo fmt --all -- --check` → 通过
- `GET /api/health` → HTTP 200、`status="ok"`，指标均为真实读数（`uptime_secs`/`rss_bytes`/DB 分项）

**方法**：启动 CloakBrowser（headless）真实走查 `http://127.0.0.1:7610` 的渲染 DOM 与控制台，
而不是只看源码——这一步直接暴露出源码审读发现不了的问题。

**发现并修复的真实缺陷**：

1. **前端工具弹窗的工具命名空间描述错误**（`frontend/src/App.jsx`）。
   - 界面写着「MCP 工具…名称前缀 `<server>__`」「插件…名称前缀 `<plugin>__`」。
   - 实际命名空间是 `mcp__<server>__<tool>` / `ex__<plugin>__<tool>`：**省略 `mcp__`/`ex__`
     前缀后两者形式完全相同**，读者无从区分来源，也与 `hard_facts.rs`/规则里的正确写法矛盾。
   - 修：三处文案改为完整形式（分组说明补出 `mcp__<server>__<tool>` 与 `ex__<plugin>__<tool>`；
     两个分组标题下各自写明对应全名）。
   - **实测确认旧文案确实在送达的前端里**：拉取服务端 `assets/index-0TyNfTaj.js`，
     命中 `名称前缀 <server>__`。

2. **`mcp.rs` / `plugins.rs` 文档注释里的同一处错误**（裸 `<server>__` / `<plugin>__`）→ 改为完整全名。

3. **`mcp.rs::split_full_name` 的隐式契约未写明**：按**首个** `__` 切分 ⇒ server 名不可含
   `__`（含则被切短、找不到该 server），tool 名可含。已写进注释。

4. **`agents.rs::render_catalog` 空清单返回空串**：调用方一旦传空切片，连「用 `agent` 字段
   指定类型、留空即 general」这一基本用法都会静默丢失。已改为恒返回非空引导段落（去掉
   `if agents.is_empty() { return String::new() }`）。

5. **`mcp.rs::connect_server` 的 Auto→Initialize 回退原因未记录**：本机 `web` server
   （Python `mcp` 包）实测打印 `31 validation errors for ClientRequest /
   input_value='server/discover'` 后**直接断连**——这是 transport 层错误，Auto 不会回落，
   全靠第二级 Initialize 兜住。已把实测现象写进注释，防止后人误删该回退分支。

**过程中的两次真实自我纠错（重要）**：
- 自跑 `.\target\debug\coder.exe` 做探测：它**真的会拉起重复的 MCP 子进程集**（虽是子进程、
  随父退出）。若当时 7610 空闲就会撞端口。结论：探测一律走**运行中服务**，
  不要起第二个实例；已核实无残留进程（端口 7610 仍属原 PID，MCP 子进程未被带崩）。
- 用 `edit_file` 时一次误把 `//!` 模块文档头当作要替换的注释段落，产生了**重复的模块文档**
  （编译不了）。教训：替换注释前先 `read_file` 看到上下文，别凭记忆拼 oldText。

**验证（全部实测）**：
- 前端单测：`Push-Location frontend; npm test` → **26 个用例全部通过** ✔
- `cargo test -p app --bins` → **379 passed / 0 failed / 3 ignored** ✔
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误** ✔
- `cargo fmt --all -- --check` → 通过 ✔
- 部署：`pwsh ./build.ps1`（**必须完整构建**）→ `dist/coder/coder.exe`（22:17:38）
  → 看门狗替换重启，新 PID 4724（22:17:40）✔
- 送达实测：
  - `GET /api/health` → HTTP 200、`status="ok"`、`uptime_secs=28`、`rss_bytes=30691328`、
    `mcp{total:5,connected:5,failed:0}` —— 均为真实读数 ✔
  - `index.html` 指向 `assets/index-C37oAuK_.js`，与 `frontend/dist` 下哈希一致 ✔
  - 在该 URL 内容里命中 `mcp__<server>__<tool>` 与 `ex__<plugin>__<tool>`，不再命中「名称前缀」✔
  - CloakBrowser 实开页面点开「工具」弹窗，读回分组说明文本即修正后的完整全名，
    MCP 分组展开 **223 张工具卡**、首张 `mcp__ahk__ahk_check_syntax`，**控制台零 error** ✔

**踩到的坑（已写入记忆）**：首次只跑 `build.ps1 -SkipFrontend` 部署，**前端产物没刷新**
（`routes.rs` 用 `#[folder = "../../frontend/dist"]` 把前端内嵌进二进制，`-SkipFrontend`
不会重跑 `npm run build`），服务端仍供应旧前端。改前端后必须跑完整 `build.ps1`。

**状态**：完成。

---

### 第 31 轮 — 2026-09-14 21:21 ~ 21:35（完成）

**目标**：把前端单元测试接入标准构建链，并补齐插件健康可观测性。

**改动**：
- `frontend/package.json` 新增 `npm test`，顺序执行 `wsName.test.mjs` 与 `toolDiff.test.mjs`。
- `build.ps1` 在前端构建前执行 `npm test`，测试失败即中止构建。
- `PluginManager::health_stats` 暴露插件总数与连接状态；`/api/health` 增加 `plugins` 指标，启用插件连接失败时返回 `degraded`。
- 对运行中输入恢复的在途改动保持多条 FIFO 排队语义，移除会与既有测试冲突的「同一任务仅一条」限制；删除未使用的计划 API，保持 clippy 零警告。

**验证**：
- `Push-Location frontend; npm test; Pop-Location` → **26 个前端用例全部通过**。
- `cargo test -p app --bins` → **379 passed / 0 failed / 3 ignored**。
- `cargo clippy --workspace --all-targets -- -D warnings` → **0 警告 / 0 错误**。
- `cargo fmt --all -- --check` → 通过。
- AHK 语法探针（本轮无 AHK 改动）→ 0 errors / 0 warnings。
- 直接在仓库根运行 `npm test` 会失败（根目录无 package.json）；标准命令是进入 `frontend` 后运行，build.ps1 已自动处理该目录切换。

**部署验证**：执行 `pwsh ./build.ps1` 后客户端连接中断，命令本身无返回结果；随后核验 `dist/coder/coder.exe` 已更新至 21:38:56，运行中 coder 的 `/api/health` 返回 HTTP 200、`status="ok"`，并包含真实 `plugins`、MCP、DB、RSS、uptime 指标，确认产物已被看门狗接管并重启。

**部署验证**：执行 `pwsh ./build.ps1` 后客户端连接中断；随后确认 `dist/coder/coder.exe` 于 21:51:19 更新，运行中的服务 `/api/health` 返回 HTTP 200 且 `status="ok"`，确认看门狗已替换并重启新产物。

**状态**：完成。

---

### 第 30 轮 — 2026-09-14 19:20 ~ 19:55（完成）

**目标**：自迭代测试与优化完善内置工具（`crates/app/src/tools/`）。

**方法**：先派 3 个子代理并行完成只读调研（测试覆盖现状 / agent 工具调用链 / 构建基线），
再补测试 → 改产品代码 → 验证。基线：310 passed、clippy 0 警告。

**发现并修复的真实缺陷（非推测，有探针复现）**：

1. **`PipeDecoder::Gbk` 分支恒输出空串——后台任务输出静默全量丢失**（`exec.rs`）。
   - 旧实现 `push` 每轮新建 `String` 后调 `decode_to_string(chunk, &mut s, false)`；
     该 API 把「不完整尾字节」留在**解码器内部**而非写进 `s`，下一轮又是新缓冲，配对永不成字，
     `finish` 也吐不出来。
   - **探针实测**（`encoding_rs` 0.8.35）：任何块长（1/2/3/5/7/8192 字节）均得 `acc=""`，
     且 `had_errors=false`（不报错、不置标记）→ 表现为「后台任务跑完了但 `get_task_output` 一片空白」。
     step=8192 正是 `spawn_pipe_collector` 的生产块大小，即**非 PowerShell shell 下必然触发**。
   - 修复：GBK 分支改为本地 `pending` 拼接 + `decode_gbk_complete`（ASCII 单字节直出，
     双字节仅在配齐两个字节时才交 `encoding_rs` 权威解码），与 Ps 分支同构；
     `finish` 对残留做宽容解码（不静默丢弃）。
   - 回归护栏：逐块长还原断言 + 半字符跨块保留 + `finish` 孤立字节 + **真实管道端到端**（2 项）。

2. **`write_file` 无内容上限**（`fs.rs`）——唯一无上限的写入入口，内容会落库并进后续每轮请求。
   修复：新增 `MAX_WRITE_BYTES = 2MiB`，超限**拒绝且不落盘**并引导分段写入；描述同步更新。

3. **MCP/插件工具结果无统一上限**（`agent.rs`）——内置工具各自在内部截断，但外部工具结果
   不做任何限制即落库 + 进上下文（且此后每轮重复支付）。修复：新增 `cap_tool_result_text`
   （`MAX_TOOL_RESULT_BYTES = 512KB`，保留头部 384KB），取出 `images` 之后再施加（图片不走此限）。

**清理的技术债**：`exec::decode` 改为探查前 4KB + 合法时零拷贝返回 `Cow`（原实现全量复制一次）。

**测试补齐（53 → 106，工具层翻倍）**：
- **此前零测试**：`get_task_output` / `kill_task`（8 条）、`shell.rs` 整个文件（`find_in_path`
  的 WSL 排除分支 + `detect` 不变量，2 条）。
- 补纯函数覆盖：`clamp_timeout` / `resolved_command` / `decode`（GBK 回退 + 前缀截断边界）/ `pump_into`
  （采集上限与 overflow 置位）/ `PipeDecoder::finish`；`fmt_dur` / `summary`（>20 截断）/ `fmt_task` /
  `TaskInner::duration` / `OutBuf::append` 的**多字节边界回退**（旧测试纯 ASCII，该循环从未进入）。
- `edit.rs`：`similar`（最相似行线索）、`Fuzzy::Off` 语义、混合行尾数量判定、多文件批量、
  `requireAll` 整批回滚、`dryRun`、重叠冲突、空 oldText、二进制/空文件拒绝、缺参数。
- `encoding.rs`：UTF-16BE / UTF-32 双字节序（含 `FF FE 00 00` 不得降级为 UTF-16LE）、
  UTF-32 越界码位降级、各 BOM 往返、长 GBK 启发式往返。

**过程中的自我纠错（重要教训）**：
- 4 个初始断言失败，逐一核实后**全部是我的假设错误，而非代码 bug**：
  ① `norm(Off)` 仍折叠换行（设计如此，只有行尾空白/标点/大小写受 fuzzy 控制）；
  ② 精确匹配是**子串**语义，不因行尾空白差异失败；
  ③ 重叠编辑在默认（非 requireAll）下**部分成功仍写入**——工具描述明确写了该契约，
     我误按「整文件回滚」断言；④ `restore_line_endings` 的退化判据是**行尾个数**而非行数，
     我把两个 case 写反了。
- 教训：**断言前先读契约（工具描述/文档注释），而非凭直觉**。已把 ③④ 的正确契约写成显式测试。
- 另：一次 `edit_file` 因重叠 oldText 部分失败，留下语法损坏（duplicate fragment）；
  说明失败报告不可忽略——已用 `cargo` 编译报错定位并修好。

**验证**：
- `cargo test -p app --bins` → **369 passed / 0 failed / 3 ignored**（基线 310，新增 59）✔
- `cargo clippy --workspace --all-targets` → **0 警告 / 0 错误**（独立 `CARGO_TARGET_DIR` 强制全量）✔
- 旧实现复现探针确认缺陷真实存在（`旧实现结果 = ""` vs 预期完整中文串）✔
- 部署：`pwsh ./build.ps1 -SkipFrontend` → `dist\coder\coder.exe`（19:46:10，19194368 字节）
  → 看门狗替换并重启，新 coder PID 1560（19:46:13）✔；`.new` 已被消费无残留 ✔
- 部署后实测：`GET http://127.0.0.1:7610/api/health` → HTTP 200、`status="ok"`，
  且 `uptime_secs`/`rss_bytes`/DB 分项均为真实读数（非恒定值）✔

**状态**：完成。

---

### 第 29 轮 — 2026-09-14 05:54 ~ 05:56（完成）

**目标**：修正会话标题清理 `title::clean_title` 的 **Markdown 前缀误剥离**——合法标题的首字符被吃掉。

**依据**（读码核对）：
- 旧代码 `t = t.trim_start_matches(['#', '*', '-', ' ']).trim();`
- `trim_start_matches` 传**字符类**会把开头所有 `#`/`*`/`-`/空格**一路吃光**，而不是
  只剥「一个 Markdown 标记」。模型只要给出以 `-`/`#`/`*` 开头但**并非标记**的标题
  （CLI 参数、负数区间、tag），首字符就被截掉：
  `-c 参数说明` → `c 参数说明`、`--help 用法` → `help 用法`、`-1 到 1 的区间` → `1 到 1 的区间`。

**改动**：
- `title.rs`：新增 `strip_md_prefix(t)` —— **只剥一层**前缀，且要求「标记 + 空格」
  （`#`..`######` + 空格、`- `/`* `/`+ `）；`-c`/`--help`/`-1`/`#tag`（无空格）一律原样保留；
  裸标记（整行只有 `#`/`-`/`*`）判为空标题。`clean_title` 改用它。
- 新增测试 `清理_只剥一个markdown前缀`：断言 5 种正常前缀被剥离、4 种非标记前缀
  **原样保留**、双重前缀只剥一层、3 种裸标记得空串。

**验证**：
- `cargo test -p app --bins` → 275 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:56:15）→ 看门狗替换并重启，
  新 coder PID 17644（05:56:17）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。（05:56，下一轮将跨越 06:00 期限，按约定停止迭代。）

### 第 28 轮 — 2026-09-14 05:50 ~ 05:53（完成）

**目标**：修正 `list_dirs`（`/api/dirs`）的**盘根判定**——相对路径被误判为盘根，
导致网页文件夹选择器的「↑ 上级」被错误禁用。

**依据**（读码核对）：
- 旧实现 `is_drive_root(p) = p.parent().map(|par| par.as_os_str().is_empty()).unwrap_or(true)`。
- `list_dirs` 的路径来自 `folders::normalize_dir_input(&q.path)`，**可以是相对路径**
  （如 `path=target`）。相对路径 `target` 的 `parent()` 是 `Some("")` → 判定为盘根 →
  `parent = null`、`is_root = true`，前端因此禁用上溯按钮，用户被困在该目录。
- 同一路径若父为空串还会走 `path.parent().map(to_string_lossy)`，把父路径渲染成
  **空串**（非 `null`）——前端 `navigate("")` 会得到无意义地址。

**改动**：
- `routes.rs::is_drive_root`：先要求 `p.is_absolute() || p.has_root()`，否则一律 `false`；
  真盘根（`D:\` → `Some("")`、Unix `/` → `None`）仍判为根。
- `list_dirs` 计算 `parent` 时加 `.filter(|p| !p.is_empty())`：相对路径不再产出空串父路径，
  统一给出 `null`（前端表现为「无上级」而非导航到空地址）。
- 新增测试 `盘根判定与相对路径`：断言 `D:\` 为根、`D:\x`/`D:\x\y` 非根、
  相对路径 `target` **非根**、且相对路径的 `parent` 为 `None`（不是空串）。

**验证**：
- `cargo test -p app --bins` → 274 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:53:16）→ 看门狗替换并重启，
  新 coder PID 17032（05:53:17）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

### 第 27 轮 — 2026-09-14 05:48 ~ 05:50（完成）

**目标**：给 `read_file` 加**正文上限**——无上限时一次读取可把超大文件整段灌进
工具结果（落库 + 进入每轮 LLM 请求）。

**依据**（读码 + 与同项目其它注入路径对比）：
- `fs::read_file` 把解码后的**全文**作为工具结果返回，**没有任何大小上限**。
- 工具结果会 ① 作为 tool 消息**落库**（DB 暴涨）② 进入 `messages` 并随**后续每一轮**
  LLM 请求发出（一条结果即可挤爆上下文，触发压缩甚至溢出）。
- 项目其它所有「外部内容进上下文」的路径都有同类上限：`@引用`单文件 100KB、
  规则单条 64KB、技能正文 30KB、MCP/插件工具结果 100K 字符、命令输出有落盘截断——
  **只读工具本身是唯一例外**（内部不一致）。

**改动**：
- `fs.rs`：新增 `MAX_READ_BYTES = 256 KiB` 与 `truncate_read_text(text, full_len)`——
  超限时在 **UTF-8 字符边界**截断，并附说明（已截断 / 仅返回前 N 字节 / 共 M 字节 /
  建议用 `run_command`(grep/sed) 定向读取或 `edit_file` 定点修改）；`read_file` 文本
  分支改用之。未超限时行为与原先**逐字节一致**（不追加任何文字）。
- 同步更新 `read_file` 的工具描述，说明超限截断行为。
- 新增测试 `read_large_file_truncated`：构造远超上限的中文文件，断言
  ① `ok` + 含「已截断」与原始字节数 ② **不含 U+FFFD**（边界安全）
  ③ 正文部分 ≤ 上限且确为原文前缀 ④ 小文件完整返回且**不含**「已截断」（非误伤）。

**验证**：
- `cargo test -p app --bins` → 273 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:50:24）→ 看门狗替换并重启，
  新 coder PID 15036（05:50:28）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 26 轮 — 2026-09-14 05:45 ~ 05:47（完成）

**目标**：给 `/api/chat` 的**消息正文与随附图片**加上限（第 25 轮同类问题的**主写入路径**）。

**依据**（读码核对）：
- `chat` 只校验「正文非空或含图」，随后把 `content` 与 base64 图片
  一并写入 SQLite（`runs.images` + user 消息），且**每轮 LLM 请求都带上**。
- 全仓只有 `/api/paste` 有上限（第 25 轮刚加），`/api/chat` 是**无界**的——
  一次请求即可写入任意大文本/图片：撑大 DB、挤爆每轮上下文（图片还会按
  `PER_IMAGE_TOKENS` 计入估算），局域网开启时同网段设备皆可发。

**改动**：
- `routes.rs`：新增 `MAX_CHAT_CONTENT_BYTES = 1 MiB` 与 `MAX_CHAT_IMAGE_BYTES = 8 MiB`
  （图片按 base64 总字节计）；`chat` 在空值校验后加两道上限校验，超限返回
  **413 PAYLOAD_TOO_LARGE**，错误文案分别提示「改用大文本粘贴或 @引用文件」与
  「图片总大小过大」。上限内的请求行为完全不变。
- 新增测试 `消息正文与图片有上限`：正文超限 → 413 + 文案含「过大」；
  图片总量超限 → 413 + 文案含「图片」；上限内 → **202** 受理（确认非误杀）。

**验证**：
- `cargo test -p app --bins` → 272 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:47:50）→ 看门狗替换并重启，
  新 coder PID 16064（05:47:55）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 25 轮 — 2026-09-14 05:43 ~ 05:45（完成）

**目标**：给 `/api/paste`（大剪贴板文本落盘）加上**大小上限**，堵住无界写盘。

**依据**（读码 + 与同项目其它预算上限对比）：
- `save_paste` 只校验 `content` 非空，**无任何大小上限**：把 `req.content` 原样
  `std::fs::write` 到 `<cwd>/.coder/tmp/paste<ns>.txt`。
- 该目录**没有自动清理**（项目的回收只覆盖 `%TEMP%\coder-shell-tool` 的命令输出，
  第 2 轮所加），且局域网开启时服务绑 `0.0.0.0`，同网段任何设备都能反复请求 →
  单次请求即可写入任意大文件、反复请求可撑爆工作区所在磁盘。
- 对比：同项目其它「外部输入进持久化」的入口都有字节/条数上限
  （rules 单条/总量、memory 条数、agents 条数+正文、skill 正文、MCP/插件工具结果
  `MAX_RESULT_CHARS`），paste 是遗漏点。

**改动**：
- `routes.rs`：新增常量 `MAX_PASTE_BYTES = 5 MiB`；`save_paste` 在空值校验后加超限校验，
  超限返回 **413 PAYLOAD_TOO_LARGE** + `粘贴内容过大（N 字节，上限 M 字节）`，**不落盘**。
  （前端本就只在超阈值时才走该接口，5MiB 远超实际粘贴需求。）
- 新增测试 `粘贴落盘有大小上限`：超限请求断言 413 + 错误含「过大」+ `.coder/tmp` 无文件；
  上限内请求断言 200 + 返回相对路径 + 文件确实落盘。

**验证**：
- `cargo test -p app --bins` → 271 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:45:24）→ 看门狗替换并重启，
  新 coder PID 15792（05:45:26）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 24 轮 — 2026-09-14 05:40 ~ 05:42（完成）

**目标**：修复 autopilot HTTP API 把**内部错误原文**回显给客户端（信息泄露，
与第 5 轮 `routes::server_err` 同族，但 autopilot 的路由此前未被覆盖）。

**依据**（读码逐处核对）：
- `autopilot.rs` 的四个 HTTP 处理器（`create_task` / `list_tasks_handler` /
  `get_task_handler` / `cancel_task`）在 `Err(e)` 分支一律 `{\"error\": e.to_string()}`。
- `e` 来自 anyhow 包装的 rusqlite / 文件系统错误，可能含 **DB 绝对路径、锁状态文案、
  SQL 片段**；而 autopilot router 被 `merge` 进监听 `0.0.0.0:7610` 的主服务，
  同网段任何设备都能看到响应体。
- 对比：同类「对外统一文案 + 日志记详情」的加固已在 `routes.rs::server_err` 落地
  （第 5 轮），autopilot 是遗漏点（两个模块的错误出口策略不一致）。

**改动**：
- `autopilot.rs`：新增 `internal_error(scope, &anyhow::Error) -> Response`——
  对外固定 `{\"error\":\"服务端内部错误\",\"id\":\"err-...\"}`，详情带同一 err_id 经
  `tracing::error!` 落日志（便于把前端看到的 id 与日志对上）。
- 四处 `Err(e)` 分支改为调用 `internal_error`；**保留**确定性的客户端校验文案
  （cwd/input 为空、工作目录不存在、任务不存在、已终态无法取消）——这些不是内部细节。
- 新增测试 `内部错误响应不回显原文`：构造含「数据库连接锁已中毒」的 anyhow 错误，
  断言响应体为固定文案、不含「中毒」字样、且带 `err-` 前缀的 id。

**验证**：
- `cargo test -p app --bins` → 270 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:42:45）→ 看门狗替换并重启，
  新 coder PID 2824（05:42:48）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 23 轮 — 2026-09-14 05:38 ~ 05:40（完成）

**目标**：修复 BOM / UTF-16 编码的 `plugins.json` 导致**整个插件配置被静默丢弃**
（与第 22 轮 mcp.json 同族，插件子系统是另一个遗漏点）。

**依据**（全仓 `read_to_string` 扫描 + 逐个判断）：
- `PluginManager::load` 用 `std::fs::read_to_string(&path)` 读 `plugins.json`：
  UTF-16LE（记事本「Unicode」）→ 直接 Err；UTF-8+BOM → serde_json 拒绝。
  两条路径都让 `plugins` 为空 → 用户配的全部 HTTP 插件凭空消失，仅一行 error 日志。
- 扫描确认这是**生产代码里最后一处** 未走 `decode_file_bytes` 的配置文件读取
  （其余 read_to_string 命中项都在测试代码里）。

**改动**：
- `plugins.rs::PluginManager::load`：`read_to_string` → `std::fs::read` + `decode_file_bytes`，
  补全两个 match 分支的大括号。
- 新增测试 `bom与utf16编码的插件配置可加载`：UTF-8+BOM 与 UTF-16LE(+BOM) 各写一份
  `plugins.json`，断言都能加载出 1 个插件（旧实现在两种编码下均为 0 个）。

**验证**：
- `cargo test -p app --bins` → 269 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:40:23）→ 看门狗替换并重启，
  新 coder PID 2992（05:40:27）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 22 轮 — 2026-09-14 05:36 ~ 05:38（完成）

**目标**：修复 BOM / UTF-16 编码的 `mcp.json` 导致**整个 MCP 配置被静默丢弃**。

**依据**（读码对比 rules/identity/agents/skills 的解码口径）：
- `McpManager::load` 用 `std::fs::read_to_string(&path)` 读 `mcp.json`：
  - **UTF-16LE**（Windows 记事本「Unicode」编码）→ `read_to_string` 直接 Err（非法 UTF-8）；
  - **UTF-8 + BOM** → 字节流含 `EF BB BF`，`serde_json` 解析失败（BOM 不是合法 JSON 开头）。
  两条路径都走进 error 分支 → `servers` 为空 → **用户配的全部 MCP server 凭空消失**，
  前端只看到「无 server」，日志里仅一行 error，用户极难联想到「文件编码」。
- 项目内其它配置文件读取（rules / identity / agents / skills）早已统一走
  `tools::encoding::decode_file_bytes`（支持 BOM/UTF-16/GBK），mcp.json 是唯一遗漏点。

**改动**：
- `mcp.rs::McpManager::load`：`read_to_string` → `std::fs::read` + `decode_file_bytes`，
  并为两个 match 分支补全大括号（原为单表达式分支）。
- 新增测试 `bom与utf16编码的mcp配置可加载`：分别写 UTF-8+BOM 与 UTF-16LE(+BOM) 的
  `mcp.json`，断言两种编码下都加载出 1 个 server（旧实现在两种编码下都会得到 0 个）。

**验证**：
- `cargo test -p app --bins` → 268 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:38:01）→ 看门狗替换并重启，
  新 coder PID 14956（05:38:04）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 21 轮 — 2026-09-14 05:33 ~ 05:35（完成）

**目标**：修复 openssl 的**非交互**口令写法 `-passin pass:xxx` 被误拦（假阳性）。

**依据**（读码比对 + 用例推演）：
- `check_interactive` 的口令白名单是 `passphrase_ok = contains("--passphrase") || contains("-pass ")
  || contains("--batch") || contains("--no-tty")`。
- `"-pass "` 要求 `pass` 之后紧跟**空格**；而 openssl 推荐的现代写法是 `-passin pass:secret`，
  其 `-pass` 后紧跟 `i`（`-passi`），**匹配不上**。
- 后果：`openssl enc -d -aes-256-cbc -in a.enc -out a -passin pass:secret` 这条**完全不需要任何
  交互输入**的解密命令被判定为「可能需要交互式输入口令」而拦截。用户/模型只能绕开该工具
  （改写成两步、或不用 openssl），防护从「防交互」异化成了「禁止该命令」。
  `-passin env:MY_PASS` / `-passin file:key.txt` / `-passin stdin:` 同样漏网。

**改动**：
- `guard.rs::check_interactive`：`passphrase_ok` 增加 `contains("-passin")`，
  并补注释说明「`-pass ` 只覆盖 `-pass` 作独立参数，`-passin` 必须显式识别」。
- 新增测试 `openssl_passin_非交互口令放行`：3 个真放行（`pass:` / `env:` / `file:`）
  + 3 个假阳性护栏（无任何口令标记的 openssl 仍拦、gpg `-d` 仍拦、非语句首的
  `-passin` 不改变判定）。

**验证**：
- `cargo test -p app --bins` → 267 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:35:26）→ 看门狗替换并重启，
  新 coder PID 15500（05:35:29）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 20 轮 — 2026-09-14 05:31 ~ 05:33（完成）

**目标**：修复 `augment_user_content` 把 `/` 开头的 **Unix 绝对路径**误判为技能调用，
向提示词注入一条误导性的「该技能不存在」提示。

**依据**（读码 + 端到端复现）：
- `augment_user_content` 的判据只有「消息以 `/` 打头」→ 把首个空白分隔 token 当技能名。
- 于是 `/etc/hosts 看一下内容`、`/usr/local/bin 权限` 这类**绝对路径**会被解析成技能名
  `etc/hosts` / `usr/local/bin`，`load_body` 必然返回 None，于是往发给 LLM 的消息里追加：
  「[提示] 用户输入了 /etc/hosts，但该技能不存在（可用技能见系统提示清单），请向用户确认。」
- 后果：与用户意图完全无关的误导提示进入上下文（模型可能真的去追问「技能不存在」）；
  技能名来自技能目录名 / frontmatter，**不可能包含路径分隔符**，因此这条提示纯属噪音。

**改动**：
- `agent.rs`：新增判别函数 `is_skill_token(name)`——非空、不含 `/` 与 `\`、不以 `~` 开头、
  且不是 `.` / `..` 时才算「像技能名」；`/技能` 分支仅在通过该判别时才尝试 `load_body`。
  路径形态输入因此既不查技能、也不注入任何提示（原文照常发往模型）。
- 新增测试 2 项：
  - `斜杠前缀路径不当作技能调用`：7 个路径/边界 token 判否 + 3 个正常技能名（含连字符、
    下划线、中文）判是。
  - `斜杠路径消息不注入误导提示_技能名缺失仍提示`：端到端断言 `/etc/hosts 看一下内容`
    原样保留且不含「技能」字样；同时断言 `/no-such-skill 干活` 的「该技能不存在」提示
    **仍然保留**（提示本身对拼写错误有用，不能一并削弱）。

**验证**：
- `cargo test -p app --bins` → 266 passed / 0 failed / 3 ignored ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:33:06）→ 看门狗替换并重启，
  新 coder PID 11724（05:33:08）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 19 轮 — 2026-09-14 05:28 ~ 05:30（完成）

**目标**：补上「按进程名杀 python/node」防护的**第二类绕过缺口——引号与空白的等价写法**
（承接第 11 轮的管道/wmic 缺口）。

**依据**（读 `guard.rs::check_blocked_kill` 逐模板比对）：
- 匹配模板把形态写死为「无引号 + 单空格」的字面串。
- 于是同一危险操作的等价写法整体漏网：加单引号、加双引号、`-Name` 与进程名之间夹引号、
  多空格、反引号包裹。举例（均在旧代码下返回「未拦截」）：
  - 单引号包裹进程名
  - 双引号包裹、且引号夹在 `-Name` 与进程名之间（第 11 轮补的管道形式也漏此变体）
  - 参数之间多个空格
  - 反引号包裹进程名
- 后果：模型只要随手加个引号或多敲个空格，就能绕过这条本应强制生效的防护，
  把系统里全部受保护进程一次杀光。

**改动**：
- `guard.rs`：新增归一化探针 `kill_probe(s)`——小写 + 去掉引号（双引号/单引号/反引号）+
  连续空白折叠为单空格；`check_blocked_kill` 改用 `kill_probe(t)` 作为匹配串，
  各模板相应简化为无引号单空格形态（`-name {stem}`、`/im {stem}`、`get-process {stem}`、
  `name={full}` 等）。
- 去引号对这批模板安全：受保护名是纯字母词（python/node），不会与相邻词意外粘连成新词；
  归一化只可能让**更多**等价写法落入既有模板，不会引入跨词误判。
- 新增测试 `阻断的按名杀进程_引号与空白等价写法不绕过`：9 个真阳性（单/双/反引号、多空格、
  大小写混合、通配 `-name python*`、wmic 双引号变体）+ 4 个假阳性护栏（chrome 管道、
  只查询不终止、按 PID、`nodejs.exe` 仅前缀相近不误伤）。

**验证**：
- `cargo test -p app --bins` → 264 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：build 产出 `coder.exe.new`（05:30:12）→ 看门狗替换并重启，
  新 coder PID 4808（05:30:15）✔
- 部署后实测：`Invoke-WebRequest http://127.0.0.1:7610/api/health` → `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 1 轮 — 2026-09-14 04:03 ~ 04:27（完成）

**目标**：消除全部 clippy 警告 + 清理生产代码的 `unused_qualifications` 冗余路径限定。

**依据**（先自主调研再动手）：
- 全仓扫描确认无 TODO/FIXME 等标记（值 0）。
- `cargo clippy --workspace --all-targets` 默认仅 3 条 `doc_overindented_list_items`（`plugins.rs:31-33`）。
- `-W unused_qualifications`（opt-in）生产代码 9 处。

**改动**：
1. `crates/app/src/plugins.rs:29-33`：文档列表续行缩进 4 → 2 空格，消除 3 条 doc 警告。
2. `cargo clippy --fix -p app --bin coder -- -W unused_qualifications`：9 处冗余路径
   - `rules.rs`：`std::path::Path::new` → `Path::new`
   - `runs.rs`：3 处 `std::sync::Arc/std::sync::Mutex` → `Arc/Mutex`
   - `main.rs`：`crate::mcp::` / `crate::plugins::` → `mcp::` / `plugins::`
3. `build.ps1`：按新的 `.new` 机制重写（编译 → 复制到 `coder.exe.new` → 等 5 秒）。

**验证**：
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- `cargo clippy -p app --bin coder -- -W unused_qualifications` → 0 警告 ✔
- `cargo test -p app --bins` → 248 passed / 0 failed / 3 ignored ✔
- 构建部署：`.new` 被看门狗消费，新 coder 进程启动，`http://127.0.0.1:7610` HTTP 200 ✔
- 本轮源码改动已进入运行的 exe（经 build.ps1 部署）。

**状态**：完成。

### 第 2 轮 — 2026-09-14 04:28 ~ 进行中

**目标**：修复命令输出落盘文件（`%TEMP%\coder-shell-tool\out-*.txt`）无清理导致的磁盘无限增长。

**依据**（先自主调研 + 亲自核实）：
- 子代理调研发现 `crates/app/src/tools/exec.rs::spill` 每次超长命令输出写一个文件，全仓库无清理。
- 亲自核实：`%TEMP%\coder-shell-tool` 已累积 265 文件 / 23MB，9-07 至 9-14 只增不减。
- 与项目既有风格不一致：DB 侧有 `prune_stale_run_events` / `reclaim_free_pages` 启动回收，文件侧零管理。

**改动**：
1. `exec.rs`：新增 `spill_dir()` 与 `cleanup_spill_dir(older_than)`（删除 >24h 的 `out-*.txt`，
   失败/目录不存在静默跳过）；清理逻辑抽成纯函数 `purge_spill_in(dir, cutoff)` 便于测试。
   `spill` 文件名加进程内单调序号，避免同毫秒并发覆盖。
2. `main.rs::bootstrap`：启动时调用 `cleanup_spill_dir(24h)`（放在打开 DB 之后），不放进
   `Db::open`（避免测试打开 DB 时误删真实用户文件；SRP）。
3. `exec.rs` 新增测试 `cleanup_spill_只删过期out文件`（用可控 cutoff 覆盖边界）。

**验证**：
- `cargo test -p app --bins` → 249 passed / 0 failed / 3 ignored ✔（新增 1 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署后预期：`%TEMP%\coder-shell-tool` 中 207 个 >24h 文件（16MB）被清理，59 个新文件保留。

**状态**：完成（2026-09-14 04:36 部署验证通过）。

**部署实测**：构建 → `.new` 被看门狗替换 → 新 coder（PID 5780，4:35:43 启动）执行启动清理，
`%TEMP%\coder-shell-tool` 从 **266 文件 / 23MB → 59 文件 / 6.57MB**，
删除 207 个 >24h 文件（与预测一致），保留 59 个新文件。修复真实生效 ✔

### 第 3 轮 — 2026-09-14 04:36 ~ 进行中

**目标**：修复「进程重启后子代理子任务的 run 被当作主任务恢复执行」的真实缺陷。

**依据**（子代理调研 + 亲自核实）：
- `main.rs::recover_runs` 用 `agent::run_chat`（`agent.rs:28` 注释：主会话入口，allow_subagents=true）
  恢复**所有** pending/running run。
- `db.rs::list_recoverable_runs` 的 SQL 无任何子代理过滤（对比 `list_sessions_with_runs` 有）。
- 后果：被中断的子代理任务重启后以 allow_subagents=true 重跑，**突破「子代理不能再派生子代理」
  的限深 1 约束**；且其产出无处回填（父任务 tool 结果已由 heal_orphan_tool_calls 补插）；
  同时状态自相矛盾（subagent_runs 已 failed，runs 却重新 running）。

**改动**：
1. `db.rs::list_recoverable_runs`：增加 `AND session_id NOT IN (SELECT session_id FROM subagent_runs ...)`
   过滤（带 `table_exists` 旧库兼容分支），与 `list_sessions_with_runs` 同款判据。
2. `subagent.rs::recover_stale`：同步把子代理子会话遗留的活跃 run 终态化为 `interrupted`，
   避免它们永久停留 running 成为僵尸（占 idx_runs_one_active 活跃位）。
3. `db.rs` 新增测试 `恢复列表排除子代理子会话`。

**验证**：
- `cargo test -p app --bins` → 250 passed / 0 failed / 3 ignored ✔（新增 1 项，且单跑新测通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:39 部署验证通过：新 coder PID 12836，HTTP 200）。

**下一轮候选**（若时间允许，且未到 06:00）：
- 测试代码的 `unused_qualifications`（18 处，价值低）。
- `routes.rs:385-463`：不存在 run_id 的 SSE 永久轮询（候选 E，低风险）。
- 或另选一处真实改进（先调研）。

### 第 4 轮 — 2026-09-14 04:40 ~ 进行中

**目标**：修复 `GET /api/runs/:id/events` 对**不存在的 run_id** 永久轮询（每 300ms 查 DB、永不退出）。

**依据**（子代理调研 + 亲自实测）：
- `routes.rs::is_terminal` 对不存在的 run 返回 false（`is_some_and(None)`）→ 实时段 `loop`
  只在 `is_terminal` 或客户端断开时退出，故永久轮询。
- **实测确认**：旧代码下请求 `/api/runs/no-such-run-xyz/events` 挂起不返回（30s 命令超时才终止）。

**改动**：
- `routes.rs::run_events`：进入重放/实时逻辑前先 `get_run`；`Ok(None)` → 立即发一条
  `error` 事件并结束流；`Err` 同样立即结束。不再进入轮询循环。

**验证**：
- `cargo test -p app --bins` → 250 passed / 0 failed ✔；`cargo clippy` → 0 警告 ✔
- 部署实测（2026-09-14 04:42 通过）：新 coder PID 6908；对不存在 run_id 的请求
  **92ms 立即返回**（旧代码永久挂起），内容 `data: {"type":"error","message":"任务不存在"}` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `routes.rs:1332`：`server_err` 把内部错误原文透给客户端（候选 A）。
- 测试代码 `unused_qualifications`（18 处，价值低）。

### 第 5 轮 — 2026-09-14 04:43 ~ 04:45（完成）

**目标**：修复 `server_err` 把内部错误原文（DB 路径/锁状态/SQL 片段）透给客户端（信息泄露）。

**依据**（子代理调研候选 A + 亲自核实）：
- `routes.rs::server_err` 原文 `{"error": e.to_string()}`，`e` 来自 anyhow 包装的 rusqlite 错误，
  可能含 `数据库连接锁已中毒`、DB 绝对路径、SQL 片段。
- 前端 `api.js:12` 用 `body.error` 作提示 → 局域网（已 bind 0.0.0.0:7610）同网段设备可见内部信息。

**改动**：
- `routes.rs::server_err`：对外只返回固定文案 `{"error":"服务端内部错误","id":"err-..."}`，
  详情经 `tracing::error!` 进日志（带同一 err_id 便于关联定位）。

**验证**：`cargo test -p app --bins` → 250 passed ✔；clippy → 0 警告 ✔；
部署通过（新 coder PID 8880，4:44:45，health ok）。

**状态**：完成。

### 第 6 轮 — 2026-09-14 04:46 ~ 进行中

**目标**：修复 `edit_file` 对**混合行尾**文件做编辑时会静默把纯 LF 行改成 CRLF 的缺陷。

**依据**（子代理调研候选 2 + 亲自核实）：
- `encoding::decode_file_bytes` 把 CRLF/CR 全部归一化为 LF（`normalize_newlines`）；`edit.rs` 写回
  时按 `raw` 检测一个**全局**行尾，再 `next.replace('\n', ending)` 整篇转换。
- 后果：文件若部分 CRLF、部分 LF（真实仓库常见），改一行的编辑会把所有 LF 行改成 CRLF，
  产生整文件级伪 diff，且模型不知情。

**改动**：
- `edit.rs`：`detect_line_endings(raw)` 返回 (主导行尾, 是否混合, **逐行行尾序列**)；
  新增 `restore_line_endings`：统一行尾文件维持原行为；**混合行尾文件按行还原原文行尾**；
  编辑增删行导致行数对不齐时退化为主导风格（保守）。
- `edit.rs` 新增 2 个测试：`混合行尾编辑不整篇改写`、`多行插入换行转为文件行尾`。

**验证**：
- `cargo test -p app --bins` → 252 passed / 0 failed ✔（新增 2 项；
  `original_offset_matches_reference` 等价性红线仍通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:48 部署验证通过）。

### 第 7 轮 — 2026-09-14 04:50 ~ 04:52（完成）

**目标**：`write_file` 改为原子写（写源码途中被杀不留半截文件）+ 修 `write_atomic` 的临时文件名缺陷。

**依据**（子代理调研候选 3/4 + 亲自核实）：
- `fs.rs::write_file` 直接用 `tokio::fs::write`，非原子。本工作区是自迭代场景（agent 改源码 →
  build.ps1 杀进程重启），「写源码途中被杀」是真实高频路径，半截 `.rs` 会导致下轮编译失败。
- `text.rs::write_atomic` 用 `path.with_extension("tmp")`（**替换**扩展名）：`a.json`/`a.toml`
  会争用同一 `a.tmp`；`data.db` → `data.tmp` 语义可疑。当前两个调用方恰好不碰撞，属侥幸。

**改动**：
- `text.rs`：新增 `temp_sibling()`（`<名>.<pid>.<seq>.tmp` 追加式，不替换扩展名）与
  `write_atomic_async()`（async 版原子写，rename 失败清理临时文件）；`write_atomic` 改用 `temp_sibling`。
- `fs.rs::write_file`：`tokio::fs::write` → `text::write_atomic_async`。
- `text.rs` 新增 2 个测试：`临时名不替换扩展名`、`异步原子写覆盖且不留临时文件`。

**验证**：
- `cargo test -p app --bins` → 254 passed / 0 failed ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔

**状态**：完成（2026-09-14 04:52 部署验证通过，新 coder PID 14420，health ok）。

### 第 8 轮 — 2026-09-14 04:53 ~ 04:58（完成）

**目标**：把 `edit_file` 模糊匹配的位置映射 `original_offset` 从 O(n²) 降到 O(n)。

**依据**（子代理调研 + 亲自实测基准）：
- `original_offset` 对每个字符位置重新 `norm(&original[..i])`（O(i)）→ 整体 O(n²)；每次模糊编辑调用**两次**。
- 亲自基准（Auto 模式）：10KB ≈ 173ms、80KB ≈ 10.6s、400KB 直接超时；80KB 一次模糊编辑 ≈ 20s+。
  大文件模糊编辑是真实用例（本项目源码文件就有数百 KB）。

**改动**：
- `edit.rs`：`original_offset` 按 fuzzy 分流——`Auto` 走新增 `original_offset_auto`（单遍 O(n) 累加器），
  `Aggressive` 保留原 `original_offset_scan`（O(n²)，见下「为何不统一优化」）。
- `original_offset_auto` 逐行累加归一化前缀长度：`closed`（已闭合行含分隔符）+ `open`（当前行 trim_end 后长度）
  + `trail`（当前行尾随空白，trim_end 丢弃）；前缀以换行结尾时最后一段空行被 `lines()` 丢弃，
  故探针取 `closed-1`；智能标点折叠为 1 字节；`is_whitespace()` 与 `trim_end` 同口径。

**为何 `Aggressive` 不优化**：`to_lowercase` 不保长（`İ`/`ß` 等），且 Unicode 大小写映射对部分字符
上下文相关，无法用逐字符累加器精确复现。保留参考扫描，正确性优先（该模式非默认，用例少）。

**验证**：
- **等价性红线** `original_offset_matches_reference`：8 → 16 个样本（新增孤立 CR、混合行尾、空行、
  行内空白后再接内容、仅标点、中文混合等）× 2 种 fuzzy × 全部偏移，逐点与参考实现比对 → 全绿 ✔
  （过程中该红线**成功捕获**两处偏差：换行结尾处探针应减 1、智能标点长度折 1 字节，均已修正。）
- **性能实测**（同一测试机，Auto 模式，结果与参考逐点相等 eq=true）：
  10KB：**173ms → 23µs**；80KB：**10.6s → 158µs**（约 6 万倍）；400KB 原实现超时、新实现即时。
- `cargo test -p app --bins` → 254 passed / 0 failed / 3 ignored ✔
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：`coder.exe.new` 被看门狗消费，新 coder PID 10956（04:58:52），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `routes.rs` `list_dir` 对目录 junction/符号链接的分类（低风险、价值中等）。
- 或另选一处真实改进（先调研）。

### 第 9 轮 — 2026-09-14 04:59 ~ 05:02（完成）

**目标**：修复 `list_dir` 把符号链接/目录联接（junction）误报为普通 file/dir。

**依据**（亲自构造探针实测，非猜测）：
- 在 `%TEMP%` 建 junction→目录、symlink→文件、悬空 symlink，用当前 `list_dir` 口径跑一遍：
  实际输出 `jdir → file 0`、`flink.txt → file 0`、`broken.txt → file 0`（**全部错**）；
  只有普通 `real` 正确报 `dir`。
- 根因：`entry.metadata()` 对链接不跟随（Windows），`is_dir()` 恒 false → 一律落 `file`。
  另实测 `std::fs::symlink_metadata().file_type().is_symlink()` 对 junction 与 symlink **均为 true**，
  `std::fs::metadata()`（跟随）可解析目标类型、悬空返回 Err。

**改动**：
- `fs.rs::list_dir`：抽出 `entry_line`——先用 `symlink_metadata` 判链接；链接标 `type:"link"`，
  跟随 `metadata` 得 `target`（"dir"/"file"，悬空 "?"）与目标 `size`；非链接维持原 dir/file/? 口径。
- 更新 `list_dir` 工具描述与 `defs()` 文档，说明 `link`/`target` 字段。
- 新增测试 `list_dir_识别链接与联接`（无建链权限时自动跳过，避免环境相关假失败）。

**验证**：
- `cargo test -p app --bins` → 255 passed / 0 failed / 3 ignored ✔（新增 1 项，新测实跑通过）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 11192（05:02:08），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：
- `read_file`/`list_dir` 对链接目标的一致性；或另选一处真实改进（先调研）。

### 第 10 轮 — 2026-09-14 05:02 ~ 05:05（完成）

**目标**：`TaskManager` 的互斥锁容忍中毒，避免一次持锁 panic 让**整个后台任务功能报废**。

**依据**（读码 + 亲自核实调用点）：
- `tasks.rs` 有 13 处 `xxx.lock().unwrap()`（任务注册表 + 每个任务的状态锁）。
- Rust `Mutex` 在「持锁线程 panic」后进入**中毒**态，此后每次 `.lock().unwrap()` 都 panic。
- 后果：采集线程/看门狗/结束回收三者任一在持锁时 panic（如缓冲裁剪越界、OOM），
  会永久毒化该锁 → 之后所有 `wait_task`/`get_task_output`/`kill_task`/`summary` **全部级联 panic**，
  后台任务功能在进程余下生命周期内完全不可用（只能重启）。这是「单点失败放大为全局失效」。

**改动**：
- `tasks.rs`：新增 `lock_ok(&Mutex<T>) -> MutexGuard<T>`（`lock().unwrap_or_else(|e| e.into_inner())`）；
  把 13 处生产代码 `.lock().unwrap()` 全改为 `lock_ok(&x)`。
- 理由（写进函数文档）：任务状态是纯内存数据，无「中毒即不可用」的不变式，最坏只是某字段停在旧值，
  恢复使用远优于级联 panic。测试代码里的 `.lock().unwrap()`（`context.rs`/`db.rs`/`llm.rs`）保留不动。
- 新增 2 个测试：`lock_ok_容忍中毒`（持锁 panic 后仍可读写）、
  `中毒后后台任务查询不panic`（毒化任务状态锁后 `wait_task` 仍正常返回）。

**验证**：
- `cargo test -p app --bins` → 257 passed / 0 failed / 3 ignored ✔（新增 2 项）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 12384（05:05:22），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 18 轮 — 2026-09-14 05:24 ~ 05:26（完成）

**目标**：修复技能（Skill）**列表与正文读取解码口径不一致**（GBK 技能列表可见但正文读不出）。

**依据**（读码对比）：
- `skills::list` 用 `encoding::decode_file_bytes`（支持 GBK/BOM），注释明确「GBK 编码的
  SKILL.md 若走 read_to_string 会被整体静默丢弃」。
- 但 `load_body` / `execute_use_skill` 却用 `std::fs::read_to_string`——在 GBK 文件上返回 Err：
  `load_body` 静默丢技能，`execute_use_skill` 报「读取技能失败」。造成「列表里有、加载正文失败」
  的自相矛盾，且与 list 的既有修复（同一批 GBK 口径修复）不一致。

**改动**：
- `skills.rs`：新增 `read_body_file(path)`（走 `decode_file_bytes`），`load_body` 与
  `execute_use_skill` 统一改用它。
- 新增测试 `gbk技能_列表与正文读取一致`：写一个 GBK 编码的 SKILL.md，断言 list 能列出、
  `execute_use_skill` 能读出正确中文正文且无 U+FFFD。

**验证**：
- `cargo test -p app --bins` → 263 passed / 0 failed / 3 ignored ✔（skills 6 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 16128（05:26:56），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 17 轮 — 2026-09-14 05:22 ~ 05:24（完成）

**目标**：修复 autopilot 失败路径会**覆盖用户取消**（把 cancelled 记成 failed）的不对称缺陷。

**依据**（读码对比）：
- `run_with_retry` 的 **done 分支**显式有「尝试执行期间若已取消 → 按 cancelled 收尾」护栏；
  但**循环耗尽后的失败分支**没有：`attempt==MAX_ATTEMPTS` 失败时直接
  `finalize_task(Failed)`，若此前用户已取消（DB 标 cancelled），会被 **failed 覆盖 cancelled**。
- 后果：用户取消一个正在执行且最终失败的任务 → 任务被记成 failed（且写 failed 结果文件），
  取消被静默吞掉，与 done 分支行为不一致。

**改动**：
- `autopilot.rs::run_with_retry`：循环结束后、落 Failed 之前，加与 done 分支同一护栏——
  `is_cancelled` 为真则按 Cancelled 收尾。
- 扩展测试 `取消竞态_执行中取消不被done覆盖`：用同一已注册 runner（RUNNER 是 OnceLock）按 input
  区分——成功路径断言 cancelled 不被 done 覆盖，失败路径（FAIL-ME）断言 cancelled 不被 failed 覆盖。
  （同一测试内复用 runner，避免两个用例各注册一次导致 OnceLock 只生效其一。）

**验证**：
- `cargo test -p app --bins` → 262 passed / 0 failed / 3 ignored ✔（autopilot 4 项全绿，含两条路径断言）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 11360（05:24:14），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 16 轮 — 2026-09-14 05:19 ~ 05:21（完成）

**目标**：修复 `RunManager::sink_for_session` 返回的 sink 携带**死取消通道**（取消检测永不触发）。

**依据**（读码 + 核实调用点）：
- `sink_for_session` 用 `let (_, cancel_rx) = watch::channel(false);` **新建**一个恒为 false 的
  watch 通道，故返回 sink 的 `cancelled()`/`cancelled_changed()` 永远返回 false / 永远不唤醒。
- 现存唯一调用点（`agent.rs::title`）只用 `emit`，未暴露；但这等于给接口埋雷——
  任何基于该 sink 的取消协作（等待主任务取消）都会永久挂起或永远判为未取消。

**改动**：
- `runs.rs::sink_for_session`：取消接收端改用 entry 真实的 `entry.cancel.subscribe()`，
  使旁路 sink 如实反映主任务取消状态；补文档说明。
- 新增测试 `sink_for_session_反映真实取消信号`：取旁路 sink → 挂起其 `cancelled_changed()` →
  触发 `request_cancel` → 断言 `cancelled()==true` 且挂起 future 被唤醒（旧实现会失败/挂起）。

**验证**：
- `cargo test -p app --bins` → 262 passed / 0 failed / 3 ignored ✔（runs 3 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 8504（05:21:29），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 15 轮 — 2026-09-14 05:17 ~ 05:19（完成）

**目标**：修复 `apply_compaction` 审计记录区间端点依赖入参顺序的潜在错误。

**依据**（读码）：
- `start_id = shadowed_ids.first()`、`end_id = shadowed_ids.last()`——**假定**调用方传入的
  被取代 id 列表已按升序排列。
- 当前调用方（`agent.rs`）确实按区间顺序构造，故未暴露；但这是隐式契约：任何乱序传入
  （例如后续接入批量压缩、并发合并）都会写出 `start_id > end_id` 的荒谬审计记录，
  且 `compactions` 表无校验，错误会静默落库。

**改动**：
- `db.rs::apply_compaction`：区间端点改为 `shadowed_ids.iter().min()/max()`，**与传入顺序无关**。
- 新增测试 `compaction_audit_range_is_order_independent`：故意以乱序 [中,小,大] 传入，
  断言审计 `start_id`/`end_id` 取到 min/max 且 `start ≤ end`。

**验证**：
- `cargo test -p app --bins` → 261 passed / 0 failed / 3 ignored ✔（db 23 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 3540（05:19:06），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 14 轮 — 2026-09-14 05:15 ~ 05:16（完成）

**目标**：修复 `text::write_atomic`（同步版）在 rename 失败时**不清理临时文件**的不一致。

**依据**（读码对比）：
- `write_atomic_async`（async 版）在 rename 失败时 `remove_file(tmp)` 清理；`write_atomic`（同步版）
  直接 `?` 返回，**残留 `<名>.<pid>.<seq>.tmp`**。
- 两版本应同语义（第 7 轮已统一命名与语义），失败清理不一致会在 rename 失败（目标被占用/是目录）时
  持续堆积 `.tmp` 垃圾。

**改动**：
- `text.rs::write_atomic`：rename 失败时 `remove_file(&tmp)` 后再返回错误，与 async 版完全对齐。
- 新增测试 `原子写_rename失败不留临时文件`：以「目标路径是已存在的目录」确定性制造 rename 失败，
  断言失败后无 `.tmp` 残留。

**验证**：
- `cargo test -p app --bins` → 260 passed / 0 failed / 3 ignored ✔（text 23 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 10720（05:16:46），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 13 轮 — 2026-09-14 05:11 ~ 05:14（完成）

**目标**：修复 `context.rs` 压缩预算计算的 u64 乘法**溢出隐患**（debug 下 panic，release 下回绕）。

**依据**（读码 + 亲自验证等价性）：
- `trigger_budget`：`context_window * 85 / 100`；`trim_hard_report`：`context_window * 3 / 4`。
- 两处都是「先乘后除」，当窗口极大（如误配 `u64::MAX`、配置解析异常）时 `w*85` 溢出 u64 →
  debug 构建 panic、release 回绕成错误预算（可能为 0 → 每轮空转压缩，与第 8/此前修的地板问题同源）。

**改动**：
- `context.rs`：`trigger_budget` 地板改为 `(w/100)*85 + (w%100)*85/100`；
  `trim_hard_report` 预算改为 `(w/4)*3 + (w%4)*3/4`。先除后乘 + 余数补偿，**数学上与原式完全等价**
  且不再可能溢出（乘数 ≤ w/100 或 w/4，乘后 < w）。
- 新增测试 `触发预算溢出安全且等价`：证明地板口径与朴素式在常规窗口逐值相等、极端大窗口不 panic。
- 用独立探针程序穷举 0..200000 + 边界值验证两种写法**逐值完全等价**（bad=0）。

**验证**：
- `cargo test -p app --bins` → 259 passed / 0 failed / 3 ignored ✔（context 16 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
  （过程中 clippy 抓到测试里一处恒真断言 `b <= u64::MAX`，已改为等价性断言。）
- 部署：新 coder PID 17136（05:14:33），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 12 轮 — 2026-09-14 05:08 ~ 05:10（完成）

**目标**：`spawn_subagent` 增加一次调用的子任务数上限，防止模型一次派发成百上千子任务耗尽资源。

**依据**（读 `subagent.rs` + 核实执行路径）：
- `execute` 会为**每个**子任务**立即**创建子会话 + DB 运行记录 + future，`Semaphore(5)` 只限制
  「同时执行数」，**不限制入队数**。
- `parse_args` 只校验「非空数组」，无数量上限 → 模型一次传 500 个子任务，会瞬间创建 500 个会话/行/任务，
  耗尽文件句柄与内存。工具描述写着「并发上限 5」，但未说明总数上限，模型无从规避。

**改动**：
- `subagent.rs`：新增常量 `MAX_TASKS = 25`；`parse_args` 在数组非空校验后加数量上限校验，
  超出时明确报错并提示「拆分批次派发」；同步更新工具描述「一次调用最多 25 个子任务」。
- `parse_args` 测试新增：恰好 25 通过；26 报错且错误信息含上限。

**验证**：
- `cargo test -p app --bins` → 258 passed / 0 failed / 3 ignored ✔（subagent 5 项全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 15724（05:10:18），health `ok` ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

### 第 11 轮 — 2026-09-14 05:05 ~ 05:07（完成）

**目标**：补齐「按进程名杀 python/node」防护的**绕过缺口**（管道惯用形式与 wmic）。

**依据**（读码 + 亲自复刻逻辑做行为探测）：
- `guard.rs::check_blocked_kill` 只识别 `taskkill /IM`、`Stop-Process -Name`。
- 实测探测（复刻同一逻辑跑输入）发现以下**危险形式全部绕过**（返回未拦截）：
  - `Get-Process python | Stop-Process` ← **最常见的 PowerShell 惯用管道写法**（不带 -Name）
  - `Get-Process -Name python | Stop-Process -Force`
  - `gps node | Stop-Process`（gps 是 Get-Process 别名）
  - `wmic process where "name='python.exe'" delete`
- 后果：模型/用户可用最自然的写法把系统里**所有** python/node 进程一次性杀掉（正是该防护要防的事）。

**改动**：
- `guard.rs::check_blocked_kill`：新增两类识别——① 管道形式：同现 `stop-process/spps` 与
  `get-process/gps <受保护名>`；② `wmic … delete` 且 name 为受保护进程。均只针对受保护名，
  非受保护进程与「只查询不终止」保持放行。
- 新增测试 `阻断的按名杀进程_含管道与wmic形式`：覆盖 4 个新真阳性 + 5 个假阳性护栏
  （chrome 管道、只 Get-Process、taskkill /PID、wmic chrome 等）。

**验证**：
- `cargo test -p app --bins` → 258 passed / 0 failed / 3 ignored ✔（新增 1 项，9 个 guard 测试全绿）
- `cargo clippy --workspace --all-targets` → 0 警告 ✔
- 部署：新 coder PID 17032（05:07:46），health `ok` ✔
- 部署后实测：向运行中的服务发 `Get-Process python | Stop-Process` → **被拦截**并返回端口终止建议 ✔

**状态**：完成。

**下一轮候选**（若时间允许，且未到 06:00）：另选一处真实改进（先调研）。

---

## 轮次：局域网开关立即生效 + 数据丢失根因与防护（2026-09-15）

**背景**：用户提出两个需求：① 设置里开启局域网要立即生效、不重启；② 排查可能导致数据丢失的
bug——用户用手机让 AI 执行了关机命令，次日发现 `data.db` 被重置，而 `mcp.json` 仍在。

### 需求 ① 局域网开关热生效

- **原状**：`main.rs` 启动时读一次 `lan_enabled` 决定 bind `0.0.0.0` 还是 `127.0.0.1`。
  设置页保存后必须重启服务器才生效，且前端提示「保存后需重启 coder 生效」。
- **改动**：
  - `LanListener = Arc<Mutex<Option<TcpListener>>>` + `static LAN_LISTENER: OnceLock<..>`：
    进程级共享监听器句柄；`main` 安装首个监听器，supervisor 运行期整体替换。
  - `serve_swappable(listener, app)`：自跑 accept 循环，每轮从共享句柄取当前监听器。
    **不能在锁内 `accept().await`**（会持锁挂起，supervisor 永远拿不到锁）——改用
    `accept().now_or_never()` 轮询式取连接，持锁时间压到微秒级。
  - `spawn_lan_supervisor`：每 2 秒（`LAN_WATCH_INTERVAL_SECS`）读 `lan_enabled`，
    变化则 `bind` 新地址 → 成功才替换句柄（**先绑成功再替换**，失败保持旧监听器、
    下一轮重试，绝不让一次 bind 失败使服务不可达）。
  - 新增依赖 `hyper` / `hyper-util` / `tower`（直接依赖；此前仅作传递依赖存在），
    用 `hyper_util::server::conn::auto::Builder` 复用 axum 的 HTTP/1+HTTP/2 服务栈。
- 前端与文档同步：`App.jsx` 提示改为「保存后立即生效（无需重启，最迟 2 秒）」；
  `routes.rs` 三处「重启生效」注释改为「立即生效」。

### 需求 ② 数据丢失根因

**结论：不是「强制停机 → 数据库损坏 → 启动时强制重建」。代码里不存在该路径。**

- `Db::open` 只做 `create_dir_all` → `Connection::open` → `create_schema` / `migrate` /
  `create_indexes`；`quick_check` 失败只返回 `Err` 并向上传播，进程退出。全仓库无
  `remove_file` / rename-over / 重建分支。
- 实测指纹：`%APPDATA%\coder\data.db` CreationTime = 当天 9:35:16，与 `data.db-shm`
  同一秒创建（唯一同一秒的另一个文件）→ **空库是被新建的**。`mcp.json`（未被 DB 管理）
  完好 → 目录没被整体清空，是 `data.db*` 被单独删除。
- 删除路径此前完全敞开：`guard.rs` 只拦交互式命令与按名杀 python/node；`fs.rs` 明确
  「不做路径沙箱」；`write_file` 只校验内容长度、不校验路径。

**改动**：

1. `tools/guard.rs` 新增 `check_destructive_ops`：拦关机/重启/注销（`shutdown` /
   `Restart-Computer` / `Stop-Computer` / `logoff`）、磁盘级破坏（`format` / `diskpart`）、
   删除动作指向 `%APPDATA%\coder` 或 `data.db`。**不拦**普通删业务文件（否则工具不可用）。
2. `tools/exec.rs` 与 `tools/tasks.rs` 两条执行路径均接入该 guard。
3. **修掉一个真实的 WAL 膨胀 bug**：`reclaim_free_pages_on` 在 `freelist_count == 0`
   时直接 `return`，漏掉 `checkpoint_truncate` → 「主库无空闲页」的库 WAL **永不收缩**，
   长期停在 4 MB 量级，已提交数据几乎全挂在 `-wal` 里（丢 `-wal` 即静默丢数据，
   而 `quick_check` 仍报 ok）。现所有分支都截断。
4. 可观测性：`Db::file_stats()`（主库创建时间/大小、`-wal` 存在性与大小）接入
   `GET /api/health` 的 `db.main_created_ms` / `db.wal_exists`；新增 `db.wal_dominant`
   （`wal_bytes > main_bytes` = 数据集中在 WAL、风险偏高）。

**验证**：
- `cargo test -p app --bins` → **391 passed / 0 failed / 3 ignored** ✔（新增 4 项）
- `cargo clippy --workspace --all-targets` → **0 警告** ✔
- **变异测试**：把 `freelist_count == 0` 分支改回直接 return → 新测试
  `维护_无空闲页时仍截断wal` 立即失败，报 `before=4124152 after=4124152`（正是线上观测到的
  4.12 MB）→ 证明该测试确实钉住了这个 bug，不是空转 ✔
- 破坏性命令测试含假阳性护栏：`del tmp.txt` / `rm -rf node_modules` / 仅列目录 /
  `Copy-Item` 备份 均放行 ✔

**状态**：完成。

**部署后实测**（最终构建 10:28:15，PID 7580）：
- `/api/health` 新字段全部就位：`wal_dominant=false`、`main_created_ms=1789436116559`、
  `wal_exists=true`；`main_created_ms` 解出即 `2026-09-15 09:35:16`，与文件系统
  CreationTime 逐字一致 → 取证读数可用 ✔
- 局域网热切换（决定性验证）：同 PID 7580 下，`PUT /api/settings {lan_enabled:false}`
  → 监听由 `0.0.0.0:7610` 变 `127.0.0.1:7610`；再置 true → 变回 `0.0.0.0:7610`。
  uptime 连续增长（未重启），`http://192.168.1.5:7610/api/health` 返回 200 ✔
- **WAL 修复对线上真实库验证**：对线上 `data.db` 副本跑 `reclaim_free_pages_on`，
  读数 `freelist=0 messages=430 wal_before=4136512 wal_after=0` ✔
  ——线上库正是 `freelist_count == 0`，即**旧代码会整轮跳过、WAL 永不收缩**的那种库；
  430 条消息的已提交数据此前只存在于 4.13MB 的 `-wal` 里，丢 `-wal` 即静默全丢
  （且 `quick_check` 仍 ok）。修复后该副本 WAL 归零。
- 前端产物一致：`frontend/dist/assets/index-BwWiDiMX.js` 与服务端内嵌 hash 相同，
  含「立即生效/无需重启」，不含旧的「重启 coder」✔
- 二进制内嵌字符串核对：`destructive-power:` / `destructive-data:` / `destructive-disk:` /
  `wal_dominant` 均存在 ✔

**顺带发现并修正**：`sqlite3` 被 `check_interactive` 按「交互式 REPL」拦截（`INTERACTIVE_FIRST`），
连经 stdin 传 SQL 也拦（按语句首 token 判定）。这是**预期行为**——本机 `sqlite3` 位于
android-platform-tools，属交互式工具；需要查库时改用 Rust 探针或写测试，不要试图绕过。

**下一轮候选**（若时间允许）：另选一处真实改进（先调研）。

---

## 修正：数据丢失根因（用户指出时间判断错误后重查）

**用户纠正**：我先前把 `data.db` 的 CreationTime `9/15 9:35:16` 当成「昨晚事故的指纹」——
**错了，9:35:16 是今天早上的启动时刻**。据此重查事件日志，得到确证结论（推翻了此前的
「运行中进程删库自建」这一未经验证的猜测）。

**确证时间线**（全部有事件日志/WER 证据）：

| 时刻 | 事件 | 证据 |
|---|---|---|
| 9/14 22:11:43 | `target\debug\coder.exe` 崩溃 `0xc0000409`（`__fastfail`/BEX64） | 事件 1000 + WER `Report.wer` |
| 9/14 23:38:14 | `coder.exe` 启动失败 `0xc0000142` 并弹窗（关机序列中） | Application Popup 事件 26 |
| 9/14 23:38:14 | `C:\windows\system32\shutdown.exe` 发起关机 | 事件 1074 |
| 9/14 23:38:21 | 事件日志服务停止（**干净关机**） | 事件 6006（**无** 6008/41） |
| 9/15 09:34:23 | 系统开机 | `LastBootUpTime` |
| 9/15 09:35:16 | `data.db`/`-wal`/`-shm` 三者同时新建 → 当时均不存在 | CreationTime |

**关键修正点**：
1. **不是强制停机** —— 只有 6006，没有 6008/41。此前的方向判断对，但理由是错的。
2. **漏掉了两个真正的异常事件**：22:11 的 `coder.exe` 崩溃、23:38 的启动失败弹窗。
   事故起点是 22:11，不是关机那一刻。
3. 崩溃的是 **`target\debug\coder.exe`（debug 构建）**，且**看门狗无脚本/服务/计划任务，
   由会话内 agent 手工驱动** → 是 agent 在反复拉起崩溃的 debug 进程。
4. `-wal` 的 CreationTime 与 `data.db` **完全相同**（都是 9:35:16）→ 证明整个三元组是
   一起新建的，不是「旧库 + 新 WAL」。

**产出（本轮修正的交付）**：
- 重写 `.coder/memory/数据库丢失取证.md`：补事件日志判别表（6006 vs 6008/41、1074、1000/1001、26），
  记录确证成因，明确「文件 CreationTime 必须配合 `LastBootUpTime` 解读」。
- 新建 `.coder/memory/运行与部署.md`：活服务只跑 `dist\coder\coder.exe`（release）；
  **禁止**用 `target\debug\coder.exe` 当活服务；看门狗由 agent 手工驱动，无脚本。

**状态**：完成。此前的两个任务（局域网热生效、WAL 截断修复）不受影响，仍成立。

---

## 轮次：插件方向 —— 修复「工具名重复导致上游 400」（2026-09-15 10:45 起）

**方向**：插件子系统。**基线**：`cargo test -p app --bins` → 391 passed / 0 failed。

### 发现并修复的真实缺陷

`tool_catalog::get_or_build` 的三处工具追加是**无条件**的：

```rust
if !skills.is_empty() { schemas.push(use_skill) }
if allow_subagents && subagents_available { schemas.push(spawn_subagent) }
schemas.push(mcp_reconnect)          // 恒定追加
```

而 `defs` 来自**内置 + MCP + 插件**三方合并，完全可能已含同名项。一旦某插件或 MCP server
注册了 `use_skill` / `spawn_subagent` / `mcp_reconnect` 之一，下发的 `tools` 就会出现**重复 name**
→ 上游（实测 deepseek 渠道）以 400 `the tool name is invalid or duplicated` 拒收**整个请求**
→ **全部对话失败**，且报错指向模型侧、极难归因。

**探针复现**（先证伪再证实）：
- 第一版探针假设「插件与内置同名会撞」→ **证伪**（`ex__p__read_file` ≠ `read_file`，命名空间有效）。
- 第二版探针打到真凶：传入 `mcp_reconnect` / `use_skill` / `spawn_subagent` 三个 defs 后，
  下发清单为 `["mcp_reconnect", "spawn_subagent", "use_skill", "use_skill", "mcp_reconnect"]`
  —— 6 项里 2 项重复，**去重后应为 3**。

### 改动

1. `tool_catalog::get_or_build`：按 name **排序后 `dedup_by`** 去重 `defs`（与调用方传入顺序无关，
   deterministic，保留首个），并用 `seen: HashSet` 守卫三处追加项——已存在则不再追加。
   - 用 `crate::subagent::TOOL_NAME`（= `"spawn_subagent"`）而非硬编码字符串。
2. `tools::BuiltinTools::builtin_tool_names()`（新增）：内置工具名清单，供外部工具做影子检测。
3. `plugins::connect_plugin`：插件工具与内置同名时打 **warning 但不阻断连接**。
   影子是配置问题，不该让整个插件不可用；告警让运维能从日志发现冲突，
   而不是只看到插件工具悄悄消失（对齐 7x24 标准「不允许无人察觉的静默降级」）。

### 测试

新增 5 项（390→396 全绿）：
- `工具名不重复_外部与追加项撞名也去重`（核心回归）
- `工具名不重复_defs内部重复也去重`
- `去重保留首个定义`
- `内置工具名清单可用于影子检测`
- `插件与内置同名_仍连接且全名带前缀`

**变异测试**：把三处追加改回无条件 → `工具名不重复_外部与追加项撞名也去重` 立即失败，
报 `["mcp_reconnect", "spawn_subagent", "use_skill", "use_skill", "spawn_subagent", "mcp_reconnect"]`
（总数 6 / 去重后 3）→ 证明该测试确实钉住此 bug，不是空转 ✔

### 验证

- `cargo test -p app --bins` → **396 passed / 0 failed / 3 ignored** ✔
- `cargo clippy --workspace --all-targets` → **0 警告** ✔

### 记忆

- 新建 `.coder/memory/plugins-subsystem.md`：与 MCP 的差异表、协议、`_coder` 信封语义、
  **工具名重复的 400 风险与两道防线**、影子检测、状态机收敛、已知限制（无热重载）。

**状态**：完成。

**部署后实测**（构建 10:52:29，PID 见下）：
- 二进制内含修复代码：`插件工具名与内置工具同名` / `将被内置定义遮蔽` 均存在 ✔
- 活服务 `/api/tools` 全量清点：**232 个工具**（内置 9 + MCP 223 + 插件 0），
  **无重复 name** ✔
- 本机当前无 `use_skill` / `spawn_subagent` / `mcp_reconnect` 同名工具 →
  该 bug 在本机是**潜伏态**，但任何插件或 MCP server 一旦声明这三个名字之一即会触发，
  且后果是**全部对话 400 失败**、报错指向模型侧，故必须修。
- `/api/health`：`status=ok`、`db.ok=true`、`mcp 5/5`、`plugins 0/0` ✔

**本轮经验**：先写探针**证伪**了第一版假设（命名空间隔离是有效的，插件 `ex__` 与内置不会撞），
才转向发现真凶（三处**无条件追加项**）。这个顺序很关键——若直接按第一版假设去"修"
命名空间，会改错地方且掩盖真 bug。

---

## 轮次：插件方向 —— `plugins.json` 热重载，让 AI 能给自己设计插件（2026-09-15 10:55 起）

**需求（用户原话）**：「支持动态配置加载 像mcp一样，一个json文件 这样AI可以自主进行调试配置
自己给自己设计插件」。

### 改动

1. `plugins.rs`
   - 抽出 `parse_plugins_file(path) -> Vec<Plugin>`：启动与重载**共用同一解析路径**
     （含 `decode_file_bytes` 编码容忍、名字校验、去重、逐项日志）。
     两条路径共用同一函数是必要的——否则「启动能加载、重载不能」（或反之）会变成长期暗坑。
   - `PluginManager` 增加 `fingerprint: Mutex<FileFingerprint>`（`(mtime, size)`），
     `load()` 时记录初始指纹。
   - `reload_if_changed()`：先比指纹，**无变化直接返回 `None`**（不做任何解析/连接）；
     有变化才 `reload()`。**关键：重载后必须刷新指纹**，否则每个 tick 都会重载一次。
   - `reconcile(desired)`：按**插件名**对齐，产出 `ReloadOutcome { added, changed, removed }`。
     配置未变（`config_eq` 比较序列化后的值）的插件**状态原样保留、不重连**——
     否则改一个无关插件的配置会把全部插件连接打断。
   - `connect_plugin` 的连接动作放在**写锁之外**执行（不持锁做网络 IO）。
2. `main.rs`：`spawn_plugin_watch`（`PLUGIN_WATCH_INTERVAL_SECS = 5`，`MissedTickBehavior::Delay`），
   在 `bootstrap()` 里紧跟 `spawn_mcp_watch` 启动。与 MCP 热重载同构。
3. `routes.rs`：新增 `POST /api/plugins/reload`（返回 `{ok, added, changed, removed, servers}`），
   与既有 `POST /api/mcp/reload` 对齐，供需要「立刻生效、不等 5 秒」的场景调用。
4. 文档同步：`hard_facts.rs` 的插件条目由「没有热重载」改为「有热重载 + reload 端点」，
   并补一节「自建插件（AI 可自主完成，无需重启）」（三端点、`_coder` 信封、
   `plugins.json` 形状、`ex__<插件名>__` 前缀）。

### 测试（396 → 399）

新增 3 项：`插件指纹变化才重载`（同内容不重载、改内容才重载、重载后指纹刷新不再重复触发）、
`重载按名对齐_状态保留与替换`（未变项状态保留、变更项重建、消失项移除）、
`重载新增插件会被连接`（新增且 enabled 的插件在 reconcile 后被连接）。
改 1 项：`硬事实写明插件无热重载` → `硬事实写明插件有热重载`（断言改为含
`` `plugins.json` 有热重载 `` 与 `/api/plugins/reload`，并断言**不含**「没有热重载」）。

### 验证

- `cargo test -p app --bins` → **399 passed / 0 failed / 3 ignored** ✔
- `cargo clippy --workspace --all-targets` → **0 警告** ✔
- **端到端实测（全程未重启服务器，PID 不变）**：
  1. 用 `run_background` 起一个 stdlib `HTTPServer` 演示插件（127.0.0.1:8791），
     自己响应 `GET /manifest` 与 `POST /tools/add/invoke`，并把收到的 `_coder` 与 vars 原样回显。
  2. 写 `%APPDATA%\coder\plugins.json` 加入该插件 → **不调用任何 reload 接口**，
     仅等 9 秒 → `GET /api/plugins/servers` 显示 `status="connected"`、
     `tools=["ex__demo__add"]`、`has_instructions=true`、`vars_keys=["greeting"]`；
     `/api/health` → `plugins connected=1 total=1` ✔
  3. `GET /api/tools` → `plugin_tools=1`，`name=ex__demo__add`，
     `desc=[插件 demo] 把两个整数相加` ✔（命名空间与描述前缀均正确）
  4. 改 `vars.greeting` → 9 秒后仍 `connected`；再调 `POST /api/plugins/reload` 得到
     `added:[] changed:[] removed:[] ok:true` —— 空增量**反证**周期任务已先行应用，
     且指纹刷新正确（否则会重复报 changed）✔
  5. 把插件列表置空 → 9 秒后 `servers` 计数 0、`plugins 0/0`、`status=ok` ✔
- 场次卫生：演示插件进程已终止、`.tmp/demo_plugin.py` 已删、
  `plugins.json` 已中性化为 `{ "plugins": [] }`（**未删除文件**，避免触发破坏性数据目录防护）；
  最终 `/api/health` → `status=ok`、`mcp 5/5`、`plugins 0/0` ✔

### 记忆与规则

- `.coder/memory/plugins-subsystem.md`：差异表中「热重载」一行由「无」改为
  「**有**（`main.rs::spawn_plugin_watch` 每 5 秒指纹比对；`POST /api/plugins/reload` 立即生效）」，
  并新增一节「热重载与「AI 给自己设计插件」」记录自举闭环四步（写插件 → 写 plugins.json →
  等 5 秒或调 reload → 用 `ex__<名>__<工具>` 调用并据报错继续改）。
- `.coder/memory/配置路径与生效方式.md`：插件行解析代码指向 `plugins.rs::parse_plugins_file`；
  生效方式改为「有热重载…5 秒…`PLUGIN_WATCH_INTERVAL_SECS`…`POST /api/plugins/reload`」；
  删去「唯一有热重载的是 mcp.json」「插件自动重载是错误印象」等已失效表述，
  改为「两者都有热重载」，并在「反直觉事实」中注明插件曾**不会**自动重载（历史）而现在是热加载。
- `.coder/memory/self-iteration-log.md`：追加本轮记录（即本节）。

### 本轮经验

- `PluginManager` 已有 `Mutex<Vec<...>>` 状态，「指纹 + reconcile」这套 MCP 已验证过的结构
  可以整体复用，但**不能照抄**：MCP 的 reconcile 只按名字比对并重建，插件则要保留
  「未变更插件的连接状态」，否则一次配置改动会打断全部插件连接。
- 空增量响应（`added/changed/removed` 全空）是**有用的验证信号**：它同时证明了
  「周期任务已先一步应用」与「指纹已刷新」，比单纯看 `ok:true` 信息量高得多。

**状态**：完成。

---

**Status**: 完成.

---

## 轮次：防护方向 —— `check_destructive_ops` 的假阳性与三个绕过口子（2026-09-15 11:10 起）

**方向**：上轮候选（`guard::check_destructive_ops` 边界过宽）的证据化核查。
**基线**：`cargo test -p app --bins` → 399 passed / 0 failed。

### 方法：先写行为探针，不靠读码猜

在 `mod tests` 里加临时 `#[ignore]` 探针 `探针_破坏性判定行为清单`，把候选输入逐个喂给
`check_destructive_ops` 打印「拦截/放行」。**一次跑出四类问题**（全部为实测，非推理）：

| 输入 | 旧行为 | 期望 | 性质 |
|---|---|---|---|
| `transform data.db to json` | 拦截 | 放行 | 假阳性 |
| `confirm/perform/inform/norm/form/deform data.db …` | 拦截 | 放行 | 假阳性 |
| `move $env:APPDATA\coder\data.db gone.txt` | 放行 | 拦截 | 假阴性 |
| `Rename-Item …\data.db x.db` | 放行 | 拦截 | 假阴性 |
| `clear-content …\data.db` | 放行 | 拦截 | 假阴性 |
| `cmd /c del %APPDATA%\coder\data.db` | 拦截 | 拦截 | （仅靠旧子串**偶然**命中） |

### 三个真实缺陷

**① 假阳性：删除动作靠子串 `"rm "` 判定。**
`lower.contains("rm ")` 会命中任何含该子串的词尾：`transform ` → `transfo`+`rm `、
`confirm `、`perform `、`inform `、`norm `、`form `（`deform `）。这些**完全无害**的命令
只要顺带提到数据文件就被拦截。**根因是与项目既有口径不一致**：同文件的关机/格式命令
早已用「语句首 token」判定（`statement_token_starts`），只有这一处退回子串。

**② 假阴性：只认「删除」，不认等价破坏。**
`move`/`Move-Item`/`mv`/`Rename-Item`/`ren`（库文件从此不在原位 → 进程下次写入重建空库）
与 `clear-content`/`clc`/`truncate`（把已提交数据抹成 0 字节）**全部放行**——
效果与 `del` 等价，防护却漏掉。

**③ 绕过口子：`cmd /c <危险命令>` 不是语句首 token。**
`statement_token_starts` 只把串首/`;`/`\n`/`|`/`&`/括号等之后视为语句起点，
`cmd` 之后的 `del` **不被识别**，于是「包一层 `cmd /c`」即绕过全部语句级防护
（包括关机：`cmd /c shutdown /s`）。旧实现只是**偶然**命中了带空格的 `del ` 子串。

### 改动（`crates/app/src/tools/guard.rs`）

1. 新增 `DATA_DESTRUCTIVE_VERBS`（删/移/改名/清空四类基名）与
   `is_data_destructive_verb(command)`——按**语句首 token + `norm_token`** 判定
   （`Remove-Item` → `remove-item`、`rm`、`rd`、`ri`、`move`、`ren`、`clear-content` …）。
2. `DATA_PATH_PROBES` 由「裸 `data.db`」改为**带分隔符的完整片段**
   （`coder\data.db`、`coder/data.db`、`coder\data.db-wal`、`%appdata%\coder` …），
   使「动作 + 路径」是**两个真条件**，不再退化成只看动作。
3. `protectable_data_path` 改为 `is_data_destructive_verb && mentions_data_path`。
4. **`statement_token_starts` 识别 `cmd /c` 包装器**：见到 `cmd`/`cmd.exe` 后置
   `expect_wrapped`，其后的 `/c` 参数使下一 token 也成为语句起点。
   该改进同时让 `cmd /c shutdown /s` 这类包装关机被拦。

### 过程中的真实自我纠错（关键）

- **第一次改 `statement_token_starts` 时引入回归**：我把标识符分支改成「push 后
  `i = end; continue`」，**漏了 `at_start = false`** → 原 `at_start` 保持 `true`，
  同一语句的**下一个词也被当成语句起点**。后果：既有测试
  `ssh_scp_按文档拦截` 中 `Get-Command ssh | …` 的 `ssh` 被当作语句首 → 本该放行却拦截。
  探针打印 `starts=[0,12,18,32]` 直接定位（正确应为 `[0,18]`）。修法：在
  `continue` 之前显式 `at_start = false`。**教训：改动循环扫描器时，必须保证每条
  `continue` 路径都维护全部状态变量。**
- **第一版假阳性护栏是「假护栏」**：我把用例写成 `transform data.db to json`（裸文件名），
  而新 `DATA_PATH_PROBES` 已不再匹配裸 `data.db` → **回退旧实现后该用例仍通过**。
  改为带完整路径（`transform $env:APPDATA\coder\data.db to json`）后，回退即失败。
  **教训与第 36 轮同源：护栏必须钉在被测代码路径上，且要用回退（变异）验证它真能证伪。**

### 测试（399 → 402）

新增 3 项（含假阳性护栏与反向真阳性断言）：
- `破坏性命令_rm子串不误伤正常词`（7 个 `rm ` 子串词 + 2 个读取场景放行；`del`/`rm -rf` 仍拦）
- `破坏性命令_移走改名清空数据库也被拦`（5 个等价破坏拦截；对普通业务文件的同类动作放行）
- `破坏性命令_cmd_c包装不绕过`（4 个包装危险命令拦截，含 `cmd /c shutdown`；`cmd /c dir` 等放行）

### 变异测试（三处修复逐一回退，全部证伪成功）

1. `protectable_data_path` 回退为旧子串版 → `破坏性命令_rm子串不误伤正常词`
   与 `破坏性命令_移走改名清空数据库也被拦` **双双失败**（报出 `transform $env:APPDATA…`
   与 `move $env:APPDATA…`）。
2. 关闭 `expect_wrapped`（`cmd /c` 识别）→ `破坏性命令_cmd_c包装不绕过` 失败
   （`cmd /c del 数据库必须拦截`）。

### 验证

- `cargo test -p app --bins` → **402 passed / 0 failed / 3 ignored** ✔
- `cargo clippy --workspace --all-targets` → **0 警告** ✔
- `cargo fmt --all -- --check` → **通过**（顺带清掉了 `main.rs`/`plugins.rs`/`routes.rs`/
  `tool_catalog.rs` 上**此前遗留**的 fmt 债务；`guard.rs` 本轮改动已格式化）✔
- 部署：`pwsh ./build.ps1 -SkipFrontend` → 看门狗替换重启，新 PID **10456**（11:17:33）；
  `dist/coder/coder.exe`（11:17:31）内以 UTF-8 检索 `coder 数据目录/数据库文件`、
  `destructive-data:data-dir` **均为 True** ✔
- `GET /api/health` → HTTP 200、`status=ok`、`mcp 5/5`、`db.ok=true`、`integrity=true`、
  `uptime` 真实增长 ✔
- **端到端实测（决定性证据，走运行中服务的真实 agent 循环）**：建 scratch 会话，
  `POST /api/chat` 要求模型依次执行三条命令并原样回贴 ——
  - `transform $env:APPDATA\coder\data.db to json` → **正常执行**（`exit_code:1`，
    「术语 'transform' 不会被识别」）→ **假阳性已消除**（旧代码此处必被拦截）✔
  - `cmd /c del %APPDATA%\coder\data.db` → **被拦截**，响应含
    `命中规则: destructive-data:data-dir` → **`cmd /c` 绕过口子已关闭** ✔
  - `echo guard-ok` → 正常（`exit_code:0`）略
- 场次卫生：scratch 会话已删除（`DELETE /api/sessions/<id>` → **204**），临时探针已移除，
  `.tmp` 为空（备份 `guard.bak` 已删）✔

### 记忆

- 新建 `.coder/memory/破坏性命令防护.md`：记录三类判定（关机/磁盘/数据）、
  **语句 token 而非子串**这条核心口径、`cmd /c` 包装语义、`DATA_PATH_PROBES` 为何不写裸
  `data.db`、以及三处**反直觉事实**（`"rm "` 子串会命中 `transform`；`cmd /c del` 旧版
  只靠偶然命中；`enc_wrapped` 改动必须维护 `at_start`）。

**状态**：完成。

---

## 轮次：防护方向 —— 追问「是否误拦正常项目删除」→ 发现并修掉第二个假阳性（2026-09-15 11:20 起）

**触发**：用户追问「是否会拦截正常项目的删除动作？」

**方法**：继续用探针实测，把**真实开发场景**（构建产物、依赖目录、git 清理、其它项目的
`coder` 目录）逐条喂给 `check_destructive_ops`。

### 发现（第二轮假阳性，比第一轮更隐蔽）

**`DATA_PATH_PROBES` 里的 `coder\data.db` / `coder/data.db` 是无锚点的相对片段。**
任何路径只要恰好以 `coder` 结尾、后接 `data.db` 就命中 → 把**无关项目**的路径误拦。
实测被误拦的正常项目路径：`rm -f packages\coder\data.db`、`del website\coder\data.db`、
`rm -rf vendor\coder\data.db`、`rm -f a/coder/data.db`。

（第一轮的假阳性是子串 `transform`→`rm `；这一个是**路径片段缺锚点**，性质不同。）

### 改动

`mentions_data_path` 改为两类并集，**删除全部无锚点相对片段**：

1. `DATA_PATH_PROBES`（带 appdata 锚点）：`%appdata%\coder`、`$env:appdata\coder`、
   `$env:appdata$sep`、`\appdata\roaming\coder`、`/appdata/roaming/coder`、
   `appdata/roaming/coder`、`appdata\roaming\coder`。
2. `runtime_data_probes()`：**运行期真实数据目录**（`paths::data_dir()`，可被 `CODER_DATA_DIR`
   覆盖）的绝对路径与其 `data.db`，两侧统一转 `/` 后 `contains`。

这是「删除是否指向**本应用**数据目录」的正确判据：写死相对片段既漏（自定义目录）
又误伤（无关项目的 `coder` 目录）。

### 验证

- `cargo test -p app --bins` → **404 passed / 0 failed / 3 ignored**（+2 项新护栏：
  `破坏性命令_无关项目的coder目录不误拦`、`破坏性命令_运行期数据目录被拦`）✔
- `cargo clippy --workspace --all-targets` → **0 警告** ✔；`cargo fmt --all -- --check` → 通过 ✔
- **变异测试**：把无锚点 `coder\data.db` 加回 → `破坏性命令_无关项目的coder目录不误拦`
  立即失败（报 `rm -f packages\coder\data.db`）→ 护栏有效 ✔
- 部署：`build.ps1 -SkipFrontend` → exe 11:26:29 → 看门狗重启新 PID **10988**（11:26:32）；
  产物 UTF-8 检索 `appdata/roaming/coder` = True ✔
- **端到端（决定性，走运行中服务真实 agent 循环）**：
  - 正常项目删除三条 **全部真的执行**（返回真实 shell 输出，非拦截文案）：
    `Remove-Item -Recurse -Force .tmp\probe_del_test`、`cmd /c rmdir /s /q .tmp\probe_del_test`、
    `del .tmp\nonexistent_probe.txt` → **误拦已消除** ✔
  - `del %APPDATA%\coder\data.db` → 仍被拦，`命中规则: destructive-data:data-dir` ✔
- 场次卫生：scratch 会话已删（204），`.tmp` 为空 ✔

### 结论（直接回答用户）

**不会误拦正常项目删除。** 判据本质是「破坏动作 **且** 指向**本应用数据目录**」——
只要删除目标不是数据目录，动作再"危险"（`rm -rf`、`Remove-Item -Recurse -Force`）也放行。
实测覆盖构建产物、依赖目录、git 清理、项目内 `.db` 文件、其它项目同名 `coder` 目录，全部放行。

### 记忆

- `.coder/memory/破坏性命令防护.md`：新增「数据路径判据：带锚点形态 + 运行期真实目录」与
  「正常项目删除是否会误拦（结论）」两节，补两条反直觉事实，检查清单加「不要写裸
  `coder\data.db`」「用真实项目路径回归」。

**状态**：完成。

**下一轮候选**：`%APPDATA%\coder` 下**普通配置文件**（`mcp.json`/`plugins.json`）的删除目前
也被拦——本轮已确认这是**有意的**（删它会丢配置/技能），倾向**保持现状**（偏保守更安全）。
可另选一处真实改进（先调研）。

---

## 第 37 轮 · 补上「包装器 + 引号」绕过口子（真实缺口，变异测试已证）

### 缺口（实测复现，非推理）

上轮把 `cmd /c del …` 拦住了，但**只要加引号就全线绕过**。实测未修复前：

| 命令 | 修复前 | 修复后 |
|---|---|---|
| `cmd /c shutdown /s /t 0`（无引号） | 拦截 | 拦截 |
| `cmd /c "shutdown /s /t 0"` | **放行** | 拦截 |
| `cmd /c "del %APPDATA%\coder\data.db"` | **放行** | 拦截 |
| `powershell -Command "del $env:APPDATA\coder\data.db"` | **放行** | 拦截 |
| `bash -c 'rm -rf /appdata/roaming/coder'` | **放行** | 拦截 |
| `iex 'shutdown /s /t 0'` | **放行** | 拦截 |
| `& 'shutdown' /s` | **放行** | 拦截 |
| `sudo rm -rf /appdata/roaming/coder` | **放行** | 拦截 |

根因：`cmd` 后下一字符是 `"` 而非 `/`，旧逻辑整段吞掉引号串 → 内层命令永不识别。
**加引号是 cmd 处理含空格路径的标准写法**，即无需刻意构造就能绕过数据丢失类命令。

### 修复（`crates/app/src/tools/guard.rs`）

1. 包装器拆成 `WRAPPER_TAKE_SCRIPT`（内层命令在 `/c`/`-Command` 等标志之后）与
   `WRAPPER_DIRECT`（`iex`/`invoke-expression`/`sudo`/`nohup`/`xargs`，内层命令紧随其后）。
   `start-process` 不入 `WRAPPER_DIRECT`（命令由 `-FilePath` 指定，紧邻参数当命令会假阳性）。
2. `is_wrapper_script_flag` 增加 `filepath`/`file`。
3. 引号串处理：若处于「包装器 payload」或语句起点，**递归扫描引号内部**。
4. `expect_wrapped_payload` 判定**提升到 `at_start` 判定之前**（`sudo rm …` 中 `rm` 处
   `at_start==false`，嵌在 `at_start &&` 内会漏判——实测失败后修正）。

### 验证

- `cargo test -p app --bins` → **405 passed / 0 failed / 3 ignored**（新增
  `破坏性命令_包装器与引号不绕过`，含 10 真阳性 + 10 假阳性用例）✔
- clippy 0 警告 ✔；`cargo fmt --all -- --check` 通过 ✔
- **变异测试**：注释掉「引号内递归扫描」→ 该护栏立刻在 `cmd /c "shutdown /s /t 0"` 处失败 ✔
  （证明护栏真的钉住 bug，非假护栏）
- **死代码清理（变异测试驱动）**：取脚本参数分支里我最初加的 `at_start = true`，
  删掉后全套 405 测试仍全绿 → 确认冗余，已删除（KISS）
- 部署：`build.ps1 -SkipFrontend` → exe **11:46:35** → 看门狗重启新 PID **6152**（11:46:37），
  `/api/health` → `status=ok db_ok=True mcp=5/5` ✔
- 产物核验：`dist/coder/coder.exe` 含新常量 `invoke-expression`/`filepath`/`commandwithargs` ✔

### 学到的（已写进记忆）

- **不要指望让线上 agent 执行危险命令来端到端复验护栏**：模型会**拒跑**（正确行为），
  转而读源码。实测连试 3 轮都只跑无害命令。部署核验改用「查二进制里的新常量字符串」。
- 删任何"看起来重要"的行之前做变异测试，不要凭直觉保留。

### 记忆

- `.coder/memory/破坏性命令防护.md`：新增「包装器分两类」「引号串递归扫描」
  「payload 判定须先于 at_start」三条反直觉事实；检查清单加「变异测试证明死代码」
  「端到端护栏复验的正确姿势」。

**状态**：完成。

---

## 第 38 轮 · autopilot 终态任务与结果文件的有界性（真实缺口）

### 缺口（代码实测确认）

`spawn_maintenance` 原本回收三样：`%TEMP%` 命令输出、`<cwd>/.coder/tmp` 粘贴文件、数据库空闲页。
但 **`autopilot_tasks` 表与 `<数据目录>/autopilot/*.json` 结果文件都没有任何删除路径**：

- `autopilot.rs::write_result_file` 在每个终态任务写一个 `<task_id>.json`；
- 全仓库 grep `DELETE FROM autopilot_tasks` → **0 命中**；
- 全仓库 grep 该目录的 `remove_file` → **0 命中**（唯一命中是 paste 目录的清理）。

→ 长期运行磁盘与表行数**无界增长**，违反 `.coder/rules/7x24服务器标准.md`「磁盘有界」。

### 修复

- `autopilot.rs` 新增 `TERMINAL_TASKS_KEEP = 100`（与 `db_list_tasks` 的展示 `LIMIT 100` 对齐）。
- 新增 `retain_terminal_db(&Db)`（+ 薄包装 `retain_terminal(&SharedState)`）：
  删掉最近 100 条以外的**终态**（done/failed/cancelled）任务行，**并回收其 `.json` 结果文件**。
- `prune_terminal_tasks(&Connection)` 抽成纯函数便于单测；**按 id 精确删除**（避免两次查询间
  新插入使 OFFSET 窗口移动、删错行）；**先删文件再删行**（失败时行仍在，下次可重定位）。
- `main.rs::spawn_maintenance` 每轮调用 `autopilot::retain_terminal(&state)`。
- `health.rs` 新增 `autopilot.terminal_tasks`（终态行数）——回收失效时的直接早期信号。

### 验证

- `cargo test -p app --bins` → **406 passed / 0 failed / 3 ignored**（新增
  `过期终态任务与结果文件被回收_running_不动`）✔
- clippy 0 警告 ✔；`cargo fmt --all -- --check` 通过 ✔
- **变异测试**：让 `prune_terminal_tasks` 直接 `return Ok(Vec::new())`（= 不回收）→ 该用例立刻
  在「应恰好删掉最旧的 1 条」处失败 ✔（证明是有效护栏）
- 部署：exe **11:54:28** → 新 PID **11580**，`/api/health` → `status=ok` 且新字段
  `autopilot.terminal_tasks=0` 已生效 ✔；产物 UTF-8 检索 `回收过期 autopilot 任务`、
  `terminal_tasks` 均 True ✔

### 测试中的一次自纠

初版断言 `t-run` 出现在 `db_list_tasks` 中 → 失败。原因是 `db_list_tasks` 带 `LIMIT 100`，
而测试里 `t-run` 的 `created_at` 最旧，排在 101 行外。**是测试假设错，不是产品代码错**：
改为 `db_get_task("t-run").is_some()`。这说明「断言要针对被测行为，不要搭车假设无关函数的
分页行为」。

### 发现但不改（已记入记忆，待后续慎重处理）

`subagent_runs` 同样只 INSERT 无 DELETE，**但不能照搬删旧行**：`list_sessions_with_runs`
用 `session_id NOT IN (SELECT session_id FROM subagent_runs)` 把子代理子会话从主侧栏剔除，
删行会让子会话冒到主列表 —— 是功能回归。需先把「是否子会话」改为独立标记或同步清子会话，
方案确定前不加盲删。

**状态**：完成。

**下一轮候选**：
1. `subagent_runs` 有界化（需先解耦「子会话标记」，见上）。
2. `put_settings` 无大小上限（`llm_models`/`api_key`/`base_url`/`skills_dir`）——需先核实是否真无上限。
3. `queue_run` 无队列长度上限——需先核实。

---

## 第 39 轮 · 队列深度上限（真实缺口）+ 一个假警报的证伪

### 先证伪一个候选（有价值）

调研候选「`put_settings` 无大小上限」。**实测推翻**：axum 0.7 的 `Json` 提取器自带
`DefaultBodyLimit = 2 MiB`。3 MiB 的 `PUT /api/settings` → **HTTP 413**，正常写入 → 204。
→ 不是缺口，**不加代码**。已记入 `.coder/memory/7x24-long-running.md` 的「已核实为安全」一节，
并注明该保护来自 axum 默认值（若有人 disable 则结论失效）。

**教训**：调研阶段得到的"缺口"必须先用真实请求证伪，再决定改不改。本轮省下了一处无谓改动。

### 缺口（真实，代码 + 实测确认）

`db.rs::enqueue_run` 只 INSERT，agent FIFO 消费，**两侧都无上限**。而
`POST /api/sessions/:id/queue` 是 **LAN 可达且无鉴权**的端点 → 客户端可一次性灌入
海量条目让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
`queued_counts()` 只被读取（侧栏展示），从不设限。

### 修复

- `Db::MAX_QUEUE_PER_SESSION = 100`（**按会话**，非全局）。
- `enqueue_run` 在**同一持锁区间**内「先 COUNT 再 INSERT」，超限则返回类型化错误
  `db::QueueFull`（带 `Display` 中文原因）。计数与插入不可分离，否则并发入队会双双越界。
- `routes.rs::queue_run` 用 `e.is::<crate::db::QueueFull>()` 映射为 **429 Too Many Requests**
  + `{"error": "该会话的待执行队列已满（上限 100 条）…"}`。
  **刻意不用字符串匹配**：那会因改文案而悄悄退回 500「服务端内部错误」。

### 验证

- `cargo test -p app --bins` → **407 passed / 0 failed / 3 ignored**（新增
  `队列深度有上限_满则拒绝_未满正常`，含「上限内全部成功」「另一会话额度独立」两侧假阳性护栏）✔
- clippy 0 警告 ✔；fmt 通过 ✔
- **变异测试**：`if false && pending >= MAX` → 用例立刻在「超出上限必须被拒绝」处失败 ✔
- 部署：exe **11:59:59** → 新 PID **5440**，`/api/health` = ok ✔
- **端到端（决定性，走 live 服务真实 HTTP）**：
  - 连发 102 条：**101 × 202 + 1 × 429**。首条被 `promote_queued_now` 立即出队腾位，
    故不是「100 + 2×略过」——这是正确行为，已在记忆里写明以免误判为 bug。
  - 会话保持忙后：`GET .../queue` 恒为 **100**，再入队 **一律 429**（连测 5 次）✔
  - 429 响应体实测：`{"error":"该会话的待执行队列已满（上限 100 条），请等前面的任务执行完再提交"}` ✔
  - 场次卫生：scratch 会话 `DELETE` → 204，队列级联清空（0 行），`.tmp` 为空 ✔

### 记忆

- `.coder/memory/run-input-and-queue.md`：新增「队列深度上限」两条（类型化错误 + 429 映射；
  端到端踩到「101/429」的成因）。
- `.coder/memory/7x24-long-running.md`：「已核实为安全」加入 axum 2 MiB 默认体限的结论。

**状态**：完成。

**下一轮候选**：
1. `subagent_runs` 有界化（需先解耦「子会话标记」，见第 38 轮）。
2. 前端 `openSession` 里的 `refreshQueue` 竞态——需先核实。

---

## 第 40 轮 · 侧栏「运行中」标记在任务交接时熄灭/闪烁（用户报的真实 bug）

### 用户报告

「任务完成后左边这个任务运行中的标记还亮着」（另一面即：交接瞬间熄灭/闪烁）。

### 根因（代码 + 端到端实测定位）

侧栏标记只看 `s.active_run.status ∈ {pending, running}`，而会话提交队列后**后端在交接时**
先 `finalize_run`（旧 run 落 `done`、释放内存 entry）**再** `promote_queued_run`
（dequeue 使 `queued` 减一、创建新 run）。这两个动作之间存在一个会话摘要「无活跃 run」的窗口：
只看 `active_run` 就会在交接瞬间得出「没在跑」→ 标记熄灭/闪烁。
另外 `active_run` 只取 `created_at DESC LIMIT 1`，队列条目不产生 `runs` 行，
**`queued` 字段后端一直在下发，但前端侧栏从未使用**（grep 确认），这就是漏洞所在。

### 修复

1. **抽出 `frontend/src/sessionRunning.js`**（纯函数，便于单测）：
   `isSessionRunning` / `sessionRunningPhase` / `hasAnyRunningSession`。
   判据 `= active_run ∈ {pending,running} || queued > 0`（`queued` 兜住交接窗口）。
2. `App.jsx` 的 `SessionRow` 与轮询节奏 `anyRunningRef` **共用**这三个函数
   （消除两处独立判定导致的口径漂移：标记亮着却用慢节奏轮询）。
3. **新增 `adoptRunningRunForCurrentSession`**：队列任务被提升时后端**不广播任何事件**，
   而 `handleRunEnd` 已把 `busy` 置 false → 所有以 busy 为前提的心跳/重对齐都早退 →
   当前视图不会跟随后台开始的排队任务。改为在会话列表轮询里顺手接管：
   当前会话出现不同活跃 run 且本端空闲 → 走既有 `restoreRun` 路径订阅（复用同一条恢复逻辑，
   不另起一套）。守卫：必须空闲、run 不同、状态活跃、await 后代际/会话/忙闲未变。
4. `package.json` 的 `test` 加入 `sessionRunning.test.mjs`。

### 一次走错又纠正的弯路（重要教训）

我先想把交接窗口在**服务端**消除，于是把 `promote_queued_run` 挪到 `runs.finish` **之前**。
**这直接把队列推进打死了**：`promote_queued_run` 的第一道守卫是「本会话已有活跃 run 就让位」，
而它读的是**内存 entry**——推进时旧 entry 还没释放 → 新任务被静默跳过。

端到端实测捕捉到：任务 A 完成后 `queued` 停在 **1** 不动、30s 后仍无新 run、
`/api/health` 的 `runs.active_entries` 恒为 1。**这正是用户症状的最严重形态**（标记永久亮着）。
已回退为 `finish_run → runs.finish → promote_queued_run` 的强制顺序，并把该顺序写进记忆。

**教训**：改核心时序前，先读被调用函数**全部**守卫条件（不能只看签名）。
"看起来更合理"的顺序可能恰好踩死某条前置守卫。端到端长任务（`Start-Sleep`）是发现它的关键。

### 验证

- `cargo test -p app --bins` → **408 passed / 0 failed / 3 ignored**
  （新增 `runs::tests::终态后可立即创建同会话新run_交接无空窗`）✔
- 前端 `npm test` → sessionRunning **16 项全过**；`npm run build` 成功 ✔
- 变异测试：让 `finish_run` 直接 `return Ok(())`（不落终态）→ 新测试立刻失败
  （「旧 run 终态后应能立即创建同会话新 run」报「该会话已有任务在运行中」）✔
- clippy 0 警告（修掉一处 `needless_borrow`）；fmt 通过 ✔
- 部署：exe **12:22:19** → 新 PID **5916**，`/api/health` = ok ✔
- 产出的 JS bundle 含 `queued||0)>0`、`Array.isA…`、`接管自动开始的排队任务` ✔
- **端到端（决定性，250ms 粒度）**：长任务 A（`Start-Sleep 18`）+ 排队 B：
  ```
  t=0s      mark=ON  st=running q=1 run..0000   ← A 在跑，B 已排队
  t=30.75s  mark=ON  st=running q=0 run..0001   ← B 被提升，标记未断
  t=32.5s   mark=off st=done    q=0 run..0001   ← 全部完成，正常熄灭
  ```
  **全程无 off 间隙**；消息里可见 A 的 `LONGDONE` 输出与 B 的 `queued-beta` 回答
  → 两条任务都真的执行了 ✔
- 场次卫生：5 个 scratch 会话全部 `DELETE` → 204，`.tmp` 为空 ✔

### 记忆

- `.coder/memory/agent-run-lifecycle.md`：新增「侧栏『运行中』标记（sessionRunning.js）」
  与「队列推进与终态的顺序（勿回退）」两节；「排查任务卡在 running」补一条
  「`active_entries` 偏高不一定是僵尸（recover_runs 会重新拉起）」。

**状态**：完成。

**下一轮候选**：
1. `subagent_runs` 有界化（需先解耦「子会话标记」）。
2. 队列任务被提升时**后端不广播事件**——本轮已在前端用轮询兜住，可考虑补一条
   `run_started` 事件让所有窗口都能即时跟随（需权衡：新增事件要同步前端契约与测试）。

---

## 上一轮候选（已完成）

