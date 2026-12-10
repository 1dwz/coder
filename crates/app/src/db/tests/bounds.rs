//! db 测试分片：有界与基础读数：队列/补入上限、WAL 截断、取证读数。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
/// 队列深度必须有上限：灌满后必须**明确拒绝**（`QueueFull`），且上限内的入队
/// 不受影响（假阳性护栏）。
///
/// 为何必须有：`enqueue_run` 原先无任何上限，而它是 LAN 可达的无鉴权端点；
/// 一次性灌入海量条目会让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
#[test]
fn 队列深度有上限_满则拒绝_未满正常() {
    let dir = std::env::temp_dir().join("coder-test-queue-cap-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\queue-cap").unwrap();

    // 上限内：每条都应成功（假阳性护栏 —— 别把正常排队也拒了）
    for i in 0..Db::MAX_QUEUE_PER_SESSION {
        db.enqueue_run(&s.id, &format!("任务{i}"), None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"));
    }
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len() as i64,
        Db::MAX_QUEUE_PER_SESSION
    );

    // 超上限：必须返回 QueueFull（而非静默丢弃或 500）
    let err = db
        .enqueue_run(&s.id, "溢出", None)
        .expect_err("超出上限必须被拒绝");
    assert!(
        err.is::<QueueFull>(),
        "错误类型应为 QueueFull，实际: {err:?}"
    );
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len() as i64,
        Db::MAX_QUEUE_PER_SESSION,
        "被拒的条目不得入队"
    );

    // 另一个会话有自己的独立额度（上限是**按会话**而非全局）
    let s2 = db.create_session(r"D:\tmp\queue-cap2").unwrap();
    db.enqueue_run(&s2.id, "别的会话", None)
        .expect("另一会话不应受本会话上限影响");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 入队必须对「会话不存在」自保：不写行、回 [`SessionGone`]，且**一行都不许留在** `run_queue`。
