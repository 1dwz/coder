//! 压缩**落库**的并发护栏（`Db::apply_compaction`）。
//!
//! 为什么单开一个文件：`db/tests.rs` 已有 70 条用例（超过「单文件 40 条」的切分阈值），
//! 而这里守的是一整类独立事实——「折叠历史这件事在同一时刻只允许一个作者」。
//!
//! 三条判据缺一不可：
//! 1. 会话正在跑的时候，**谁**都不许折叠（手动压缩的窗口里用户能再提一个任务）；
//! 2. **在跑的那个 run 自己**可以折叠（自动压缩就发生在 run 内部，会话必然有活跃 run）；
//! 3. 已被取代的行不得被**改指**到新摘要（两个区间重叠的压缩 = 两份摘要同时可见）。

use super::*;

fn db_in(tag: &str) -> (Db, PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    (db, dir)
}

fn msg(db: &Db, session: &str, role: &str, text: &str) -> i64 {
    db.insert_message(
        session,
        NewMessage {
            role,
            content: Some(text),
            ..NewMessage::default()
        },
    )
    .unwrap()
    .id
}

/// **会话有活跃任务时不许折叠历史**（手动压缩的核心不变量）。
///
/// 反例（2026-12 复核发现）：活跃任务只在 `compact_session` 开工前查一次，
/// 而中间的摘要请求最长等 120 秒。用户在窗口里再提一个任务后，压缩照样落库，
/// 于是**正在跑的那个 run 手里的历史**（内存里还握着这些行）被标成已取代：
/// 库里已折叠、模型还在看原文；它自己若再触发一次压缩，同一区间会被写进第二份摘要。
///
/// 反向对照：把 `apply_compaction` 事务里的活跃任务查询删掉 → 本用例红（会 Ok 出摘要行）。
#[test]
fn 会话有活跃任务时不许折叠历史() {
    let (db, dir) = db_in("compaction-active-gate");
    let s = db.create_session(r"D:\tmp\compaction-gate").unwrap();
    let a = msg(&db, &s.id, "user", "第一句");
    let b = msg(&db, &s.id, "assistant", "第二句");
    // pending 也算活跃（`create_run` 建出来就是 pending）
    let _run = db.create_run(&s.id, "正在跑的任务", None).unwrap();

    let err = db
        .apply_compaction(&s.id, "cp", &[a, b], 2, 100, 10, None)
        .expect_err("会话在跑时必须拒绝折叠");
    assert!(
        err.to_string().contains("任务正在执行"),
        "错误要说清是「有任务在跑」，不能只说失败: {err}"
    );

    // 库必须一个字节都没改：没有摘要行，原两条照旧可见
    let hist = db.load_history(&s.id).unwrap();
    assert!(
        hist.iter().all(|m| m.role != "summary"),
        "被拒的压缩不得留下摘要行: {hist:?}"
    );
    assert_eq!(
        hist.iter().filter(|m| m.role != "summary").count(),
        2,
        "原历史必须原样可见: {hist:?}"
    );
    assert!(
        db.list_compactions(&s.id).unwrap().is_empty(),
        "审计表也不得有记录（半落库比不落库更难查）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **在跑的那个 run 自己可以折叠**（自动压缩 / 溢出压缩 / 硬裁剪都走这条路）。
///
/// 为什么要单独一条：上一条的判据若写成「会话有活跃 run 就拒」，自动压缩会**全线失效**
/// （它必然发生在 run 内部）。这条用例就是那条判据的反向边界。
///
/// 反向对照：把 `own_run` 参数忽略掉（`(?2 IS NULL OR id<>?2)` 改成永真计数）→ 本用例红。
#[test]
fn 在跑的那个任务自己可以折叠历史() {
    let (db, dir) = db_in("compaction-own-run");
    let s = db.create_session(r"D:\tmp\compaction-own").unwrap();
    let a = msg(&db, &s.id, "user", "第一句");
    let b = msg(&db, &s.id, "assistant", "第二句");
    let run = db.create_run(&s.id, "自己压自己", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();

    let id = db
        .apply_compaction(&s.id, "cp", &[a, b], 2, 100, 10, Some(&run.id))
        .expect("在跑的那个 run 自己折叠历史必须放行（自动压缩就长这样）");
    let hist = db.load_history(&s.id).unwrap();
    assert_eq!(hist.len(), 1, "折叠后只剩摘要行: {hist:?}");
    assert_eq!(hist[0].role, "summary");
    assert!(
        hist[0]
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("cp"),
        "摘要正文要落进去"
    );

    // 另一个 run 在跑时同样不许（`own_run` 只放过「它自己」）
    let s2 = db.create_session(r"D:\tmp\compaction-own2").unwrap();
    let c = msg(&db, &s2.id, "user", "甲");
    let d = msg(&db, &s2.id, "assistant", "乙");
    let _runner = db.create_run(&s2.id, "跑着的", None).unwrap();
    let err = db
        .apply_compaction(&s2.id, "cp", &[c, d], 2, 100, 10, Some("不相干的-run-id"))
        .expect_err("不是它自己在压时仍然要拒");
    assert!(err.to_string().contains("任务正在执行"), "{err}");
    assert_eq!(
        db.load_history(&s2.id).unwrap().len(),
        2,
        "被拒后历史必须原样保留"
    );
    let _ = id;
    let _ = std::fs::remove_dir_all(&dir);
}

/// **已被取代的行不得被改指到新摘要**。
///
/// 反例（2026-12 复核的机制分析）：`UPDATE … SET superseded_by=?` 原先是无条件覆盖。
/// 一旦同一区间被折叠两次（并发路径），旧摘要就变成没人指向的孤儿，
/// `load_history` 同时返回两份摘要——永久占着上下文，直到下一次压缩再折一次。
///
/// 现在的判据：`AND superseded_by IS NULL` + 影响行数对不上就整笔回滚。
/// 反向对照：去掉 `AND superseded_by IS NULL` → 第二段红（会 Ok 出第二份摘要）。
#[test]
fn 已被取代的行不得被改指到新摘要() {
    let (db, dir) = db_in("compaction-no-reassign");
    let s = db.create_session(r"D:\tmp\compaction-reassign").unwrap();
    let a = msg(&db, &s.id, "user", "第一句");
    let b = msg(&db, &s.id, "assistant", "第二句");

    let first = db
        .apply_compaction(&s.id, "cp1", &[a, b], 2, 100, 10, None)
        .expect("首次压缩应当成功");
    assert!(first > 0);

    // 再压同一个区间：必须拒绝并回滚
    let err = db
        .apply_compaction(&s.id, "cp2", &[a, b], 2, 100, 10, None)
        .expect_err("同一区间不得被折叠两次");
    assert!(
        err.to_string().contains("已过期"),
        "错误要说清是区间过期（已被取代），而不是笼统失败: {err}"
    );

    // 回滚到底：只剩一份摘要、一条审计记录
    let hist = db.load_history(&s.id).unwrap();
    assert_eq!(hist.len(), 1, "只该剩第一份摘要: {hist:?}");
    assert_eq!(hist[0].role, "summary");
    assert!(
        hist[0]
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("cp1"),
        "可见的必须是第一份摘要（第二份已回滚）: {hist:?}"
    );
    assert_eq!(
        db.list_compactions(&s.id).unwrap().len(),
        1,
        "回滚后审计表不得多出一条（否则「压过一次」的读数是假的）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
