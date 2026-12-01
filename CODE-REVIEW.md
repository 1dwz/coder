# 代码库审查报告（架构设计 + 功能实现）

审查日期：2026-12（本轮会话）
审查者立场：对抗式（默认假设有缺陷；说不清被哪条真实输入打中的怀疑不收录）
判据来源：`AGENTS.md` 的评审纪律（P0 发布阻断 → P1 紧急 → P2 普通 → P3 低影响）、
`.coder/rules/7x24服务器标准.md`、`.coder/rules/服务器权威.md`、`.coder/rules/代码质量基线`（错误不得压成成功）

## 一、边界（先说清审了什么、按什么判、读到哪）

| 项 | 内容 |
| --- | --- |
| 审什么 | 整库，但按**一条真实路径走穿**为主：HTTP 提交 → `run_dispatch` → agent 轮次循环 → LLM 流式 → 工具轮 → DB 落库 → SSE/前端归约 → 终态收尾；旁路：进程重启恢复、周期维护、局域网开关、MCP/插件热重载 |
| 按什么判 | ① 7x24 五条（内存/磁盘/句柄有界、状态可自愈、故障可观测）② 错误不得压成成功、默认值不得冒充事实 ③ 一条事实只有一个作者 ④ 服务端权威 ⑤ 静默失败（无日志、无读数、无报错）优先 |
| 读到哪算完 | 走穿上述路径上的每个错误分支与终态分支；各模块抽查判据实现（常量、比较符、事务边界、锁范围），不做逐行通读 |
| 规模 | Rust 生产代码 164 文件 / 49,663 行（另 44,278 行测试）；前端 199 文件 / 45,981 行（含测试） |
| 实读 | 第一轮约 52 个文件 / 约 1.7 万行；第二轮补审 +6 个模块（清单见第七、八节） |
| 审查基线 | commit `5595800`；工作区**不干净**：9 个文件有未提交改动，由并发的修复任务占用，本轮不碰、不编译 |

## 二、结论先行

**这套代码最可能死在「异常收尾路径」上，而不是正常路径。** 正常路径的每一步都有注释说明踩过的坑、
有回归用例钉住、有降级与读数；但一旦离开正常路径（panic、DB 瞬时故障、读到一半失败、
用户回退历史、非 PowerShell shell），收尾责任就**没有统一的唯一入口**：有的分支补了事件、
有的补了终态、有的补了队列推进，漏掉的那一半不报错、只留下一个"看起来还在跑"的状态。
第二条主线是**单连接 + 全局 `Mutex<Connection>` 直接在 async worker 上同步调用**：
7x24 下的吞吐上限由这把锁决定，而第 3 条发现指出其中一处还在持锁做 DB IO。

未发现 P0（无数据丢失路径、无鉴权绕过、无核心功能完全不可用）。

## 三、发现清单（按严重程度排序）

### P1

#### [P1] 把 panic 收尾统一到 `finalize_run`，现在它绕过了队列推进、计数清理与目标结算 — `crates/app/src/agent/mod.rs:87`

**现象**
任一 run 在 `run_exec` 内 panic（工具实现 panic、`unwrap` 遇意外 None、`debug_assert` 被打破）后，
该 run 会被正确标成 `error`，但**会话的任务队列再也不会推进**、该 run 的 `turn_counts` 条目**永久残留**、
`/goal` 的轮次预算与墙钟**永不结算**。用户看到的是：任务报错结束、队列里排着的下一条永远"排队中"。

**证据（机制可顺着读出来）**
- `agent::spawn_run` 的 `catch_unwind` 分支只做两件事：`state.db.finish_run_or_log(...)` + `state.runs.finish(run_id)`
  （`finalize_panicked_run`，mod.rs:87-91）。
- 正常路径 `finalize_run`（mod.rs:348 起）还做四件：`goal::engine::after_run`、`sink.emit(Done/Cancelled)`、
  `turn_budget::finish`、`settle_after_run`（其中 `promote_queued_run` 是**队列唯一的推进点之一**，
  另一个是 `POST /api/sessions/:id/queue` 端点）。
- `promote_queued_run` 的调用点只有两处：`settle_after_run`（mod.rs:398 调它）与 `routes/runs.rs::queue_run`（runs.rs:185）。
  panic 路径两者都不经过。
- `turn_budget::finish`（`agent/turn_budget.rs`）只在 `finalize_run` 调；`reset` 在 `run_exec` 内（`run_loop.rs` 的轮次初始化段）调，
  所以 panic 一旦发生在它之后，该 `(session_id, run_id)` 键就已建好且永不删除 —— 这是 7x24「长期存活的 HashMap 必须有清理」的违例。
- `AppState.turn_counts` 的键含 `run_id`，run id 永不复用，因此是**单调增长**。

**修法（最小改动）**
在 `finalize_panicked_run` 里补齐三件，不引入新判据：
1. 取 `session_id`（`state.db.get_run(run_id)` 拿到 session，失败则跳过后面两步并 warn）；
2. `turn_budget::finish(state, &session_id, run_id)`；
3. `super::settle_after_run(state, &session_id, false)` —— 传 `false` 是刻意的：panic 不是目标正常结束，
   不该据此 kickoff 下一轮；但队列推进必须发生。
