---
description: 数据库 schema 与回收策略
---
# 数据库 schema 与回收策略（SQLite）

适用：`db/mod.rs`（`Db::open` 是唯一建库/迁移/回收入口）。
数据目录：`%APPDATA%\coder\data.db`（单用户，无多租户/无并发多进程）。

## 迁移策略（2026-09-14 归位）

用户明确「只有我一个人使用，无需兼容性内置一次性迁移脚本」。因此旧库在同一个
`Db::open` 里被**就地改写**为权威形态，不保留长期分层兼容。`open` 的三段顺序：

1. `create_schema`：只 `CREATE TABLE IF NOT EXISTS`（不建索引）。新库当场成形，
   旧库的已存在表保持原样。
2. `migrate_legacy_schema`：一次性归位——补旧库缺列、删废弃列/冗余索引。幂等。
3. `create_indexes`：建索引。**必须在补列之后**（索引引用的列此刻才保证存在）。

顺序不可调换：旧库缺 `superseded_by`/`surface_seq` 时，先建 `idx_messages_visible` 会直接失败。

### 已删除的遗留物（勿再引入）

- `runs.role`：被 `mode` 取代的死列（迁移时先回填 `mode` 再 `DROP COLUMN`），**不要再引入**。
- `runs.mode` / `sessions.mode` / `sessions.mode_locked` / `run_queue.mode`：模式系统删除后保留的
  **死列**（不读不写、不删）。保留是为了 exe 回滚到旧二进制时旧 `SELECT` 仍能跑；schema 清理留到
  独立改动，不要在本功能里顺手 `DROP COLUMN`。
  `ALTER TABLE ... ADD COLUMN` 对已存在的表是 no-op，所以补列写在一处权威定义里就够，
  不要退回「每次加列都追加一段 ALTER」的分层写法。
- `idx_messages_session(session_id)`：被 `idx_messages_visible(session_id, superseded_by, surface_seq)`
  的**前缀完全覆盖**，是纯冗余（每条消息插入都要维护）。不要再建。

## 一致性不变量：所有迁移必须幂等（未来的逃生舱）

当前 schema 演进正确性**不依赖版本号**，而依赖一条不变量：**每个迁移动作都能反复执行且结果相同**。
这条不变量由三类动作天然满足：

1. 建表/建索引 → `CREATE ... IF NOT EXISTS`；
2. 加列 → `add_column_if_missing`（以 `duplicate column name` 判「已存在」）；
3. 加列后回填 + 删列 → 回填只补 NULL（`WHERE mode IS NULL`，幂等），删列被 `column_exists` 守卫。

因此当前**不要**引入 `PRAGMA user_version` 门控：它只会多出一处「记得改版本号」的维护负担，
而没有任何一步需要它（YAGNI）。

**触发条件（未来必须引入 `user_version` 的那一刻）**：出现首个**不可幂等**的迁移时，必须先加门控再迁移。
这类改造包括：

- 改列**类型/语义**（SQLite 不支持改列类型，只能「建新表→拷数据→删旧表→改名」，跑第二次会找不到旧表）；
- **数据清洗/一次性改写**（如「把 X 一律改成 Y」而非「只补 NULL」——第二次会覆盖用户后续修改）；
- **拆表/合并表**（如 `run_inputs` 与 `run_queue` 语义合并）。

判据：**只要某步迁移「重跑一次会出错或语义不同」，就不能靠幂等兜底，必须 `user_version` 门控。**
不要用「旧表是否存在」之类的存在性守卫替代——它会与「用户手工改过库」「半途崩溃的中间态」纠缠。

## 完整性校验（quick_check）

`SELECT 1` 探针只能发现「连接不可用」，**发现不了页级损坏**（断电/部分写），而自迭代构建 +
看门狗重启正是这类中断的高发场景。补齐方式：

- `Db::quick_check()`：跑 `PRAGMA quick_check`，结论缓存到 **`Db` 实例的第二个字段**
  （`Arc<AtomicU64>`，0=未校验、1=通过、2=失败）；`Db::integrity_status()` 只读缓存，O(1)。
  **读数是实例属性，不是进程级 static**（2026 改动）：两个不同的库各说各话，
  并行测试之间互不覆盖——曾共用 static，导致全量跑约 2 次红 1 次，见本文件末「测试隔离」节。
