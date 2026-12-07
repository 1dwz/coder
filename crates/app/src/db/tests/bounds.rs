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
