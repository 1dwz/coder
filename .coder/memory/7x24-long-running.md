---
description: 7x24 长期运行的资源有界性
---
# 7x24 长期运行的资源有界性

适用条件：本服务器被当作长期不间断运行（7x24）的进程，而不是「跑一次就重启」的短命进程。任何新增的进程级长期存活资源都适用本文件的结论。

## 已确立的范式（新增同类代码必须复用）

### 后台任务注册表的有界性

- 位置：`tools/tasks/mod.rs::TaskManager`。
- 双规则淘汰（缺一不可）：
  1. 时间窗口：终态任务在 `TERMINAL_KEEP_MS`（1 小时）后驱逐；
  2. 总量上限：终态任务数超过 `MAX_TASKS`（400）时按 `ended_at` 升序淘汰最旧者。
- 运行中（`status == "running"`）的任务**绝不驱逐**。
- 淘汰在 `create` 开头调用（`retain_recent`），而非后台定时器：注册表只在创建时增长，「增长前先修剪」即足以把驻留量钉在上限附近，无需额外常驻任务。
- 结论依据：此前该表只有 `insert` 无任何删除路径，单任务输出缓冲上限约 2MB，长期运行必然 OOM。

### 长定时器的可取消性

- 问题：看门狗原先 `sleep(timeout)` 后才检查状态，任务早已结束时仍空睡满 timeout（最长 24h），定时任务数量随历史任务数累积。
- 解法：任务持有 `tokio::sync::watch::Sender<bool>`（`Task.done`），终态时 `send(true)`，看门狗 `select!` 等待它。
- **必须用 `watch` 而非 `Notify`**：`Notify` 只唤醒「已在等待」的一方，若任务在看门狗首次 await 之前就结束，通知会被错过；`watch` 的值会被记住，天然覆盖该竞态窗口。看门狗首次进入时应先 `*rx.borrow()` 查一次。

### 落盘文件的周期性回收
- 问题：`%TEMP%/coder-shell-tool/out-*.txt`（命令输出落盘）与 `<会话cwd>/.coder/tmp/paste*.txt`（大文本粘贴）原先都只在 `bootstrap` 清理一次——对不重启的进程等于没有清理。
- 解法：`main.rs::spawn_maintenance` 周期任务（每 5 分钟 `MAINTENANCE_INTERVAL_SECS`=300，保留 24h `MAINTENANCE_KEEP_SECS`）统一回收。
- 新增临时落盘必须接入该任务。清理函数做成「传入 cutoff 的纯函数」（`purge_spill_in` / `purge_paste_in`），便于用可控 cutoff 覆盖过期/未过期两侧边界。
- **被回收的 cwd 必须多源收集，不能只取现存会话**（易漏，2026-09-15 实测修正）：
  维护任务原先只遍历 `db.list_sessions_with_runs(false)` 拿 cwd。若产生 paste 文件的会话**被删除**
  （`DELETE /api/sessions/:id` 会级联删掉 sessions/runs 行），或用户换了工作目录，
  该 cwd 就再也不出现在这个列表里 → 其 `.coder/tmp` 下的过期 paste 文件**永不被扫**，磁盘单调增长。
  实测（回归测试 `routes::tests::paste回收不能只依赖现存会话的cwd`）：删除会话后该 cwd 列表为空。
  - 正确口径（`main.rs::spawn_maintenance`）：现存会话 cwd **∪** `pins::load`（置顶工作区）**∪** `std::env::current_dir()`，
    再 `sort + dedup` 后逐个 `cleanup_paste_dir`。
  - 三条来源都有界：置顶列表由用户手工维护，当前工作区恒为 1 个；每轮只做一次目录枚举 + 按 mtime 删除，不随运行时间增长。
  - `runs` 表**不存 cwd**，会话删除后无 DB 残留可查，故不能靠「查库补 cwd」，必须靠上述兜底来源。
- 回归测试钉住两条：`paste回收不能只依赖现存会话的cwd`（证明删除会话后 cwd 不再被枚举）、
  `维护收集的cwd需多源以覆盖孤儿工作区`（证明多源收集后 live 与 orphan 都能被回收）。

### 数据库空间在运行期的回收

> 机制细节（`auto_vacuum` pragma 陷阱、`incremental_vacuum` 为何是 no-op、回归测试名）
> 归 `.coder/memory/database-schema.md`「空闲页回收（踩过的坑）」；WAL 丢失风险归
> `数据库丢失取证.md`。本节只记**运行期调度契约**。

- 问题：`reclaim_free_pages` 原先只在 `Db::open`（启动）调用。SQLite 删除行只把页标为空闲
  （`freelist_count`），**文件不会自己变小**；WAL 的自动 checkpoint 也只合并、不缩小 `-wal`。
  因此长期不重启的进程，删数据后磁盘占用不下降。
- 解法：抽出公开入口 `db/mod.rs::reclaim_free_pages_on`，启动期与运行期共用；新增
  `Db::maintain_storage`，由 `spawn_maintenance` 每轮在 `spawn_blocking` 中调用。
- 必须放在**阻塞线程池**：`VACUUM` 重写整库并长时间持写锁，直接在 async 任务里执行会卡住所有事件写入。
- 必须显式 `PRAGMA wal_checkpoint(TRUNCATE)`，且**每个返回分支都要做**（含 `freelist_count == 0`
  的 early-return）——WAL 是否膨胀与空闲页数量无关。