更彻底的做法是让 `finalize_panicked_run` 复用 `finalize_run`（把 sink 换成 `sink_for_run` 的等价物、
status 换成 `("error", Some(detail))`），代价是 `finalize_run` 目前需要 `&RunSink`；`sink_for_run` 在
entry 已释放时返回 None，所以要在 `runs.finish` 之前调用。先做最小改动的理由：panic 分支不发 Done 事件是
有意的（错误已经由 Error 事件说明），改成 `finalize_run` 会多一条 `Done`，属于行为变化。

**不修的后果**
panic 在本仓是实测过的（`runs.error` 里有 6 次 panic 落库记录，见 `spawn_run` 的注释）。每次 panic
留下一个**卡住的会话队列**，而队列是用户的"依次提交多个任务"功能；恢复手段只有再发一条消息或重启进程。
`turn_counts` 的泄漏量等于历史 panic 次数，不影响功能但违反有界性审计口径。

### P2

#### [P2] 非 PowerShell shell 的输出解码把 GBK 中文静默变成 U+FFFD — `crates/app/src/tools/exec/mod.rs:253`

**现象**
`tools::shell::detect()` 落到 Git Bash 或 `cmd.exe`（`is_powershell == false`）时，一条命令的 stdout/stderr
只要**前 4 KB 是 ASCII**、之后出现 GBK 中文（中文 Windows 上 `cmd /c git …`、`java`、旧工具的中文报错
正是这个形状），那段中文全部变成 `����`。不报错、不告警。

**证据**
```rust
let head_len = bytes.len().min(DECODE_SNIFF_BYTES);   // 4096
match std::str::from_utf8(&bytes[..head_len]) {
    Ok(_) => String::from_utf8_lossy(bytes),          // ← 前 4KB 合法 ⇒ 整段按 UTF-8
```
注释写着「纯 ASCII 前缀则无论多长都是合法 UTF-8」。这条推理是错的：**前缀是 ASCII 并不蕴含后缀是 UTF-8**，
它只说明"前 4 KB 没给出 GBK 证据"。判据本该是"整段合法 UTF-8 才按 UTF-8"。

**修法**
把探测改成整段判定：`std::str::from_utf8(bytes)` 成功才走 UTF-8 分支，否则回退 GBK。代价是一次 O(n)
校验（纯 ASCII 下极廉价，且 `from_utf8` 遇错会提前返回）。若要保住"零拷贝 + 不算两遍"，
可以沿用 4 KB 探测但把语义改成"前 4 KB 出现非法 UTF-8 ⇒ 整段 GBK；否则再整段校验一次，
失败则 GBK"。

**不修的后果**
未装 pwsh 的机器上（安装包不保证有 pwsh），命令输出里的中文永久乱码：模型据此判断失败原因，
用户也在工具卡里读不到原因。这是**静默**错误，没有任何读数会暴露它。

#### [P2] 把 `prune_stale_entries` 的 DB 查询移出 `active` 锁 — `crates/app/src/runs/mod.rs:349`

**现象**
周期维护每 300 s 调一次 `prune_stale_entries`，它在**持有 `RunManager.active` 全局 Mutex**的情况下，
对每个活跃 entry 各做一次同步 `db.get_run()`（runs/mod.rs:350-360）。DB 慢时（`busy_timeout` 5 s、
其它写者持锁、磁盘繁忙），这把锁被持有数秒。期间 `ensure_active` / `finish` / `subscribe` /
`active_run_for_session` 全部阻塞：新任务注册不上活跃位、终态无法释放 entry、SSE 订阅拿不到广播通道
（`subscribe` 返回 None → 前端退化成 300 ms DB 轮询）。

**证据**
- `prune_stale_entries` 在 `map` 守卫存活期间调用 `self.db.get_run(id)`；
- 它由 `boot::maintenance_round` 直接调用（boot.rs:333），而 `maintenance_round` 是 `async fn`，
  这段同步 IO 跑在 tokio worker 线程上，**没有**像同函数里的 `maintain_storage` 那样走 `spawn_blocking`。

**修法**
两阶段：锁内只 `.keys().cloned().collect::<Vec<_>>()` 后释放；锁外逐个查库得到 stale 集合；
再短暂加锁删除。代价是"判定与删除之间可能新增 entry"，因此删除时再确认一次 `map.contains_key`。

**不修的后果**
维护轮撞上 DB 慢时，SSE 订阅与任务推进出现秒级抖动，且**没有读数**说明原因（用户侧表现为
"消息卡住不动几秒"）。当前 DB 规模下多数轮次是微秒级，所以这是随数据增长而恶化的缺陷，不是今天就会爆。

#### [P2] 维护轮回收到 DB 读失败时静默跳过 paste 回收 — `crates/app/src/boot.rs:304`

