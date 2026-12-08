//! 会话与运行的读取面
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

/// 权威 schema 的版本号。**任何**改动 [`create_schema`] / [`create_indexes`] 的提交都必须 +1。
///
/// 版本号是「库结构与代码是否匹配」的唯一判据。版本不符时（见 [`Db::open`]）：
/// - 旧了且在可迁移范围内 → **逐链就地迁移**（[`crate::db::migrations`]），数据保留；
/// - 太旧 / 相距超过上限 → 归档成 `data.db.rebuild-<stamp>` 后重建空库；
/// - 比程序新 → 拒绝启动（exe 被换回了旧版）。
///
/// 升版本时必须同时做两件事：在下面的版本历史里记一行原因；**在 `migrations.rs` 的链尾
/// 追加一步 `from = 旧版本`**（只加列/加表/加索引；索引必须在链的最后一步）。
/// `frontend/gates/schemaVersion.test.mjs` 守「改了 DDL 就必须升版本」与链的连续性。
///
/// 版本历史：
/// - 1：初始版本。
/// - 2：丢弃为兼容旧库保留的全部宽松解析代码。
/// - 3：新增代码向量索引两张表（后随向量检索整份移除）。
/// - 4：删除 `file_snapshots` 表与其索引（任务级撤销整份移除）。
/// - 5：删除 `autopilot_tasks`（无人值守整份移除）与 `code_files` / `code_chunks`
///   （向量检索整份移除）；升级改为就地迁移，历史会话保留。
/// - 6：新增 `session_goals`（`/goal` 持久目标，一行一个会话）。
/// - 7：删除 `session_messages` 与其三个索引（跨会话投递整份移除；派生表，可重建）。
/// - 8：`session_goals` 加 Qoder 协议层字段（轮次预算 / credits / 运行中累计耗时）；
///   Qoder Goal 引擎整体替代 codex 移植版（见 `docs/DESIGN-goal-qoder.md`）。
/// - 9：多角色团队。`sessions` 加 `parent_session_id`（成员子会话回指队长）/ `team_id`；
///   新增 `team_tasks` 表与两个索引。**本版起恢复逐链迁移**（`migrations.rs`）：
///   v8 库就地升级、数据保留，不再归档重建（见 `docs/DESIGN-db-upgrade.md`）。
/// - 10：编排可见性。`team_tasks` 加 `delivered_at`（队长已消费的结论投递标记）与
///   `progress` / `progress_at`（成员最近一条进度摘要与时刻）。前两列让「队长本轮结束时
///   到达的结论」不再永久丢失，后两列让名册条能显示成员在干什么。
///   三列都是**可空、追加在表末尾**（`row_to_team_task` 的取值下标同步）。
/// - 11：交付里的「改动」块改由宿主生成。新增 `run_file_edits` 表（写类工具每次落盘带来的
///   增删行数，主键 `(run_id, path)`）与索引：模型的数字是估算，改动量是可测量的事实。
///   交付聚合按「会话树 + 本次任务创建时刻」，因此编排模式下成员的改动自动计入队长交付
///   （见 `crate::file_edits`）。
/// - 12：交付验证与返工的机械判据。`team_tasks` 加 `claimed_at`（任务被认领的时刻，
///   认领与 `queued → running` 在同一个条件 UPDATE 里完成）与 `scope_id`（返工预算的作用域）；
///   新增 `run_execs`（本 run 里成功执行过的命令，`finish_task` 据此判「改了代码跑没跑过」）
///   与 `acceptance_rounds`（按 scope 的返工轮次，只增不减）。
///   索引全部落在迁移链尾（`v12_exec_gate_and_claim`）。
/// - 13：成员执行的**工具流水**落库。`team_tasks` 加 `tools_json`（可空、追加在表末尾）：
///   成员 run 收尾时把「这次执行调用过哪些工具」写一次，因为紧接着 `finish_run` 会把这批
///   `run_events` 收敛成一条摘要，之后谁也重建不出来。委派卡片的三层展开（谁在做什么 /
///   每个人调了什么）与刷新后的回看都读这一列，不再靠「事件还没被回收」这个时间窗。
///   索引从 v12 那一步整段搬到链尾 `v13_member_tool_calls`（`indexLast` 门禁）。
/// - 14：验证门禁的**逃生口**不再是自报。`run_execs` 加 `ok`（常量默认 1，不随行数增长）：
///   `done` / `partial` 取「至少一条 `ok=1`」，`blocked` 取「至少一条尝试（含 `ok=0`）」。
///   在此之前 `blocked` 由模型自己填，改完文件一次命令都不跑也能绕过整条门禁。
///   索引从 v13 那一步整段搬到新链尾 `v14_exec_attempts`（`indexLast` 门禁）。
/// - 15：定时任务。新增 `scheduled_tasks` 表（一条「路径 + 指令 + 排期」，到点建一条普通
///   会话 + 一轮普通任务）与索引 `idx_scheduled_tasks_due`（到点查询每 20 秒跑一次）。
///   run 的状态**不抄进本表**（只有 `runs` 一个作者），列表查询现取。
///   索引从 v14 那一步整段搬到新链尾 `v15_scheduled_tasks`（`indexLast` 门禁）。
pub(crate) const SCHEMA_VERSION: i64 = 15;