- 阈值 `VACUUM_FREELIST_RATIO = 0.25`：空闲页占比低于 25% 时不做 VACUUM（留空间给后续插入复用更划算）；
  空闲页为 0 时是两次 PRAGMA 读的廉价 early-return，可放心高频调用。

### 健康自省

- 位置：`health/mod.rs::snapshot`，路由 `GET /api/health`。
- 指标：`status`、`uptime_secs`、`rss_bytes`、`db{ok,main_bytes,wal_bytes,shm_bytes,total_bytes,active_runs}`、`runs.active_entries`、`tasks{total,running}`、`autopilot{terminal_tasks}`、`residents{total,omitted,list[]}`、`catalog{ok,updated_at,age_secs,models,raw_total}`（不参与 `status` 判定，见 `.coder/memory/模型目录与自动填充.md`）。
- 进程起始时刻用 `health::mark_start()` 在 `bootstrap` 记录（幂等），使 uptime 从服务启动算起而非首次探测算起。
- **DB 探针失败必须返回 503**（`status: "degraded"`），不得返回 200：否则外部 watchdog 无法区分
  「健康」与「活着但不可用」。降级条件：DB 探针失败、完整性校验 `Some(false)`、
  插件 `failed > 0`、**MCP `failed > 0`**（idle/lazy 未连不算 failed）。
  护栏：`health::tests::mcp失败时快照降级`。
- **`degraded_because`（判据码数组）是这份报告能指导行动的前提**（2026-09-25 补）：
  `db_probe_failed` / `integrity_check_failed` / `mcp_failed` / `plugins_failed`，
  正常时是空数组（不是缺字段——前端要能区分「健康」与「旧服务没这个字段」）。
  起因是实测：本机 `ida-pro-mcp` 配置指向一个不存在的可执行文件，于是 `/api/health`
  **永远** 503 `degraded`，而报告上只有 `"degraded"` 一个字 —— 分不清「数据路径坏了要立刻处理」
  与「少一批外部工具，进程本身好好的」，而**要不要重启进程恰好只取决于这个区分**。
  护栏：`health::tests::健康时降级判据清单为空数组` + 三个降级用例各断言自己的码。
  消费侧：`storageStats.js::degradedText` 把码翻成带「该做什么」的人话，填进总体状态行的 hint
  （未知码原样报出，缺字段才退回旧文案）。
- **`mcp.failed_detail` / `plugins.failed_detail`：点名比计数有用**（2026-09-25 补）：
  `[{name, error}]`，两个管理器各加 `failed_summaries()`，**排序与口径与各自 `health_stats()` 一致**
  （MCP 含 disabled、插件只算启用）——否则「名字数」与「failed 计数」自相矛盾。
  上限两处都要有：`/api/health` 被看门狗高频轮询，而失败原因可能是整段 stderr
  （rmcp 的握手错误实测就有几百字符），所以**条目 ≤20、原因 ≤200 字符并补 `…`**；
  截断标记不能省，否则读者以为原因就这么短。
  护栏：`health::tests::失败详情按条目数与原因长度设限`（内含「构造的字符串必须真的超限」
  这条自我校验，防止用例因为上限被调大而悄悄变成恒真）、`mcp失败时快照降级` 断言名字数组
  与 `failed` 计数同源同数。消费侧 `storageStats.js::withNames` 把它拼成「失败的是：xxx」，
  **旧服务缺字段时退回笼统说法且不得显示成「没有失败项」**（读不到 ≠ 没有）。
- Windows 下 RSS 经 `GetProcessMemoryInfo`（`windows-sys` 的 `Win32_System_ProcessStatus` + `Win32_System_Threading` 两个 feature）；非 Windows 返回 0。

### 常驻任务的自愈与存活读数（`resident` 模块，2026-10-06 新增）

适用条件：新增或改动 `main.rs` 里任何一个常驻循环（周期维护 / MCP 热重载 / 插件热重载 /
局域网监听），或在 `/api/health` 上增加读数时。

- **五个常驻循环必须经 `resident::drive` 驱动**，不得再写裸 `tokio::spawn(loop { … })`。
  （maintenance / mcp_watch / plugin_watch / lan_supervisor / **spec_kit_refresh**；后者见 `spec-kit-默认模式`）
  裸写法对「返回 `Result` 的失败」有处理，但**真 panic 无人接管**：一次 panic 就让该任务
  永久消失，此后落盘回收/配置热重载/监听切换全部静默停摆，而 `/api/health` 仍报 `ok`。
- `drive` 把每轮循环体包进 `AssertUnwindSafe(..).catch_unwind()`：单轮 panic 只记数、
  不扩散，下一轮照常执行。**每个调用点的循环体请抽成独立函数**（如
  `maintenance_round`），使隔离边界恰好是「一轮」。
- 心跳取「**成功完成**」而非「开始执行」（`complete_round` 只在 `Ok(())` 分支调用）：
  按「开始执行」记的话，一个每轮都 panic 的循环会一直显示为健康。
- 停摆判据 `age_secs > interval_secs × 3`（`STALL_TICK_MULTIPLE`）：取 3 是为容忍
  `VACUUM` 重写整库、磁盘繁忙、休眠唤醒后的首次 tick。太紧会把正常长轮次报成停摆，
  从而训练出「这个红可以忽略」的习惯。