**现象**
```rust
if let Ok(session_cwds) = state.db.distinct_session_cwds() { cwds.extend(session_cwds); }
```
没有 `else` 分支。一次读库失败 → 所有现有会话的 cwd 都不进回收列表 → 这些目录下的
`paste*.txt`（用户粘贴的大段正文）本轮一个都不回收。紧邻的 `pins::load` 却写了
`Err(e) => tracing::warn!(…)`（boot.rs:311），两处口径不一致。

**证据**
同函数内两条来源的处置不同：pins 失败有 warn，session cwds 失败无声。而 `AGENTS.md` 与
`.coder/rules/7x24服务器标准.md` 都要求"失败不得静默、回收不得只挂启动期"。

**修法**
补 `else { tracing::warn!("维护：读取会话 cwd 失败，本轮将漏掉它们的 paste 回收: {e:#}") }`，
与 pins 分支同形。唯一实现、一处改动。

**不修的后果**
DB 抖动后 paste 文件在那些目录里无限累积（粘贴正文可达数 MB），磁盘单调增长且**没有任何日志**——
下次排查只能靠翻目录。这是"已实现回收、但实现会在故障时静默失效"的形态，比没实现更危险。

#### [P2] 用户回退历史（rewind）不清目标状态，目标会跨回退继续 active — `crates/app/src/db/messages.rs:493`

**现象**
`truncate_from_message` 在同一次事务里清掉 `messages` / `runs` / `run_events` / `run_inputs` /
`run_queue` / `session_todos`（messages.rs:511-529），但**不动 `session_goals`**。
若该会话有 active 目标，回退后目标仍是 `active`、`turns_used` 仍记着已被删除的那些轮次；
进程重启后 `goal::stop::resume_active_goals` 会为它续跑——用户看到"我清掉了历史，agent 又开始自己跑"。

**证据**
- `truncate_from_message` 的删除清单里没有 `session_goals`；
- 对照 `db::schema::delete_session_rows`（schema.rs:308）**有** `DELETE FROM session_goals`——
  同一类派生状态，两条路径处置不同，这正是"两个作者"形态；
- `resume_active_goals`（`goal/stop.rs`）在 `boot::recover_after_restart` 里无条件调用。

**修法**
在 `truncate_from_message` 的事务里加 `DELETE FROM session_goals WHERE session_id=?1`（与 `delete_session_rows`
同口径）。若产品上希望"回退不取消目标"，则必须把目标重置为 `paused` 并清 `turns_used`——
但**不能不处理**：留着 active + 被删轮次的计数是非法状态。

**不修的后果**
回退历史是用户手上的常规操作（"编辑并重发"）。命中一次 active 目标，就是一个用户没请求的自动执行，
而且历史已经被清空，模型只能对着半截上下文往前跑。

#### [P2] 交付验证门禁的逃生口由被约束方自报 — `crates/app/src/verification.rs:100`

**现象**
`gate()` 第一行：`if requested_status.trim() == "blocked" { return Ok(()) }`，而 `requested_status`
取自 `finish_task` 的参数——**模型自己填**。于是模型改完文件、一次命令都没跑，只要写
`status: "blocked"` 就绕过整条门禁。

**证据**
`agent/tool_round.rs` 里 `let requested = args.get("status")...`，直接透传给 `verification::gate`；
门禁本身没有任何"是不是真的被外部因素挡住"的第二判据（不检查 stderr、不检查命令是否存在）。

**修法（保持逃生口，但加第二判据）**
`blocked` 放行时要求至少一项**可查事实**：该 run 有过一次 `run_command` 的**失败**记录
（而不是零次），或 `finish_task` 的 `blocks` 里 `blocked` 项写了具体原因。
成本是 `finish.rs` 的解析多一次字段检查；收益是把"自报即放行"变成"自报 + 有痕迹才放行"。

**不修的后果**
这条门禁在注释里的定位是"挡住模型自述跑过而实际没跑"，但它自己的放行判据就是模型自述。
属于"已知缺口"而非隐蔽缺陷（模块文档写明了 blocked 是逃生口），所以记 P2 而不是 P1。

### P3

#### [P3] 用错误文案当控制流：`rewind` 靠 `contains("不属于会话")` 判 404 — `crates/app/src/routes/runs.rs:128`

`truncate_from_message` 的 `anyhow::bail!("消息 {id} 不属于会话 {sid}")` 是唯一的机器可读信号，
路由层用 `msg.contains("不属于会话")` 分辨客户端错误与 500。改一次文案，这个判据立刻失效：
客户端错误变成 500「服务端内部错误」，用户看到"服务器坏了"，而且**任何测试都不会红**
（除非有人专门断言 404）。修法：让 `truncate_from_message` 返回自定义错误类型，路由层 `downcast_ref`。

#### [P3] `retry_run` 把 DB 故障压成 409「会话忙」— `crates/app/src/routes/runs.rs:361`

`create_run_if_idle` 的 `Err` 一律 `CONFLICT`。它同时覆盖两种情况：会话已有活跃任务（确实是 409）
与 DB 故障（应该是 500）。后果：DB 抖动时用户看到「会话已有任务在运行」，按提示等下去永远等不到。
修法：按消息或错误类型分流（`create_run_if_idle` 的"已有活跃任务"分支可返回专用错误）。