- 刷新时机：`Db::open` 一次 + 周期维护 `Db::maintain_storage`（与空间回收同节拍）。
  **不放进每请求路径**——quick_check 要扫全库。
- `/api/health` 暴露 `db.integrity_ok`（null/true/false）；`Some(false)` 使总判定降级为
  `degraded` 并返回 HTTP 503（路由据此 503）。`null`（未知）**不**降级。
- 回归测试：`quick_check_通过并缓存结论`、`quick_check_检出页级损坏`（手工把库文件中段写坏，
  对照验证 `SELECT 1` 仍通过而 quick_check 失败）。

## run_events 的生命周期（关键：终态即删 + 活跃期有上界）

`run_events` 是事件日志，**只对活跃 run 有消费者**：

- 活跃 run：前端 `/api/runs/:id/events` 从 `since=0` 重放事件重建实时视图（`App.jsx::restoreRun`）。
- 终态 run：前端一律改从 `messages` 表加载完整历史，**不再读事件**。

因此终态 run 的事件是纯死重，且体量极大：`tool_result` 与 `block_done` 两类事件各自把
整份工具输出**再存一遍**（单条可达数百 KB），而同一内容已落 `messages.tool_result`。
实测这一步占了库体积的约 60%。

回收点三处（都要保留）：

- `Db::finish_run`：与终态落库**同一事务**删除该 run 的全部事件——运行期结束即回收，
  不必等重启。
- `prune_stale_run_events`：`open` 时兜底清理历史终态 run 的事件（旧库首次迁移的主要收益来源）。
  **同时由 `maintain_storage` 每轮调用**——清理不得只挂在启动期（见
  `.coder/rules/7x24服务器标准.md`）；它覆盖「终态行已写、重型事件因异常残留」的不一致态。
- `cap_active_run_events`（`append_run_event` 内按 `STREAM_PRUNE_STRIDE` 节流调用）：
  **活跃 run 的流式帧上界**。见下节。

### 活跃 run 的流式帧上界（易漏，实测确认）

**流式帧（`delta` / `block_delta`）是逐 token 写入的**：正文每 token 记两条
（`ChatEvent::Delta` 与 `ChatEvent::BlockDelta` 各一条），实测一次长输出留下
**23,832 行 / 2.5 MB 且仍在增长**（`run-20260916-010223530-0005`）。

**此前活跃 run 完全无上界**：`finish_run` 只处理终态，而 `prune_stale_run_events`
只处理终态（显式排除活跃 run）。对 7x24 不重启的进程，一次长任务即让磁盘与
WAL 单调增长——违反「磁盘有界」。

修复（`db/mod.rs`）：

- 常量 `ACTIVE_RUN_STREAM_CAP = 2000`：单 run 保留的最新流式帧条数上限。
- 常量 `STREAM_PRUNE_STRIDE = 64`：每 64 次追加才扫描一次，摊薄每次追加的开销。
- `append_run_event` 在 `seq % STRIDE == 0` 时调 `cap_active_run_events`。
- `cap_active_run_events` **只删 `type IN ('delta','block_delta')` 的旧行**，
  保留全部结构性事件（`block_start` / `block_done` / `tool_start` / `tool_result` /
  `usage` / 子代理进度）。

**为什么裁流式帧是安全的**：`block_done` 事件携带整段完整正文（`data.content`），
前端以 `{ ...current.data, ...(ev.data || {}) }` **覆盖式**写入（见 `App.jsx`
的 `block_done` 分支），因此断线重连即使错过旧 delta，重建出的内容依然完整。
流式帧只影响「正在逐字打字时的观感」，不影响最终结果。

**`seq` 语义不受影响**：裁掉的是旧行，新行 id 继续单调递增，`id > since` 的
重放游标语义不被破坏（回归测试 `裁剪流式帧后seq仍单调且重放不丢结构事件`）。

回归测试：`活跃run流式帧有上限且保留结构性事件`、
`裁剪流式帧后seq仍单调且重放不丢结构事件`、
`周期维护兜底回收终态run的重型事件`。

## run_inputs 的生命周期（终态即回收，与 run_events 同一处）

`run_inputs` 是「运行中补入输入」的**落库副本**（`POST /api/runs/:id/input`），
只在**活跃 run 的崩溃恢复窗口**里有消费者：`take_pending_run_inputs` 供
`agent::run_dispatch` 在重启后重放（内存队列丢了、库里那份还在）。

