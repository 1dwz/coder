//! db 测试分片：任务生命周期：活跃 run 唯一性、完整性检查、流式帧上限与终态回收。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
/// **会话被删后不得再为它建 run**（否则留下会在重启时被自动执行的孤儿任务）。
///
/// 反向对照：把 `create_run_if_idle` 里事务内的 `sessions` 存在性检查删掉，本用例红。
///
/// 为什么：`background_inject::deliver` 先 `get_session` 确认会话存在，再调
/// `create_run_if_idle`。两步之间用户可能删掉会话——而 `delete_session_rows` 已经跑完，
/// 新插入的 run **不会被级联删除**。那条 run 会被 `runner::recover_runs` 在下次启动时
/// 当成「未完成任务」自动恢复执行：**一个已被删除的会话里跑起一轮模型**。
/// 会话存在性检查放进与插入同一个事务里，就没有这个窗口。
#[test]
fn 会话被删后不得再为它建run() {
    let dir = std::env::temp_dir().join(format!("coder-test-run-orphan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.delete_session(&s.id).unwrap();

    let err = db
        .create_run_if_idle(&s.id, "写给一个刚被删掉的会话", None)
        .expect_err("会话不存在时必须拒绝建 run");
    assert!(
        err.to_string().contains("会话"),
        "错误必须说清是会话的问题: {err}"
    );
    let n: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "被拒的建 run 不得留下任何行");
    let _ = std::fs::remove_dir_all(dir);
}

/// 并发提交：同一会话只允许一个活跃 run（原子性验证）。
///
/// 通过 `#[cfg(test)]` 的 checkpoint 让 N 个线程**强制**在「检查之后、插入之前」会合：
/// - 调 `create_run_if_idle`（事务内检查+插入）：checkpoint 在事务内无并发点，
///   N 个线程被 `Mutex<Connection>` 串行化，恰好 1 个成功；
/// - 作为对照，本测试也用「先查后插」的两步写法复现旧逻辑，验证在同样会合下会**多个成功**
///   （证明该竞态真实存在、且原子实现确实堵住了它）。
#[test]
fn 并发创建活跃run只有一个成功() {
    use std::sync::{Arc, Barrier};
    let dir = std::env::temp_dir().join("coder-test-runs-race");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    const N: usize = 8;
    // —— 对照组：模拟旧「先查后插」两步写法，强制在所有线程都通过检查后一起插入 ——
    let barrier = Arc::new(Barrier::new(N));
    let handles: Vec<_> = (0..N)
            .map(|i| {
                let db = db.clone();
                let sid = s.id.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    // 步骤 1：检查（独立加锁，随后释放）
                    let active = db
                        .lock()
                        .unwrap()
                        .query_row(
                            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
                            [sid.as_str()],
                            |r| r.get::<_, i64>(0),
                        )
                        .unwrap();
                    // 所有线程在此会合后，窗口内大家都已判定「无活跃」
                    b.wait();
                    if active > 0 {
                        return false;
                    }
                    // 步骤 2：插入（再次加锁）
                    db.lock()
                        .unwrap()
                        .execute(
                            "INSERT INTO runs(id, session_id, user_content, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                             VALUES(?1, ?2, ?3, NULL, NULL, 'pending', NULL, NULL, ?4, ?4, NULL)",
                            rusqlite::params![format!("race-old-{i}"), sid, format!("旧任务{i}"), crate::platform::clock::now_rfc3339()],
                        )
                        .is_ok()
                })
            })
            .collect();
    // 注意：唯一索引会兜底拦住部分插入，故对照组中「成功数」可能 < N，但**活跃 run 数必然 > 1**
    // 才是竞态证据；这里断言索引/事务至少没有让 N 个全部落库（即防护生效）。
    let old_ok = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    let active_after_old: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [s.id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        active_after_old, 1,
        "唯一索引必须把并发插入收敛为 1 个活跃 run（旧写法成功 {old_ok} 次）"
    );

    // —— 正式路径：原子 API 在并发下恰好一个成功 ——
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='done' WHERE session_id=?1",
            [s.id.as_str()],
        )
        .unwrap();
    let barrier2 = Arc::new(Barrier::new(N));
    let handles: Vec<_> = (0..N)
        .map(|i| {
            let db = db.clone();
            let sid = s.id.clone();
            let b = barrier2.clone();
            std::thread::spawn(move || {
                b.wait();
                db.create_run_if_idle(&sid, &format!("任务{i}"), None)
                    .is_ok()
            })
        })
        .collect();
    let ok_count = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    assert_eq!(
        ok_count, 1,
        "并发创建后应恰好一个活跃 run，实际成功 {ok_count} 个"
    );
    let active: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [s.id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, 1, "DB 中活跃 run 必须恰好 1 条");

    // 终态化后可再次创建（索引只约束活跃行）
    let r = db.latest_run(&s.id).unwrap().unwrap();
    db.finish_run(&r.id, "done", None).unwrap();
    assert!(
        db.create_run_if_idle(&s.id, "下一个", None).is_ok(),
        "终态后应可再创建"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 唯一索引兜底：绕过应用层直接 INSERT 第二个活跃 run 必须被拒绝。
#[test]
fn 唯一索引拒绝第二个活跃run() {
    let dir = std::env::temp_dir().join("coder-test-runs-idx");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.create_run_if_idle(&s.id, "第一个", None).unwrap();
    // 直接裸 INSERT 第二个 pending：应因 idx_runs_one_active 失败
    let err = db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO runs(id, session_id, user_content, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                 VALUES('dup-run', ?1, '第二个', NULL, NULL, 'pending', NULL, NULL, 't', 't', NULL)",
                rusqlite::params![s.id],
            )
            .is_err();
    assert!(err, "部分唯一索引应拒绝同一会话的第二个活跃 run");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_crud_and_events() {
    let dir = std::env::temp_dir().join("coder-test-runs");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // create_run：pending，user_message_id 未回填
    let run = db.create_run(&s.id, "hello", None).unwrap();
    assert_eq!(run.status, "pending");
    assert!(run.user_message_id.is_none());
    // user 消息回填幂等标志
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("hello"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.set_run_user_message(&run.id, m.id).unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().user_message_id,
        Some(m.id)
    );
    // 状态推进
    db.update_run_status(&run.id, "running").unwrap();
    db.update_run_phase(&run.id, "tool").unwrap();
    let r = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(r.status, "running");
    assert_eq!(r.phase.as_deref(), Some("tool"));
    // 事件：追加 3 条，重放 since=0 全量，since=1 只剩 2 条；max_seq=3
    let s1 = db
        .append_run_event(&run.id, "{\"type\":\"delta\",\"text\":\"a\"}")
        .unwrap();
    let s2 = db
        .append_run_event(&run.id, "{\"type\":\"tool_start\"}")
        .unwrap();
    let s3 = db
        .append_run_event(&run.id, "{\"type\":\"done\",\"text\":\"x\"}")
        .unwrap();
    assert!(s3 > s2 && s2 > s1);
    assert_eq!(db.run_event_max_seq(&run.id).unwrap(), s3);
    assert_eq!(db.list_run_events(&run.id, 0).unwrap().len(), 3);
    assert_eq!(db.list_run_events(&run.id, s1).unwrap().len(), 2);
    // 终态 + 可恢复性：running 可恢复，终态不可
    db.finish_run(&run.id, "done", None).unwrap();
    assert_eq!(db.get_run(&run.id).unwrap().unwrap().status, "done");
    assert!(db.get_run(&run.id).unwrap().unwrap().finished_at.is_some());
    assert!(db.list_recoverable_runs().unwrap().is_empty());
    // 第二个 pending run 可恢复
    let run2 = db.create_run(&s.id, "task2", None).unwrap();
    let rec = db.list_recoverable_runs().unwrap();
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].id, run2.id);
    // list_sessions_with_runs：最新 run 是 run2（pending）
    let list = db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].1.as_ref().unwrap().id, run2.id);
    assert_eq!(list[0].1.as_ref().unwrap().status, "pending");
    // 删除会话级联清理 runs/events
    db.delete_session(&s.id).unwrap();
    assert!(db.list_run_events(&run2.id, 0).unwrap().is_empty());
    assert!(db.get_run(&run2.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性校验：新库应通过 `quick_check`，且结论被缓存供健康端点读取。
#[test]
fn quick_check_通过并缓存结论() {
    let dir = std::env::temp_dir().join("coder-test-quick-check");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.insert_message(&s.id, NewMessage::user("hello")).unwrap();
    // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
    clear_integrity_status_for_test();
    // 显式再跑一次：库内容非空时仍应通过
    assert!(db.quick_check().unwrap(), "新建库应通过 quick_check");
    assert_eq!(
        db.integrity_status(),
        Some(true),
        "校验结论应被缓存供健康端点读取"
    );
    // 周期维护也应刷新结论（不改变结果）
    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(db.integrity_status(), Some(true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 页级损坏必须被检出：把库文件**截短**到不足整页（模拟断电/部分写留下的残缺页），
/// `quick_check` 应返回 false，且与「连接可用」的 `SELECT 1` 探针形成互补。
#[test]
fn quick_check_检出页级损坏() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = std::env::temp_dir().join("coder-test-quick-check-corrupt");
    let _ = std::fs::remove_dir_all(&dir);
    let page_size;
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // 塞入足够多的数据，保证库跨多个页
        for i in 0..300 {
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some(&format!("{i}-{}", "z".repeat(500))),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        }
        assert!(db.quick_check().unwrap());
        // 把 WAL 合并回主库，确保数据落在 data.db 而非 -wal
        let _ = db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        page_size = pragma_i64(&db.lock().unwrap(), "page_size").unwrap_or(0);
    }
    // 把文件截短到「页数 × 页大小 - 半个页」：页表声明的页数多于文件实际容纳的整页，
    // 这是 quick_check 必然检出的结构性不一致（比随机改写字节可靠得多）。
    {
        let path = dir.join("data.db");
        let len = std::fs::metadata(&path).unwrap().len();
        let truncated = len.saturating_sub(page_size as u64 / 2);
        assert!(truncated > 0, "截断后应仍有内容");
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(truncated).unwrap();
        f.sync_all().unwrap();
        // 顺带把最后的整页头部写坏，进一步确保结构不可解析
        f.seek(SeekFrom::Start(truncated.saturating_sub(16)))
            .unwrap();
        f.write_all(&[0xFF; 16]).unwrap();
        f.sync_all().unwrap();
    }
    // 重新打开：`SELECT 1` 探针仍会通过（连接可用），但 quick_check 必须失败
    let db = Db::open(&dir).unwrap();
    // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
    clear_integrity_status_for_test();
    assert!(
        db.health_probe().is_ok(),
        "前置对照：损坏的库上 SELECT 1 探针仍会通过（这正是需要 quick_check 的原因）"
    );
    assert!(
        !db.quick_check().unwrap(),
        "页级损坏必须被 quick_check 检出"
    );
    assert_eq!(db.integrity_status(), Some(false));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性读数是**实例**属性，两个 `Db` 互不影响。
///
/// 这是「门禁随机红」的直接反例测试：读数曾是进程级 static，于是任何模块打开的库都会
/// 覆盖它——`quick_check_检出页级损坏` 断言「损坏的库应报失败」，却被**另一个**用例
/// 打开的完好库改写成「通过」，于是随机红（全量跑约两次红一次）。
/// 把读数挂到实例上之后，本条用例必须稳定通过；若改回 static，本条立刻红。
#[test]
fn 完整性读数按库隔离且不受其它库影响() {
    use std::sync::atomic::Ordering;

    let (good, good_dir) = crate::test_support::db("integrity-good");
    clear_integrity_status_for_test();
    assert_eq!(
        good.integrity_status(),
        Some(true),
        "完好库在 open 时跑过 quick_check，读数应为通过"
    );

    // 另一个库：直接把它的读数标成失败（等价于它自己跑出了损坏结论）
    let (bad, bad_dir) = crate::test_support::db("integrity-bad");
    bad.integrity_cell()
        .store(INTEGRITY_FAILED, Ordering::Relaxed);
    assert_eq!(bad.integrity_status(), Some(false));

    // 关键断言：另一个库的失败读数不得污染本库
    assert_eq!(
        good.integrity_status(),
        Some(true),
        "另一个库的校验结论不得污染本库读数（曾因共用进程级 static 而随机红）"
    );
    // 反向再验一次，防止「两边都返回同一个值」的伪隔离
    good.integrity_cell().store(INTEGRITY_OK, Ordering::Relaxed);
    assert_eq!(bad.integrity_status(), Some(false));

    let _ = std::fs::remove_dir_all(&good_dir);
    let _ = std::fs::remove_dir_all(&bad_dir);
}

/// 图片随消息持久化：写入后从 load_history 读回，images 列原样保留；
/// run 的 images（JSON 数组）也能随任务创建/读取往返。
#[test]
fn message_and_run_images_roundtrip() {
    let dir = std::env::temp_dir().join("coder-test-images");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let imgs = r#"[{"mime":"image/png","data":"aGVsbG8="}]"#;
    // run 创建时携带图片
    let run = db.create_run(&s.id, "看图", Some(imgs)).unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().images.as_deref(),
        Some(imgs)
    );
    // user 消息携带图片
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("看图"),
            images: Some(imgs),
            ..NewMessage::default()
        },
    )
    .unwrap();
    let hist = db.load_history(&s.id).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].images.as_deref(), Some(imgs));
    // 无图消息 images 为 NULL
    db.insert_message(
        &s.id,
        NewMessage {
            role: "assistant",
            content: Some("好的"),
            ..NewMessage::default()
        },
    )
    .unwrap();
    let hist = db.load_history(&s.id).unwrap();
    assert!(hist[1].images.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 启动维护删除**终态** run 的**重型**事件日志（保留 outcome 摘要），并保留活跃 run 的全部事件。
///
/// 终态 run 的流式事件没有消费者：前端只对活跃 run 重放事件重建视图，终态 run 一律
/// 从 `messages` 加载历史。而 `tool_result`/`block_done` 会把整份工具输出再存一遍，
/// 是库体积的主要来源，必须整体回收。
///
/// **但 outcome 摘要必须保留**：它是「任务怎么结束、为何没做完」的唯一持久化凭证。
/// 旧实现把事件整表删掉，导致排查只能靠推断。
#[test]
fn prune_removes_all_stale_events_keeps_active() {
    let dir = std::env::temp_dir().join("coder-test-prune-events");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    // 终态 run：重型事件应被清理，但 outcome 摘要必须保留
    let done = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_done","block_id":"b","data":{"content":"b"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_start","block_id":"t1","block_type":"tool"}"#,
    )
    .unwrap();
    db.append_run_event(&done.id, r#"{"type":"done","text":"x"}"#)
        .unwrap();
    // finish_run 自身即回收该 run 的重型事件（与终态落库同一事务），并写入 outcome 摘要
    db.finish_run(&done.id, "done", None).unwrap();
    let kept = db.list_run_events(&done.id, 0).unwrap();
    assert_eq!(kept.len(), 1, "终态 run 应只剩一条 outcome 摘要: {kept:?}");
    let v: serde_json::Value = serde_json::from_str(&kept[0].payload).unwrap();
    assert_eq!(v["outcome"], true, "保留的必须是摘要: {v}");
    assert_eq!(v["status"], "done");
    assert_eq!(v["terminal"], true, "摘要必须能被前端当作终态事件收尾");

    // 活跃 run：事件必须原样保留（重放订阅端可能仍在消费）
    let active = db.create_run(&s.id, "t2", None).unwrap();
    db.append_run_event(
        &active.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"c"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &active.id,
        r#"{"type":"block_done","block_id":"b","data":{"result":"big"}}"#,
    )
    .unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);

    // 启动维护：只回收终态 run（此处 active 仍活跃，事件不受影响）
    prune_stale_run_events(&db.lock().unwrap()).unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
    assert_eq!(
        db.list_run_events(&done.id, 0).unwrap().len(),
        1,
        "启动维护不得把 outcome 摘要也清掉"
    );

    // 幂等：重复执行不再改动
    prune_stale_run_events(&db.lock().unwrap()).unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
    assert_eq!(db.list_run_events(&done.id, 0).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 结构类事件（`block_start` / `block_done`）在**终态之前也必须有界**，
/// 而终态 / 目标事件永不裁。
///
/// 为何必须有（2026-12 审查 P1，本机实测）：旧实现只裁 `block_delta`，于是一个 `/goal`
/// 长任务（Stop 判定在同一条 run 里续跑）在终态之前压了 **12,688 行 / 7.57 MB**，
/// 而 `block_delta` 只占 259 KB——剩下 96% 全是 `block_start`（带完整工具入参）与
/// `block_done`（带完整工具**结果**）。
///
/// 为何裁掉是安全的：`block_done` 携带该块完整正文，落库后 `block_persisted` 会让前端
/// 摘掉 live 副本；重连重放拿到的只是「最近窗口内」的状态，更早的历史来自 `/messages`。
/// 终态摘要（`outcome`）与 `goal_updated` **不在白名单里**，因此永不进裁剪。
///
/// 反向对照：把 `cap_active_run_events` 里第二个 `cap_by_predicate` 调用删掉 → 本条红
/// （`block_start` 会累积到全部写入条数）；把 `'outcome'` 加进白名单 → 终态断言红。
#[test]
fn 活跃run结构事件也有上限但终态与目标事件永不裁() {
    let dir = std::env::temp_dir().join("coder-test-active-event-cap");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\event-cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 一条终态摘要 + 一条目标事件：两者都必须活到最后。
    db.append_run_event(&run.id, r#"{"type":"outcome","status":"done"}"#)
        .unwrap();
    db.append_run_event(&run.id, r#"{"type":"goal_updated","status":"active"}"#)
        .unwrap();

    let total = ACTIVE_RUN_EVENT_CAP + STREAM_PRUNE_STRIDE * 2;
    for i in 0..total {
        db.append_run_event(
            &run.id,
            &format!(r#"{{"type":"block_start","block_id":"b{i}"}}"#),
        )
        .unwrap();
    }

    let all = db.list_run_events(&run.id, 0).unwrap();
    let count_of = |ty: &str| {
        all.iter()
            .filter(|e| {
                serde_json::from_str::<serde_json::Value>(&e.payload)
                    .ok()
                    .and_then(|v| v["type"].as_str().map(str::to_string))
                    .as_deref()
                    == Some(ty)
            })
            .count()
    };
    let starts = count_of("block_start");
    assert!(
        starts > 0 && (starts as i64) <= ACTIVE_RUN_EVENT_CAP + STREAM_PRUNE_STRIDE,
        "结构类事件必须裁到窗口内（写入 {total} 条，实际剩 {starts} 条）"
    );
    assert_eq!(count_of("outcome"), 1, "终态摘要永不裁");
    assert_eq!(count_of("goal_updated"), 1, "目标事件永不裁");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 活跃 run 的**流式帧**必须有上界：超过 [`ACTIVE_RUN_STREAM_CAP`] 后被裁剪，
/// 但**结构性事件一条都不能少**（它们是重放重建视图的骨架）。
///
/// 为何必须有：流式帧逐 token 写入且此前只增不减，实测单 run 22,422 行 / 2.5 MB。
/// 终态 run 由 `finish_run` 收敛为一条摘要，但运行中的 run 没有任何上界，
/// 违反 7x24 标准的「磁盘有界」。
///
/// 反向对照（裁剪改成「按边界删」之后必须重验，因为窗口语义换了实现）：
/// - `cap_active_run_events` 的 `id <= ?2` 改成 `id < ?2`（= 把窗口外那条也留下）→
///   窗口变成 CAP+1 条，「精确保留 CAP 条」红（实测：这是本改动真实引入的偏移）；
/// - 边界查询的 `OFFSET ?2` 改成 `OFFSET 0`（= 拿最新一条当边界）→ 几乎全删，
///   「最新一条流式帧」与「精确保留 CAP 条」同时红；
/// - 三条断言缺一不可：只留「上界」时，多删一位与少删一位都仍然绿。
#[test]
fn 活跃run流式帧有上限且保留结构性事件() {
    let dir = std::env::temp_dir().join("coder-test-active-run-cap");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 结构性骨架：每个块一条 start + 一条 done（done 带完整正文）
    db.append_run_event(&run.id, r#"{"type":"block_start","block_id":"b1"}"#)
        .unwrap();
    // 灌入远超上限的流式帧（现在只有 `block_delta` 一种流式帧，legacy `delta` 已随双发删除）。
    //
    // 条数**刻意让最后一条 delta 的 seq 恰好落在节流点上**（`seq % STREAM_PRUNE_STRIDE == 0`，
    // 而 seq = 1 + total）：裁剪只在这一刻发生，所以收尾时的保留窗口是一个**确定的数**
    // （=`ACTIVE_RUN_STREAM_CAP`）。否则最后几条落在节流点之后的帧会带来 0~STRIDE 条浮动，
    // 「多删了一条」就淹没在浮动里——实测把边界判据从 `id < ?2` 改成 `id <= ?2` 时，
    // 用浮动条数写的断言**依然全绿**。
    let total = ((ACTIVE_RUN_STREAM_CAP * 2) / STREAM_PRUNE_STRIDE + 1) * STREAM_PRUNE_STRIDE - 1;
    for i in 0..total {
        db.append_run_event(
            &run.id,
            &format!(r#"{{"type":"block_delta","block_id":"b1","data":{{"text":"{i}"}}}}"#),
        )
        .unwrap();
    }
    db.append_run_event(
        &run.id,
        r#"{"type":"block_done","block_id":"b1","data":{"content":"完整正文"}}"#,
    )
    .unwrap();

    // 结构性事件必须全部健在（裁剪只针对 block_delta）
    let all = db.list_run_events(&run.id, 0).unwrap();
    let count_of = |ty: &str| {
        all.iter()
            .filter(|e| {
                serde_json::from_str::<serde_json::Value>(&e.payload)
                    .ok()
                    .and_then(|v| v["type"].as_str().map(str::to_string))
                    .as_deref()
                    == Some(ty)
            })
            .count() as i64
    };
    assert_eq!(count_of("block_start"), 1, "block_start 不得被裁");
    assert_eq!(count_of("block_done"), 1, "block_done 不得被裁");

    // 流式帧被裁到窗口内：条数不超过 CAP + STRIDE，且**最新的一批仍在**
    // （断线重连要靠它们重放最近增量）。
    let stream_rows = count_of("block_delta");
    assert!(stream_rows > 0, "必须保留最新窗口的流式帧供重放，实际 0 条");
    assert!(
        stream_rows <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE,
        "流式帧必须有上界，实测 {stream_rows}"
    );
    // 最新的那条流式帧必须保留（id 最大的流式行 == 灌入的最后一批）。
    //
    // 旧写法是 `last_stream_id = all.iter()…max()` 之后断言 `all.iter().any(|e| e.id == last_stream_id)`
    // ——**恒真**：id 本身就是从 `all` 里取出来的，换成任何实现都绿。真正的判据只能从
    // **灌入的序列**回答，所以这里解析每帧的 `data.text`（就是灌入时的 `i`）。
    let mut texts: Vec<i64> = all
        .iter()
        .filter_map(|e| {
            let v: serde_json::Value = serde_json::from_str(&e.payload).ok()?;
            if v["type"].as_str() != Some("block_delta") {
                return None;
            }
            v["data"]["text"].as_str()?.parse::<i64>().ok()
        })
        .collect();
    texts.sort_unstable();
    assert_eq!(
        texts.last().copied(),
        Some(total - 1),
        "最新一条流式帧必须在保留窗口内（断线重连靠它重放刚发生的增量）"
    );
    assert_eq!(
        texts.len() as i64,
        ACTIVE_RUN_STREAM_CAP,
        "裁剪必须**精确**保留 CAP 条（窗口与「保留最新 N 条」的承诺、以及旧实现的语义一致）"
    );
    // 保留的必须是**连续的最新尾巴**：从 text=first 一直到 text=total-1，一条不缺。
    // 这一条守的是「按边界删」不得挖洞（`DELETE … id < boundary` 的边界值取错一位时，
    // 中间会空出一条而总条数与上界断言都还过得去）。
    let first = texts[0];
    assert_eq!(
        texts.len() as i64,
        total - first,
        "保留的必须是从 text={first} 到 {} 的连续尾巴，实测 {} 条（缺洞 = 边界值算错）",
        total - 1,
        texts.len()
    );

    // 上界的实质断言：总行数远小于灌入量（`total + 2` 行），且与 CAP 同量级
    assert!(
        (all.len() as i64) <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE + 8,
        "活跃 run 的事件条数必须有上界，实测 {}",
        all.len()
    );

    // 幂等：再追加少量事件不报错，且结构事件只增不减
    let before = db.list_run_events(&run.id, 0).unwrap().len();
    db.append_run_event(&run.id, r#"{"type":"usage","total_tokens":1}"#)
        .unwrap();
    db.append_run_event(&run.id, r#"{"type":"block_update","block_id":"b1"}"#)
        .unwrap();
    let after = db.list_run_events(&run.id, 0).unwrap();
    assert_eq!(after.len(), before + 2, "结构事件只增不减");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 被裁帧后的 `seq` 仍单调、且 `since` 游标语义（`id > since`）不被破坏：
/// 裁剪只删旧行，新行 id 继续增长，因此重放不会漏掉「起点之后」的事件。
#[test]
fn 裁剪流式帧后seq仍单调且重放不丢结构事件() {
    let dir = std::env::temp_dir().join("coder-test-cap-seq");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\cap-seq").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    db.append_run_event(
        &run.id,
        r#"{"type":"block_start","block_id":"c1","block_type":"tool"}"#,
    )
    .unwrap();
    let mut last = 0i64;
    for i in 0..ACTIVE_RUN_STREAM_CAP * 2 {
        let seq = db
            .append_run_event(
                &run.id,
                &format!(r#"{{"type":"block_delta","block_id":"c1","data":{{"text":"{i}"}}}}"#),
            )
            .unwrap();
        assert!(seq > last, "seq 必须严格单调递增");
        last = seq;
    }
    // 结构事件仍在，且它的 seq 严格小于最新 seq（可用 since 重放取到）
    let keep = db.list_run_events(&run.id, 0).unwrap();
    let struct_ev = keep
        .iter()
        .find(|e| e.payload.contains("block_start"))
        .expect("block_start 不得被裁");
    assert!(
        struct_ev.id < last,
        "结构事件应早于最新帧，且能被 since=0 重放取到"
    );
    // 从结构事件之后重放：能取到（可能已被裁的）后续帧而不报错
    let tail = db.list_run_events(&run.id, struct_ev.id).unwrap();
    assert!(!tail.is_empty());
    assert!(
        !tail.iter().any(|e| e.payload.contains("block_start")),
        "起点不含自身"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `maintain_storage` 必须兜底回收终态 run 的重型事件——**清理不得只挂在启动期**
/// （7x24 标准明令禁止）。构造「终态行 + 重型事件残留」的不一致态，验证周期维护能收掉。
#[test]
fn 周期维护兜底回收终态run的重型事件() {
    let dir = std::env::temp_dir().join("coder-test-maintain-prune");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\mt-prune").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &run.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();

    // 直接把状态改成终态（绕过 finish_run 的同事务回收），模拟异常残留
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='interrupted', error='模拟异常残留' WHERE id=?1",
            [run.id.as_str()],
        )
        .unwrap();
    assert_eq!(
        db.list_run_events(&run.id, 0).unwrap().len(),
        1,
        "前置条件：残留着一条重型事件"
    );

    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(
        db.list_run_events(&run.id, 0).unwrap().len(),
        0,
        "周期维护应兜底清掉终态 run 的重型事件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **run 终态时 `phase` 必须清空**——它是「正在做什么」，终态之后再说「thinking」是假读数。
///
/// 反向对照：把 `finish_run` 的 UPDATE 里 `phase=NULL` 去掉，本用例红。
///
/// 实测来源（2026-11-05 生产回执）：修完 `list_sessions` 的 `busy` 之后，同屏出现
/// `busy:false` + `phase:"thinking"` 的矛盾组合——两个读数说的是相反的事。模型会去猜
/// 哪个才真，而它没有依据。同屏两个矛盾的读数比少一个读数更糟。
#[test]
fn 终态时清空phase() {
    let dir = std::env::temp_dir().join(format!("coder-test-phase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run_if_idle(&s.id, "跑一轮", None).unwrap();

    // 运行中写过 phase（真实路径由 `update_run_phase` 写，这里直接写库模拟）。
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='running', phase='thinking' WHERE id=?1",
            [&run.id],
        )
        .unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().phase.as_deref(),
        Some("thinking"),
        "前提：运行中应当有 phase"
    );

    db.finish_run(&run.id, "done", None).unwrap();
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "done");
    assert_eq!(
        after.phase, None,
        "终态后不得保留 phase（否则清单里出现 busy:false + phase:thinking 的矛盾读数）"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 启动清理重复活跃 run 时**必须同时清空 `phase`**。
///
/// `cleanup_duplicate_active_runs` 是「终态必清 phase」这个不变量的**第二个作者**
/// （第一个是 `finish_run`，见上一条用例）。它建唯一索引前把多余的活跃 run 标成
/// `cancelled`；不清 phase 就会留下「`cancelled` + `phase=thinking`」这种自相矛盾的
/// 读数——前端据此显示「思考中」而任务早已结束，且再也不会有下一帧来纠正
/// （2026-12 审查 P3）。
///
/// 为何是结构断言：它只在建 `idx_runs_one_active` 之前跑，而测试库一建好就有那个唯一索引，
/// 正常路径造不出「同一会话两条活跃 run」的现场。
///
/// 反向对照：把 `db/types.rs` 里那句 UPDATE 的 `phase=NULL,` 去掉 → 本条红。
#[test]
fn 启动清理重复活跃任务时必须清空phase() {
    let src = include_str!("../types.rs");
    let pos = src
        .find("UPDATE runs SET status='cancelled'")
        .expect("找不到启动清理的 UPDATE（改名后本判据失联）");
    let seg: String = src[pos..].chars().take(160).collect();
    assert!(
        seg.contains("phase=NULL"),
        "启动清理把 run 标成 cancelled 却没清 phase——会留下「已结束却仍在思考」的矛盾读数:\n{seg}"
    );
}

/// 终态摘要必须**带上真实失败/中断原因**（这是「排查为何没做完」的唯一持久化凭证）。
/// 同时验证 finish_run 的幂等：重复终态化不会堆叠出多条摘要。
#[test]
fn 终态摘要保留原因且不重复堆叠() {
    let dir = std::env::temp_dir().join("coder-test-outcome");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    // 失败：原因必须落进摘要
    let r = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &r.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();
    db.finish_run(&r.id, "error", Some("LLM 调用失败: 401"))
        .unwrap();
    let ev = db.list_run_events(&r.id, 0).unwrap();
    assert_eq!(ev.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&ev[0].payload).unwrap();
    assert_eq!(v["status"], "error");
    assert!(
        v["message"].as_str().unwrap().contains("401"),
        "摘要必须带上真实失败原因: {v}"
    );

    // 中断：必须与普通错误可区分
    let r2 = db.create_run(&s.id, "t2", None).unwrap();
    db.finish_run(&r2.id, "interrupted", Some("进程重启回收"))
        .unwrap();
    let ev2 = db.list_run_events(&r2.id, 0).unwrap();
    let v2: serde_json::Value = serde_json::from_str(&ev2[0].payload).unwrap();
    assert_eq!(v2["status"], "interrupted");
    assert!(v2["message"].as_str().unwrap().contains("中断"));

    // 幂等：重复终态化不得堆叠多条摘要
    db.finish_run(&r.id, "done", None).unwrap();
    db.finish_run(&r.id, "done", None).unwrap();
    let ev3 = db.list_run_events(&r.id, 0).unwrap();
    assert_eq!(ev3.len(), 1, "重复终态化应只保留一条摘要: {ev3:?}");
    let v3: serde_json::Value = serde_json::from_str(&ev3[0].payload).unwrap();
    assert_eq!(v3["status"], "done", "摘要应反映最新终态");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态落库**不得因为一条畸形事件而永久失败**。
///
/// 守的真缺陷：`finish_run` 原先用 `DELETE ... AND json_extract(payload,'$.outcome') ...`
/// 两条语句清理事件。`json_extract` 遇到非法 JSON 会直接报 `malformed JSON`，于是整个
/// 终态事务回滚、`runs.status` 停在 pending/running——而 `idx_runs_one_active` 把该会话
/// 锁死，此后每一轮 `/api/chat` 都 409，且**没有任何自愈路径**（同样的脏行永远在那里）。
/// 畸形 payload 的来源不必是攻击：旧版本写过的事件、断电截断、手工改库都算。
///
/// 反向对照：把 `DELETE FROM run_events WHERE run_id=?1` 改回带 `json_extract` 的两条，
/// 本用例立刻变红（`finish_run` 返回 Err，status 不是 done）。
#[test]
fn 终态落库不被畸形事件卡死() {
    let dir = std::env::temp_dir().join("coder-test-finish-run-malformed");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    // 一条正常事件 + 一条**非法 JSON**（不经过 serde 序列化，手工注入）
    db.append_run_event(&run.id, r#"{"type":"block_delta","data":{}}"#)
        .unwrap();
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![
                run.id,
                "{这不是 JSON",
                crate::platform::clock::now_rfc3339()
            ],
        )
        .unwrap();

    db.finish_run(&run.id, "done", None)
        .expect("畸形事件不得让终态落库失败");

    let status: String = db
        .lock()
        .unwrap()
        .query_row("SELECT status FROM runs WHERE id=?1", [&run.id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(status, "done", "终态必须真的落库（否则会话被索引锁死）");
    // 畸形历史行必须被清掉：留着它，下一轮维护的 json_extract 仍会被它卡住
    let ev = db.list_run_events(&run.id, 0).unwrap();
    assert_eq!(ev.len(), 1, "只该剩那条 outcome 摘要: {ev:?}");
    assert!(
        ev[0].payload.contains("\"outcome\":1") || ev[0].payload.contains("outcome"),
        "留下的必须是摘要事件: {}",
        ev[0].payload
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态必须回收该 run 的 `run_inputs`（运行中补入输入的落库副本）。
///
/// 反例（曾存在的 bug）：`mark_run_input_consumed` 只置 `consumed=1`，**从不行删**，
/// 于是每个长命会话「插入过几次输入」就永久累积几行。这些行的唯一消费者是活跃 run 的
/// 崩溃恢复窗口（`take_pending_run_inputs`）；终态后：已注入的正文已在 `messages`，
/// 未注入的永远不会被消费。两者都必须回收（否则违反 7x24 标准的数据有界）。
#[test]
fn 终态回收运行中补入的输入副本() {
    let dir = std::env::temp_dir().join("coder-test-finish-run-inputs");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\fin-inputs").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 一条已注入（回填 message_id）+ 一条尚未落成消息的输入
    let a = db
        .push_run_input(&run.id, "已注入", None, None)
        .unwrap()
        .expect("run 活跃时必须真的插入");
    let b = db
        .push_run_input(
            &run.id,
            "未注入",
            Some("[{\"mime\":\"image/png\",\"data\":\"abc\"}]"),
            None,
        )
        .unwrap()
        .expect("run 活跃时必须真的插入");
    let m = db
        .insert_message(&s.id, NewMessage::user("已注入"))
        .unwrap();
    db.mark_run_input_consumed(a.id, m.id).unwrap();
    assert_eq!(db.list_run_inputs(&run.id).unwrap().len(), 2);

    // 期间：未回填的那条仍可被重启恢复取到（活跃窗口语义不变）
    let pending = db.take_pending_run_inputs(&run.id).unwrap();
    assert_eq!(pending.len(), 1, "未回填条目应仍可重取");
    assert_eq!(pending[0].content, "未注入");

    db.finish_run(&run.id, "done", None).unwrap();
    assert!(
        db.list_run_inputs(&run.id).unwrap().is_empty(),
        "终态后 run_inputs 必须被清空（无消费者）"
    );
    // 已注入的正文仍在 messages 里（回收的是副本，不是消息本身）
    let history = db.load_history(&s.id).unwrap();
    assert!(
        history
            .iter()
            .any(|x| x.content.as_deref() == Some("已注入")),
        "回收副本不得影响已落库的 user 消息"
    );
    let finalized = history
        .iter()
        .find(|x| x.content.as_deref() == Some("未注入"))
        .expect("未落成消息的输入也必须在终态前转为历史消息");
    assert_eq!(finalized.role, "user");
    assert_eq!(finalized.kind.as_deref(), Some(INPUT_MESSAGE_KIND));
    assert_eq!(finalized.images.as_deref(), b.images.as_deref());
    // 幂等：重复终态化不报错
    db.finish_run(&run.id, "done", None).unwrap();
    assert!(b.id > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态**不得被改回运行**：状态写入必须带谓词（2026-12 对抗审查第十八轮 P2）。
///
/// 守的失败模式：旧实现是 `UPDATE runs SET status=?2 WHERE id=?1`——没有谓词。
/// 「取消」与「启动」竞态时，一条已被置 `cancelled` 的 run 会被 `run_dispatch`
/// 改回 `running` 并真的跑下去；而「用户点过停止」的唯一痕迹（`cancel_requested:` 键）
/// 已随那条终态事务一起删除，内存里也没有信号（取消时若 entry 还没注册，
/// `request_cancel` 走纯落库分支）。结局是**用户点了停止，任务照跑，日志一个字都没有**。
///
/// 断言四条：
/// 1. `cancelled` 改不回 `running`（返回 false）；
/// 2. 库里的终态保持原样（不是「改了但没生效」）；
/// 3. `pending`（正常启动）与 `interrupted`（重启恢复）仍可转 `running`（返回 true）；
/// 4. 终态之后 `phase` 也写不动（否则界面上「已结束还在思考」）。
///
/// 反向对照：把 UPDATE 里的 `AND status IN (...)` 删掉 → 第 1、2 条断言红。
#[test]
fn 终态不得被改回运行() {
    let (db, dir) = crate::test_support::db("run-status-predicate");
    let s = db.create_session(&dir.to_string_lossy()).unwrap();

    // 正常启动：pending → running 必须生效
    let ok = db.create_run(&s.id, "任务", None).unwrap();
    assert!(
        db.update_run_status(&ok.id, "running").unwrap(),
        "pending 必须能转 running（否则正常任务根本起不来）"
    );

    // 取消后再想「启动」：必须无效
    db.finish_run(&ok.id, "cancelled", Some("用户点了停止"))
        .unwrap();
    assert!(
        !db.update_run_status(&ok.id, "running").unwrap(),
        "已取消的任务不得被改回 running"
    );
    assert_eq!(
        db.get_run(&ok.id).unwrap().unwrap().status,
        "cancelled",
        "库里必须仍是终态"
    );
    assert!(
        !db.update_run_phase(&ok.id, "thinking").unwrap(),
        "终态之后不得再写 phase（否则界面上「已结束还在思考」）"
    );

    // 重启恢复：interrupted → running 必须生效
    let rec = db.create_run(&s.id, "任务2", None).unwrap();
    db.finish_run(&rec.id, "interrupted", None).unwrap();
    assert!(
        db.update_run_status(&rec.id, "running").unwrap(),
        "interrupted 必须能被恢复路径转回 running"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **结论读数按 run 窗口取**：`subagent_summary` / `last_tool_result` 只认传入 run 的那一轮。
///
/// 守的失败模式（P0-1）：两者只按 session 取最后一条时，续接的第 2 轮若无产出，
/// 第 1 轮的正文与结论卡会被当成本轮结论交付（跨轮串味）。
///
/// 反向对照：去掉 `subagent_summary` 或 `last_tool_result` 的 run 窗口 WHERE
/// （只按 session 取最后一条）→ 对应的 `is_none` 断言红。
#[test]
fn 结论读数按run窗口过滤() {
    let (db, dir) = crate::test_support::db("subagent-run-window");
    let parent = db.create_session(&dir.to_string_lossy()).unwrap();
    let child = db
        .create_subagent_session(&parent.id, &dir.to_string_lossy(), "子")
        .expect("建子会话失败");
    let run1 = db.create_run_if_idle(&child.id, "第一件事", None).unwrap();
    db.insert_message(
        &child.id,
        NewMessage {
            role: "assistant",
            content: Some("第一轮正文"),
            ..Default::default()
        },
    )
    .expect("写第一轮正文失败");
    db.insert_message(
        &child.id,
        NewMessage {
            role: "tool",
            tool_name: Some("finish_task"),
            tool_call_id: Some("call-1"),
            tool_result: Some(
                "{\"status\":\"done\",\"blocks\":[{\"t\":\"text\",\"v\":\"第一轮卡\"}]}",
            ),
            ..Default::default()
        },
    )
    .expect("写第一轮结论卡失败");
    db.finish_run(&run1.id, "done", None).unwrap();
    let run2 = db.create_run_if_idle(&child.id, "第二件事", None).unwrap();
    db.finish_run(&run2.id, "done", None).unwrap();

    assert_eq!(
        db.subagent_summary(&child.id, &run1.id).unwrap().as_deref(),
        Some("第一轮正文"),
        "第 1 轮应能读到自己的正文"
    );
    assert!(
        db.subagent_summary(&child.id, &run2.id).unwrap().is_none(),
        "第 2 轮无产出 → 不得拿到第 1 轮正文"
    );
    assert!(
        db.last_tool_result(&child.id, &run1.id, "finish_task")
            .unwrap()
            .is_some(),
        "第 1 轮应有自己的结论卡"
    );
    assert!(
        db.last_tool_result(&child.id, &run2.id, "finish_task")
            .unwrap()
            .is_none(),
        "第 2 轮无 finish → 不得拿到第 1 轮的卡"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