#### [P3] `prune_run_control_keys` 的 LIKE 前缀未转义 `_` — `crates/app/src/db/runs.rs:494`

`key LIKE ?1 || '%'` 中前缀 `recover_attempt:` / `cancel_requested:` / `blocked_ask:` 都含 `_`，
而 `_` 在 LIKE 里是"任意单字符"通配。当前无实际危害（这些前缀专有），但判据比意图宽：
将来任何形如 `recoverXattempt:<id>` 的键会被误删。修法：前缀里的 `_` 用 `ESCAPE` 子句转义，
或改用 `substr(key,1,length(?1)) = ?1`（无通配语义）。

#### [P3] 会话列表硬上限 500、无分页、无替代入口 — `crates/app/src/db/sessions.rs:587`

`list_sessions_with_runs` 是 `ORDER BY updated_at DESC LIMIT 500`，而 `GET /api/sessions/:id` 已被删除
（`routes/table.rs` 的注释写明理由：列表 DTO 已够用）。于是第 501 个会话起，**在界面上永久不可达**：
侧栏看不到、也没有按 id 直达的读端点，只能靠 URL 里手拼 `/api/sessions/:id/messages`。
修法：给列表加 `offset`/`before` 参数，或恢复一个按 id 读元数据的端点。
判据：这不是容量问题而是可访问性问题，用户换工作区换得勤就会命中。

#### [P3] `run_dispatch` 把"读库失败"与"任务不存在"抹成同一个分支 — `crates/app/src/agent/mod.rs:99`

````rust
let Ok(Some(run)) = state.db.get_run(&run_id) else {          // mod.rs:99
    tracing::warn!(run = %run_id, "任务不存在，跳过执行");
    return None;
};
````
`Err`（DB 故障）与 `Ok(None)`（真不存在）落到同一条日志「任务不存在」。DB 抖动时任务静默不执行
（停在 pending，靠下次重启恢复），而日志把排查方向指错。这正是 `代码质量基线`「把读不到和确实是空
抹成同一个值」的形态。修法：拆成 `Ok(None)` 与 `Err(e)` 两个分支，后者 `error!` 并如实说明。

#### [P3] 流式帧裁剪是每个 run 的 O(n²/64) — `crates/app/src/db/runs.rs:514` + `db/storage.rs` 的 `cap_active_run_events`

`append_run_event`（runs.rs:514）每 64 条（按全局 `seq % 64`）跑一次
`DELETE WHERE id NOT IN (SELECT id … ORDER BY id DESC LIMIT 2000)`。一次 1.2 万 token 的输出
≈ 1.2 万条 `block_delta` → 约 190 次扫描、平均扫 6000 行，全部在**同一把 `Mutex<Connection>`** 下
（见架构观察 A1）。单 run 尚可，多会话并发流式时放大。修法：改成按水位裁剪
（记住上次保留边界，`DELETE WHERE id < boundary`），或把裁剪节流按 run 计数而不是按全局 seq。

#### [P3] `notice` 事件的块 id 与"重放还能再见到它"的注释不符 — `frontend/src/live/reduce.ts:285`

`reduce` 的 notice 分支注释写"重放（切会话 / F5）时会按 seq 顺序原样再见到它"，但
`ChatEvent::Notice` 在服务端**明确不落库**（`event.rs` 的 Notice 文档："也不落库"）。
于是 F5 后这些宿主提示消失，只有"没有活跃事件流时改写成 `kind=goal_notice` 的消息行"那一小类留下。
修法：要么把注释改成事实（"只在本轮事件流内可见"），要么真的落库。当前是**注释承诺了代码没做的事**，
下一个人会按注释去推理。

### 架构观察（不是缺陷，但决定 7x24 的上限）

#### A1 单连接 + 全局 Mutex，且同步调用直接落在 async worker 上

`Db { conn: Arc<Mutex<Connection>> }`（db/mod.rs:200 附近），所有方法同步。async 路径里直接 `self.lock()`：
`RunSink::emit` 每条事件一次 `append_run_event`（INSERT）+ 可能的 `update_run_phase`（UPDATE），
流式期是每 token 一条。于是**所有 DB 操作被一把锁串行化**，且这条链上的每一次写都占着一个 tokio worker。

作者已知并做了局部缓解（`VACUUM` 移入 `spawn_blocking`、`message_stats` 走 10 s TTL、删掉热路径上
逐 delta 的 UPDATE）。残余风险点是新增功能时**不会有任何门禁提醒**"你又往这把锁上加了一次同步调用"。
建议：把"async 上下文里允许的同步 DB 调用"写进 `AGENTS.md` 的实现落点表（像 `spawn_maintenance` 那样
点名允许的两三处），或给 `maintenance_round` 里所有 DB 调用统一走一个 `spawn_blocking` 包装。

#### A2 资源回收有 12 条以上独立路径，但"新增一类落盘/一张表"没有单一入口