因此终态后两类条目都是死重：

- 已注入的（`message_id` 已回填）：正文早已作为 user 消息进 `messages`，副本纯冗余；
- 未注入的：该 run 再也不会恢复，永远没人消费。

回收点**只有一处**：`Db::finish_run` 的终态事务里 `DELETE FROM run_inputs WHERE run_id=?1`。
放在同一事务是为了让「任务已结束」与「副本已回收」不出现中间态，也不需新增定时器。

**不要**改成在 `mark_run_input_consumed` 里行删：那条路径发生在**活跃期**，删掉会让
「取了但没插消息」的崩溃窗口失去兜底（`discard_unconfirmed_run_inputs` 依赖它还在）。

回归测试：`终态回收运行中补入的输入副本`（含「活跃期内未回填条目仍可重取」的假阳性护栏）。

## file_snapshots 的生命周期（登记在库里，镜像在库外）

`file_snapshots(id, run_id, session_id, path, kind, backup, bytes, created_at)`
+ `UNIQUE(run_id, path) ON CONFLICT IGNORE` + `idx_file_snapshots_session(session_id, id)`。
设计原因与回收三路径见 `文件快照与撤销.md`，这里只记库侧的三条不变量：

- **一行=「这个任务对这个文件动过手」的事实**，与有没有镜像文件无关：超限/失败的行
  也必须存在（`kind` = `skipped_large` / `failed`），否则撤销无法如实报告「这几处没恢复」。
  因此 `bytes`/`backup` 可为 NULL，而预算求和只算 `backup IS NOT NULL`。
- 登记行的删除与镜像文件的删除**分两步**：事务内删行并交出路径，提交后再删文件
  （`take_snapshot_backups_in_tx` → `remove_mirrors`）。理由：行要和其他会话数据同生同死，
  而删几百个文件可能很慢，不能撑在库写锁里。
- `snapshot_total_bytes()` / `snapshot_run_ids()` 只看**登记行**。磁盘上的残留目录必须由
  `snapshots::prune_orphan_dirs` 单独对账，库侧读数无法覆盖它——这也是 `/api/health` 新增
  `snapshots.count` / `.bytes` 只反映「还能撤销多少」而不反映磁盘占用的原因。

## messages 的压缩是「替换语义」，因此行数只增不减（**有意为之，不要改成删除**）

压缩**不删除**被摘要的历史行，而是标记 `superseded_by=<summary_id>`，使
`load_history`（模型上下文重建）自然跳过它们，而 `list_messages`（UI + 审计）仍返回全量。
详见 `Message::superseded_by` 与 `apply_compaction`。

**不要把它改成物理删除**：前端三处取消息都带 `includeSuperseded: true`
（`App.jsx` 约 2215 / 2301 / 2394 行），删行会让用户看不到自己聊过的内容——是功能回归，
不是空间优化。审计维度也需要它。

**实测规模（2026-09-16，线上库）**：`messages` 共 5640 行，其中 **4027 行（71%）**
已 `superseded_by IS NOT NULL`；正文与工具结果合计 6.67 MB。单会话最多 3752 行 /
3369 行被取代 / 3.3 MB。即压缩在长期会话里持续累积「不进上下文但仍在库」的行。

**风险与对策**：该增长**在物理读数上不可见**——`db.main_bytes` 会因
`reclaim_free_pages_on` 交还空闲页而回落，掩盖逻辑增长。故 `Db::message_stats()`
把行数/被取代数/字节数暴露为 `/api/health` 的 `messages` 段（`total` / `superseded` /
`bytes`），供外部 watchdog 观察趋势。**该读数不参与 status 判定**（容量趋势 ≠ 当前故障）。
判读：`superseded/total` 持续上升且 `bytes` 单增 = 压缩在累积死重，需人工决定是否清理旧会话。
回归测试：`health::tests::快照消息读数随压缩变化且为真实值`。

## 空闲页回收（踩过的坑）

`PRAGMA auto_vacuum = INCREMENTAL` **写在已存在的库上不会立即生效**——它只设置
「下次 VACUUM 之后采用」的模式，而 `PRAGMA auto_vacuum` **读取时已返回 2**。
所以「读到 2 就认为处于增量模式」是错的：库的真实模式仍是 NONE，`incremental_vacuum`
是 **no-op**，文件只涨不缩。

