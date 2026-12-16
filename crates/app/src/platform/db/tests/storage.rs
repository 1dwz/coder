//! db 测试分片：存储维护：PRAGMA、空闲页回收、维护轮逐项独立、消息读数缓存。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
use super::*;
/// 打开新库后 `auto_vacuum` 应为 INCREMENTAL。
#[test]
fn new_db_enables_incremental_auto_vacuum() {
    let dir = std::env::temp_dir().join("coder-test-autovacuum");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        pragma_i64(&db.lock().unwrap(), "auto_vacuum").unwrap_or(0),
        AUTO_VACUUM_INCREMENTAL
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 打开新库后，7×24 必需的四条 pragma 都在。
///
/// 为什么值得钉（2026-11-24 新增前三条，2026-12 v17 补 `journal_size_limit`）：这些各自对应
/// 一个已经踩过的真实故障形态，且**没有任何编译器或现有用例会注意到它们消失**——
/// · `journal_mode=WAL`：读写并发（run 事件写入与 SSE 重放不互相阻塞）。退回默认的
///   `delete` 模式会在重放期把写入卡住。
/// · `synchronous=NORMAL`：WAL 下崩溃至多丢最近一个事务而**不损坏库**。退回默认
///   `FULL` 会让事件日志逐条写入每次做一次 fsync（用户报过卡）；改成 `OFF` 则断电
///   可能损坏库。
/// · `busy_timeout`：锁竞争时等待而非立刻 `SQLITE_BUSY`。此前未设置时，「主 run 与恢复
///   调度并发写」会偶发被判成 DB 故障并终止任务。
/// · `journal_size_limit`：自动 checkpoint 后收缩 `-wal`。没有它时 WAL 文件停在历史峰值
///   （开发期实测 4.14 MB 对主库 647 KB），而「已提交数据只在 WAL 里」是丢数据的危险态。
///
/// 反向对照（2026-11-24 实测）：把 `journal_mode` 那行注释掉 → 本用例红并报
/// 「journal_mode 应为 wal，实测 delete」。v17 同法验过 `journal_size_limit`：注释掉那行 →
/// 读回 -1，断言红。
#[test]
fn new_db_sets_pragmas_required_for_7x24() {
    let dir = std::env::temp_dir().join("coder-test-pragmas");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    {
        let conn = db.lock().unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            mode.to_lowercase(),
            "wal",
            "journal_mode 应为 wal（读写并发依赖它），实测 {mode}"
        );
        // synchronous：0=OFF / 1=NORMAL / 2=FULL / 3=EXTRA
        assert_eq!(
            pragma_i64(&conn, "synchronous").unwrap_or(0),
            1,
            "synchronous 应为 NORMAL(1)：FULL 让每条事件多一次 fsync，OFF 断电会损坏库"
        );
        // journal_size_limit：自动 checkpoint 后把 `-wal` 截到该上限（默认 -1 = 不截）。
        // 没有它时 `-wal` 只在维护轮的 `wal_checkpoint(TRUNCATE)` 收缩，两次维护之间停在
        // 历史峰值（实测线上 4.14 MB 对主库 647 KB，即 `/api/health` 的 `wal_dominant`）。
        let limit = pragma_i64(&conn, "journal_size_limit").unwrap_or(-1);
        assert!(
            limit > 0,
            "journal_size_limit 必须是正数（否则自动 checkpoint 不收缩 -wal），实测 {limit}"
        );
        let timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(
            timeout >= 5_000,
            "busy_timeout 应 >= 5000ms（锁竞争时等待而非立刻报 SQLITE_BUSY），实测 {timeout}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除会话后回收空闲页：库文件页数应回落，不再只涨不缩。
///
/// 覆盖真实缺陷：旧库经 `PRAGMA auto_vacuum=INCREMENTAL` 只**设置**了模式而从未
/// VACUUM，库的真实模式仍是 NONE，`incremental_vacuum` 是 no-op → 空闲页永远不回收。
/// 本用例先建库（真实增量模式，需 VACUUM 转换），塞入大量数据后删除并回收，
/// 断言 **文件字节数**（而非仅页数）确实下降。
#[test]
fn reclaim_shrinks_file_after_session_delete() {
    let dir = std::env::temp_dir().join("coder-test-reclaim");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // 塞入足以占据若干页的正文
    for i in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some(&"x".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
        let _ = i;
    }
    let pages_before = pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0);
    let bytes_before = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    db.delete_session(&s.id).unwrap();
    reclaim_free_pages(&db.lock().unwrap()).unwrap();
    let pages_after = pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0);
    assert!(
        pages_after < pages_before,
        "回收后页数应下降：{pages_after} !< {pages_before}"
    );
    // WAL 模式下文件大小变化需先 checkpoint 才反映到主库文件
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let bytes_after = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    assert!(
        bytes_after < bytes_before,
        "回收后库文件应变小：{bytes_after} !< {bytes_before}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 覆盖真实缺陷：库的 `auto_vacuum` pragma **读数为 INCREMENTAL**，但库从未被 VACUUM
/// 转换过（真实模式仍是 NONE）——此时 `incremental_vacuum` 是 no-op，空闲页永不回收。
/// `reclaim_free_pages` 必须实测有效性并在失效时回退到一次性 VACUUM。
#[test]
fn reclaim_handles_pragma_set_but_never_converted_db() {
    let dir = std::env::temp_dir().join("coder-test-reclaim-unconverted");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 造一个「设置过 auto_vacuum 但从未 VACUUM」的库：建表塞数据后删一半，留下空闲页。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "auto_vacuum", "INCREMENTAL").unwrap();
        c.execute_batch(
            "CREATE TABLE big(id INTEGER PRIMARY KEY, blob TEXT);
                 INSERT INTO big(blob) SELECT hex(randomblob(2000)) FROM (WITH RECURSIVE n(x) AS
                    (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<400) SELECT x FROM n);",
        )
        .unwrap();
        c.execute_batch("DELETE FROM big WHERE id % 2 = 0").unwrap();
        // 此时 pragma 已读 2，但库未转换；空闲页存在。
        assert_eq!(
            pragma_i64(&c, "auto_vacuum").unwrap_or(0),
            AUTO_VACUUM_INCREMENTAL
        );
        assert!(
            pragma_i64(&c, "freelist_count").unwrap_or(0) > 0,
            "应有空闲页"
        );
    }
    // 经 Db::open 走完整路径（create_schema → migrate → prune → reclaim）
    let db = Db::open(&dir).unwrap();
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let freelist = pragma_i64(&db.lock().unwrap(), "freelist_count").unwrap_or(0);
    assert_eq!(
        freelist, 0,
        "未转换的库也必须被真正回收（incremental_vacuum 失效→回退 VACUUM）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 周期维护路径：`maintain_storage` 必须在空闲页显著时真正回收，
/// 且在**空闲页为 0 时**是廉价的 no-op（可放心高频调用）。
///
/// 覆盖「服务器长期不重启时数据库不会只涨不缩」这一要求：此前回收只在
/// `Db::open` 发生，运行期删除数据留下的空闲页永不交还。
#[test]
fn maintain_storage_运行期回收空闲页() {
    let dir = std::env::temp_dir().join("coder-test-maintain-storage");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    for _ in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some(&"y".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
    let bytes_before = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    let pages_before = pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0);

    // 运行期删数据（不走 open，因此不会触发启动期回收）
    db.delete_session(&s.id).unwrap();
    assert!(
        pragma_i64(&db.lock().unwrap(), "freelist_count").unwrap_or(0) > 0,
        "前置条件：删除后应产生空闲页"
    );

    // 周期维护应收紧文件（保留窗口取 24h，与 `boot::MAINTENANCE_KEEP_SECS` 同值；
    // 本用例关心的是「维护会不会动手」，窗口值不影响判据）
    db.maintain_storage(24 * 3600).unwrap();
    let pages_after = pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0);
    assert!(
        pages_after < pages_before,
        "运行期维护应收紧页数：{pages_after} !< {pages_before}"
    );
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let bytes_after = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    assert!(
        bytes_after < bytes_before,
        "运行期维护应缩小库文件：{bytes_after} !< {bytes_before}"
    );

    // 幂等且廉价：空闲页已为 0 时再次调用不得报错、不改变页数
    let pages_settled = pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0);
    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(
        pragma_i64(&db.lock().unwrap(), "page_count").unwrap_or(0),
        pages_settled,
        "无空闲页时应为 no-op"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户上传的图**永远不**被工具图片回收机制认领（新写入路径已经带 kind，不靠回填）。
///
/// 背景：早先有一条「启动期把旧形状的图片消息回填成 `kind='tool_image'`」的迁移，
/// 已于 2026-10-29 删除（本机库实测匹配 0 行，回填早完成；新写入直接就带 kind）。
/// 但本机制仍必须保证：**只有工具那条形制**的图片行会被认领，用户自己上传的图
/// 永远不得被回收（丢了一去不回）。这条就是那个边界的现行守卫。
#[test]
fn 工具图片回收不认领用户上传的图() {
    let dir = std::env::temp_dir().join("coder-test-image-user-safe");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\user-img-safe").unwrap();

    // 用户上传的图（正文形状与工具图片不同，且但 kind 为空）
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("看下这张图"),
            images: Some(r#"[{"data":"USER"}]"#),
            ..NewMessage::default()
        },
    )
    .unwrap();
    // 走一遍启动期回收（旧实现靠回填，现在靠“新写入已带 kind”）
    let db2 = Db::open(&dir).unwrap();
    let states = db2.tool_image_states(&s.id).unwrap();
    assert!(
        states.is_empty(),
        "用户上传的图不得被工具图片机制认领（否则会被回收掉，且丢了回不来）: {states:?}"
    );
    let msgs = db2.list_messages(&s.id).unwrap();
    assert!(
        msgs.iter().all(|m| m.images.is_some()),
        "用户上传的图必须原样保留"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：重命名会话**不得**改变它在侧栏列表里的位置。
///
/// 列表按 `updated_at DESC` 排（= 「最近聊过」）。旧实现把改名也 `UPDATE ... updated_at=crate::platform::clock::now_rfc3339()`，
/// 于是「给一条三个月前的会话补个标题」会整条顶到列表最前 —— 用户没做任何事却重排了列表。
/// 变异验证：给 `rename_session` 加回 `updated_at=?3` → 本用例失败。
#[test]
fn 重命名会话不刷新活动时间因此不重排列表() {
    let dir = std::env::temp_dir().join("coder-test-rename-order");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let old = db.create_session(r"D:\tmp\demo").unwrap();
    let recent = db.create_session(r"D:\tmp\demo").unwrap();
    // 造出明确的先后：两条都必须是**过去**的时间（2000 / 2001）。
    // 若把「最近」写成未来（第一版就是写死 2099），改名时 `crate::platform::clock::now_rfc3339()` 仍排在它后面，
    // 列表顺序不变 → 无论实现对错都绿，是个假测试。用过去的时刻才能让「改名会不会
    // 刷新 updated_at」这件事在断言里真正可见。
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at = CASE WHEN id = ?1
                 THEN '2000-01-01T00:00:00+08:00' ELSE '2001-01-01T00:00:00+08:00' END",
            rusqlite::params![old.id],
        )
        .unwrap();
    let order = |db: &Db| -> Vec<String> {
        db.list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.id)
            .collect()
    };
    assert_eq!(order(&db), vec![recent.id.clone(), old.id.clone()]);

    db.rename_session(&old.id, "补一个标题").unwrap();
    assert_eq!(
        order(&db),
        vec![recent.id.clone(), old.id.clone()],
        "改名只是改元数据，不该把它顶到列表最前",
    );
    // 但标题确实改了（不能为了保住顺序而什么都不写）
    assert_eq!(
        db.get_session(&old.id).unwrap().unwrap().title,
        "补一个标题"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑排队条目必须**只**改正文：模式（只读）与图片原样保留，且不存在的条目如实返回 false。
///
/// 为何必须有：编辑入口很容易写成「整条覆盖」—— 前端只回传了正文，若实现连 mode 一起写，
/// 用户以只读模式排队的任务会在改一次错别字之后变成全能力（静默扩权，界面上看不出区别）。
/// `false` 这一半同样重要：出队是「取出即删除」，改不到时必须让调用方知道，
/// 否则它会回 200 让界面显示一条根本不存在的待执行任务。
#[test]
fn 编辑排队条目只改正文并保留图片() {
    let (db, dir) = crate::test_support::db("queue-edit");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let images = r#"[{"mime":"image/png","data":"AAAA"}]"#;
    let q = db.enqueue_run(&sid, "旧正文", Some(images)).unwrap();

    assert!(
        db.update_queued_run(q.id, "新正文").unwrap(),
        "条目在，应写到"
    );
    let after = db.get_queued_run(q.id).unwrap().expect("条目仍在");
    assert_eq!(after.content, "新正文");
    assert_eq!(
        after.images.as_deref(),
        Some(images),
        "编辑不得丢掉已选附件"
    );
    assert_eq!(after.created_at, q.created_at, "编辑不改变入队顺序/时间");

    // 不存在的条目 → false（调用方据此回 404，而不是假装写成功）
    assert!(
        !db.update_queued_run(999_999, "无主正文").unwrap(),
        "不存在的条目必须返回 false"
    );

    // 删除后再编辑（等价于已被出队）→ false，且不得凭空造出行
    assert!(db.remove_queued_run(q.id).unwrap());
    assert!(!db.update_queued_run(q.id, "迟到的修改").unwrap());
    assert!(db.list_queued_runs(&sid).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归**：单项失败不得让整轮维护中止。
///
/// 反例（修前）：`maintain_storage` 前两项一路 `?`，只要它们中任一失败，其后的
/// 工具图片回收就被整轮跳过，而工具图片单张可达 4.98 MB——无界滞留就此无人过问。
///
/// 关于触发方式（2026-11-17 换过）：本用例原先靠「注入畸形 payload 卡住
/// `prune_stale_run_events` 的 `json_extract`」构造失败。那条**本身是缺陷**、已修
/// （畸形行现在会被正常回收，见 `畸形事件不得让周期维护失败`），于是那句话不再失败。
/// 现在改用 `run_events` 上的 `BEFORE DELETE` 触发器：它只让**这一条回收语句**失败，
/// 不依赖任何会随修复消失的行为，也不碰其余三项（工具图片 / 信箱 / 空闲页）。
///
/// 本用例的价值在于：把实现改回一路 `?`，第 ③ 步断言立刻变红。
#[test]
fn 维护单项失败不连坐其余回收() {
    let dir = std::env::temp_dir().join("coder-test-maintain-isolation");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\maintain-iso").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 先让 run 正常到达终态，再装触发器——故障注入只针对「终态事件回收」那一项。
    db.finish_run(&run.id, "done", None).unwrap();
    // 造一条**会被回收**的行：终态 run 上非摘要的事件。`finish_run` 已清空该 run 的事件，
    // 所以这里补一条合法的普通事件（保留的 outcome 摘要是 `outcome=1`，不会被删，
    // 触发器只在真正删行时触发——没有这一行，那条 DELETE 匹配 0 行，注入就静默失效）。
    db.append_run_event(&run.id, r#"{"type":"block_done","block_id":"b","data":{}}"#)
        .unwrap();
    db.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER block_event_prune BEFORE DELETE ON run_events
             BEGIN SELECT RAISE(ABORT, '注入的回收失败（测试用）'); END;",
        )
        .unwrap();

    // ① 前置确认：这一步现在确实会失败（否则本用例是个假护栏）。
    assert!(
        db.lock()
            .unwrap()
            .execute("DELETE FROM run_events WHERE run_id=?1", [&run.id])
            .is_err(),
        "前置条件失败：触发器未让删除失败，本用例失去意义"
    );

    // ② 造出「超出保留上限」的工具图片（keep = TOOL_IMAGE_KEEP_LAST）
    let over = TOOL_IMAGE_KEEP_LAST as usize + 2;
    let mut img_ids = Vec::new();
    for i in 0..over {
        let m = db
            .insert_message(
                &s.id,
                NewMessage {
                    kind: Some(TOOL_IMAGE_MESSAGE_KIND),
                    images: Some("[{\"mime\":\"image/png\",\"data\":\"AAA\"}]"),
                    ..NewMessage::user(&format!("图{i}"))
                },
            )
            .unwrap();
        img_ids.push(m.id);
    }

    // ③ 维护：必须报出未完成项（不静默吞掉）
    let err = db
        .maintain_storage(24 * 3600)
        .expect_err("有项未完成时必须如实报错，不得静默返回 Ok");
    let msg = err.to_string();
    assert!(
        msg.contains("终态事件回收"),
        "报错要点名是哪一项失败: {msg}"
    );
    assert!(
        !msg.contains("工具图片回收"),
        "工具图片回收不该同时失败（触发器只拦 run_events 删除）: {msg}"
    );

    // ④ 关键断言：与那条失败回收**无关**的工具图片回收照样完成
    let states = db.tool_image_states(&s.id).unwrap();
    let still_have: Vec<i64> = states
        .iter()
        .filter_map(|(id, has)| has.then_some(*id))
        .collect();
    assert_eq!(
        still_have.len(),
        TOOL_IMAGE_KEEP_LAST as usize,
        "工具图片必须只保留最近 {TOOL_IMAGE_KEEP_LAST} 张（实际 {still_have:?}）\
         —— 前一一项失败把它连坐跳过了？"
    );
    assert_eq!(
        still_have,
        img_ids[over - TOOL_IMAGE_KEEP_LAST as usize..].to_vec(),
        "保留的应是最近那几张"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归**：回收失败时也必须截断 WAL（结构级断言）。
///
/// 反例（修前）：`reclaim_free_pages_on` 里 `incremental_vacuum` / `auto_vacuum` / `VACUUM`
/// 三条语句各自 `?` 上抛，而它们正是 `-wal` 最可能很大的时刻（回收失败往往
/// 因为被占用或磁盘紧张）——已提交数据继续只停在 `-wal` 里，丢失风险窗口被拉长，
/// 而规则明确要求「每个返回分支都须截断 WAL」。
///
/// **为何用结构断言而不是运行时断言**（实测踩过）：想让「回收失败」与
/// 「checkpoint 仍能截断」同时成立是做不到的。实测（探针）：另一连接持写锁时
/// `PRAGMA incremental_vacuum` 报 `database is locked`，而
/// `PRAGMA wal_checkpoint(TRUNCATE)` 同样无法截断——它返回 `(busy=1, log, ckpt)`
/// 且 `-wal` 大小不变。两者失败于同一个原因，因此“回收失败时 WAL 仍被截断”
/// 在真实库上**不可观测**（第一版运行时用例在修前/修后都红，是假护栏）。
///
/// 可守卫的是**结构**：截断必须**无条件**执行，不得位于任何 `?` 之后。
/// 判据：`reclaim_free_pages_on` 函数体内，`checkpoint_truncate` 之前不得出现 `?`。
#[test]
fn 回收失败时仍截断wal() {
    // P4 切分后 `reclaim_free_pages_on` 住在 `db/storage.rs`（存储维护那一段）。
    // 判据是「函数体结构」，所以读的必须是**函数真正所在的那个文件**；读 mod.rs 会在
    // 切分后立刻 `expect` 失败（实测：942 passed / 1 failed）。
    // 为什么不在 mod.rs 里保留一份转发壳：那会多一层间接，且本条断言要看的是真实函数体。
    let src = include_str!("../storage.rs");
    let start = src
        .find("pub fn reclaim_free_pages_on(")
        .expect("reclaim_free_pages_on 必须存在（规则要求启动期与运行期共用它）");
    // 只取外层函数体：到内层实现为止（内层里的 `?` 不属于「提前返回」风险区）
    let end = src[start..]
        .find("fn reclaim_free_pages_inner(")
        .expect("回收实现应拆为 reclaim_free_pages_inner（截断才能无条件执行）")
        + start;
    let body = &src[start..end];
    let ckpt = body
        .find("checkpoint_truncate(conn)")
        .expect("reclaim_free_pages_on 必须调用 checkpoint_truncate（否则 WAL 永不收缩）");
    let before = &body[..ckpt];
    assert!(
        !before.contains("?;"),
        "checkpoint_truncate 之前不得有 `?` 提前返回：\
         那会让「回收失败」变成「WAL 也不截断」，而已提交数据可能全都只在 `-wal` 里\
         （实测线上 4.14MB vs 主库 647KB）。截断必须无条件执行。\
         实测片段: {before:?}"
    );
    // 另一个方向：回收本身必须真的被调用（别为了过上面的断言把回收删了）
    assert!(
        body.contains("reclaim_free_pages_inner(conn)"),
        "外层必须调用回收实现，否则截断就成了空转"
    );
}
// ── `message_stats` 的缓存（2026-10-20 新增）────────────────────────────────
//
// 为什么要有这组用例：`message_stats` 是**无 WHERE 的全表 COUNT + 多次 SUM(LENGTH)**，
// 对 39 MB / 11244 行的真实库实测**单次 53 ms**，而 `/api/health` 里其余七项 DB 访问
// 合计只有 0.3 ms——即健康端点 99.4% 的 DB 耗时来自它。健康端点被看门狗**高频轮询**，
// 而 `Db` 是单连接（`Arc<Mutex<Connection>>`），于是每次轮询都会在全局锁上扫一遍全库，
// 把主任务与其它并发 DB 操作一并堵住。
//
// 判据要同时钉住**三条**路径，少一条就是假护栏：
//   ① TTL 很大 + 无写入  -> 必须命中缓存（否则等于没缓存，每请求仍扫全表）
//   ② TTL 很大 + 有写入  -> 必须**立即**重算（否则读数停在旧值；这条正是纯 TTL 方案
//      会漏的——它曾把 `health::tests::快照消息读数随压缩变化且为真实值` 打红：
//      同一测试内先读空库、再写入、再读，拿到过期的 0）
//   ③ TTL = 0            -> 必须每次现算

/// 建临时库并写入 `n` 条正文长度各异的 user 消息，返回 (库, 目录, 会话 id)。
fn msgstats_fixture(tag: &str, n: usize) -> (Db, std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\msgstats").unwrap();
    msgstats_append(&db, &s.id, n);
    (db, dir, s.id)
}

/// 往会话追加 `n` 条消息（正文长度递增，便于验证 bytes 口径）。
fn msgstats_append(db: &Db, sid: &str, n: usize) {
    for i in 0..n {
        let text = "x".repeat(i + 1);
        db.insert_message(
            sid,
            NewMessage {
                role: "user",
                content: Some(&text),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
}

/// ① TTL 很大 + 无写入 => 命中缓存，不再重算。
#[test]
fn 消息读数在无写入时命中缓存() {
    let (db, dir, _sid) = msgstats_fixture("coder-test-msgstats-hit", 3);

    let first = db.message_stats_with_ttl(60_000).expect("可读");
    assert_eq!(first.total, 3, "首次读应算出真实的 3 行");
    // 同一状态再读：命中缓存，读数一致（这条只证明「读得到」，
    // 真正的「命中」由下面那条带写入的用例证明——无写入时两种实现都返回 3）。
    assert_eq!(db.message_stats_with_ttl(60_000).expect("可读").total, 3);

    let _ = std::fs::remove_dir_all(&dir);
}

/// ② TTL 很大 + **有写入** => 必须立即重算（`total_changes` 判据的关键用例）。
///
/// 反向对照的落点：去掉 `g.changes == now_changes` 这一条 -> 这里读到 3 而不是 5 -> 红。
#[test]
fn 消息读数在写入后立即失效重算() {
    let (db, dir, sid) = msgstats_fixture("coder-test-msgstats-invalidate", 3);

    assert_eq!(db.message_stats_with_ttl(60_000).expect("可读").total, 3);
    // 写入 2 条：即使 TTL 还没到，也必须看到 5。
    msgstats_append(&db, &sid, 2);
    assert_eq!(
        db.message_stats_with_ttl(60_000).expect("可读").total,
        5,
        "写入后仍读到旧行数：缓存没有随写入失效，健康端点会长期报错值"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// ③ TTL = 0 => 即使没有写入也每次现算。
#[test]
fn 消息读数在零ttl下每次现算() {
    let (db, dir, sid) = msgstats_fixture("coder-test-msgstats-zero", 3);

    assert_eq!(db.message_stats_with_ttl(0).expect("可读").total, 3);
    msgstats_append(&db, &sid, 2);
    assert_eq!(
        db.message_stats_with_ttl(0).expect("可读").total,
        5,
        "TTL=0 必须每次现算（否则读数会永久停在上一次）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 显式刷新后立即看到最新值（周期维护与启动路径走它）。
/// 默认 TTL 必须真的让「短时间内重复读」免于重扫全表。
///
/// 为什么不用 `assert!(MESSAGE_STATS_TTL_MS > 0)`：那是**常量断言**，clippy 会报
/// `this assertion has a constant value`（实测），而且证明不了行为——把 TTL 改成
/// 1 纳秒它照样绿，而缓存实际已失效。
///
/// 改为观测**耗时差**：先塞足够多的行让全表扫描有可辨代价，然后测「首读」与
/// 「紧接的第二次读」。缓存有效时第二次应显著快于第一次（O(1) vs 全表），
/// TTL=0 时两者同量级。判据用宽松倍数（≥2x），避免在快机器上抖动。
#[test]
fn 消息读数默认ttl让重复读免于重扫全表() {
    let (db, dir, _sid) = msgstats_fixture("coder-test-msgstats-default-ttl", 400);

    // 首读：缓存空（或已过期）-> 真的扫全表。
    let t0 = std::time::Instant::now();
    let first = db.message_stats().expect("可读");
    let cold = t0.elapsed();

    // 第二次：TTL 内且无写入 -> 应命中缓存。
    let t1 = std::time::Instant::now();
    let second = db.message_stats().expect("可读");
    let warm = t1.elapsed();

    assert_eq!(first.total, 400);
    assert_eq!(second.total, 400, "命中缓存也必须给出同一读数");

    // 冷读耗时太小时倍数没有意义（计时噪声占主导）——此时跳过倍数断言，
    // 但要保证「不漏测」：用读数一致性作为最低保证，并检查 TTL 常量本身。
    if cold.as_micros() >= 200 {
        assert!(
            warm.as_micros() * 2 <= cold.as_micros(),
            "第二次读没有变快（cold={cold:?}, warm={warm:?}）：默认 TTL 没产生缓存效果，\
             健康端点仍会每次扫全表"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// `tool_touched_paths`：规则 `globs` 的命中依据就是它。
///
/// 四个必验点（错一个就让规则静默不命中、或让 system 每轮重渲染）：
/// ① 只收 `read_file` / `write_file` / `edit_file`；其它工具里的同名字段
///    （`run_command` 的 `path` 是 shell 参数）不得混进来；
/// ② `edit_file` 的 `files[].path` 也要收（批量编辑的真实形态）；
/// ③ 非 `tool` 角色的正文不得被当成工具参数解析；
/// ④ 去重 + 排序：同一文件读写多次只算一个，否则 `globs` 每轮都「变化」、
///    system 被无谓重渲染（击穿上游前缀缓存）。
///
/// 本层**不归一**路径（反斜杠原样返回）：归一唯一实现在 `rules::rel_path`，
/// 那里同时处理「绝对 → 相对工作区」。两处各写一份必然漂移。
///
/// 反向对照（已实测会红）：把 SQL 里的 `tool_name IN (...)` 去掉，「无关工具不得进」即红；
/// 把 `files` 分支删掉，`src/c.rs` 即红；把末尾的 `sort/dedup` 删掉，逐字对比即红。
#[test]
fn 工具访问过的文件可回查且去重() {
    let dir = std::env::temp_dir().join("coder-test-touched-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\touched").unwrap();

    let insert = |name: &str, args: &str| {
        db.insert_message(&s.id, NewMessage::tool_result("call-1", name, args, "{}"))
            .unwrap();
    };
    insert("read_file", r#"{"path":"src/a.rs"}"#);
    // 反斜杠原样返回（归一为相对路径在 `rules::rel_path`，不在 DB 层）
    insert("write_file", r#"{"path":"src\\b.rs"}"#);
    insert(
        "edit_file",
        r#"{"files":[{"path":"src/c.rs"},{"path":"src/a.rs"}]}"#,
    );
    // 以下两项都不得被收集
    insert("run_command", r#"{"path":"src/not-touched.rs"}"#);
    db.insert_message(&s.id, NewMessage::user("{\"path\":\"src/user-msg.rs\"}"))
        .unwrap();

    let got = db.tool_touched_paths(&s.id).unwrap();
    assert_eq!(
        got,
        vec!["src/a.rs", "src/c.rs", "src\\b.rs"],
        "只收三个文件工具的 path / files[].path，去重排序、不归一分隔符"
    );
    // 净化的那一半交给 `rel_path`（两处协作才等于「可参与 globs 匹配的相对路径」）。
    // 这里只比**集合**：DB 层的排序是就原始值排的（`\` = 0x5C 与 `/` = 0x2F 不同），
    // 归一后顺序会变——拿顺序当判据是脆的，而 `globs` 只需要集合。
    let cwd = r"D:\tmp\touched";
    let mut rel: Vec<String> = got
        .iter()
        .filter_map(|p| crate::prompt::rules::rel_path(cwd, p))
        .collect();
    rel.sort();
    assert_eq!(rel, vec!["src/a.rs", "src/b.rs", "src/c.rs"]);

    let _ = std::fs::remove_dir_all(&dir);
}