已实现：spill 目录、tool-output 目录、paste 目录、日志轮转、终态事件、流式帧、工具图片、
`run_file_edits`、`run_execs`、恢复/停止/挂起提问键、孤儿活跃 entry、模型目录缓存。
每一条都对，但它们是**在同一条维护轮里逐项串起来的**（`boot::maintenance_round` + `Db::maintain_storage`），
而"新加一张表"的人要记得同时改两处。本轮就发现 `truncate_from_message` 漏了 `session_goals`
（见 P2）——正是这类漏项的现成例子。建议：给"派生表清单"一处声明（表名 + 归属列 + 回收判据），
由 `delete_session_rows` 与 `truncate_from_message` 共同消费。

## 四、查了并排除的（避免下一个人重复查）

| 疑点 | 结论与依据 |
| --- | --- |
| 局域网开关在运行期切换监听器会因「同端口不同地址」绑定失败，导致"拨开关不生效" | **排除**。实测（`.tmp/bind_probe.rs`，std `TcpListener`，Windows）：先绑 `127.0.0.1:47831` 再绑 `0.0.0.0:47831` **成功**；反向也成功；释放后重绑成功。`watch.rs::spawn_lan_supervisor` 的"先 bind 新的、成功才替换旧的"顺序在 Windows 上可行 |
| `Db::open` 里 `quick_check()?` 会在库损坏时让进程起不来（崩溃循环） | **排除**。`quick_check` 恒返回 `Ok(bool)`，损坏只写 `INTEGRITY_FAILED` → `/api/health` 报 `integrity_check_failed` + 503，进程照常启动 |
| `prune_stale_run_events` 的 `json_extract … IS NOT 1` 会误删 outcome 摘要 | **排除**。`terminal_payload` 写 `"outcome": true`，SQLite 的 `json_extract` 对 JSON `true` 返回整数 1，`1 IS NOT 1` 为假 → 保留；畸形 payload 经 `CASE WHEN json_valid` 求值 NULL → 被回收（正是意图） |
| `finish_run` 删 `run_events` 时会因畸形 payload 永久失败、锁死会话 | **排除**。已改成按 `run_id` 索引删除，完全不碰 JSON（runs.rs 的注释与实现一致） |
| `ask_user_question` 的等待没有上界 | **排除**。`wait_for_submission` 有 `tokio::time::sleep(timeout)` 分支；`setting_ask_timeout` clamp 到 10–86400 s；`MAX_PENDING_ASKS = 64`，满则拒绝新提问而不是驱逐 |
| `/api` 精确路径会绕过局域网鉴权门 | **排除**。路由表（`routes/table.rs`）没有 `/api` 精确路径；`auth::exempt` 只放行 `/api/auth` 与非 `/api/` 静态资源 |
| 前端 SSE 把服务端瞬时读失败当终态、永久停在"执行失败" | **排除**。`stream_retryable_error_payload` 不带 `terminal`，`reduce` 的 error 分支对 `retryable` 只清 retry 不动 status，`live.ts` 走快速退避 → 慢速自愈 |
| `surface_seq` 中值锚定会耗尽 f64 精度、导致插入顺序退化 | **部分排除**。`apply_compaction` 用 `min - 0.5`（减法，不会耗尽）；只有 `place_message_before`（p1 补写 carry，每次 run 一次）与 `backfill_dangling` 的逐条锚点走二分。同一锚点前需插约 50 条以上才触及 1 ulp，未见可达路径，故不列缺陷 |
| `serve_swappable` 的 5 ms 忙轮询会显著吃 CPU | **排除为缺陷，仅记成本**。无连接时每 5 ms 唤醒（≈17 万次/天），实测每次迭代是几次系统调用；`accept` 必须在锁内非阻塞取，作者的理由成立 |

## 五、修复优先级建议（按投入产出）

1. `finalize_panicked_run` 补三件（P1，改动 < 20 行，收益是队列不再卡死）
2. `decode` 的 GBK 判定改成整段（P2，改动 < 10 行，收益是消除一整类静默乱码）
3. `maintenance_round` 的 `if let Ok` 补 warn（P2，改动 3 行）
4. `truncate_from_message` 补 `session_goals`（P2，改动 1 行）
5. `prune_stale_entries` 两阶段化（P2，改动约 15 行，消除维护轮对热路径锁的占用）
6. P3 六条各自独立、可随手做

## 六、验证方式说明

- 本轮**只读**，未修改任何产品代码；未提交。
- 唯一一次实测是 `.tmp/bind_probe.rs`（`rustc -O` 编译后运行，输出三条 S1/S2/S3 结论），
  用于否定"局域网开关切换必然失败"的猜测；临时文件已按工作区约定清理。
- 各条发现的证据均为**代码机制**（调用链 + 判据 + 事务/锁边界），未依赖运行期日志推断，
  除 P1 那条引用了源码注释里记录的实测 panic 次数（`spawn_run` 的注释）。

## 七、覆盖率与未看区域（决定本报告可信度）