`reclaim_free_pages` 必须**实测**而非依赖 pragma 读数：先试 `incremental_vacuum`，
若空闲页仍占显著比例（≥25%）则回退一次性 `VACUUM`（真正回收并把模式切到 INCREMENTAL）。
回归测试：`reclaim_handles_pragma_set_but_never_converted_db`。
运行期调度契约（何时跑、必须 `spawn_blocking`、必须 `TRUNCATE`）见 `7x24-long-running.md`。

## 验证手法

- 单测：`cargo test -p app --bins db::`
- 真实库端到端：把生产库复制到临时目录（只复制主文件，**不要**混入不同时点的
  `-wal`/`-shm`，否则报 `malformed database schema - orphan index`），设
  `CODER_DATA_DIR` 指向副本后运行 `coder.exe`，再用 sqlite3 检查
  `PRAGMA integrity_check` / `page_count` / `freelist_count` 与各表行数。

## Token 用量与子代理消耗的汇总口径（2026-09-14）

- `GET /api/sessions/:id/tokens` 返回**含子代理的总消耗**（顶栏展示口径），并额外给出 `main` 与 `subagent` 两个分段：
  - 顶层 `prompt_tokens` / `completion_tokens` / `prompt_tokens_billed` / `cache_read_tokens` / `cache_write_tokens` = 主会话 + 子代理子会话的合计。
  - `main` = `message_token_totals(session_id)`；`subagent` = `subagent_token_totals(session_id)`（按 `subagent_runs.parent_session_id` 关联子会话的 `messages` 求和）。
  - `cache_hit_permille` = `cache_read * 1000 / (cache_read + billed + cache_write)`（整数千分比，分母为 0 时返回 0）。
- 子代理各自在**独立子会话**（标题前缀 `[子代理]`）执行，其 usage **不随主会话 SSE 下发**（`subagent/mod.rs` 不发 usage 事件）。因此流式期间顶栏只能累加主会话 usage，子代理消耗仅在**加载会话 / 回合结束**时由 `GET /tokens` 刷新。
- 前端 `sessionTokens` 状态顶层字段恒为**主会话**口径（供 SSE `usage` 累加），子代理消耗另存 `subagent` 字段，展示时相加，避免重复计数。
- `Db::subagent_token_totals` 在 `subagent_runs` 表不存在（旧库）时返回全 0，不报错。

## 测试隔离：进程级全局读数的污染（踩过的坑）

两处读数**是两种不同的东西**，别混：

- 真实读数：`Db` **实例**第二个字段（`Arc<AtomicU64>`）。`Db::open` 跑一次 `quick_check` 写它、
  周期维护刷新。**实例属性**，故两个库、两个并行用例互不影响。
  （2026 改动前它是进程级 static `INTEGRITY_STATUS`：任何模块的 `Db::open` 都会覆盖，
  于是「断言某库损坏→读数应为失败」的用例被另一个用例的完好库改写成通过，
  `db::tests::quick_check_检出页级损坏` 全量跑约 2 次红 1 次。改为实例字段后
  连跑 6 次全绿。回归用例：`db::tests::完整性读数按库隔离且不受其它库影响`——
  把读数改回共享即红，已变异验证。）
- 覆盖值：`INTEGRITY_OVERRIDE`（`-1`=不覆盖、`0`=强制失败、`1`=强制通过、`2`=强制未知），
  **仍是进程级**，只用来驱动健康快照的三个分支（其中「未知」「通过」在真实库上无法自然构造）。
  - `set_integrity_status_for_test(Some(b))` = 强制通过/失败（`None` = **强制未知**，非「清除」）。
  - `clear_integrity_status_for_test()` = 清除覆盖，回落实例上的真实读数。
  - 它是进程级的，故**用完必须清**，否则污染同进程其它用例。

**写新测试时的规矩**：断言「某个库的真实读数」就直接读 `db.integrity_status()`（已经天然隔离，
不必也不该靠覆盖值绕）；要驱动健康快照的分支才用覆盖值，并在用例末尾清理。

## sqlite3 CLI 用法（本机）

已被迁至 `.coder/memory/工作区卫生.md`「用 `sqlite3` 查库会被 guard 拦下」一节（含可行写法与 CLI 路径）。
改动前读那里，不要在本文件另写一份。