- 任一任务 `stalled` → `/api/health` 的 `degraded_because` 含 `resident_stalled`。
  消费侧 `frontend/src/storageStats.js` 把它翻成「需重启进程」，并在存储卡片单列一行
  （`residents.list` 缺失时显 `—` 而非 `0`，且不报警：读不到 ≠ 没有停摆）。
- **注册表挂在 `AppState.residents` 而非进程级 static**：测试并发装配多个 `SharedState`，
  进程级读数会互相覆盖而让「断言某任务停摆」的用例随机红（`Db` 完整性读数踩过同一坑）。
- 构造停摆态测试用 `ResidentRegistry::backdate_for_test`（`cfg(test)` 专用），
  不要「注册一个短间隔任务再真等 3 秒」：700+ 用例的套件不值得为一条断言付这个时间。
- 反向对照：把 `drive` 里的 `catch_unwind` 去掉 → `drive在单轮panic后继续执行后续轮次` 红；
  把 `resident_stalled` 从 `health::snapshot` 的 `reasons` 拿掉 → `常驻任务停摆时快照降级` 红。

### 健康读数的**消费侧**（2026-09-25 补，做 UI 卡片时踩到）

- 读数是给人看的，但**降级时端点返回 503**（这是给 watchdog 的正确契约，别改）。
  任何按「非 2xx 即失败」处理的前端封装，都会**恰好在服务器最不正常的时候什么都看不到**。
  `api.js::getHealth` 因此刻意绕开通用的 `api()`：能解析出 JSON 就算取到了，
  状态由 `status` 字段表达；拿不到可读响应体才算失败。护栏：
  `storageStats.test.mjs` 的「降级时的 503 仍要交出读数」。
- 界面上的读数必须带**判据**而不是裸数字（`wal_bytes > main_bytes` 是瞬态还是危险，
  只有写判据的人知道）；投影逻辑在 `frontend/src/storageStats.js`（纯函数、有单测）。
- **「读不到」一律显示 `—`，不得显示 0**。后端刻意用 `null` 区分故障与健康值
  （`active_run_count` / `message_stats` 那一类），界面抹平它就是伪装健康。
- 只在进入对应分区时拉一次 + 手动刷新，不进全局轮询：容量是趋势读数，不是秒级状态。
- 入口：**设置 → 存储**（导航徽标只在有项需留意时出现，避免常驻红点＝见红麻木）。

### 「上游是不是坏了」只能用被动读数回答（2026-09-25）

起因：当天两次 run 因为网关返回 `HTTP 200 + {"error":{"type":"api_error"}}` 而失败，
而我**没有任何地方能提前看到**这件事 —— 只能提交一个任务、等它失败、再去 curl 网关确认。
一台 7x24 的服务器不该靠「先失败一次」来发现外部依赖坏了。

补的读数：`/api/health` 的 `llm.last_call`（+ `age_secs`），内容是真的最近一次**已结束**的
LLM 调用：`{ok, mode, model, attempts, error}`。三条设计决定各自是被现实逼出来的：

- **不做主动探测**。直觉方案是健康页顺手 `GET {base_url}/v1/models`，但实测：
  上游 chat 连续报错的同一时刻，`/v1/models` 仍返回 **200**。拿它当信号等于
  **把红说成绿** —— 比没有读数更糟。所以只报告「上一次真的发生了什么」。
- **不参与 `status` 判定**。这条读数是历史事实，只会**被下一次成功盖掉**，不会自己消失；
  接进降级判据后，上游早已恢复的服务器会长期停在 `degraded`，
  于是 watchdog 学到「这个红可以忽略」。护栏用**先记一条成功再取基线**的方式做，
  否则「before/after status 相同」可能只是两边都红（假护栏）；
  反向对照：把 `!ok` 接进 status → 该用例变红。
- **`mode` 必须区分 `chat` 与 `stream_setup`**。流式调用在 `retry_with_backoff` 里
  「成功」只到**建立阶段**为止（正文失败走返回通道），所以界面写「已连通」而不是「成功」。
  前端按值映射（`LLM_MODE` 表 + 未知模式兜底「已结束」），并加了跨语言契约用例：
  从 `llm/mod.rs` 解析 `impl CallMode` 的字面量集合，与 `LLM_CALL_MODES` 双向比对
  —— 只断言「前端包含这些值」是不够的，第一版就是这么写的，结果它因为
  前端压根没出现过 `'chat'` 这个字面量而**正确地变红**（当时的实现是
  「非 stream_setup 就当整次成功」，等于给未来新增的模式发了假绿灯）。

实现上两点值得记：
- 进程级 `static LAST_LLM_CALL` 会被并行用例互相盖掉，所以提供了
  `llm_record_lock()`（tokio 异步锁，标准库 guard 跨 `await` 会被 clippy 判隐患，
  同 `health::INTEGRITY_TEST_LOCK` 的理由）。**任何**写入或断言这条读数的测试都要拿它。
- 错误片段入库前 `redact_secrets` + 截断（180 字符）：它会出现在健康页与日志里，
  而网关的错误正文常原样回显请求头。

### autopilot 终态任务与结果文件的有界性