**已读（52 个文件，约 1.7 万行）**
Rust：`lib` `boot` `app` `state` `auth` `resident` `health/mod` `watch` `runner` `logging` `paths`；
`agent/{mod,run_loop,stream_round,tool_round,round_support,compaction,turn_budget,tool_results}`；
`runs/mod` `event`；`db/{mod,sessions,storage,schema,stats,runs,admin,messages(部分)}`；
`llm/{mod,stream}`；`tools/{spill,limit,exec/mod,shell}` `pipeline` `workspaces` `verification`；
`routes/{mod,respond,runs,table,files(1-200)}`；`goal/stop(80-260)`；`tools/fs(120-200)`。
前端：`api/sse.ts`、`live/reduce.ts`、`state/live.ts`。

**未看（按风险从高到低）**
1. `llm/http.rs`（696 行，请求体构造 / thinking 降级 / 图片编码）与 `llm/chat.rs`（重试阶梯）——
   本轮只从 `mod.rs` 与 `stream.rs` 读到它们的契约，未读实现。
2. `ask.rs` 主体（1033 行）：只读了常量与 `wait_for_submission` 的 select 分支，未读提交校验与并发分支。
3. `tools/fs` 主体（738 行）、`tools/edit`（814 行）、`tools/search`（629 行）、`tools/tasks`（835 行）：
   只读了 `resolve_path` 与截断口径。**写类工具的路径处理与任务表有界性未逐条核**。
4. `mcp/*`（约 1400 行）与 `plugins/*`（约 700 行）：热重载指纹、连接超时、工具名冲突检测全部未读。
5. `goal/{engine,manager,prompt,tool}`：只读了 `stop.rs` 的判定主体，续跑记账与预算未核。
6. `context/mod.rs` 主体（537 行）：只读了 `needs_compaction` / `compact` 的函数签名与部分注释，
   **压缩预算的实际算法未核**（这是"上下文被过早压缩/永不压缩"这类缺陷的藏身处）。
7. `db/migrations/mod.rs`：只读了文档描述的约束，未核链本身的连续性（有 `schemaVersion` 门禁把守，但门禁本身未验）。
8. 前端 195 个文件未读（`api/client.ts` 982 行、`features/thread/*`、`features/composer/*`、
   `state/*` 其余）。**前端只审了"事件 → 状态"这一条链**，渲染层、乐观插入、滚动与提示条均未审。
9. 61 个门禁脚本未审（`frontend/gates/*.mjs` 共约 1.4 万行）。本轮**没有验证任何门禁是否假绿**——
   这是本报告最大的空白：项目自称"每道门禁都有反向对照"，但那句自述本身未经本轮核对。

**本报告不能回答的问题**
- 压缩链路在真实长会话上是否正确（会不会过早压缩、摘要是否对齐前缀缓存）；
- MCP/插件热重载在文件被外部改写时是否真的差量、是否会泄漏连接；
- 前端渲染层是否与 F5 后重建完全一致（我核对了事件契约，没有核对 DOM 层）；
- 任何性能数字（未跑基准）。

## 八、修复状态（2026-12 第二轮：全部已修）

12 条发现全部落地修复，每条都带了**能变红的回归用例**（反向对写在用例注释里）。
两条架构观察（A1/A2）不是缺陷，未改动，保留在此供下次决策。

| # | 级别 | 发现 | 修法 | 回归用例 |
| --- | --- | --- | --- | --- |
| 1 | P1 | panic 收尾绕过队列推进/计数清理/目标结算 | `finalize_panicked_run` 补齐 `goal::engine::after_run`、`turn_budget::finish`、`settle_after_run`；sink 在 entry 释放前先取出 | `agent::tests::panic_收尾必须推进队列并清掉轮次计数` |
| 2 | P2 | 非 PowerShell shell 的 GBK 后缀被静默解成 `����` | `decode` 判据改为**整段**合法 UTF-8（合法时零拷贝借用） | `tools::exec::tests::decode_纯ASCII前缀后的GBK中文不静默乱码`、`decode_尾部截断在多字节字符中间不误判` |
| 3 | P2 | `prune_stale_entries` 持锁做 DB IO | 两阶段：锁内只取键名 → 锁外查库 → 短锁删除（删除前重查一次） | 行为不变，由既有 entry 回收用例覆盖 |
| 4 | P2 | 维护轮 `distinct_session_cwds` 失败静默跳过 | 补 `warn!`，与相邻的 `pins::load` 同形 | 日志路径（无机械门禁） |
| 5 | P2 | 回退历史不清 `session_goals` | `truncate_from_message` 事务内补 `DELETE FROM session_goals` | `db::tests::回退历史同时清掉会话目标` |
| 6 | P2 | 验证门禁的 blocked 逃生口自报即放行 | `run_execs` 加 `ok`（schema v14 + 迁移步）；blocked 要求至少一条**尝试**（`ok=0`） | `verification::tests::blocked必须有尝试痕迹才放行`、`db::run_execs::tests::失败也算尝试但只有成功构成证据` |
| 7 | P3 | `rewind` 靠 `contains("不属于会话")` 判 404 | 新增 `db::MessageNotInSession` 类型化错误，路由 `e.is::<…>()` | 既有回退用例 + 类型判据直接可见 |
| 8 | P3 | `retry_run` 把 DB 故障压成 409 | 新增 `db::SessionBusy` / `SessionGone`，retry 与 chat 两处按类型分流 409/404/500 | 类型化错误由用例 `db::tests::会话被删后不得再为它建run` 覆盖 |
| 9 | P3 | `prune_run_control_keys` 的 LIKE 前缀含 `_` 通配 | 改 `substr(key,1,length(?)) = ?`（无通配语义） | `db::tests::控制键前缀不得把下划线当通配` |
| 10 | P3 | 会话列表硬上限 500、第 501 条起不可达 | `list_sessions_with_runs(limit)` + `GET /api/sessions?limit=`（夹到硬上限 5000）；侧栏底部「显示更早的会话」 | `routes::tests::会话列表可以按limit多要` |
| 11 | P3 | `run_dispatch` 把读库失败与任务不存在抹成同一分支 | 拆成 `Ok(None)`（warn，「任务不存在」）与 `Err`（error，“任务仍停在 pending”） | 日志路径（无机械门禁） |
| 12 | P3 | 流式帧裁剪是单 run O(行数²/64) | 改成**按边界删**：倒序数出第 CAP+1 条 id，`DELETE … id < boundary` | 既有 `畸形事件不得让流式帧裁剪失败` + 窗口语义不变 |
| 13 | P3 | `notice` 注释声称 F5 后还在 | 注释改成事实：**仅在活跃 run 的事件流内可见**，终态后由 `kind=goal_notice` 消息行承载 | 注释类修正（无门禁） |