/// 归档旧库副本，返回时间戳。
///
/// 用 `VACUUM INTO` 而不是直接改名：它由 SQLite 自己写出一份一致的**单文件**快照
/// （含 WAL 中已提交但未 checkpoint 的事务），副本本身完整可读，不需要另存 `-wal` / `-shm`。
///
/// 归档失败**必须上抛**：调用方随后会删除原库，没有副本就删等于静默丢数据。
/// **不按数量回收**：它可能是这台机器上最后一份含用户数据的副本，是回滚点而非缓存。
fn archive_for_rebuild(conn: &Connection, db_path: &Path) -> anyhow::Result<String> {
    snapshot_database(conn, db_path, "rebuild")
}

/// 落一份迁移前回滚副本 `data.db.premigrate-<stamp>`，返回时间戳。
///
/// 与 [`archive_for_rebuild`] **同一实现**，只差命名：`rebuild-*` 意味着「历史已弃」，
/// `premigrate-*` 意味着「结构变过、数据还在」。混用会让排查者误判，所以两种前缀
/// 各自对应一条路径，但 `VACUUM INTO` 只写一次。
fn snapshot_for_migration(conn: &Connection, db_path: &Path) -> anyhow::Result<String> {
    snapshot_database(conn, db_path, "premigrate")
}

/// `VACUUM INTO` 一份完整快照到 `<db>.<kind>-<stamp>`（`kind` = `rebuild` / `premigrate`）。
fn snapshot_database(conn: &Connection, db_path: &Path, kind: &str) -> anyhow::Result<String> {
    let stamp = crate::clock::stamp_millis();
    let dest = db_path.with_file_name(format!(
        "{}.{kind}-{stamp}",
        db_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "data.db".into())
    ));
    let dest_sql = dest.to_string_lossy().replace('\'', "''");
    conn.execute(&format!("VACUUM INTO '{dest_sql}'"), [])
        .with_context(|| format!("落快照失败（未改动原库）: {}", dest.display()))?;
    tracing::info!(snapshot = %dest.display(), kind, "已落数据库快照");
    Ok(stamp)
}

/// 删除库的三个文件（主库 + `-wal` + `-shm`）。
///
/// 只在**归档副本已经落盘**之后调用（见 [`archive_for_rebuild`]），且调用前必须
/// 已 `drop` 连接——Windows 上打开中的文件不能删除。
///
/// `-wal` / `-shm` 必须一起删：只删主库会留下一份含旧事务的 WAL，重建出的空库
/// 打开时可能回放它。文件不存在不算错误。
fn remove_db_files(db_path: &Path) -> anyhow::Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_owned();
        p.push(suffix);
        let p = std::path::PathBuf::from(p);
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("删除旧库文件失败: {}", p.display())),
        }
    }
    Ok(())
}

/// 读 `PRAGMA user_version`，**失败必须上抛**（不能像 [`pragma_i64`] 那样压成 0）。
///
/// 这条是 2026-11-20 数据丢失事故的判据分界：`pragma_i64` 的「失败返回 0」对
/// `page_count` 这类维护读数是合理默认值，但对版本闸门是灾难——「读不出来」与
/// 「版本号是 0」被压成同一个值，后者意味着「删库重建」。
fn read_user_version(conn: &Connection) -> anyhow::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .context(
            "读取 PRAGMA user_version 失败（库可能已损坏或被独占锁住），已保留原文件、拒绝启动",
        )
}