- 问题：`autopilot_tasks` 只在建任务时 INSERT、`<数据目录>/autopilot/<task_id>.json` 只在终态写入，**二者原先都没有任何删除路径**（实测：全仓库无 `DELETE FROM autopilot_tasks`、无对应 `remove_file`）→ 长期运行磁盘与表行数无界增长。
- 解法：`autopilot/mod.rs::retain_terminal_db`（`retain_terminal` 是其薄包装）由 `spawn_maintenance` 每轮调用，保留最近 `TERMINAL_TASKS_KEEP = 100` 条**终态**任务（done/failed/cancelled），其余连同行 + 结果文件一起回收。
- 上限取 100：与 `db_list_tasks` 的展示 `LIMIT 100` 一致——更旧的记录除占空间外无消费者。
- **只删终态**：running 的行与文件是外部脚本正在轮询的活口，删掉会让轮询方永久阻塞（见 `write_result_file` 文档）。
- **先删文件再删行**：若中途失败，下次维护仍能凭行重新定位文件；反之文件成孤儿无引用。
- **按 id 精确删除**，不要「再跑一次 OFFSET 子查询」：两次查询之间若插入新任务，OFFSET 窗口会移动而删到不该删的行。
- 清理函数抽成 `&rusqlite::Connection` 的纯函数（`prune_terminal_tasks`），便于不构造 `SharedState` 就做单测。
- 观测：`/api/health` 新增 `autopilot.terminal_tasks`（终态行数）。超过 100 即说明回收未生效。

### 活跃 run 事件日志的有界性

- 位置：`db/mod.rs`（`ACTIVE_RUN_STREAM_CAP` / `STREAM_PRUNE_STRIDE` /
  `cap_active_run_events`，由 `append_run_event` 节流调用）。
- 问题：`run_events` 的流式帧（`delta` / `block_delta`）逐 token 写入且**只增不减**——
  `finish_run` 只管终态，`prune_stale_run_events` 显式排除活跃 run。实测单个活跃 run
  积累 **23,832 行 / 2.5 MB** 并持续增长。
- 解法：只裁流式帧的旧行，保留全部结构性事件；上界 `2000`，节流步长 `64`。
- **为何裁了不丢内容**：`block_done` 携带整段完整正文，前端**覆盖式**写入
  （`{...current.data, ...ev.data}`），因此断开重连错过旧 delta 仍能重建完整视图。
- 「增长前先修剪」而非后台定时器：与 `TaskManager::retain_recent` 同一范式
  （注册表只在追加时增长，追加时修剪即可把驻留量钉在上限附近）。
- 回归测试：`活跃run流式帧有上限且保留结构性事件`、`裁剪流式帧后seq仍单调且重放不丢结构事件`。

### 运行中补入输入（`run_inputs`）的有界性

- 位置：`db/mod.rs::finish_run`（终态事务内 `DELETE FROM run_inputs WHERE run_id=?1`）。
- 问题：`run_inputs` 是「运行中补入输入」的落库副本，只在**活跃 run 的崩溃恢复窗口**里有
  消费者（`take_pending_run_inputs` 供 `run_dispatch` 重放）。但 `mark_run_input_consumed`
  只置 `consumed=1`、**从不行删**，于是每个长命会话「插入过几次输入」就永久累积几行。
- 终态后的两类条目都是死重：已注入的正文早已作为 user 消息进 `messages`（副本纯冗余）；
  未注入的该 run 再也不会恢复，永远没人消费。
- 解法与重型事件日志同一处、同一事务：`finish_run` 里删掉该 run 的 `run_inputs` 行。
  与事件清理共享「终态即回收」的时机，不需新增定时器。
- **回收的是副本，不是消息**：`messages` 里那条 `kind='input'` 的 user 消息不受影响
  （回归测试断言 `load_history` 仍能看到正文）。
- 回归测试：`终态回收运行中补入的输入副本`（含「活跃窗口内未回填条目仍可重取」的假阳性护栏）。
- **活跃窗口也必须有上限**：`Db::MAX_INPUTS_PER_RUN = 100`。`POST /api/runs/:id/input` 是
  LAN 可达无鉴权端点，inbox / `run_inputs` 若无上限即可在终态前把内存和磁盘灌满。
  超限返回 `InputFull` → HTTP 429。inbox 与 DB 两侧都拦（先 inbox 再 INSERT）。

### `subagent_runs` 与子代理子会话的有界性（2026-09-16 已处理）

- 位置：`db/mod.rs`（`delete_session` 的级联 + `prune_orphan_subagent_runs`，
  由 `Db::open` 与 `maintain_storage` 调用）。
- 问题：每次 `spawn_subagent` 写一条 `subagent_runs` 并建一个**真实子会话**（含
  messages / runs / run_events）；两者**此前都无删除路径**（全仓库无 `DELETE FROM subagent_runs`），
  长期运行下无界增长。实测 31 行里 **26 行的父会话已被删除**（纯死重）。
- **不能盲删行的原因**：`list_sessions_with_runs` 用
  `s.id NOT IN (SELECT session_id FROM subagent_runs ...)` 把子会话从主侧栏剔除。
  只删记录 → 子会话失去标记 → **作为普通会话冒到主侧栏**（功能回归）。
