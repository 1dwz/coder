# 数据库 schema 与回收策略（SQLite）

适用：`crates/app/src/db.rs`（`Db::open` 是唯一建库/迁移/回收入口）。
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

- `runs.role`：被 `mode` 取代的死列。迁移先 `UPDATE runs SET mode=role WHERE mode IS NULL AND role IS NOT NULL`
  回填，再 `ALTER TABLE runs DROP COLUMN role`。`ALTER TABLE ... ADD COLUMN` 对已存在的表是 no-op，
  所以补列写在一处权威定义里就够，不要退回「每次加列都追加一段 ALTER」的分层写法。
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

- `Db::quick_check()`：跑 `PRAGMA quick_check`，结论缓存到进程级静态 `INTEGRITY_STATUS`
  （0=未校验、1=通过、2=失败）；`Db::integrity_status()` 只读缓存，O(1)。
- 刷新时机：`Db::open` 一次 + 周期维护 `Db::maintain_storage`（与空间回收同节拍）。
  **不放进每请求路径**——quick_check 要扫全库。
- `/api/health` 暴露 `db.integrity_ok`（null/true/false）；`Some(false)` 使总判定降级为
  `degraded` 并返回 HTTP 503（路由据此 503）。`null`（未知）**不**降级。
- 回归测试：`quick_check_通过并缓存结论`、`quick_check_检出页级损坏`（手工把库文件中段写坏，
  对照验证 `SELECT 1` 仍通过而 quick_check 失败）。

## run_events 的生命周期（关键：终态即删）

`run_events` 是事件日志，**只对活跃 run 有消费者**：

- 活跃 run：前端 `/api/runs/:id/events` 从 `since=0` 重放事件重建实时视图（`App.jsx::restoreRun`）。
- 终态 run：前端一律改从 `messages` 表加载完整历史，**不再读事件**。

因此终态 run 的事件是纯死重，且体量极大：`tool_result` 与 `block_done` 两类事件各自把
整份工具输出**再存一遍**（单条可达数百 KB），而同一内容已落 `messages.tool_result`。
实测这一步占了库体积的约 60%。

回收点两处（都要保留）：

- `Db::finish_run`：与终态落库**同一事务**删除该 run 的全部事件——运行期结束即回收，
  不必等重启。
- `prune_stale_run_events`：`open` 时兜底清理历史终态 run 的事件（旧库首次迁移的主要收益来源）。

## 空闲页回收（踩过的坑）

`PRAGMA auto_vacuum = INCREMENTAL` **写在已存在的库上不会立即生效**——它只设置
「下次 VACUUM 之后采用」的模式，而 `PRAGMA auto_vacuum` **读取时已返回 2**。
所以「读到 2 就认为处于增量模式」是错的：库的真实模式仍是 NONE，`incremental_vacuum`
是 **no-op**，文件只涨不缩（实测迁移后 67 MB 空闲页一个都没交还）。

`reclaim_free_pages` 必须**实测**而非依赖 pragma 读数：先试 `incremental_vacuum`，
若空闲页仍占显著比例（≥25%）则回退一次性 `VACUUM`（真正回收并把模式切到 INCREMENTAL）。
回归测试：`reclaim_handles_pragma_set_but_never_converted_db`。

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
- 子代理各自在**独立子会话**（标题前缀 `[子代理]`）执行，其 usage **不随主会话 SSE 下发**（`subagent.rs` 不发 usage 事件）。因此流式期间顶栏只能累加主会话 usage，子代理消耗仅在**加载会话 / 回合结束**时由 `GET /tokens` 刷新。
- 前端 `sessionTokens` 状态顶层字段恒为**主会话**口径（供 SSE `usage` 累加），子代理消耗另存 `subagent` 字段，展示时相加，避免重复计数。
- `Db::subagent_token_totals` 在 `subagent_runs` 表不存在（旧库）时返回全 0，不报错。

## 测试隔离：进程级全局读数的污染（踩过的坑）

`INTEGRITY_STATUS` / `INTEGRITY_OVERRIDE` 是**进程级静态**，而 `Db::open` 每次都跑 `quick_check` 并写它。
并行测试下，任何模块的 `Db::open` 都会覆盖该读数，导致 `health::tests` 里断言「未知/通过/失败」的用例随机失败。

解法（已落地）：测试用**独立覆盖值** `INTEGRITY_OVERRIDE`（`-1`=不覆盖、`0`=强制失败、`1`=强制通过、`2`=强制未知），
`integrity_status()` 优先返回覆盖值，故与并发 `Db::open` 的真实缓存写互不干扰：
- `set_integrity_status_for_test(Some(b))` = 强制通过/失败；`set_integrity_status_for_test(None)` = **强制未知**（非「清除」）。
- `clear_integrity_status_for_test()` = 清除覆盖，回落真实缓存（断言真实读数的用例在开头调用它）。

## sqlite3 CLI 用法（本机）

guard 会拦截裸 `sqlite3`（判定为交互式）。可行写法：把 SQL 写成文件后用
`sqlite3 <db> ".read <绝对路径>.sql"`；或把整条 SQL 作为参数传入。
CLI 路径：`C:\Users\Administrator\scoop\apps\android-clt\current\platform-tools\sqlite3.exe`。