///
/// 为何必须有（2026-12 审查 P2）：路由层是「先查会话、再入队」，两步不在同一事务。
/// 中间被 `DELETE /api/sessions/:id` 删掉时会插出一条孤儿队列行，而没有任何回收器覆盖
/// `run_queue`。后果不是一条冗余行：`boot.rs` 的队列兜底每轮把它捞进 `promote_queued_run`
/// → `create_with_images` 回 `SessionGone` → 无条件重新入队 → 下一轮再来，永久打转，
/// 每轮一条假 `warn!`、常驻占用一个扫描名额、`queued_total` 把它当真计数。
///
/// 反向对照：把 `enqueue_run` 的 `INSERT` 改回 `VALUES(?1,?2,?3,?4)`（去掉 `WHERE EXISTS`）
/// → 本条红（查不到行 → 错误类型变不是 SessionGone，且 `list_queued_runs` 多出一条）。
#[test]
fn 入队对已删除会话不得留下孤儿行() {
    let dir = std::env::temp_dir().join("coder-test-queue-orphan");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\queue-orphan").unwrap();
    db.delete_session(&s.id).unwrap();

    let err = db
        .enqueue_run(&s.id, "孤儿任务", None)
        .expect_err("会话已删时必须拒绝入队");
    assert!(
        err.is::<SessionGone>(),
        "错误类型应为 SessionGone，实际: {err:?}"
    );
    assert!(
        db.list_queued_runs(&s.id).unwrap().is_empty(),
        "被拒的条目不得在队列里留下孤儿行"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行中补入输入必须有上限：灌满后返回 [`InputFull`]，且被拒条目不得入库。
///
/// 与 [`QueueFull`] 同口径：`POST /api/runs/:id/input` 是 LAN 可达无鉴权端点，
/// 无上限即可在活跃窗口内把 `run_inputs` 与 inbox 灌满（违反 7x24 磁盘/内存有界）。
#[test]
fn 补入输入有上限_满则拒绝_未满正常() {
    let dir = std::env::temp_dir().join("coder-test-input-cap-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\input-cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    for i in 0..Db::MAX_INPUTS_PER_RUN {
        db.push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"))
            .expect("run 活跃时必须真的插入");
    }
    assert_eq!(
        db.list_run_inputs(&run.id).unwrap().len() as i64,
        Db::MAX_INPUTS_PER_RUN
    );

    let err = db
        .push_run_input(&run.id, "溢出", None, None)
        .expect_err("超出上限必须被拒绝");
    assert!(
        err.is::<InputFull>(),
        "错误类型应为 InputFull，实际: {err:?}"
    );
    assert_eq!(
        db.list_run_inputs(&run.id).unwrap().len() as i64,
        Db::MAX_INPUTS_PER_RUN,
        "被拒的条目不得入库"
    );

    let s2 = db.create_session(r"D:\tmp\input-cap2").unwrap();
    let run2 = db.create_run(&s2.id, "t2", None).unwrap();
    db.push_run_input(&run2.id, "别的任务", None, None)
        .expect("另一 run 不应受本 run 上限影响");

    let _ = std::fs::remove_dir_all(&dir);
}

// `PRAGMA auto_vacuum` 的取值（0=NONE / 1=FULL / 2=INCREMENTAL）与它的注释
// 已随切分搬到 `tests/mod.rs` 的 `AUTO_VACUUM_INCREMENTAL`——它现在被 `storage` 分片共用。

/// 回归：**主库没有空闲页时也必须截断 WAL**。
///
/// 反例（曾存在的 bug）：`reclaim_free_pages_on` 在 `freelist_count == 0` 时直接
/// `return Ok(())`，整轮维护什么都不做。而 WAL 是否膨胀与空闲页数量**无关**——
/// 线上正是「主库空闲页为 0 但 `-wal` 4.14MB」，于是 WAL 永不收缩，已提交数据
/// 持续只存在于 `-wal` 中，一旦 `-wal` 丢失就静默蒸发（`quick_check` 仍报 ok）。
///
/// 本测试专门构造「无空闲页 + WAL 很大」：若 early-return 分支漏掉截断，断言会失败。
#[test]
fn 维护_无空闲页时仍截断wal() {
    let dir = std::env::temp_dir().join("coder-test-wal-no-freelist-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();

    // 只插入、不删除 → freelist_count 保持 0
    let s = db.create_session(r"D:\tmp\wal-nofree").unwrap();
    for _ in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some(&"x".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
    let wal_path = {
        let mut p = db.path().expect("主库路径").into_os_string();
        p.push("-wal");
        std::path::PathBuf::from(p)
    };
    let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert!(wal_before > 0, "前置条件：WAL 应已增长，实测 {wal_before}");

    db.maintain_storage(24 * 3600).unwrap();

    let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert!(
        wal_after < wal_before,
        "无空闲页时 WAL 未被截断：before={wal_before} after={wal_after}\
             （freelist==0 的 early-return 分支漏了 checkpoint_truncate？）"
    );
    assert!(wal_after < 64 * 1024, "维护后 WAL 仍偏大: {wal_after}");
}

/// `file_stats` 的取证读数必须可用：主库大小 >0、创建时间 >0。
#[test]
fn 取证读数_主库大小与创建时间可用() {
    let dir = std::env::temp_dir().join("coder-test-file-stats-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let stats = db.file_stats();
    assert!(stats.main_bytes > 0, "主库应存在且非空");
    assert!(
        stats.main_created_ms > 0,
        "应能读到主库创建时间（Windows 支持创建时间）"
    );
}

/// 兜底扫描：**有排队条目、但会话没有任何 pending/running run** 的会话必须被捞出来。
///
/// 为何必须有：`promote_queued_run` 的调用点全是「某条特定终态路径」，新增一条就漏。
/// 实测「取消一个还没注册内存 entry 的 pending run」之后，该会话队列永久停住
/// （界面照旧显示「排队中」，重启也不自愈）。维护轮靠这条查询按库里事实兜底。
///
/// 反向对照：把查询里的 `NOT EXISTS (...) r.status IN ('pending','running')` 去掉
/// → 第一条红（有在跑任务的会话也被报成停滞，维护轮会去重复推进）。
#[test]
fn 队列停滞扫描只看库里没有待跑任务_在跑任务的会话_() {
    let dir = std::env::temp_dir().join("coder-test-stalled-queue");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let idle = db.create_session(r"D:\tmp\stalled-a").unwrap();
    let busy = db.create_session(r"D:\tmp\stalled-b").unwrap();

    db.enqueue_run(&idle.id, "排着没人推", None).unwrap();
    db.enqueue_run(&busy.id, "有在跑的", None).unwrap();
    db.create_run_if_idle(&busy.id, "跑着呢", None).unwrap();

    let stalled = db.sessions_with_stalled_queue().unwrap();
    assert!(
        stalled.contains(&idle.id),
        "空闲但有排队的会话必须被捞出来: {stalled:?}"
    );
    assert!(
        !stalled.contains(&busy.id),
        "有 pending/running run 的会话不得被当成停滞（否则维护轮会重复推进）: {stalled:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 已消费的补入输入**不得**占「待注入」名额。
///
/// 旧口径数的是「本 run 累计插入」：每条输入落成消息后 `message_id` 被回填、`consumed=1`，
/// 但行要到 `finish_run` 才删。于是长任务里累计到上限时，内存队列早已空着、模型早就
/// 消费完了，再插入仍被拒（429 + `InputFull`）——用户没有任何办法清空那个计数
/// （2026-12 审查 P3）。
///
/// 反向对照：把计数 SQL 改回 `WHERE run_id=?1`（不带 `message_id IS NULL`）→ 本条红。
#[test]
fn 已消费的补入输入不占待注入名额() {
    let dir = std::env::temp_dir().join("coder-test-inputs-consumed");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\inputs-consumed").unwrap();
    let run = db.create_run_if_idle(&s.id, "长任务", None).unwrap();

    // 累计插到上限，并让每一条都「已落成消息」（= 已消费，不在内存队列里）
    for i in 0..Db::MAX_INPUTS_PER_RUN {
        let input = db
            .push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap()
            .expect("run 仍活跃时插入必须成功");
        db.mark_run_input_consumed(input.id, 900000 + i).unwrap();
    }

    let extra = db.push_run_input(&run.id, "还能再插", None, None);
    assert!(
        extra.is_ok(),
        "待注入为空时不得再拒（旧口径在这里回 InputFull）: {:?}",
        extra.err().map(|e| e.to_string())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------
// 会话组并发上限（父会话 + 子会话合计）
// ---------------------------------------------------------------------

/// **主任务 + 子任务合计撞上限必须拒，且拒的是 `ConcurrencyFull` 而不是 `SessionBusy`。**
///
/// 守的失败模式：三条判据原先各管一摊——`idx_runs_one_active` 只管「单会话一条」、
/// `MAX_ACTIVE_TEAMMATES` 只管「子会话八条」，而它们**谁都不管总数**。于是
/// 「父会话 1 条 + 8 个队友」刚好 9 条，第 10 条（新开一个子会话派活）会被静默接纳：
/// 本地 12 核机器的交互被拖死，而日志里一条告警也没有。
///
/// 反向对照：把 `create_run_if_idle` 里那段分组计数检查删掉 → 本用例红（第 10 条会被接纳）。
#[test]
fn 会话组并发上限_主任务加子任务合计撞顶则拒() {
    let dir = std::env::temp_dir().join("coder-test-group-concurrency");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let parent = db.create_session(r"D:\tmp\group-cap").unwrap();

    // ① 父会话自己那条占一个名额
    let root_run = db.create_run_if_idle(&parent.id, "主任务", None).unwrap();
    assert_eq!(db.count_active_runs_in_group(&parent.id).unwrap(), 1);

    // ② 其余名额由子会话填满（每个子会话各一条）
    let mut children = Vec::new();
    for i in 1..Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP {
        let child = db
            .create_subagent_session(&parent.id, r"D:\tmp\group-cap", &format!("队友{i}"))
            .unwrap();
        db.create_run_if_idle(&child.id, "子任务", None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条子任务不应被拒: {e}"));
        children.push(child);
    }
    assert_eq!(
        db.count_active_runs_in_group(&parent.id).unwrap(),
        Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
        "前提：分组应刚好满额（父 1 + 子 {}）",
        Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP - 1
    );
    // 子会话视角数到的也是同一个数：分组键认父会话，不认「我是谁」
    assert_eq!(
        db.count_active_runs_in_group(&children[0].id).unwrap(),
        Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
        "从子会话查分组时必须算整组，否则两个入口给出两个上界"
    );

    // ③ 第 10 条：新建一个子会话再派活，撞分组上限
    let overflow = db
        .create_subagent_session(&parent.id, r"D:\tmp\group-cap", "溢出队友")
        .unwrap();
    let err = db
        .create_run_if_idle(&overflow.id, "超出的任务", None)
        .expect_err("撞分组上限必须拒绝");
    assert!(
        err.is::<ConcurrencyFull>(),
        "必须是 ConcurrencyFull（429），不是 SessionBusy（409）：该会话自己空闲，
         整组才满——押成 409 会让用户去等一个永远不会来的「本会话空闲」。实际: {err:?}"
    );
    assert_eq!(
        db.count_active_runs_in_group(&parent.id).unwrap(),
        Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
        "被拒的那次不得留下 run 行"
    );

    // ④ 收掉一条（父会话那条终态）→ 名额放开
    db.finish_run(&root_run.id, "done", None).unwrap();
    db.create_run_if_idle(&overflow.id, "现在可以了", None)
        .expect("分组腾出名额后必须接纳");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **分组上限是「每组」而不是「全局」：另一个父会话有它自己的九个名额。**
///
/// 守的失败模式：把分组计数写成全库 `COUNT(*)` 也能让上一条用例变绿，
/// 但两个互不相干的会话会互相撑死——而它们的用户没有任何关系。
///
/// 反向对照：把分组 SQL 的 `WHERE COALESCE(s.parent_session_id, s.id) = ?1` 去掉
/// （只按 `status` 数全库）→ 本用例红。
#[test]
fn 会话组并发上限不跨父会话共享() {
    let dir = std::env::temp_dir().join("coder-test-group-concurrency-scope");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();

    let a = db.create_session(r"D:\tmp\group-a").unwrap();
    db.create_run_if_idle(&a.id, "A 的任务", None).unwrap();
    for i in 1..Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP {
        let child = db
            .create_subagent_session(&a.id, r"D:\tmp\group-a", &format!("A队友{i}"))
            .unwrap();
        db.create_run_if_idle(&child.id, "子任务", None).unwrap();
    }

    // B 完全独立：它有完整的九个名额
    let b = db.create_session(r"D:\tmp\group-b").unwrap();
    db.create_run_if_idle(&b.id, "B 的任务", None)
        .expect("B 组不该受 A 组满额影响");
    assert_eq!(db.count_active_runs_in_group(&b.id).unwrap(), 1);
    assert_eq!(
        db.count_active_runs_in_group(&a.id).unwrap(),
        Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
        "A 组自己的读数不受 B 影响"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