- **解法（两处，缺一不可）**：
  1. `delete_session` 级联：先删「本会话派生 / 本身是」的子会话自身
     （`session_id=?1 OR parent_session_id=?1` 两处引用都要收），**再**删 `subagent_runs` 行。
     顺序不可颠倒（见上）。抽成 `delete_session_rows` 复用。
  2. `prune_orphan_subagent_runs`：只回收**父会话已不存在**的终态记录，并**连子会话一起删**。
     上限 `SUBAGENT_ORPHAN_SWEEP_MAX = 200`/轮。
- **为何只收「父会话已不存在」的**：`Db::subagent_token_totals(parent_session_id)` 按父会话
  聚合子会话 token 消耗（顶栏「含子任务的累计消耗」）。父会话还在时删记录会让历史统计变小
  ——那是功能回归。父会话没了，该聚合再无可达入口，记录纯死重，删除零副作用。
- **只删终态**（done/failed/cancelled）：running 行是活口。
- 回归测试：`删除会话级联清理子代理引用且不留孤儿子会话`、
  `周期维护回收孤儿子代理记录并连子会话一起删`。

#### `pending` 行是同一条边界上的坑（2026-09-16 已处理）

- **`recover_stale` 必须同时收 `pending` 与 `running`**（判据：
  `WHERE status IN ('pending','running')`），只收 `running` 会漏。
- 为什么 `pending` 会残留：`subagent::run_single` 先 `db_insert_run`（status=pending）、
  再 `db_save_run`（status=running、attempts=1）。这两步之间的窗口**正是**进程被强杀
  （看门狗自迭代重启、断电）的高发点——本项目的运行方式本身就是「杀旧进程换新二进制」，
  所以该窗口是常态而非理论边界。
- 为什么残留就永久泄漏：`subagent_runs` 只能由 `run_single` 推进，重启后没人会再拿它执行；
  而它**不是终态**，因此 `prune_orphan_subagent_runs` 的「只回收终态」判据不会命中
  （放宽会把仍在排队的活口误删）。父会话还在时更不会被回收，于是随运行时长单调累积。
- 回归测试：`启动恢复收掉pending与running记录`（三态各一条：pending/running 必须变
  failed 且带「中断」原因，done 必须原样不动；且幂等）。
- 测试装配抽成 `subagent::tests::test_state(tag)`，避免每个用例复制同一段 `AppState` 构造。

### 任务 3-2「无界增长」全扫结论（2026-10-21，**这条轴已扫空，别重复扫**）

用探针扫了生产代码里全部 80 个 `HashMap`/`HashSet`/`Vec`/`BTreeMap` 字段，
逐条核对「写入点 vs 删除点」。**结论：进程级长期集合全部有界**，没有新缺口。

**逐个核实过的核心注册表（都有上限或回收，别再重查）**：

| 集合 | 有界手段 |
|---|---|
| `tools/tasks/mod.rs::TaskManager.tasks` | `TERMINAL_KEEP_MS`(1h) 驱逐 + `MAX_TASKS`(400)；运行中绝不驱逐；淘汰在 `create` 开头（增长前先修剪） |
| `runs/mod.rs::active` | `prune_stale_entries` 由 `spawn_maintenance` **周期**调用（不只启动期） |
| `ask.rs::waiting` | `MAX_PENDING_ASKS` 上限 + 提交/超时两处 `remove` |
| `subagent` | `MAX_TASKS`(参数级) + `MAX_CONCURRENCY`(5, 全局闸门) + 限深 1（`allow_subagents=false`，子代理不暴露 `spawn_subagent`） |

`RunManager.active` / `ToolSchemaCache` / `McpManager.servers` / `PluginManager.plugins` 的定性
见文件末尾的「已排除」清单，不在这里重复。

**探针报的 13 处「无删除路径」逐条判定为正当**（都是局部/构建期集合，不是进程级注册表）：
`ask.rs:109 options`（随 `Waiting` 一起 `remove`）、`mcp/mod.rs:143 headers`（配置读一次）、
`modes/migrate.rs` 三个（一次迁移过程的报告）、`plugins/mod.rs` 两处 `plugins`（配置快照）、
`skills.rs:74 dirs`（单次解析）、`spec_kit.rs:373 files`（快照清单）、
`system_prompt.rs:83 context_sections`（单次组装）、`tool_preview.rs:41/43 allowed/blocked`（单次判定）、
`tools/encoding.rs:359 lines`（单次解码）。**判据**：问「这个集合的生命周期是一个请求/一次启动，
还是整个进程？」——前者不需要回收路径。

**`messages` 表只增不减是「有意」而非缺陷**（已在此前记录，这里只留判据）：压缩用替换语义
（标 `superseded_by`）而非物理删除，因为前端三处取消息都带 `includeSuperseded: true`，
删了 UI 与审计就看不到全量历史。**不要改成物理删除。**
线上实测（2026-10-21）：4723 条里 **1417 条（30%）已 superseded**、`bytes` 3.86 MB、
`images_bytes` 131 KB。判读口径就是 `message_stats` 注释里写的那条：
`superseded/total` 持续上升 + `bytes` 单增 = 压缩在累积死重，**属需人工决定的容量规划问题，
不是代码缺陷**。要处理只能改产品语义（例如「只保留最近 N 个会话的完整历史」），那是设计决策。

### 抽取器错误必须统一成 JSON（2026-10-21，`jsonify_extractor_errors`）