**顺带同步的事实**：`SCHEMA_VERSION` 13 → 14（`.coder/rules/数据库升级.md`、
`.coder/rules/规则与记忆时效性.md`、`docs/DESIGN-db-upgrade.md` 均已更新）；
`.coder/memory/数据与回收.md` 补了两条（回退是第二条删除路径、`cap_active_run_events` 按边界删）。

**验证**（本轮实跑）：
- `cargo test -p app --lib` → **1194 passed / 0 failed / 5 ignored**
- `cd frontend && npm run typecheck` → 0
- `cd frontend && npm test` → **909 passed / 85 files**


## 八、第二轮补审（针对「审查不完整、执行力度不够」）

第一轮把整库压缩成「一条主路径走穿」，只读了生产 Rust 的约 31%（52/169 文件）、
前端的 1.5%（3/199）、门禁的 0%（0/61）。那是抽样，不是审查。本节补的是：
**先算清规模，再逐模块落覆盖账本**，并把第一轮完全没碰的几处核心路径读掉。

### 8.1 规模（用脚本算的，不是估的）

| 面 | 文件 | 行数 | 第一轮覆盖 | 本轮新增 |
| --- | --- | --- | --- | --- |
| Rust 生产 | 169 | 51,678 | 52 文件（≈31%） | +6 个模块 |
| Rust 测试 | 79 | 42,409 | 未单独统计 | 未读 |
| 前端 src | 199 | 45,981 | 3 文件（≈1.5%） | +4 文件（live 层） |
| 前端门禁 | 61 | 16,147 | **0** | **仍为 0** |

口径：`crates/**/*.rs` 排除 `tests.rs`/`tests/`；`frontend/src` 含 ts/tsx/css；行数用 `(Get-Content).Count`
（不用 `Measure-Object -Line`，它跳空行）。

### 8.2 本轮读掉的六块，与判定

| 模块 | 核的判据 | 判定 |
| --- | --- | --- |
| `frontend/src/live/{finalize,runEnd,runCue}.ts` | 「终态到达 → 权威重拉**落地**之后才清 live」（不造本地行） | **实现与规则一致**。`finalize.ts:51-64` 有 `landed` 判据：`refetchQueries` 后查 `getQueryState().error == null`，失败就保留 live。第一轮怀疑的「`done` 无权威全文不回拉」**排除**：重拉由任意终态触发，与有无 `text` 无关 |
| `frontend/src/live/reduce.ts` | I1/I4/I8 三条不变量 | 一致。`done` 分支无权威全文时只改 status（不覆盖正文），`seq` 回退帧在 `reduce` 入口丢弃 |
| `crates/app/src/context/mod.rs` | 「缩小校验」与「消息组不切分」 | 一致。`:440` `if summary_tokens >= dropped_tokens { bail! }`，注释说明了为什么宁可降级为硬裁剪 |
| `crates/app/src/tools/tasks/mod.rs` | 锁序（`tasks` → `inner` 是否单向）、驱逐是否在同一临界区 | **单向，无 ABBA**。`retain_recent` / `list_snapshots` / `stats` / `kill_by_session` 全在持 `tasks` 锁时取 `inner`，反向取锁的调用点不存在；`finish` 的回调在释放 `inner` 之后才触发 |
| `crates/app/src/mcp/mod.rs` | 全局指纹不得下沉到每个根 | 一致，理由写在字段注释里（下沉会导致同一个全局文件对账 N 次、前 N-1 次白跑） |
| `crates/app/src/llm/chat.rs` | 超时是否覆盖响应体读取、重试阶梯是否单一实现 | 一致。`chat_full_with` 的 timeout 包住 `post_chat_request` **和** `resp.text()`；阶梯只有 `RETRY_DELAYS_SECS` 一处 |

