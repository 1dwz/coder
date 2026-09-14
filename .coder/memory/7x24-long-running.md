# 7x24 长期运行的资源有界性

适用条件：本服务器被当作长期不间断运行（7x24）的进程，而不是「跑一次就重启」的短命进程。任何新增的进程级长期存活资源都适用本文件的结论。

## 已确立的范式（新增同类代码必须复用）

### 后台任务注册表的有界性

- 位置：`crates/app/src/tools/tasks.rs::TaskManager`。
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
- 解法：`main.rs::spawn_maintenance` 周期任务（每小时 `MAINTENANCE_INTERVAL_SECS`，保留 24h `MAINTENANCE_KEEP_SECS`）统一回收。
- 新增临时落盘必须接入该任务。清理函数做成「传入 cutoff 的纯函数」（`purge_spill_in` / `purge_paste_in`），便于用可控 cutoff 覆盖过期/未过期两侧边界。

### 数据库空间在运行期的回收

- 问题：`reclaim_free_pages` 原先只在 `Db::open`（启动）调用。SQLite 删除行只把页标为空闲（`freelist_count`），**文件不会自己变小**；WAL 的自动 checkpoint 也只合并、不缩小 `-wal` 文件。因此长期不重启的进程，删数据后磁盘占用不下降（实测：删掉 783 条消息后主库仍是 41 MB，其中 11.2 MB 是空闲页；`-wal` 还挂着 34 MB）。
- 解法：抽出公开入口 `db.rs::reclaim_free_pages_on`，启动期与运行期共用；新增 `Db::maintain_storage`，由 `spawn_maintenance` 每轮在 `spawn_blocking` 中调用。
- 必须放在阻塞线程池：`VACUUM` 重写整库并长时间持写锁，直接在 async 任务里执行会卡住所有事件写入。
- 必须显式 `PRAGMA wal_checkpoint(TRUNCATE)`：否则 WAL 停在最后一次自动 checkpoint 的大小。
- 阈值 `VACUUM_FREELIST_RATIO = 0.25`：空闲页占比低于 25% 时不做 VACUUM（留空间给后续插入复用更划算）；空闲页为 0 时是两次 PRAGMA 读的廉价 early-return，可放心高频调用。
- 实测效果：一次重启后主库 41.1 → 29.9 MB、WAL 34.4 → 1.3 MB，合计 75.5 → 31.2 MB（−59%），`freelist_count = 0`、`integrity_check = ok`。

### 健康自省

- 位置：`crates/app/src/health.rs::snapshot`，路由 `GET /api/health`。
- 指标：`status`、`uptime_secs`、`rss_bytes`、`db{ok,main_bytes,wal_bytes,shm_bytes,total_bytes,active_runs}`、`runs.active_entries`、`tasks{total,running}`。
- 进程起始时刻用 `health::mark_start()` 在 `bootstrap` 记录（幂等），使 uptime 从服务启动算起而非首次探测算起。
- **DB 探针失败必须返回 503**（`status: "degraded"`），不得返回 200：否则外部 watchdog 无法区分「健康」与「活着但不可用」。
- Windows 下 RSS 经 `GetProcessMemoryInfo`（`windows-sys` 的 `Win32_System_ProcessStatus` + `Win32_System_Threading` 两个 feature）；非 Windows 返回 0。

## 已核实为安全、不要误改的点

- `RunManager.active` 有 `finish` 清理，所有终态路径都调用。
- `ToolSchemaCache` 是单槽整体替换，非 map，条数恒 ≤1。
- `McpManager.servers` / `PluginManager.plugins` 由配置文件驱动，不随请求增长。
- `OutBuf` 有 `OUT_TEXT_CAP`/`OUT_TAIL_KEEP` 硬上限（单缓冲有界，问题在于条目数而非单条）。
- SSE 长连接在客户端断连后任务自行退出（`tx.send` 失败即 return）。
- `text.rs::write_atomic` 的临时文件在 rename 失败时会清理。

## 陷阱记录

- `PRAGMA auto_vacuum=INCREMENTAL` 写在**已存在**的库上不会转换模式，读回仍是 2，但真实模式是 NONE，`incremental_vacuum` 是 no-op。必须实测有效性（见 `db.rs::reclaim_free_pages`）。
- 编辑含大量 `\"` 的 Rust 源码时，工具写入的转义可能变成本文的 `\\\"` 字面量，导致语法错误。改完立即 grep `\\\\"` 排查。