- 修前只改写 **413**，漏了 **422**。实测（3 MiB 的 `/api/paste` 缺 `session_id`）：
  `422 text/plain` + `Failed to deserialize the JSON body into the target type: missing
  field 'session_id' at line 1 column 3145742`。前端 `api.js` 的 `res.json()` 失败后
  `msg` 退回裸状态码，**用户只看到「422」两个数字**。
- 判据三条（缺一条就会误伤）：
  1. 只认 **413 与 422** 两个状态码——按「所有非 2xx」改会吞掉 SSE、静态资源、204；
  2. 再加一层 **content-type 不是 `application/json`** 才改写——业务层本身也可能合法
     返回 422，那时它已经是 JSON，必须原样放过；
  3. 改写后的 422 文案给**中文结论**，不要照搬英文反序列化原文。
- 修后实测（debug 版，隔离数据目录，`CODER_PORT=7697`）：
  `422 application/json` + `{"error":"请求体与接口约定不符（字段缺失或类型不对）"}`；
  413 仍是 `application/json`。
- 反向对照：把 `is_extractor_error` 只留 413 那半边 → `反序列化失败的422必须是json`
  红并打出 `text/plain; charset=utf-8`，同时 `请求体超限的413必须是json` 保持绿
  （证明只影响 422，没有误伤）。还原 sha256 逐字节自证。
- 为什么这类缺陷反复出现：抽取器在 **handler 之前**就返回了，业务层的
  `routes::respond::error_response` 根本走不到。**新增任何带 `Json<T>` 抽取器的端点时，
  它的 422 都走同一个中间件**，不需要逐端点补。
- 注意 `MAX_REQUEST_BODY_BYTES`(12 MiB) 与业务上限的关系：3 MiB 请求能返回 422 而不是
  413，本身就证明传输层上限抬高生效了——这两个缺陷是同一根因的两面。

### 日志落盘（`logging.rs`，2026-10-21 新增）
- **修前实测：线上完全没有日志**。`dist/coder` 只有 `coder.exe`，数据目录里没有任何 log 文件；
  `tracing_subscriber::fmt()` 只写 stdout，而进程由 RoboTask 拉起、`ParentProcessId` 指向的进程
  已不存在（见下条「优雅停机」），**stdout 无处可去 → 日志 100% 丢失**。
  7x24 服务没有历史日志，故障只能靠用户复述。
- 现形态：`logging::init(&paths::data_dir())` 同时写 **stdout + `<数据目录>/logs/coder.log`**。
  为什么保留 stdout：看门狗捕获与手工前台运行仍要能直接看到输出（双写，不是替换）。
- 轮转：跨天时把当前文件归档为 `coder.log.YYYY-MM-DD`，日期取 **`self.date`（这份文件正在写的
  那一天）而不是 mtime**。这是实测逼出来的：初版用 `mtime_date` 推断，测试里刚写的内容 mtime
  是「今天」，于是归档名用了今天而不是「它实际在写的那一天」，用例直接红。
  mtime 还会被拷库/改系统时钟/备份还原污染，而我们自己记的日期是事实。
- 回收：`prune_old_now` 在 `spawn_maintenance` 的 `maintenance_round` 里调用，
  按 `LOG_KEEP_DAYS`(7 天) 删除。**判据只看文件名里的日期后缀，不看 mtime**；
  `coder.log` 没有日期后缀 → **永远不会被删**。不是 `coder.log.YYYY-MM-DD` 形态的名字一律不碰。
- **落盘不得成为启动前置条件**：目录建不出来（例如拿一个文件当父目录）时 `RollingFiles::new`
  返回 `None`，`init` 退回纯 stdout，**不 panic**。日志是辅助设施，服务可用性优先。
- **落盘内容必须去 ANSI**（实测缺陷，已修）：不去色时写进文件的是
  `\x1b[2m2026-10-20T18:39:54Z\x1b[0m \x1b[32m INFO\x1b[0m`，人读不出、日志工具解析被污染。
  `strip_ansi` 只吞 CSI（`ESC [` … 终止字节），**不完整序列原样保留**——宁可留一个字符也不吞正文。
  去色放在 `Inner::write_at`（文件内容的属性）而**不是** writer 层：放 writer 层时测试直接调
  `write_at` 会绕过去色，出现「用例红但生产对」的假红（这个假红本轮真的出现过）。
- 反向对照（全部实测）：把 `prune_old` 的 `removed += 1` 改掉 → 两条清理用例红；
  把「跳过无日期后缀」去掉 → 「当前日志永不清理」红；把归档日期改成 `today` → 轮转用例红；
  把 `&strip_ansi(buf)` 改回 `buf` → ANSI 用例红并打出完整 ESC 序列。
- 实机验收（debug 版 + 隔离数据目录，`CODER_PORT=7698`）：`coder.log` **1217 字节 / 10 行**，
  `stdout.txt` **10 行**（双写生效），`Select-String -Pattern ([char]27)` **命中 0**（无转义污染），
  首行可直接阅读：`2026-10-20T18:43:40.412377Z  INFO coder::tools: 使用 shell: PowerShell 7 (pwsh)`。
- 注意：进程还在写时 PowerShell 里 `Get-ChildItem` 可能显示 `0` 字节（句柄占用），
  **进程退出后再看真实大小**，别据此判定「没写进去」。

### 优雅停机：**本部署形态下不做**（2026-10-21 定性，附理由）