/// 库里一张用户表都没有（= 全新安装刚建出来的空文件，而不是「有数据但版本旧」）。
///
/// 判据只数 `type='table'` 且名字不以 `sqlite_` 开头的行：SQLite 自己会建
/// `sqlite_sequence` 之类的内部表，把它们数进来会让「空库」永远判成「有数据」。
fn is_empty_database(conn: &Connection) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        [],
        |r| r.get(0),
    )?;
    Ok(n == 0)
}

/// 库真的能被 SQLite 读吗：能查出 `sqlite_master` 才算。
///
/// 为什么不能只看 [`read_user_version`] 成功与否：新建的空库对任何 PRAGMA 都会返回
/// 合法值，但「文件不是 SQLite」的形态在 `Connection::open` 时是**惰性**失败的
/// （SQLite 不校验文件头，第一次真正读页才报 `file is not a database`）。
/// 因此必须主动读一次真实表结构；读不到就是「不是库」，而不是「版本号不同」。
fn is_sqlite_database(conn: &Connection) -> bool {
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .is_ok()
}

impl Db {
    /// 取数据库连接锁。
    ///
    /// `pub(crate)`：`db` 的子模块需要直接执行 SQL，共用同一份中毒错误文案。
    pub(crate) fn lock(&self) -> anyhow::Result<std::sync::MutexGuard<'_, Connection>> {
        // PoisonError 持有非 Send 的 MutexGuard，不能直接 `?` 进 anyhow，转成纯错误
        //
        // **不要改成 `into_inner()` 自动恢复**（曾试过，被两条既有用例当场拦下）：
        // 锁中毒 = 某个持锁线程 panic 了，那是程序缺陷的强信号。这里保持 Err，让故障
        // 沿着既定链路外显：所有 DB 操作失败 → `/api/health` 判 `db_probe_failed` →
        // 返回 503 → 外部看门狗重启进程。这条链是**自动的**（不靠人工），满足
        // 「状态可自愈」；而自动取回会把「发生过 panic」压成一条日志，健康端点回到
        // ok，于是「活着但内部已崩过一次」再也无法被观测（违反「故障可观测」）。
        //
        // 它同时是本仓**唯一**能稳定制造「读库失败」的手段（`health::tests` 与
        // `routes::tests` 各有一条用例靠它；两处注释都写明「用的是生产的 lock() 路径，
        // 没有引入测试专用后门」）。改成自动恢复，那两条降级判据就没有任何用例守了。
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库连接锁已中毒"))
    }

    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("创建数据目录失败: {}", data_dir.display()))?;
        let db_path = data_dir.join("data.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("打开数据库失败: {}", db_path.display()))?;

        // — schema 版本闸门：相同直接用；旧了就地迁移；太旧/前向不兼容才归档重建 —
        //
        // 五条分流（完整契约见 `docs/DESIGN-db-upgrade.md` §5）：
        //   ① `user_version == SCHEMA_VERSION` → 直接用；
        //   ② **全新安装**（版本号 0 且库里一张表都没有）→ 直接建表，不落归档；
        //   ③ `found > SCHEMA_VERSION`（库比程序新）→ **Err，保留原文件**。
        //      这只意味着 exe 被换回了旧版——重建会把新版数据全部归档掉，绝不允许；
        //   ④ 读不出 `user_version` / 不是 SQLite → Err 上抛并保留原文件；
        //   ⑤ `found < SCHEMA_VERSION`：
        //      - `found < MIN_MIGRATABLE_VERSION` 或相距超过 `MAX_MIGRATION_STEPS`
        //        → `VACUUM INTO` 归档成 `data.db.rebuild-<stamp>`，删三件套，重建空库；
        //      - 否则 → 落 `data.db.premigrate-<stamp>` 回滚副本 → 逐链迁移（数据保留）。
        //        迁移失败 ⇒ Err、保留原库与副本，**不降级成重建**。
        //
        // **归档/副本是改动原库的前置条件，不是可选项**：删除或迁移之前快照必须已经落盘，
        // 否则一次失败的快照就等于静默丢数据。
        //
        // 「全新安装」这一支不能省：新库的 `user_version` 天然是 0，若不区分，
        // 每次首次启动都会给自己造一份归档垃圾。
        let mut conn = conn;
        let found = read_user_version(&conn)?;
        let empty_file = found == 0 && is_empty_database(&conn)?;
        // 本进程是否亲手打过版本号（决定末尾还要不要打：迁移路径的版本号由每一步自己写）。
        let mut version_stamped = false;
        if found != SCHEMA_VERSION && !empty_file {
            if !is_sqlite_database(&conn) {
                anyhow::bail!(
                    "{} 不是可用的 SQLite 数据库（读不出 sqlite_master），已保留原文件、拒绝启动。                     文件名不是 data.db 时请人工检查；确实要重建请先把它移走再启动。",
                    db_path.display()
                );
            }
            if found > SCHEMA_VERSION {
                anyhow::bail!(
                    "数据库 schema 版本 v{found} 比程序新（程序期望 v{SCHEMA_VERSION}）：\
                     可执行文件被换回了旧版。已保留原文件、拒绝启动（重建会把新版数据归档掉）。"
                );
            }
            let steps = SCHEMA_VERSION - found;
            if found < MIN_MIGRATABLE_VERSION || steps > MAX_MIGRATION_STEPS {
                let stamp = archive_for_rebuild(&conn, &db_path)?;
                tracing::warn!(
                    found,
                    want = SCHEMA_VERSION,
                    snapshot = %stamp,
                    "数据库 schema 版本过旧（低于可迁移基线或相距超过上限）：旧库已归档为 data.db.rebuild-{stamp}，重建空库"
                );
                // 必须先释放连接：Windows 上打开中的文件不能删除。
                drop(conn);
                remove_db_files(&db_path)?;
                conn = Connection::open(&db_path)
                    .with_context(|| format!("重建数据库失败: {}", db_path.display()))?;
            } else {
                // 副本写不出来就不许改原库；磁盘余量不足也拒绝（不赌一次写满盘）。
                ensure_free_space_for_snapshot(&db_path)?;
                let stamp = snapshot_for_migration(&conn, &db_path)?;
                tracing::warn!(
                    found,
                    want = SCHEMA_VERSION,
                    snapshot = %stamp,
                    "数据库 schema 版本不符：已落迁移前副本 data.db.premigrate-{stamp}，开始就地迁移（数据保留）"
                );
                migrate_to(&mut conn, found, SCHEMA_VERSION).with_context(|| {
                    format!(
                        "数据库迁移失败（库 v{found} → 目标 v{SCHEMA_VERSION}）：原库与迁移前副本 \
                         data.db.premigrate-{stamp} 均已保留，已拒绝启动"
                    )
                })?;
                version_stamped = true;
            }
        }

        // auto_vacuum=INCREMENTAL：让删除会话/清理事件后回收的空闲页可被 incremental_vacuum
        // 交还文件系统，避免库文件只涨不缩。**必须在建表之前设置**（表一旦存在就改不动，
        // 改完还要 VACUUM 才生效）。
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        // WAL：读写并发（主 run 事件写入与 SSE 订阅端重放不再互相阻塞）。
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // busy_timeout：并发写（主 run + 恢复调度）在锁竞争时**等待**而非立刻
        // 返回 SQLITE_BUSY。此前未设置 → 偶发「database is locked」会直接判定为 DB 故障并终止任务。
        // 5s 与常见 SQLite 客户端默认一致，远超单条小事务的持锁时间。
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        // synchronous=NORMAL：WAL 下的安全档位（崩溃至多丢最近一个事务，不会损坏库），
        // 相比 FULL 显著减少每次提交的 fsync，事件日志逐条写入是主要受益路径。
        conn.pragma_update(None, "synchronous", "NORMAL")?;

        // 建表 → 建索引（顺序强制：索引引用的列必须先存在）→ 打上版本号。
        // `IF NOT EXISTS` 让它在迁移过的库上是空操作：迁移已经把 v9 的列/表/索引建好，
        // 这里只补齐迁移没管的东西（迁移只负责「老库缺什么」，权威 DDL 仍是下面这一份）。
        create_schema(&conn)?;
        create_indexes(&conn)?;
        // **迁移路径不重打版本号**（C8）：每一步迁移已在自己的事务里写了目标版本。
        // 这里再盖一次会把一次「中途失败但被 catch 住」的迁移盖章成成功。
        if !version_stamped {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }

        // ── 启动维护：三步都**只是空间优化，失败绝不致命** ──────────────────
        //
        // 判据（2026-12 实测路径）：这三步最可能失败的时刻恰恰是它们的库存告急时刻——
        // 磁盘紧张、库被别的连接占着、杀毒软件正锁文件。把 Err 上抛到 `Db::open` 会让
        // 进程拒绝启动，而看门狗会在**完全相同的条件**上把进程再拉起来：一次磁盘紧张
        // 就能把服务钉死在启动失败上，重启一万次也不会好（日志里每轮一条同样的错误，
        // 没有任何自愈路径）。它本来完全可用——`VACUUM` 只是把空闲页还给文件系统。
        //
        // 运行期同一步骤（`Db::maintain_storage`）早已是「逐项独立成败、失败只记该项」，
        // 启动期与运行期必须是同一口径。判断「库能不能用」的是 `quick_check`（在最后），
        // 不是空间优化。护栏：`启动维护失败不得阻断启动`。
        //
        // 清理终态 run 的重型事件日志（保留 outcome 摘要）。新建的库上恒为 0 行，
        // 跑它是为了「进程中途被杀留下的终态 run」。
        match prune_stale_run_events(&conn) {
            Ok(()) => {}
            Err(e) => tracing::warn!("启动期清理终态 run 事件失败（下轮维护重试）: {e:#}"),
        }
        // 超量工具图片就地回收（单张全屏截图 base64 约 4.98 MB）。
        // 此后由写入侧的每会话收敛与周期维护兜住，见 [`prune_tool_images_on`]。
        match prune_tool_images_on(&conn, TOOL_IMAGE_KEEP_LAST) {
            Ok(0) => {}
            Ok(n) => tracing::info!(count = n, "启动维护：回收超出上限的工具图片"),
            Err(e) => tracing::warn!("启动期工具图片回收失败（下轮维护重试）: {e:#}"),
        }
        // 空闲页回收（含 `VACUUM`：要写一份与库同量的临时副本，磁盘不足即失败）。
        match reclaim_free_pages(&conn) {
            Ok(()) => {}
            Err(e) => tracing::warn!("启动期空闲页回收失败（库仍可用，下轮维护重试）: {e:#}"),
        }
        // 完整性校验（页级结构 + 索引一致性）：`SELECT 1` 探针发现不了断电/部分写造成的页级
        // 损坏，而自迭代构建 + 看门狗重启正是这类中断的高发场景。此处跑一次并把结论缓存，
        // 供健康端点 O(1) 读取（不进每请求路径，代价见 `Db::quick_check`）。
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            changes: Arc::new(std::sync::atomic::AtomicU64::new(INTEGRITY_UNKNOWN)),
            stats_cache: Arc::new(std::sync::Mutex::new(MessageStatsCache::default())),
            finish_retries: Arc::new(Mutex::new(Vec::new())),
            dir: DirPath(data_dir.to_path_buf()),
        };
        db.quick_check()?;
        Ok(db)
    }

    pub fn create_session(&self, cwd: &str) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title: String = crate::paths::cwd_basename(cwd).to_string();
        let ts = crate::clock::now_rfc3339();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at) VALUES(?1,?2,?3,?4,?4)",
            rusqlite::params![id, cwd, title, ts],
        )?;
        Ok(Session {
            id,
            cwd: cwd.into(),
            title,
            created_at: ts.clone(),
            updated_at: ts,
            parent_session_id: None,
            team_id: None,
        })
    }

    /// 全部会话 id（只取 id，不碰其余列）。
    ///
    /// 唯一消费者是维护轮的**会话级设置残留兜底**：`session_models` / `session_roles`
    /// 存在 settings 里的两张 map，删除责任在调用方，而删除路径不止一条（HTTP 删会话、
    /// 定时任务收回空会话、将来可能还有）。实测就漏过一处：库里攒下了指向已删会话的
    /// `session_presets` 条目，永远不回收。
    ///
    /// 用一次 `SELECT id` 而不是逐个 `get_session`：会话数 × 一次查询是 N+1，而这里
    /// 每轮维护都要跑一次。
    pub fn all_session_ids(&self) -> anyhow::Result<std::collections::BTreeSet<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT id FROM sessions")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn get_session(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions WHERE id=?1"
        ))?;
        let mut rows = stmt.query_map([id], row_to_session)?;
        Ok(rows.next().transpose()?)
    }

    /// 删除会话（含级联清理）。
    ///
    /// 级联顺序：子代理会话 → run_inputs → run_queue → run_events → runs → messages →
    /// compactions → sessions（唯一实现见 [`delete_session_rows`]）。
    ///
    /// **子代理会话随派发者一起删**：它们不进侧栏（`groupByWorkspace` 按
    /// `parent_session_id` 过滤），用户没有单独的删除入口；父会话被删后它们会变成
    /// 「既看不见也删不掉」的孤儿，库只涨不缩。深度上限是 1（子代理不能再派），
    /// 所以一层就够——多一层递归只会掩盖「深度上限被改坏」这件事。
    pub fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let children: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM sessions WHERE parent_session_id=?1")?;
            let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for child in children {
            delete_session_rows(&tx, &child)?;
        }
        delete_session_rows(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn touch_session(&self, id: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET updated_at=?2 WHERE id=?1",
            rusqlite::params![id, crate::clock::now_rfc3339()],
        )?;
        Ok(())
    }

    /// 重命名会话标题。标题为空串时拒绝，避免把会话标题清空。
    ///
    /// **故意不刷新 `updated_at`**：侧栏按 `updated_at DESC` 排序，那个字段的意思是
    /// 「最近有过对话」，而改名只是改元数据。旧实现顺手刷新它，结果是
    /// 「重命名一条很久以前的会话」会把它整条顶到列表最前 —— 用户没做任何事却重排了列表。
    pub fn rename_session(&self, id: &str, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        if title.is_empty() {
            anyhow::bail!("标题不能为空");
        }
        self.lock()?.execute(
            "UPDATE sessions SET title=?2 WHERE id=?1",
            rusqlite::params![id, title],
        )?;
        Ok(())
    }

    /// 仅当标题**仍是 `expected`** 时才改名；返回是否真的写入了。
    ///
    /// 为什么不是「先 `get_session` 判断、再 `rename_session`」：两步之间隔着若干取锁区间
    /// （自动标题那条路径中间还有一次几秒的上游调用），用户完全可能在这段时间里手改标题。
    /// 无条件 `UPDATE` 会把用户刚打的字悄悄换掉，而 `is_default_title` 的承诺正是
    /// 「已改过的标题不会被覆盖」。判据与写入必须在**同一条语句**里，才不存在窗口——
    /// 与 `insert_inbox_message_checked` / `create_run_if_idle` 同一处置。
    ///
    /// 返回 `Ok(false)` 表示「被别处改过了，本次不写」（不是错误：那正是要防的竞态）。
    pub fn rename_session_if_default(
        &self,
        id: &str,
        title: &str,
        expected: &str,
    ) -> anyhow::Result<bool> {
        let title = title.trim();
        if title.is_empty() {
            anyhow::bail!("标题不能为空");
        }
        let n = self.lock()?.execute(
            "UPDATE sessions SET title=?2 WHERE id=?1 AND title=?3",
            rusqlite::params![id, title, expected],
        )?;
        Ok(n > 0)
    }

    /// 统计会话内某角色的消息条数（标题生成用：判断是否首轮用户消息）。
    pub fn count_messages_by_role(&self, session_id: &str, role: &str) -> anyhow::Result<i64> {
        let n: i64 = self.lock()?.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1 AND role=?2",
            rusqlite::params![session_id, role],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    // ---------------------------------------------------------------------
    // Runs（任务）与 RunEvents（事件日志）
    // ---------------------------------------------------------------------

    /// 插入任务（status=pending，phase=None）。
    /// 直接创建一条 pending 任务（同一会话可有多条），**仅测试使用**。
    ///
    /// 生产路径一律走 [`Db::create_run_if_idle`]：单事务内检查活跃任务，
    /// 保证「同一会话至多一个活跃 run」。测试需要连续造多条历史任务时才用它。
    #[cfg(test)]
    pub fn create_run(
        &self,
        session_id: &str,
        user_content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = crate::clock::now_rfc3339();
        self.lock()?.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, images, ts],
        )?;
        Ok(Run::pending(id, session_id, user_content, images, ts))
    }

    pub fn get_run(&self, id: &str) -> anyhow::Result<Option<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id=?1"))?;
            let mut rows = stmt.query_map([id], row_to_run)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 会话是否仍有活跃任务（pending/running）。
    ///
    /// 给「中断缺口落盘」当闸门：会话还在跑时，未返回的 tool 结果是进行中，
    /// 不是中断。若在 `GET /messages` 时把它们写成「进程重启中断」，用户会看到
    /// 假失败，而真实结果稍后入库会变成同一 call_id 两行——自愈会留下假失败、丢掉真结果。
    pub fn session_has_active_run(&self, session_id: &str) -> anyhow::Result<bool> {
        let n: i64 = self.lock()?.query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [session_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 覆盖已有 tool 结果正文（用于把误标的中断占位换成恢复出的真实结果）。
    /// 找不到对应行时返回 `false`，不插入。
    #[cfg(test)]
    pub fn update_tool_result_text(
        &self,
        session_id: &str,
        call_id: &str,
        result: &str,
    ) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE messages SET tool_result=?3
             WHERE session_id=?1 AND tool_call_id=?2 AND role='tool' AND superseded_by IS NULL",
            rusqlite::params![session_id, call_id, result],
        )?;
        Ok(n > 0)
    }

    /// 会话最新一条任务（无论终态；无则 None）。
    pub fn latest_run(&self, session_id: &str) -> anyhow::Result<Option<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs WHERE session_id=?1
                         ORDER BY created_at DESC, id DESC LIMIT 1"
            ))?;
            let mut rows = stmt.query_map([session_id], row_to_run)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 任务列表（任务管理面板 / 历史查询），按创建时间倒序。
    ///
    /// `session_id` 限定会话，`status` 限定状态（可多值，任一命中即返回）。
    ///
    /// `status` 用 IN 而非 `=`：`interrupted` / `cancelled` / `error` 这三个终态各有读者
    /// （排查中断、看被取消、看失败），一次查询就能拿到，不用逐状态各查一遍。
    /// 空 `status` 不作过滤（返回全部），避免「传空数组得到空结果」这种反直觉行为。
    ///
    /// `limit` 由调用方给上界（HTTP 层硬限制），避免一次拉出全表。
    pub fn list_runs(
        &self,
        session_id: Option<&str>,
        statuses: &[String],
        limit: i64,
    ) -> anyhow::Result<Vec<Run>> {
        let conn = self.lock()?;
        let mut wheres: Vec<String> = Vec::new();
        if session_id.is_some() {
            wheres.push("session_id = ?1".into());
        }
        if !statuses.is_empty() {
            // 占位符从 ?2 起（?1 已被 session_id 占用），保证参数绑定顺序与 SQL 一致。
            let base = if session_id.is_some() { 2 } else { 1 };
            let ph: Vec<String> = (0..statuses.len())
                .map(|i| format!("?{}", base + i))
                .collect();
            wheres.push(format!("status IN ({})", ph.join(",")));
        }
        let where_sql = if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        };
        // limit 由调用方保证 >=1（HTTP 层 clamp）；SQL 里再夹一道，防意外传 0/负数。
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM runs {where_sql}
             ORDER BY created_at DESC, id DESC LIMIT {}",
            limit.clamp(1, 1000)
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut params: Vec<&dyn rusqlite::ToSql> = Vec::new();
        if let Some(sid) = session_id.as_ref() {
            params.push(sid);
        }
        for s in statuses {
            params.push(s);
        }
        let rows = stmt.query_map(params.as_slice(), row_to_run)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 全局待执行队列深度（`run_queue` 行数）。供健康自省报告「积压多少」。
    ///
    /// 与 `queued_counts()`（按会话分组）分工：本函数只要一个标量，避免为读一个总数
    /// 而拼出每会话的 map。
    pub fn queued_total(&self) -> anyhow::Result<i64> {
        self.lock().and_then(|conn| {
            // run_queue 表可能尚未建出（测试里的裸库、或建表前的中途状态），退化为 0 而不是报错。
            if !table_exists(&conn, "run_queue").unwrap_or(false) {
                return Ok(0);
            }
            Ok(conn.query_row("SELECT COUNT(*) FROM run_queue", [], |r| r.get(0))?)
        })
    }

    /// 全部会话涉及的工作目录（**去重**，只取 cwd 列）。
    ///
    /// 专用查询而非复用 `list_sessions_with_runs`：维护任务只需要 cwd 集合，
    /// 前者会为每个会话调一次 LEFT JOIN 子查询并拼出完整 `Session` 对象（含标题/时间），
    /// 会话多时这是一处随数据规模增长的分配开销。SQL 层 `DISTINCT` 也让去重成本落在 DB。
    pub fn distinct_session_cwds(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT DISTINCT cwd FROM sessions WHERE cwd IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// **有活跃任务**（pending/running）的会话工作目录（去重）。
    ///
    /// 与 [`Db::distinct_session_cwds`] 的区别就是 `WHERE r.status IN (...)`：
    /// 后者是「历史上出现过的所有工作区」（无界），本方法是「**此刻**可能正在被用的那些」
    /// ——MCP 的项目层内存按它保活（见 `mcp::active_roots`）。
    /// 用 JOIN 而不是先拉会话再逐个查 run：后者是 N+1 查询，而本方法每 5 秒跑一次。
    pub fn distinct_active_session_cwds(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT s.cwd FROM sessions s
             JOIN runs r ON r.session_id = s.id
             WHERE r.status IN ('pending','running') AND s.cwd IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话列表（含每个会话最新一条 run 的摘要），按 `updated_at` 倒序。
    ///
    /// **列的是「顶层会话 + 子代理会话」**，判据是 `parent_session_id IS NULL OR team_id IS NULL`：
    /// - 顶层会话：`parent_session_id` 为 `NULL`，恒在；
    /// - 子代理会话：`parent_session_id` 回指派发者、`team_id` 保持 `NULL`（见
    ///   [`Db::create_subagent_session`]）。它们必须**能被读到**，否则点开子代理会话时
    ///   其它读数（cwd / 存在性）会全部退化成「会话不存在」——把一条真会话说成不存在，
    ///   是本仓最忌讳的那类谎话；
    /// - 已删除的团队编排留下的成员子会话：`team_id` 非空 → 继续隐藏（那一版功能已整体移除，
    ///   它们既没有入口也没有归属，重新露面只会让侧栏出现一堆无法解释的旧会话）。
    ///
    /// 前端侧栏按 `parent_session_id` 过滤成「只显示顶层」，缩进/过滤是**呈现**决定，
    /// 后端不替它做取舍（`服务器权威.md`：服务端给事实，界面做投影）。
    ///
    /// `limit` 是**本次请求要多少条**（`GET /api/sessions` 的 `?limit=`）：
    /// 0 或超界都夹到 [`MAX_SESSION_LIST_ROWS`]，缺省由调用方传 [`DEFAULT_SESSION_LIST_ROWS`]。
    /// 为何有参数而不再写死：写死一个上限 = 之后的会话在界面上永久不可达（不是容量问题，
    /// 是可访问性问题）。
    pub fn list_sessions_with_runs(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<(Session, Option<RunBrief>)>> {
        let limit = limit.clamp(1, MAX_SESSION_LIST_ROWS);
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {cols},
                    r.id, r.status, r.phase
             FROM sessions s
             LEFT JOIN runs r ON r.id = (
                 SELECT id FROM runs WHERE session_id = s.id
                 ORDER BY created_at DESC, id DESC LIMIT 1
             )
             WHERE s.parent_session_id IS NULL OR s.team_id IS NULL
             ORDER BY s.updated_at DESC
             LIMIT {limit}",
            cols = prefixed_session_columns("s")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            let s = row_to_session(r)?;
            let brief = match r.get::<_, Option<String>>(SESSION_ARITY)? {
                Some(id) => Some(RunBrief {
                    id,
                    status: r.get(SESSION_ARITY + 1)?,
                    phase: r.get(SESSION_ARITY + 2)?,
                    // 由路由层按进程内注册表补齐（DB 不知道挂起中的提问）
                    pending_ask: false,
                    pending_ask_text: None,
                }),
                None => None,
            };
            Ok((s, brief))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
