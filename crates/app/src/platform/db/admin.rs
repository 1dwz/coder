//! 设置读写与健康自省（`impl Db` 的第二块）。
//!
//! 从 `db/mod.rs` 抽出：这组方法不碰业务表（sessions/messages/runs），只负责
//! **配置键值** 与 **运维读数**（库大小 / 消息统计 / 完整性校验 / 维护）。
//! 与业务数据访问是两类关心点，分开后各自的改动动机互不干扰。

use super::*;
impl Db {
    pub fn get_setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT value FROM settings WHERE key=?1")?;
        let mut rows = stmt.query_map([key], |r| r.get::<_, String>(0))?;
        Ok(rows.next().transpose()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "INSERT INTO settings(key, value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }

    /// 数据库文件绝对路径（取自 `PRAGMA database_list` 的 `file` 列）。
    /// 健康自省端点据此报告库文件大小；取不到时返回 None（不 panic）。
    pub fn path(&self) -> Option<std::path::PathBuf> {
        let conn = self.lock().ok()?;
        conn.query_row("PRAGMA database_list", [], |r| r.get::<_, String>(2))
            .ok()
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
    }

    /// 数据库**磁盘占用**（主库文件 + `-wal` + `-shm`，字节）。
    ///
    /// 三个文件都要算：WAL 模式下的新写入先落 `-wal`，只看主库文件会严重低报真实占用，
    /// 也无法反映「WAL 无限增长」这类长期运行问题。
    pub fn disk_usage(&self) -> DbDiskUsage {
        let Some(main) = self.path() else {
            // **留痕**（2026-12 审查 P2）：下面的字节读数会全是 0，而 0 与「读失败」
            // 在健康读数里不可区分——`wal_dominant` 还会因此判成「WAL 不占主导」，
            // 把一个危险态报成安全。把这三个字节读数改成 `Option<u64>` 要连带改
            // `/api/health` 的契约与前端类型（另一件事），这里先把「读不出来」记进日志，
            // 否则它连一条归因线索都没有。
            tracing::warn!(
                "数据库路径读取失败（PRAGMA database_list 无 file）：本次磁盘占用读数全部为 0，不是「确实为 0」"
            );
            return DbDiskUsage::default();
        };
        let size_of = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let mut wal = main.as_os_str().to_owned();
        wal.push("-wal");
        let mut shm = main.as_os_str().to_owned();
        shm.push("-shm");
        DbDiskUsage {
            main_bytes: size_of(&main),
            wal_bytes: size_of(std::path::Path::new(&wal)),
            shm_bytes: size_of(std::path::Path::new(&shm)),
        }
    }

    /// 当前活跃（pending/running）任务数。健康自省用。
    ///
    /// 查询失败返回 `None`（序列化为 `null`）：「读不到」≠「0 条」，不得把故障伪装成健康值。
    pub fn active_run_count(&self) -> Option<i64> {
        self.lock().ok().and_then(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM runs WHERE status IN ('pending','running')",
                [],
                |r| r.get(0),
            )
            .ok()
        })
    }

    /// `messages` 表的**行数与体积读数**，供健康自省暴露「会话历史的逻辑增长」。
    ///
    /// 为什么需要它：`db.main_bytes` 只反映**物理**占用，而回收（`finish_run` 删事件、
    /// `reclaim_free_pages_on` 交还空闲页）会让物理体积**回落**——于是「历史只增不减」
    /// 这个真实的长期风险在物理读数上完全不可见。实测线上库 5640 行消息中有 4027 行
    /// （71%）已被压缩取代（`superseded_by IS NOT NULL`）：它们不再进入模型上下文，
    /// 但按设计**不删除**（UI 与审计仍可见全量，见 [`Message::superseded_by`]），
    /// 因此会随压缩次数只增不减。
    ///
    /// 本读数把这件事变成可观测信号（对齐 7x24 标准的「资源占用必须可观测」），
    /// 判读方法：`superseded` 占比持续上升且 `bytes` 单增，即为「压缩在累积死重」。
    /// `bytes` 只统计正文与工具结果两列（历史的主体），**图片单列在 `images_bytes`**：
    /// 二者必须分开看，否则「两次截图写进 9.97 MB」这种事在 `bytes` 上完全不可见
    /// （实测同期 `bytes` 只有 35 KB）。
    pub fn message_stats(&self) -> Option<MessageStats> {
        self.message_stats_with_ttl(MESSAGE_STATS_TTL_MS)
    }

    /// 带显式 TTL 的读数（测试用它把 TTL 压到 0 / 很大，以验证两条路径）。
    ///
    /// `ttl_ms = 0` 等价于「不缓存」（每次都现算）；大值则让缓存恒命中。
    /// 生产路径只经 [`Db::message_stats`] 用默认 TTL。
    pub(crate) fn message_stats_with_ttl(&self, ttl_ms: u128) -> Option<MessageStats> {
        // 当前连接累计改动行数：任何写入都会让它变大，是「缓存该失效了」的唯一判据。
        // 取不到连接（锁中毒）就当作已失效 —— 宁可多算一次，不要返回可能的旧值。
        let now_changes = self.lock().map(|c| c.total_changes()).unwrap_or(u64::MAX);
        // 命中（值存在、未过期、且期间没有写入）就 O(1) 返回。
        if let Ok(g) = self.message_stats_cell().lock() {
            if let (Some(v), Some(at)) = (g.value, g.at) {
                if ttl_ms > 0 && at.elapsed().as_millis() < ttl_ms && g.changes == now_changes {
                    return Some(v);
                }
            }
        }
        // 未命中：现算并回填。失败时若有旧值则回落旧值（一次瞬时失败不该让读数变 null）。
        match self.recompute_message_stats() {
            Ok(v) => {
                if let Ok(mut g) = self.message_stats_cell().lock() {
                    g.value = Some(v);
                    g.at = Some(std::time::Instant::now());
                    g.changes = now_changes;
                }
                Some(v)
            }
            Err(_) => self.message_stats_cell().lock().ok().and_then(|g| g.value),
        }
    }

    /// 本实例的消息读数缓存单元格。
    pub(crate) fn message_stats_cell(&self) -> &std::sync::Mutex<MessageStatsCache> {
        &self.stats_cache
    }

    /// 重算 `messages` 表读数并写入缓存（周期维护与启动路径调用）。
    ///
    /// 代价是**全表扫**（实测 39 MB / 11244 行 ≈ 53 ms），所以它不得出现在每请求路径上：
    /// 健康端点只读缓存，过期了才重算（见 [`MESSAGE_STATS_TTL_MS`]）。
    ///
    /// 失败时**保留上次读数**（不把缓存冲成空）：一次瞬时读失败不该让健康端点突然报 `null`。
    pub fn refresh_message_stats(&self) -> anyhow::Result<()> {
        let v = self.recompute_message_stats()?;
        // 重算之后重新取一次计数：重算本身不写库，但期间可能有别的写入。
        let changes = self.lock().map(|c| c.total_changes()).unwrap_or(0);
        if let Ok(mut g) = self.message_stats_cell().lock() {
            g.value = Some(v);
            g.at = Some(std::time::Instant::now());
            g.changes = changes;
        }
        Ok(())
    }

    /// 真正执行那条全表查询（不碰缓存）。
    fn recompute_message_stats(&self) -> anyhow::Result<MessageStats> {
        self.lock()?
            .query_row(
                "SELECT COUNT(*),
                            COALESCE(SUM(CASE WHEN superseded_by IS NOT NULL THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(LENGTH(COALESCE(content,'')) + LENGTH(COALESCE(tool_result,''))), 0),
                            COALESCE(SUM(LENGTH(COALESCE(images,''))), 0)
                     FROM messages",
                [],
                |r| {
                    Ok(MessageStats {
                        total: r.get(0)?,
                        superseded: r.get(1)?,
                        bytes: r.get(2)?,
                        images_bytes: r.get(3)?,
                    })
                },
            )
            .map_err(|e| anyhow::anyhow!("统计 messages 读数失败: {e}"))
    }

    /// 轻量健康探针：执行一次最小读查询，验证连接可用。
    ///
    /// `/api/health` 用它区分「进程活着但 DB 已不可用」与真正健康——
    /// 未做探针时接口恒返回 `ok`，无法反映「半死」状态。
    ///
    /// 注意：`SELECT 1` 只验证「连接可用」，**发现不了页级损坏**（断电/部分写导致）。
    /// 页级损坏由 [`Db::quick_check`]（低频、结果缓存）覆盖。
    pub fn health_probe(&self) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .map_err(|e| anyhow::anyhow!("数据库探针失败: {e}"))?;
        Ok(())
    }

    /// 完整性校验（`PRAGMA quick_check`）：检查页级结构与索引一致性。
    ///
    /// 与 [`Db::health_probe`] 互补——`SELECT 1` 只能发现「连接不可用」，无法发现断电/部分写
    /// 造成的页级损坏。`quick_check` 代价远高于探针（要扫全库索引与页），故**不进**每请求路径：
    /// `Db::open` 跑一次、周期维护（[`Db::maintain_storage`]）刷新，结论缓存到
    /// 供健康端点以 O(1) 读取（本实例上的读数，见 `Db` 定义处）。
    ///
    /// 返回 `Ok(true)` = 通过，`Ok(false)` = 检出损坏（结论已缓存）。执行本身失败（如库被
    /// 独占）视为 `false`，因为「校验跑不起来」同样是不可信信号。
    pub fn quick_check(&self) -> anyhow::Result<bool> {
        use std::sync::atomic::Ordering;
        let ok = match self.lock() {
            Ok(conn) => conn
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .map(|v| v == "ok")
                .unwrap_or(false),
            Err(_) => false,
        };
        // 写**本实例**的读数（不是进程级 static）：见 `Db` 定义处的说明。
        self.integrity_cell().store(
            if ok { INTEGRITY_OK } else { INTEGRITY_FAILED },
            Ordering::Relaxed,
        );
        if !ok {
            tracing::error!("数据库完整性校验未通过（PRAGMA quick_check != ok）");
        }
        Ok(ok)
    }

    /// 本实例的完整性读数单元格（`Db` 的第二个字段）。维护路径与测试直接用它读写。
    pub(crate) fn integrity_cell(&self) -> &std::sync::atomic::AtomicU64 {
        &self.changes
    }

    /// 最近一次完整性校验结论：`None` = 尚未校验，`Some(true/false)` = 通过/失败。
    ///
    /// 只读缓存读数，不做实际校验——健康端点据此报告，避免每请求扫全库。
    /// 读的是**本实例**上的值（不是进程级 static）：两个不同的库各说各话，
    /// 并行测试之间也不会互相覆盖（曾因共用 static 而随机红，见 `Db` 定义处）。
    /// 测试下若设置了覆盖值（见 `set_integrity_status_for_test`），优先返回覆盖值。
    pub fn integrity_status(&self) -> Option<bool> {
        use std::sync::atomic::Ordering;
        #[cfg(test)]
        {
            match INTEGRITY_OVERRIDE.load(Ordering::Relaxed) {
                1 => return Some(true),
                0 => return Some(false),
                2 => return None,
                _ => {}
            }
        }
        match self.integrity_cell().load(Ordering::Relaxed) {
            INTEGRITY_OK => Some(true),
            INTEGRITY_FAILED => Some(false),
            // INTEGRITY_UNKNOWN（尚未校验）：返回 None，让调用方把「未知」与「失败」区分开
            _ => {
                debug_assert_eq!(
                    self.integrity_cell().load(Ordering::Relaxed),
                    INTEGRITY_UNKNOWN,
                    "完整性状态只有 未知/通过/失败 三态"
                );
                None
            }
        }
    }

    /// 运行期维护：回收空闲页 + 截断 WAL + 刷新完整性校验。周期任务调用。
    ///
    /// WAL 截断由 [`reclaim_free_pages_on`] 在**每个**返回分支内完成（含 `freelist_count == 0`
    /// 的 early-return），因此本函数只需调用它一次。旧实现把 checkpoint 摆在本函数里、
    /// 且 `reclaim_free_pages_on` 在 `freelist_count == 0` 时 early-return —— 但调用顺序是
    /// 「先 checkpoint 再 reclaim」，语义上仍会截断；真正的问题在于**启动期**
    /// （`Db::open` → `reclaim_free_pages`）与任何只走 reclaim 的路径都漏掉了截断，且
    /// 「无删除的稳态库」恰好恒有空闲页 0，于是 `-wal` 只涨不落（实测线上 4.14MB vs 主库 647KB，
    /// 见 [`checkpoint_truncate`]）。把截断收进 reclaim 的每个分支后，两条路径都不会漏。
    ///
    /// 空闲页回收仍由内部阈值把关：空闲页占比未达 [`VACUUM_FREELIST_RATIO`] 时不重写整库。
    ///
    /// 顺带刷新 [`Db::quick_check`] 的缓存结论：完整性校验按小时级做一次即可，
    /// 与空间回收同一节拍，健康端点因此始终持有不太陈旧的读数。
    ///
    /// 顺带再跑一次 [`prune_stale_run_events`]：常规终态路径（`finish_run`）已在同事务内
    /// 回收，但**清理不得只挂在启动期**（7x24 标准明令禁止）。若某条 run 因异常（进程被杀、
    /// 写库失败）留下终态行与重型事件不一致的残留，只有周期任务能兜住它。
    ///
    /// `keep_secs` = 落盘/记账数据的保留窗口，由调用方（`boot::maintenance_round`）传入
    /// `MAINTENANCE_KEEP_SECS`。**窗口值只有一个作者**（`boot`），数据库侧不另存一份常量：
    /// 抄一份就会在两处各自演进，而症状是「清理删得太早（交付里少了几行改动）」——
    /// 不报错、只少数据。
    pub fn maintain_storage(&self, keep_secs: u64) -> anyhow::Result<()> {
        // 逐项**独立成败**，最后汇总。两个要求同时成立：
        //
        // ① **每一项都要被尝试**，不能因为前面某项失败就跳过后面。它们彼此无依赖，
        //    而排在前面的恰好是最容易因瞬时竞争失败的那几项（SQLITE_BUSY 超
        //    `busy_timeout`、磁盘紧张）。一路 `?` 会把故障从「一项没干成」放大成
        //    「本轮什么都没干」，而且下一轮很可能碰上同一个竞争——实测：库里只要有一条
        //    畸形 `run_events.payload`，`json_extract` 就报 `malformed JSON`，
        //    整轮维护从此**永久**卡在第一步。
        // ② **失败不得静默**：每项各记一条带原因的日志（便于直接定位是哪件事），
        //    汇总后再回报调用方，使「这轮维护不干净」仍是一个可判定的结果，
        //    而不是被摸平成 `Ok(())`。
        let mut failed: Vec<&str> = Vec::new();
        {
            let conn = self.lock()?;
            // 空闲页回收 + WAL 截断。截断同时是数据安全动作（已提交数据可能只在 `-wal` 里）。
            if let Err(e) = reclaim_free_pages_on(&conn) {
                tracing::warn!("周期维护：空闲页回收/WAL 截断失败（下轮重试）: {e:#}");
                failed.push("空闲页回收");
            }
            // 查询规划器统计（`PRAGMA optimize`）。为何必须接在这里：
            //
            // 本仓的查询计划靠着多个索引与一个**部分**索引（`idx_messages_tool_image`）；
            // 没有 `sqlite_stat1` 时规划器按默认选择率估值，而真实数据一旦偏离
            // （例如「工具图片只占千分之三」或「终态 run 占绝大多数」），它就会选错路径、
            // 把一次索引查找退化成全表扫。`PRAGMA optimize` 只在统计**确实过期**时才跑
            // `ANALYZE`，稳态下是一条空指令，所以每轮调用是廉价的。
            //
            // 它是独立一项：库被占用（SQLITE_BUSY）时这一项失败不应把其余回收记成没发生。
            match conn.execute_batch("PRAGMA optimize") {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!("周期维护：查询规划器统计更新失败（下轮重试）: {e:#}");
                    failed.push("规划器统计");
                }
            }
            // 兜底回收：终态 run 的重型事件在常规路径已由 finish_run 清掉，这里覆盖异常残留。
            if let Err(e) = prune_stale_run_events(&conn) {
                tracing::warn!("周期维护：终态任务重型事件回收失败（下轮重试）: {e:#}");
                failed.push("终态事件回收");
            }
            // 孤儿行：run 已不存在的事件、会话已不存在的消息。删会话时执行器要到下一个协作点
            // 才停下，中间它仍会往已删会话写消息与事件（未开 foreign_keys，那些写不报错）——
            // 实测 2026-12-04 一轮留下 2 条消息 + 8 条事件。上面的 `prune_stale_run_events`
            // 盖不到它们（它的判据要求 run 仍在 runs 里）。单轮上限 `ORPHAN_SWEEP_LIMIT`。
            match prune_orphan_rows_on(&conn, ORPHAN_SWEEP_LIMIT) {
                Ok((0, 0)) => {}
                Ok((events, messages)) => {
                    tracing::info!(events, messages, "维护：回收孤儿行（任务/会话已被删除）")
                }
                Err(e) => {
                    tracing::warn!("周期维护：孤儿行回收失败（下轮重试）: {e:#}");
                    failed.push("孤儿行回收");
                }
            }
            // 孤儿子会话：父会话已不存在（旧版本遗留或删除时并发插入）。它们不进侧栏、
            // 没有入口，必须随维护轮回收，否则库只涨不缩。单轮上限 `ORPHAN_SESSION_SWEEP_LIMIT`。
            match prune_orphan_sessions_on(&conn, ORPHAN_SESSION_SWEEP_LIMIT) {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "维护：回收父会话已不存在的子会话"),
                Err(e) => {
                    tracing::warn!("周期维护：孤儿子会话回收失败（下轮重试）: {e:#}");
                    failed.push("孤儿子会话回收");
                }
            }
            // 回收超出保留上限的**工具图片**（单张全屏截图 base64 约 4.98 MB，且历史重建会
            // 逐条重新发给模型）。写入侧每会话已即时收敛，这里兜住异常残留（写入侧收敛失败、
            // 或进程在收敛前被杀）。
            match prune_tool_images_on(&conn, TOOL_IMAGE_KEEP_LAST) {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "维护：回收超出上限的工具图片"),
                Err(e) => {
                    tracing::warn!("周期维护：工具图片回收失败（下轮重试）: {e:#}");
                    failed.push("工具图片回收");
                }
            }
            // 写类工具的改动读数（`run_file_edits`）：孤儿行 + 超过保留窗口的行。
            //
            // 窗口与落盘文件同一个（`keep_secs` = `boot::MAINTENANCE_KEEP_SECS` = 24h）：
            // 短于一次任务的生命周期就会在交付之前把读数删掉，症状是「改动块比实际少」
            // 且没有任何报错。
            match prune_file_edits_on(&conn, keep_secs) {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "维护：回收过期的文件改动读数"),
                Err(e) => {
                    tracing::warn!("周期维护：文件改动读数回收失败（下轮重试）: {e:#}");
                    failed.push("改动读数回收");
                }
            }
            // 成功执行记录（`run_execs`）：孤儿行 + 过期行。窗口与上面同一个——短了会在
            // 交付之前把「跑过」的证据删掉，症状是「明明跑了却被验证门禁拦下」。
            match prune_run_execs_on(&conn, keep_secs) {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "维护：回收过期的执行记录"),
                Err(e) => {
                    tracing::warn!("周期维护：执行记录回收失败（下轮重试）: {e:#}");
                    failed.push("执行记录回收");
                }
            }
            // 子代理交付标记（`settings` 表 `subagent_delivery:<run_id>`）：`settings` 不得随
            // 运行时间无界增长，而这一族键每派发一个子代理就多一条。
            //
            // **不能删得太早**：它是子代理结论 exactly-once 的唯一判据，删早了同一份结论会在
            // 历史里出现两遍。窗口用 `keep_secs`（24h）——重放只发生在进程重启后的恢复路径上，
            // 分钟级即可发生完，24h 足够宽裕。
            //
            // 必须走 `_on` 变体：本函数已持有连接，而 `Db` 的锁是 std Mutex（不可重入），
            // 在这里再 `self.lock()` 会死锁——不是报错，是整进程 DB 访问永久卡住。
            match prune_subagent_delivery_on(&conn, keep_secs as i64) {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "维护：回收过期的子代理交付标记"),
                Err(e) => {
                    tracing::warn!("周期维护：子代理交付标记回收失败（下轮重试）: {e:#}");
                    failed.push("子代理交付标记回收");
                }
            }
        }
        // 完整性校验同样独立成项：它的代价是扫全库，失败（如库被独占）不应
        // 让上面各回收项的成果被看作没发生。`quick_check()` 把页级损坏折算为 `Ok(false)`（不是 Err），
        // 只判 Err 会让真实损坏那一轮仍记成功；false 也必须进 failed。
        match self.quick_check() {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!("周期维护：完整性校验未通过（数据库可能损坏）");
                failed.push("完整性校验");
            }
            Err(e) => {
                tracing::warn!("周期维护：完整性校验未完成（保留上次读数）: {e:#}");
                failed.push("完整性校验");
            }
        }
        // 消息读数缓存同样独立成项：代价是全表扫（实测 53 ms / 11244 行），
        // 但它只在**这里**刷新，健康端点读缓存——不能让它退回每请求路径。
        // 失败保留上次读数，故不影响健康端点的可读性。
        if let Err(e) = self.refresh_message_stats() {
            tracing::warn!("周期维护：消息读数缓存未刷新（保留上次读数）: {e:#}");
            failed.push("消息读数缓存");
        }
        if failed.is_empty() {
            Ok(())
        } else {
            // 只列项目名、不重复错误正文：原因已在上面逐项记过，重复一份会让日志翻倍。
            anyhow::bail!(
                "本轮维护有 {} 项未完成：{}",
                failed.len(),
                failed.join("、")
            )
        }
    }

    /// 数据库文件的**取证读数**：主库与 `-wal` 的存在性、大小与创建时间。
    ///
    /// WAL 模式下已提交数据可能绝大部分只在 `-wal` 里（实测线上 4.14MB vs 主库 647KB），
    /// 而 `-wal` 丢失会让**已提交数据静默蒸发且 `quick_check` 仍返回 ok**。故按
    /// 「`-wal` 是否显著大于主库」判风险（见 `health.rs` 的 `wal_dominant`）。
    ///
    /// `main_created_ms` 用于识别「库是不是刚被新建出来的」：**必须配合本次开机时刻
    /// （`LastBootUpTime`）解读**——开机后首次启动 coder 时若 `data.db` 不存在，
    /// `Db::open` 会创建一个空库，其创建时间就等于那一刻（实测 9/15 09:35:16 即当日启动时刻，
    /// **不是**事故发生时刻）。若 `data.db` / `-wal` / `-shm` 三者创建时间**完全相同**，
    /// 说明整个三元组是一起新建的（当时它们都不存在）；普通重启只会更新 mtime、
    /// 保留 `-wal` 原有的创建时间。判读方法细节见 `.coder/memory/数据与回收.md`
    /// 的「数据丢失取证与已知风险」一节。
    pub fn file_stats(&self) -> DbFileStats {
        let Some(main) = self.path() else {
            tracing::warn!(
                "数据库路径读取失败（PRAGMA database_list 无 file）：本次文件取证读数全部为 0，不是「确实为 0」"
            );
            return DbFileStats::default();
        };
        let mut wal_path = main.as_os_str().to_owned();
        wal_path.push("-wal");
        let wal_path = std::path::PathBuf::from(wal_path);
        DbFileStats {
            main_bytes: std::fs::metadata(&main).map(|m| m.len()).unwrap_or(0),
            main_created_ms: created_epoch_ms(&main),
            wal_exists: wal_path.is_file(),
            wal_bytes: std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0),
            last_snapshot_stamp: latest_snapshot_stamp(&main, &[".premigrate-", ".rebuild-"]),
            // 取不到时如实报 `None`：压成 0 会让健康读数把「读失败」说成「全新空库」。
            schema_version: self
                .lock()
                .ok()
                .and_then(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)).ok()),
        }
    }
}

/// 目录里最近一份快照的时间戳（`data.db.<prefix><stamp>`）。
///
/// 判据来自**文件名**而不是 mtime：mtime 会被拷库、改系统时钟污染，
/// 时间戳是落快照时自己写进去的（见 [`crate::platform::db::sessions::snapshot_database`]）。
/// `prefixes` 带前导点与尾随连字符（`.premigrate-` / `.rebuild-`）。
fn latest_snapshot_stamp(main: &std::path::Path, prefixes: &[&str]) -> Option<String> {
    let dir = main.parent()?;
    let base = main.file_name()?.to_string_lossy().into_owned();
    let mut stamps: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(&base)?;
            prefixes
                .iter()
                .find_map(|prefix| rest.strip_prefix(prefix).map(str::to_string))
        })
        .collect();
    stamps.sort();
    stamps.pop()
}