`main.rs` 里确实没有任何信号处理逻辑（grep `ctrl_c` / `shutdown` / `signal` 全为空），
`serve_swappable` 是无限 accept 循环。但**加信号处理在本仓的部署形态下大概率不生效**：

- `coder.exe` 由仓库外的 RoboTask 看门狗拉起，实测 `ParentProcessId` 指向的进程**已经不在了**
  （属「启动后父进程退出」的形态），因此它没有属主控制台，收不到 console ctrl event；
- Windows 上 `tokio::signal::ctrl_c()` 依赖 console ctrl handler，没有控制台就不会触发；
- 看门狗若用 `TerminateProcess` 杀进程，则**任何**信号处理都不会执行。

**而「硬杀导致 WAL 膨胀」这个风险已被周期维护覆盖**：`maintain_storage` 每轮
`reclaim_free_pages_on` 都无条件 `wal_checkpoint(TRUNCATE)`。线上实测
`wal=4.1 MB / main=17 MB`、`wal_dominant=false`，即截断在正常工作。

→ **结论**：不要为此改 `main.rs` 的启停链路（那条路径无法在不中断用户任务的前提下验证）。
若将来部署形态变成「Windows 服务」或「带控制台的常驻进程」，再重新评估。

### 请求级超时：**不要加全局 `TimeoutLayer`**（2026-10-21 定性，附理由）

「商业标准要有请求超时」这条在本仓**会与核心交互直接冲突**：

- 本仓的实时数据通道是 **SSE 长连接** `GET /api/runs/:id/events`（`routes/mod.rs:75`），
  客户端靠它先重放再订阅一整轮任务的流式事件。全局 `TimeoutLayer` 会在 N 秒后切断它，
  表现为「任务还在跑、界面停止更新」——比没有超时更糟。
- 威胁模型也不支持这个代价：服务默认只绑 `127.0.0.1:7610`，局域网访问需访问口令
  （见 `局域网访问鉴权.md`），slowloris 类攻击面很小。
- `axum` 的 `Json`/`Bytes` 抽取器已有 `DefaultBodyLimit`（本仓显式设为 12 MiB），
  大体积请求不会无界占用内存。

→ **结论**：不引入 `tower-http` 的 `TimeoutLayer` / `RequestBodyLimitLayer`。
若将来真要加，只能**按路由精细化**（排除 `/api/runs/:id/events` 这条 SSE），
且必须先证明「超时值大于单轮任务的最长静默期」——否则会切断正常的慢任务。

### 工具图片（`messages.images`）的有界性（2026-09-25 已处理）

- 位置：`db/mod.rs`（`TOOL_IMAGE_KEEP_LAST` / `prune_tool_images_on` / `Db::prune_tool_images` /
  `tool_image_states`），写入侧在 `agent/mod.rs::persist_tool_results`，
  启动与周期回收分别挂在 `Db::open` 与 `Db::maintain_storage`。
- 问题（实测）：一次全屏截图往 `messages.images` 写 **4.98 MB** base64
  （PNG 3,737,117 字节），而这一列**此前没有任何上界**。两次截图就把库从 160 KB 撑到
  10.4 MB，同时**历史重建会把这些 base64 逐条重新发给模型**——磁盘和请求体付同一笔钱。
- 编码侧能省的量级有限（实测曾把同一张图从 3,737,117 压到 **2,815,871** 字节：丢恒为 255 的
  alpha 通道 + `Compression::Best` + `FilterType::Paeth` 逐行自适应滤波，约 **25%**）。
  **数量级的改善靠上面的保留上限**，不要因为「编码还有优化空间」就调松 `TOOL_IMAGE_KEEP_LAST`。
- 更糟的是它**不可观测**：`messages.bytes` 有意只算 `content`+`tool_result`（不含图片），
  所以那 10 MB 在三个健康读数里谁也说不出来。现已新增 `messages.images_bytes` 单列。
- **回收对象必须用 `kind='tool_image'` 认领，不能看正文**：同一列里也存**用户上传**的图，
  那种图丢了就回不来（工具截图重拍一张就有）。`kind` 是这个机制与新代码同时引入的，
  因此 `migrate_legacy_schema` 里有一次性归位（按正文固定形状 `[工具 % 返回图片，以下为图片内容]`
  反标——该形状只由 `persist_tool_results` 一处生成），否则线上既有数据永远回收不掉。
- **两件事都要做，只做一件是假收敛**：
  1. 库里 `images=NULL` 并在正文后追加一句回收说明（人和模型都看得懂图片为什么没了）；
  2. **同步清内存 `messages`**——发给模型的是它，不是库。判据用
     `Db::tool_image_states(session_id)` 的 `(行 id, 图片是否仍在)`，靠 `messages[i] ↔ msg_ids[i]`
     对齐；用正文前缀在内存里认「这条是工具图」会在改文案时静默失效并波及用户的图。
- 取值 3 的依据：最近三张图仍在上下文里，更早的那张拍的已是过去；
  需要看当前状态随时可以让工具再给一张（同一调用幂等）。
- 回归测试：`工具图片超出保留上限时回收更早的base64`、
  `回收只碰工具图片_用户上传的图与别的会话都不动`（含幂等：第二次回收必须返回 0，
  否则会重复追加说明）、`旧库工具图片重新打开时归位并回收`、
  端到端 `工具图片超限后库与请求体一起收敛`（断言 stub 收到的**请求体**里只剩 3 个
  `image_url` 分片——把两处实现分别关掉都能让对应断言变红，已实测）。