**这六块的结论是「没有新增缺陷」，而这恰恰是个警告信号**：它们都是被反复补过、注释里有
事故日期的核心路径（`finalize.ts` 写着 2026-11-25 的改动理由、`reduce.ts` 写着 2026-10-29 的归一）。
挑这些地方深读，产出一定好看；真正没读过的是 `llm/http.rs`（697 行请求体构造与降级）、
`tools/{fs,edit,search}` 主体（2,180 行写类工具）、`ask.rs` 主体（1,034 行）、
前端渲染层 190 个文件——**下一轮的预算应该压在没读过的地方，而不是继续复习核心路径**。

### 8.3 新增架构观察 A3：同一判据两种去重形态

`runCue.ts:12` 的 `playDoneCue` 用单值 `lastCuedRunId` 去重；同一次收尾的另一个信号
`signalRunEnd`（`runEnd.ts`）用**有界集合**（`MAX_SIGNALED = 64`），且注释明确写了为什么不能只记
最近一条：「A、B 交替到达会把上一次挤掉，导致同一条 run 再被轮询看到时又记一次未读」。

两条信号面对的是同一个判据（这条 run 的收尾是否已经报过），实现却一个单值、一个有界集。
**不列为缺陷**：终态后 `slowHeal` 立即 return、`live` 在重拉落地后被 `end()` 清空，
本轮构造不出「同一 run 在 `lastCuedRunId` 被别人覆盖之后再次求值」的真实序列。
但它是一处确定的漂移风险：将来任何给 `useFinalize` 加依赖的改动，都会先在这里响第二遍。

### 8.4 本轮**没做**的事，以及卡在哪

- **9 个文件被并发的修复任务占用**（`agent/mod.rs` `boot.rs` `db/{mod,messages,types,runs}.rs`
  `routes/runs.rs` `runs/mod.rs` `tools/exec/mod.rs`），全部在工作区里有未提交改动。
  本轮不读它们的当前内容、不编译、不跑测试、**不做反向对照**——在活工作区里「改坏再还原」
  等于用工整的旧内容覆盖别人的未提交改动，且这种损失不报错。
- **61 道门禁仍然是 0 道被验证过**（与第一轮同一空白）。本轮只确认了「上一轮说这是最大空白」
  这件事本身没有变化；「每道门禁都有反向对照」依旧是未验证的自述。
- 未触及：`llm/http.rs`、`tools/{fs,edit,search}/mod.rs` 主体、`ask.rs` 主体、
  `goal/{engine,manager,prompt/tool}.rs`、`db/migrations/mod.rs`、前端除 `live/` 外的 190 个文件。

### 8.5 覆盖账本（逐模块，按风险从高到低）

| 模块 | 状态 | 缺口 |
| --- | --- | --- |
| `llm/`（3,193 行 / 8 文件） | 部分 | `http.rs` 与 `reply.rs` 主体未读（请求体构造、thinking 降级、图片编码） |
| `tools/`（5,782 行 / 14 文件） | 部分 | `fs` `edit` `search` 主体、`ask` 交互路径未读 |
| `ask.rs`（1,034 行） | 仅常量 | 提交校验、并发分支、超时 clamp 未核 |
| `frontend/src`（190 文件） | 仅 live 层 | 渲染、乐观插入、滚动、提示条未审 |
| `frontend/gates`（61 / 16,147 行） | **未读** | 全部；反向对照一道未做 |
| `goal/`（3,601 行 / 7 文件） | 仅 `stop.rs` | `engine` / `manager` 续跑记账与预算未核 |
| `mcp/` + `plugins/`（3,322 行） | 结构级 | 热重载指纹、连接超时、工具名冲突检测未逐条核 |
| `db/migrations/` | 仅文档 | 迁移链连续性未核（有 `schemaVersion` 门禁把守，门禁本身未验证） |
| `agent/` `db/` `runs/` `routes/` | 第一轮已读 | 当前正在被修改，本轮基线不可用 |

### 8.6 结论（两轮合并后的排序建议）

严重程度分布未变：**P1 1 条、P2 5 条、P3 6 条、架构观察 3 条，本轮无新增缺陷**。

按「修完能消除多少不确定性」重排，前三仍是第一轮那三条（panic 收尾、GBK 整段判定、
维护轮 `if let Ok` 补 warn）——注意前两条**正在被并发任务修**，应用前需复核工作区版本。

本报告仍不能称为「完整审查」：覆盖约 33% 的 Rust 生产代码、1.5% 的前端、0% 的门禁。
它是一份**有账本的抽样审查**——相比第一轮的改进是账本可核对、缺口被点名、
以及第一轮漏掉的「前端 live 层与压缩算法」已核。