## 已核实为安全、不要误改的点

- **`read_file` 的内存上界由两层保证，改动时两层都要守**（2026-10-06）：
  ① `read_file` 只经 `encoding::read_text_file_bounded(path, MAX_READ_BYTES)` 读盘，
     不再为看魔数而 `std::fs::read` 全量读（那 12 字节现在用 `peek_head` 只读文件头）；
  ② `decode_file_bytes` 对 `from_utf8` 的 **`error_len() == None`**（尾部不完整）分支
     必须按 UTF-8 处理（保留 `valid_up_to` 之前的内容），**不得**直接交给 chardetng。
  为何②如此重要（实测）：1MiB 合法 UTF-8 文本砍掉末尾 2 字节后 `from_utf8` 失败，
  chardetng 判成 `windows-1252`，**整份中文变乱码**。真实文件里这很常见
  （日志写入中、上传中断、被截断的文件）。
  尺寸参照（实测）：512MB 文件旧实现在 async 任务里同步全量读两次，
  ~1GB 瞬时分配 + ~1.1s 阻塞 worker；现只读 256KB。
  护栏：`encoding::tests::截断在多字节字符中间不误判编码`（反向对照：删掉该分支即红）、
  `encoding::tests::有界读只返回前缀且报出真实大小`、`fs::tests::read_file_超大文件不整份载入`。

- **`read_file` 的行范围读取另有时间上界**（2026-10-08 新增，`encoding::read_text_file_lines`）：
  内存仍只有 `LINE_WINDOW`（64KB 窗口），但「读第 N 行」必须把前面 N 行**扫过去**
  （文本无行索引），因此一次调用肯读多少盘要有独立上限：`LINE_SCAN_LIMIT_BYTES = 16 MiB`。
  没有它，指向 GB 级转储就能在 `spawn_blocking`  worker 上堵几十秒（同进程的 SSE 与其它 run 一起付）。
  护栏：`fs::tests::read_file_行范围_扫不到时报扫描上限而不是无内容`（要求报「扫描上限」
  而不是误报「超出文件末尾」——两种成因弄混会让模型报告「该函数不存在」）。
  参数语义与编码同源的完整结论见 `文件读取与编码探测.md`。

- **`search_code` 的输出体积上限不靠条数上限**（2026-10-08 新增）：`context` 把一条命中
  展成最多 41 行，1000 条 × 41 行 × 300 字符合法上可达 12 MB，一条工具结果就能顶穿上下文。
  所以 `MAX_OUTPUT_BYTES = 48 KiB` 与 `max_results` **必须并存**：前者按全部输出行计，
  后者只按命中行计（`Stats::matched`）。护栏：`search::tests::输出字节上限命中时如实说明`、
  `context不挤占结果条数名额`（后者反向对照：改成 `hits.len()` 即红）。

- **`put_settings` 无需额外大小限制**：`axum` 的 `Json` 提取器走 `DefaultBodyLimit`，
  超限请求在进入 handler 前就被拒。实测：3 MiB 的 `PUT /api/settings` → **HTTP 413**；
  正常大小的写入 → 204。故「`skills_dir`/`api_key` 无长度上限」**不是**真实缺口，别去加。
  **该上限自 2026-10-21 起由本仓显式设置为 `main.rs::MAX_REQUEST_BODY_BYTES` = 12 MiB**
  （原来是 axum 默认 2 MiB，那个值把 `MAX_CHAT_IMAGE_BYTES`(8 MiB) 与
  `MAX_PASTE_BYTES`(5 MiB) 一起挡死、业务层永远收不到它们）。要改这个值时同时确认
  `routes::validate_input` 与 `files::MAX_PASTE_BYTES` 仍小于它，否则那两个上限会再次失效。
  护栏：`auth::tests::业务上限必须真的到达业务层而不是被传输层拦死`（3 MiB 应到业务层 → 404）、
  `auth::tests::请求体超限的413必须是json`（超 12 MiB 的 413 必须是 JSON）。
  **两条都做过反向对照**：去掉 `DefaultBodyLimit::max(...)` → 前者红（拿到 413 而非 404）；
  去掉 `json_413` 中间件 → 后者红并打出 `text/plain; charset=utf-8`。
- `RunManager.active` 有 `finish` 清理，所有终态路径都调用。
- `ToolSchemaCache` 是单槽整体替换，非 map，条数恒 ≤1。
- `McpManager.servers` / `PluginManager.plugins` 由配置文件驱动，不随请求增长。
- `OutBuf` 有 `OUT_TEXT_CAP`/`OUT_TAIL_KEEP` 硬上限（单缓冲有界，问题在于条目数而非单条）。
- SSE 长连接在客户端断连后任务自行退出（`tx.send` 失败即 return）。
- `text.rs::write_atomic` 的临时文件在 rename 失败时会清理。

## 陷阱记录

- `PRAGMA auto_vacuum=INCREMENTAL` 写在**已存在**的库上不会转换模式，读回仍是 2，
  但真实模式是 NONE，`incremental_vacuum` 是 no-op。必须实测有效性
  （详述见 `database-schema.md`「空闲页回收」）。
