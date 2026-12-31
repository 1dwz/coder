//! `runs` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
use crate::platform::db::Db;

/// 造一个「已注册活跃 entry」的场景：返回 `(RunManager, sink, db, run_id, session_id, 临时目录)`。
///
/// 两个测试都要先建库 → 建会话 → 造 run → `ensure_active`，这段装配此前被抄了两遍。
fn active_run(tag: &str) -> (RunManager, RunSink, Db, String, String, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-runs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();
    let rm = RunManager::new(db.clone());
    let sink = rm
        .ensure_active(&run.id, &s.id)
        .expect("应能注册活跃 entry");
    (rm, sink, db, run.id, s.id, dir)
}

/// `RunSink::last_error` 必须在 emit(Error) 后保留文案，供终态落库；
/// 非错误事件不得覆盖它，且初始为 None。
#[test]
fn sink_记录最近错误文案() {
    let (rm, sink, db, run_id, _sid, dir) = active_run("sink");

    assert_eq!(sink.last_error(), None, "初始无错误");

    // 非错误事件不污染（用一个最简单的 typed 块增量事件；legacy 的 `delta` 助手已随双发删除）
    sink.emit(&ChatEvent::BlockDelta {
        block_id: "b".into(),
        data: serde_json::json!({"text": "hello"}),
    });
    assert_eq!(sink.last_error(), None, "普通事件不应写入错误文案");

    // 错误事件被记录
    sink.emit(&ChatEvent::error("达到最大迭代次数（200）"));
    assert_eq!(
        sink.last_error().as_deref(),
        Some("达到最大迭代次数（200）")
    );

    // 后续错误覆盖为最新一条（终态落库取最近原因）
    sink.emit(&ChatEvent::error("第二次错误"));
    assert_eq!(sink.last_error().as_deref(), Some("第二次错误"));

    // 事件确实落库（Error 事件在 run_events 中可重放）
    let events = db.list_run_events(&run_id, 0).unwrap();
    assert!(
        events.iter().any(|e| e.payload.contains("第二次错误")),
        "错误事件应写日志"
    );

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `sink_for_session` 返回的 sink 必须携带**真实**取消接收端：主任务被取消后其
/// `cancelled()` 应为 true，且挂起的 `cancelled_changed()` 被唤醒。
/// （回归护栏：旧实现新建恒为 false 的死通道，接口看起来能用却永不响应取消。）
#[tokio::test]
async fn sink_for_session_反映真实取消信号() {
    let dir = std::env::temp_dir().join(format!("coder-runs-sfs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();

    let rm = RunManager::new(db.clone());
    let _primary = rm.ensure_active(&run.id, &s.id).expect("注册活跃 entry");
    let sink = rm.sink_for_session(&s.id).expect("应取到 session 的 sink");
    assert_eq!(sink.run_id(), run.id, "应指向该会话的活跃 run");
    assert!(!sink.cancelled(), "未取消前应为 false");

    // 挂起等待 + 触发真实取消
    let waiter = {
        let s2 = sink.clone();
        tokio::spawn(async move { s2.cancelled_changed().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(rm.request_cancel(&run.id), "活跃 entry 应可发信号");
    assert!(
        sink.cancelled(),
        "主任务取消后，旁路 sink 的 cancelled() 必须为 true（旧实现恒 false）"
    );
    assert!(
        waiter.await.unwrap(),
        "旁路 sink 的挂起 cancelled_changed() 应被唤醒（旧实现会永久挂起）"
    );

    rm.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（「循环中断无原因」的根因）**：`emit` 写事件日志失败时必须同时写入
/// `last_error`，否则终态落库得到 `status=error` + `error=NULL` ——
/// 用户看到的就是「任务莫名中断、什么原因都没有」。
///
/// 触发方式：把底层 SQLite 连接对应的表删掉，使 `append_run_event`（INSERT run_events）
/// 必然失败，从而走到 `emit` 的 DB 故障分支。
///
/// 变异验证：若去掉 `set_last_error` 调用，本测试在 `last_error` 断言处失败。
#[test]
fn emit写库失败时记录错误原因() {
    let (rm, sink, db, run_id, _sid, dir) = active_run("emit-fail");

    // 前置：正常情况下能写入，且不产生错误原因
    let benign = || ChatEvent::BlockDelta {
        block_id: "b".into(),
        data: serde_json::json!({"text": "x"}),
    };
    assert!(sink.emit(&benign()), "正常路径应成功");
    assert_eq!(sink.last_error(), None, "正常事件不写错误原因");

    // 制造 DB 故障：删掉 run_events 表 → append_run_event 必失败
    {
        let conn = db.lock().unwrap();
        conn.execute_batch("DROP TABLE run_events;").unwrap();
    }
    let ok = sink.emit(&benign());
    assert!(
        !ok,
        "事件日志写入失败时 emit 必须返回 false（触发任务终止）"
    );
    let err = sink
        .last_error()
        .expect("emit 写库失败后必须记下可读原因（否则终态 runs.error 为 NULL）");
    assert!(
        err.contains("事件日志写入失败"),
        "原因文案应说明是事件日志写入失败，实际: {err}"
    );
    assert!(
        err.contains("任务已中止"),
        "原因文案应说明任务已中止，实际: {err}"
    );

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（终态落库失败不再锁死会话）**：`finish_run_or_log` 失败时把意图入队，
/// 下一次维护重试成功后 run 进入终态、队列清空。
///
/// 反向对照：把 `finish_run_or_log` 的 `enqueue_finish_retry` 删掉 → `pending_finish_count`
/// 为 0、且恢复表后 run 仍是 pending。
#[test]
fn 终态落库失败时入队并由维护重试() {
    let (db, dir) = crate::test_support::db("finish-retry");
    let s = db.create_session(r"D:\tmp\finish-retry").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    let ddl: String = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='run_events'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.lock()
        .unwrap()
        .execute_batch("DROP TABLE run_events;")
        .unwrap();
    db.finish_run_or_log(&run.id, "done", None);
    assert_eq!(db.pending_finish_count(), 1, "失败的终态落库必须入队");
    assert_ne!(
        db.get_run(&run.id).unwrap().unwrap().status,
        "done",
        "故障未恢复时库里应仍是 pending/running"
    );
    db.lock().unwrap().execute_batch(&ddl).unwrap();
    assert_eq!(db.retry_pending_finishes(), (1, 1));
    assert_eq!(db.get_run(&run.id).unwrap().unwrap().status, "done");
    assert_eq!(db.pending_finish_count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **已落终态的 run 不得被过期的终态重试覆盖**：入队的是旧意图，期间用户点了停止
/// 并成功落成 `cancelled`，重试若直接按 `done` 写库就把用户的停止决定静默盖掉。
///
/// 反向对照：删掉 `retry_pending_finishes` 里的终态跳过分支 → 重试后状态变 `done`，本用例红。
#[test]
fn 终态重试不覆盖已落库的终态() {
    let (db, dir) = crate::test_support::db("finish-retry-terminal");
    let s = db.create_session(r"D:\tmp\finish-retry-terminal").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    let ddl: String = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='run_events'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.lock()
        .unwrap()
        .execute_batch("DROP TABLE run_events;")
        .unwrap();
    db.finish_run_or_log(&run.id, "done", None);
    assert_eq!(db.pending_finish_count(), 1);
    db.lock().unwrap().execute_batch(&ddl).unwrap();
    // 另一条终态路径先落库（用户取消）
    assert!(db.update_run_status(&run.id, "cancelled").unwrap());

    let (attempted, _) = db.retry_pending_finishes();
    assert_eq!(attempted, 1);
    assert_eq!(db.pending_finish_count(), 0);
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().status,
        "cancelled",
        "过期的 done 重试不得覆盖已落库的 cancelled"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏**：会话已被删时，任务收尾不得报「终态落库失败」、也不得入重试队列。
///
/// 真实现象（2026-12-04 本机日志）：删会话时两条 `cancelled` run 各报一次
/// `ERROR … 终态落库失败（已入重试队列）: Query returned no rows`。但那条 run 行**已
/// 被级联删掉了**（删会话 → `DELETE FROM runs …`），而 `finish_run` 在 UPDATE 之后仍去
/// `SELECT session_id FROM runs WHERE id=?1`，于是拿 `Query returned no rows`。
/// 那不是「库坏了」，是「本来就没什么可写」：入队后的重试永远不可能成功。
///
/// 反向对照：去掉 `finish_run` 里 `if updated == 0 { … return Ok(()) }` 那段 → 第一条断言
/// 拿到 1（入队了一条永远不可能成功的重试）且日志里出现那句误导人的 ERROR。
#[test]
fn 会话已删时终态落库不算失败也不入队() {
    let (db, dir) = crate::test_support::db("finish-run-gone");
    let s = db.create_session(r"D:\tmp\finish-gone").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.delete_session(&s.id).expect("删会话失败");

    db.finish_run_or_log(&run.id, "cancelled", None);
    assert_eq!(
        db.pending_finish_count(),
        0,
        "行已删除不是可重试故障：入队只会多一次必然失败的重试"
    );
    // 反证：真故障仍然入队（不然上面那条断言可以靠「什么都不入队」蒙对）
    let s2 = db.create_session(r"D:\tmp\finish-gone-2").unwrap();
    let run2 = db.create_run(&s2.id, "任务2", None).unwrap();
    db.lock()
        .unwrap()
        .execute_batch("DROP TABLE run_events;")
        .unwrap();
    db.finish_run_or_log(&run2.id, "done", None);
    assert_eq!(db.pending_finish_count(), 1, "真故障必须仍然入队");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏**：工具结果已落库时，缺口补写必须为 0（配对完整 = 不需要补占位）。
///
/// 这是 `persist_tool_results` 先落库语义的下游不变式：只要结果行在，
/// `backfill_dangling_tool_results` 就应当认它已答复。
#[test]
fn 工具结果落库后缺口为零() {
    let dir = std::env::temp_dir().join(format!("coder-runs-persist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\persist").unwrap();

    // 模拟 persist_tool_results 的核心写入：assistant 声明 + tool 结果落库。
    let calls =
        r#"[{"id":"call_x","type":"function","function":{"name":"run_command","arguments":"{}"}}]"#;
    db.insert_message(
        &s.id,
        crate::platform::db::NewMessage::assistant_calls(None, calls),
    )
    .unwrap();
    db.insert_message(
        &s.id,
        crate::platform::db::NewMessage::tool_result(
            "call_x",
            "run_command",
            "{}",
            "{\"ok\":true}",
        ),
    )
    .unwrap();

    // 配对完整：backfill 不应再补任何占位（缺口为 0）
    let n = db
        .backfill_dangling_tool_results(&s.id, "测试")
        .expect("补写应成功");
    assert!(
        n.is_empty(),
        "结果已落库时不得再补占位（配对完整），实际补了 {n:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **契约护栏（DB 不配平缺口）**：`persist_tool_results` 必须**先落库、后广播**。
///
/// 为什么用结构断言而非运行时断言：该函数是 `agent` 私有函数，要让它走到「广播失败」
/// 分支需要真实制造 DB 故障并装配完整 AppState 上下文（LLM 流、工具结果、sink 状态），
/// 代价远高于收益，且极易写出「假护栏」。而这里的风险是**代码被改回旧顺序**——
/// 那是纯粹的源码结构问题，用位置断言即可精确守护，且能被变异测试证伪。
///
/// 语义：`insert_message`（tool 结果落库）在函数体内的位置必须**早于**广播 `block_done`。
/// 旧顺序（emit → insert）下，emit 返回 false 会让函数直接 return，tool 结果永不入库，
/// 而 assistant 的 tool_calls 已落库 → 永久缺口。
#[test]
fn 工具结果先落库后广播() {
    // 函数已从 `agent/mod.rs` 抽到 `agent/tool_results.rs`（该文件到 1200 行上限）。
    // 断言指向**实现所在文件**：跟着实现走，不能停在老的搬家前路径上（那样会变成
    // 「找不到函数 → 这里永远 panic」或「对着空串通过」两种假象之一）。
    let src = include_str!("../agent/tool_results.rs");
    let start = src
        .find("fn persist_tool_results(")
        .expect("persist_tool_results 必须存在（现在住 agent/tool_results.rs）");
    let body = &src[start..];
    let insert_at = body
        .find("state.db.insert_message(")
        .expect("persist_tool_results 必须落库 tool 结果");
    let emit_at = body
        .find("sink.emit(&ChatEvent::BlockDone")
        .expect("persist_tool_results 必须广播 block_done 事件（工具结果的唯一载体）");
    assert!(
        insert_at < emit_at,
        "persist_tool_results 必须先落库再广播（insert_message 在 sink.emit 之前）：\
         否则广播失败时 tool 结果永不入库，DB 留下「有调用无结果」永久缺口。\
         实测位置：insert={insert_at}, emit={emit_at}"
    );
}

/// 取消信号链路：request_cancel → sink.cancelled() 同步检测为 true，
/// 且挂起的 cancelled_changed() 会被唤醒。守护协作式取消的基础机制。
#[tokio::test]
async fn 取消信号到达sink() {
    let dir = std::env::temp_dir().join(format!("coder-runs-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();

    let rm = RunManager::new(db.clone());
    let sink = rm
        .ensure_active(&run.id, &s.id)
        .expect("应能注册活跃 entry");
    assert!(!sink.cancelled(), "初始未取消");

    // 挂起一个 cancelled_changed() 等待，模拟「工具执行期间用户点停止」
    let sink2 = sink.clone();
    let waiter = tokio::spawn(async move { sink2.cancelled_changed().await });

    // 稍等挂起生效后发送取消
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let signalled = rm.request_cancel(&run.id);
    assert!(signalled, "活跃 entry 存在时 request_cancel 应返回 true");

    assert!(sink.cancelled(), "取消后同步检测必须为 true");
    assert!(
        waiter.await.unwrap(),
        "挂起的 cancelled_changed() 应被唤醒且返回 true"
    );

    // 已终态/无 entry 的幂等路径：finish 后 request_cancel 不再发信号（回退 DB 落库）
    rm.finish(&run.id);
    let again = rm.request_cancel(&run.id);
    assert!(
        !again,
        "entry 移除后 request_cancel 应回退（不再有活跃信号）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **「运行中插入」唤醒源（正向）**：`request_input(kind=None)` 必须让 `InsertWatch::pending()`
/// 为真，且**挂起中的 `wait_pending()` 被唤醒**（等待中的工具靠它在长时 `.await` 里感知
/// 「用户插话了」）；`take_inputs()` 消费后 `pending()` 必须回落为 false。
///
/// 反向对照：把 `request_input` 里 `if kind.is_none() { inserts.send_modify(...) }`
/// 整段删掉（或改成 `if false`）→ 本用例在 `timeout(...).await.expect("插入后 wait_pending()
/// 必须被唤醒")` 处红（挂起 2s 永不返回）。
#[tokio::test]
async fn 用户插入会唤醒等待中的InsertWatch() {
    let (rm, sink, _db, run_id, _sid, dir) = active_run("insert-wake");
    let watch = sink.insert_watch();
    assert!(!watch.pending(), "初始没有待消费的用户插入");

    // 先挂起 wait_pending，再插入：必须被唤醒（不靠轮询，2s 内必须完成）
    let w2 = watch.clone();
    let waiter = tokio::spawn(async move { w2.wait_pending().await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    rm.request_input(&run_id, "运行中纠偏", None, None)
        .unwrap()
        .expect("活跃 entry 应受理");
    assert!(watch.pending(), "kind=None 的用户插入必须让 pending() 为真");
    tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("插入后 wait_pending() 必须被唤醒（2s 内）")
        .expect("等待任务不应 panic");

    // pending 已真时 wait_pending 立即返回（不重复挂起）
    tokio::time::timeout(std::time::Duration::from_millis(200), watch.wait_pending())
        .await
        .expect("pending 已真时 wait_pending 应立即返回");

    // 轮边界消费（take_inputs）后 pending 必须回落——判据是 inbox 内容，不是粘性标记
    let taken = sink.take_inputs();
    assert_eq!(taken.len(), 1);
    assert!(
        !watch.pending(),
        "take_inputs 消费后 pending() 必须为 false"
    );

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **「运行中插入」唤醒源（反向）**：`kind=Some("background_task")` 的后台任务回注
/// **不得**让 `pending()` 为真、不得 bump 唤醒序号、也不得唤醒挂起的 `wait_pending()`——
/// 工具层只对「用户插话」敏感，系统回注照旧只在轮边界进上下文。
///
/// 为什么额外断言序号（白盒）：`wait_pending` 被误唤醒后会重新查 `pending()` 再睡回去，
/// 所以「多 bump 一次」在返回值上看不出来；不钉住序号的话
/// 「把 `if kind.is_none()` 改成 `if true`」这一改坏不会被任何断言抓到（实测）。
///
/// 反向对照：把 `request_input` 的 `if kind.is_none()` 改成 `if true`（或删掉该条件）
/// → 本用例在序号断言（及 `pending()` 断言）处红；删掉 `send_modify` → 正向用例红。
#[tokio::test]
async fn 系统回注不唤醒等待中的InsertWatch() {
    let (rm, sink, _db, run_id, _sid, dir) = active_run("insert-no-wake");
    let watch = sink.insert_watch();
    let seq_before = *watch.seq.borrow();
    rm.request_input(&run_id, "后台任务结束", None, Some("background_task"))
        .unwrap()
        .expect("活跃 entry 应受理");
    assert!(
        !watch.pending(),
        "kind=Some(..) 的系统回注不算用户插入，pending() 必须保持 false"
    );
    assert_eq!(
        *watch.seq.borrow(),
        seq_before,
        "kind=Some(..) 的系统回注不得 bump 唤醒序号（一律不 bump）"
    );

    let elapsed = std::time::Instant::now();
    let waited =
        tokio::time::timeout(std::time::Duration::from_millis(200), watch.wait_pending()).await;
    assert!(
        waited.is_err(),
        "系统回注不得唤醒 wait_pending（200ms 内应保持挂起），实际 {:?} 就返回了",
        elapsed.elapsed()
    );

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（「无人点停止、任务却自己退出」的根因）**：`RunEntry` 被提前移除时，
/// 取消通道不得关闭——否则所有 `select!` 分支把 `cancelled_changed()` 的 `Err` 完成
/// 当成取消，agent 自行退出并落成无原因的 error。
///
/// 反向对照：去掉 `RunSink::cancel_keepalive` → `changed()` 立刻返回 Err，本用例在
/// `timeout(...).is_err()` 处红。
#[tokio::test]
async fn entry被移除不会伪造取消信号() {
    let (rm, sink, _db, run_id, _sid, dir) = active_run("keepalive");
    rm.finish(&run_id); // 模拟 prune_stale_entries / 终态后 entry 提前释放
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(120),
        sink.cancelled_changed(),
    )
    .await;
    assert!(
        waited.is_err(),
        "丢弃 entry 不等于用户点停止：cancelled_changed() 必须保持挂起而不是完成"
    );
    assert!(!sink.cancelled(), "也没有任何取消值被写入");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行中补入输入：`request_input` 先落库再进内存队列，`take_inputs` 排空后不重复。
/// 无活跃 entry（任务未启动/已结束）时必须返回 Ok(None) 且**不入库**——
/// 否则会留下永远无人消费的孤儿输入。
#[test]
fn 补入输入落库与内存队列一致() {
    let (rm, sink, db, run_id, _sid, dir) = active_run("input");

    // 入队两条 → 内存与库各有两条（库是权威，重启可恢复）
    let a = rm
        .request_input(&run_id, "第一条纠偏", None, None)
        .unwrap()
        .unwrap();
    let b = rm
        .request_input(
            &run_id,
            "第二条补充",
            Some(r#"[{"mime":"image/png","data":"AA=="}]"#),
            None,
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.run_id, run_id);
    assert!(a.images.is_none());
    assert!(b.images.is_some(), "图片应一并落库");

    let rows = db.list_run_inputs(&run_id).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| !r.consumed));

    // 排空：内存取到 2 条（FIFO），再取为空（不重复消费）
    let taken = sink.take_inputs();
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].content, "第一条纠偏");
    assert_eq!(taken[1].content, "第二条补充");
    assert!(sink.take_inputs().is_empty(), "排空后不得再取到");

    // 无活跃 entry → 拒绝且不入库
    rm.finish(&run_id);
    assert!(
        rm.request_input(&run_id, "任务已结束", None, None)
            .unwrap()
            .is_none(),
        "无活跃 entry 必须返回 None"
    );
    assert_eq!(
        db.list_run_inputs(&run_id).unwrap().len(),
        2,
        "拒绝路径不得写库"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行中补入输入的内存 inbox 必须与 DB 同口径有上限。
///
/// inbox 是 agent 轮边界的热路径；只限 DB 会让 inbox 先被灌满再被 DB 拒绝，
/// 内存侧仍无界。超限必须返回 [`crate::platform::db::InputFull`] 且不入库。
#[test]
fn 补入输入inbox有上限() {
    let (rm, _sink, db, run_id, _sid, dir) = active_run("input-cap");

    for i in 0..crate::platform::db::Db::MAX_INPUTS_PER_RUN {
        rm.request_input(&run_id, &format!("纠偏{i}"), None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"))
            .expect("活跃 entry 应受理");
    }
    let err = rm
        .request_input(&run_id, "溢出", None, None)
        .expect_err("超出上限必须被拒绝");
    assert!(
        err.is::<crate::platform::db::InputFull>(),
        "错误类型应为 InputFull，实际: {err:?}"
    );
    assert_eq!(
        db.list_run_inputs(&run_id).unwrap().len() as i64,
        crate::platform::db::Db::MAX_INPUTS_PER_RUN,
        "被拒的条目不得入库"
    );

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 重启恢复语义：已标记消费但未回填 message_id 的输入，`take_pending_run_inputs` 会再次取出
/// （崩溃窗口不丢输入）；已回填的则不再取出（不重复注入）。
#[test]
fn 未回填的补入输入在重启后重取() {
    let dir = std::env::temp_dir().join(format!("coder-runs-input-recover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();

    let rm = RunManager::new(db.clone());
    let sink = rm.ensure_active(&run.id, &s.id).expect("注册 entry");
    rm.request_input(&run.id, "崩溃前插入", None, None)
        .unwrap()
        .unwrap();
    let _ = sink.take_inputs();
    rm.finish(&run.id);

    // 模拟「取了但没插消息」：标记消费但 message_id 仍为 NULL → 重取
    let recovered = db.take_pending_run_inputs(&run.id).unwrap();
    assert_eq!(recovered.len(), 1, "未回填的输入必须在重启后重取");
    assert_eq!(recovered[0].content, "崩溃前插入");

    // 回填 message_id 后再取 → 空（不重复注入）
    let m = db
        .insert_message(&s.id, crate::platform::db::NewMessage::user("崩溃前插入"))
        .unwrap();
    db.mark_run_input_consumed(recovered[0].id, m.id).unwrap();
    assert!(
        db.take_pending_run_inputs(&run.id).unwrap().is_empty(),
        "已回填的输入不得重取"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 待生效补入输入按**会话**可查（历史重建用），且一旦落成消息即从该列表消失。
///
/// 这条护栏防的是实测缺陷：`POST /api/runs/:id/input` 只写 `run_inputs`，真正 messages 行
/// 要等 agent 走到轮边界才插入。这段窗口里 F5 → 历史重建拿不到痕迹 → 用户刚敲的纠偏内容
/// 凭空消失。修复方式是把未落成的行一并下发给前端（`GET /api/sessions/:id/messages` 的
/// `pending_inputs`），其数据源即本方法。
///
/// 必须同时验证「跨会话不串味」（`run_inputs` 只带 run_id，会话归属靠 `runs` 关联）与
/// 「落成后不再出现」（否则前端会长期显示一条永不消失的幽灵气泡）。
#[test]
fn 待生效补入输入按会话可查且落成后消失() {
    let dir = std::env::temp_dir().join(format!("coder-pending-input-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s1 = db.create_session(r"D:\tmp\a").unwrap();
    let s2 = db.create_session(r"D:\tmp\b").unwrap();
    let run1 = db.create_run(&s1.id, "hi", None).unwrap();
    let run2 = db.create_run(&s2.id, "hi", None).unwrap();

    let rm = RunManager::new(db.clone());
    let sink1 = rm.ensure_active(&run1.id, &s1.id).expect("注册 entry");
    let _sink2 = rm.ensure_active(&run2.id, &s2.id).expect("注册 entry");
    let a = rm
        .request_input(&run1.id, "会话一的纠偏", None, None)
        .unwrap()
        .unwrap();
    rm.request_input(&run2.id, "会话二的纠偏", None, None)
        .unwrap()
        .unwrap();

    // 会话隔离：各只看到自己的那条（run_id → session_id 的关联必须正确）
    let p1 = db.list_pending_run_inputs_for_session(&s1.id).unwrap();
    let p2 = db.list_pending_run_inputs_for_session(&s2.id).unwrap();
    assert_eq!(p1.len(), 1, "会话一应看到自己的待生效输入");
    assert_eq!(p1[0].content, "会话一的纠偏");
    assert_eq!(p2.len(), 1, "会话二应看到自己的待生效输入");
    assert_eq!(p2[0].content, "会话二的纠偏");

    // 落成消息（agent 走到轮边界后的动作）→ 从待生效列表消失
    let _ = sink1.take_inputs();
    let m = db
        .insert_message(
            &s1.id,
            crate::platform::db::NewMessage::user("会话一的纠偏"),
        )
        .unwrap();
    db.mark_run_input_consumed(a.id, m.id).unwrap();
    assert!(
        db.list_pending_run_inputs_for_session(&s1.id)
            .unwrap()
            .is_empty(),
        "已落成消息的输入不得再出现在待生效列表"
    );
    // 另一会话不受影响（不因同一轮维护被误清）
    assert_eq!(
        db.list_pending_run_inputs_for_session(&s2.id)
            .unwrap()
            .len(),
        1
    );

    rm.finish(&run1.id);
    rm.finish(&run2.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 队列 FIFO 与「取出即出队」：单事务删除保证同一条不会被提交两次。
#[test]
fn 任务队列先进先出且取出即删除() {
    let dir = std::env::temp_dir().join(format!("coder-runs-queue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    db.enqueue_run(&s.id, "任务A", None).unwrap();
    db.enqueue_run(&s.id, "任务B", None).unwrap();
    db.enqueue_run(&s.id, "任务C", None).unwrap();
    assert_eq!(db.list_queued_runs(&s.id).unwrap().len(), 3);
    assert_eq!(db.queued_counts().unwrap().get(&s.id).copied(), Some(3));

    assert_eq!(db.dequeue_run(&s.id).unwrap().unwrap().content, "任务A");
    assert_eq!(db.dequeue_run(&s.id).unwrap().unwrap().content, "任务B");
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len(),
        1,
        "取出的已被删除"
    );

    // 撤销一条
    let c = db.dequeue_run(&s.id).unwrap().unwrap();
    assert_eq!(c.content, "任务C");
    db.enqueue_run(&s.id, "任务D", None).unwrap();
    let d = db.list_queued_runs(&s.id).unwrap();
    assert!(db.remove_queued_run(d[0].id).unwrap());
    assert!(db.list_queued_runs(&s.id).unwrap().is_empty());
    assert!(db.dequeue_run(&s.id).unwrap().is_none());

    // 删会话级联清空队列
    db.enqueue_run(&s.id, "任务E", None).unwrap();
    db.delete_session(&s.id).unwrap();
    assert_eq!(db.list_queued_runs(&s.id).unwrap().len(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 任务交接**不得出现可观测空窗**：一个 run 终态后、队列下一条被提升前，
/// 「无活跃 run 且队列为空」这个状态会让侧栏标记熄灭（用户看到「任务完成后标记还亮着/
/// 闪一下」的反面：交接瞬间灭掉）。
///
/// 这里在 **DB 层**钉住让「提前推进队列」成立的前提（见 `agent::finalize_run` 的注释）：
/// `finish_run` 把旧 run 置为终态后，**同一个会话立刻就能插入新 run**（不受
/// `idx_runs_one_active` 唯一活跃约束阻挡）。若这个前提被破坏（例如把 finish_run
/// 改成延后、或约束改成「每会话仅一条 run」），提前推进就会失败、空窗回来。
#[test]
fn 终态后可立即创建同会话新run_交接无空窗() {
    let dir = std::env::temp_dir().join(format!("coder-runs-handoff-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    // 旧 run：创建 → 置 running（模拟执行中）
    let a = db.create_run_if_idle(&s.id, "旧任务", None).unwrap();
    db.update_run_status(&a.id, "running").unwrap();
    // 同会话再创建应被唯一活跃约束拒绝（前提校验：约束确实生效）
    assert!(
        db.create_run_if_idle(&s.id, "越位任务", None).is_err(),
        "前提：活跃 run 未终态时不得插入同会话新 run"
    );

    // 队列里排好下一条
    db.enqueue_run(&s.id, "下一条", None).unwrap();

    // 关键路径：finish_run（等价 finalize 中对 DB 的那一步）
    db.finish_run(&a.id, "done", None).unwrap();

    // 此刻必须能立刻创建新 run —— 否则「先推进队列、后释放内存 entry」就会失败
    let b = db
        .create_run_if_idle(&s.id, "下一条", None)
        .expect("旧 run 终态后应能立即创建同会话新 run（交接不空窗的前提）");
    assert_ne!(a.id, b.id, "应是新的一条 run");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `list_runs` 的过滤契约：状态 IN、会话限定、limit 上限。
///
/// 这是「任务历史可枚举」的唯一读取口，过滤语义漂移会让面板显示错的数据。
#[test]
fn list_runs_过滤与会话限定() {
    let dir = std::env::temp_dir().join(format!("coder-runs-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s1 = db.create_session(r"D:\tmp\a").unwrap();
    let s2 = db.create_session(r"D:\tmp\b").unwrap();

    // s1：done / error / running 各一条；s2：done 一条
    let a = db.create_run_if_idle(&s1.id, "任务A", None).unwrap();
    db.update_run_status(&a.id, "running").unwrap();
    let b = db.create_run_if_idle(&s2.id, "任务B", None).unwrap();
    db.finish_run(&b.id, "done", None).unwrap();

    // 无条件：全部（限 100 条）
    let all = db.list_runs(None, &[], 100).unwrap();
    assert_eq!(all.len(), 2, "应返回两条 run");

    // 按会话限定
    let only_s2 = db.list_runs(Some(&s2.id), &[], 100).unwrap();
    assert_eq!(only_s2.len(), 1);
    assert_eq!(only_s2[0].id, b.id);

    // 按状态过滤：running 只命中 a
    let running = db
        .list_runs(Some(&s1.id), &["running".to_string()], 100)
        .unwrap();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, a.id);

    // 多状态（IN）：done + error 应只命中 b
    let multi = db
        .list_runs(None, &["done".to_string(), "error".to_string()], 100)
        .unwrap();
    assert_eq!(multi.len(), 1, "IN 过滤应只命中 done 的 b");
    assert_eq!(multi[0].id, b.id);

    // 空 status = 不过滤（避免「传空数组得空结果」的反直觉行为）
    assert_eq!(db.list_runs(None, &[], 100).unwrap().len(), 2);

    // limit 生效
    assert_eq!(db.list_runs(None, &[], 1).unwrap().len(), 1);

    // 倒序：最新的在前
    let desc = db.list_runs(None, &[], 100).unwrap();
    assert!(
        desc[0].created_at >= desc[desc.len() - 1].created_at,
        "应按 created_at 倒序"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `queued_total` 必须如实反映队列深度，并在 `run_queue` 表缺席时退化为 0（不报错）。
#[test]
fn queued_total_计数且缺表不报错() {
    let dir = std::env::temp_dir().join(format!("coder-runs-qtot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\q").unwrap();

    // 新库（未 enqueue 过）也必须能查询：不应因缺表而 Err
    let initial = db.queued_total().expect("缺表时应退化为 0 而非报错");

    db.enqueue_run(&s.id, "排队1", None).unwrap();
    db.enqueue_run(&s.id, "排队2", None).unwrap();
    assert_eq!(db.queued_total().unwrap(), initial + 2);

    let _ = std::fs::remove_dir_all(&dir);
}

/// **重试成功后必须清掉重试类别**：否则一次 `rate_limit` 重试恢复后，后续真失败
///（认证 / 落库 / 序列化）会被 `finalize_run` 读成 `usage_limited`，目标被永久卡死
///（`/goal resume` 不接受该状态）。
///
/// 反向对照：删掉 `emit` 里成功事件的 `clear_retry_kind()` 与 `stream_round` Ok 分支的
/// 清理 → 第二条断言红。
#[test]
fn 重试成功后清空重试类别() {
    let (rm, sink, _db, _run_id, _sid, dir) = active_run("retry-clear");
    sink.emit(&ChatEvent::Retry {
        scope: "llm".into(),
        attempt: 1,
        max_attempts: 3,
        delay_ms: 1_000,
        next_at: crate::platform::clock::now_rfc3339(),
        kind: "rate_limit".into(),
        message: "上游限流".into(),
    });
    assert_eq!(sink.last_retry_kind().as_deref(), Some("rate_limit"));
    sink.emit(&ChatEvent::BlockStart {
        block_id: "b1".into(),
        block_type: "text".into(),
        parent_id: None,
        status: "streaming".into(),
        data: serde_json::json!({"content": ""}),
    });
    assert_eq!(
        sink.last_retry_kind(),
        None,
        "上游恢复后的成功事件必须清掉旧的重试类别"
    );
    sink.emit(&ChatEvent::Retry {
        scope: "llm".into(),
        attempt: 1,
        max_attempts: 3,
        delay_ms: 1_000,
        next_at: crate::platform::clock::now_rfc3339(),
        kind: "rate_limit".into(),
        message: "上游限流".into(),
    });
    sink.emit(&ChatEvent::Usage {
        prompt_tokens: 1,
        completion_tokens: 1,
        prompt_tokens_billed: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        current_prompt_tokens: 1,
        reasoning_tokens: None,
    });
    assert_eq!(sink.last_retry_kind(), None, "usage 同样代表调用成功");

    rm.finish(&_run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **旁路 sink 必须与主 sink 共享「最近错误 / 最近重试类别」**。
///
/// 反例（修前，2026-12 复核）：`sink_for_session` / `sink_for_run` 在构造处各
/// `Arc::new(Mutex::new(None))` 一份，于是 `spawn_run` 捕获 panic 后取的旁路 sink
/// （`sink_for_run`）**永远**读到 `None`：
/// - `finalize_panicked_run` 得到 `error_kind = None`（旧 Qoder 目标系统靠它把
///   「额度耗尽（`usage_limited`，可自动续跑）」与其它失败（`blocked`）分开——
///   一次 panic 让目标停摆；新 Goal 系统不再消费它，但「旁路 sink 与主 sink 共享读数」
///   这条不变量仍由本用例钉住）；
/// - 旁路 sink 自己 emit 的 Error 也进不了主 sink 的 `last_error`，
///   于是 `finish_run` 落下的 `runs.error` 可能为空（用户看到「无原因中断」）。
///
/// 为什么只能做行为断言：这是「同一份数据被两处各造一份」的形态——单看任何一处代码
/// 都自洽（两边都有 `last_error` 字段），只有把两个 sink 放在一起对比才看得出差别。
///
/// 反向对照：把 `sink_for_run` 里的 `entry.last_retry_kind.clone()` 换回
/// `Arc::new(Mutex::new(None))` → 本用例红（实测）。
#[test]
fn 旁路sink与主sink共享错误与重试类别() {
    let (rm, sink, _db, run_id, session_id, dir) = active_run("sink-share");
    sink.emit(&ChatEvent::Retry {
        scope: "llm".into(),
        attempt: 1,
        max_attempts: 3,
        delay_ms: 1_000,
        next_at: crate::platform::clock::now_rfc3339(),
        kind: "rate_limit".into(),
        message: "上游限流".into(),
    });
    sink.emit(&ChatEvent::error("上游限流后放弃"));

    for (label, side) in [
        ("sink_for_run", rm.sink_for_run(&run_id)),
        ("sink_for_session", rm.sink_for_session(&session_id)),
    ] {
        let side = side.unwrap_or_else(|| panic!("{label} 应能取到活跃 entry"));
        assert_eq!(
            side.last_retry_kind().as_deref(),
            Some("rate_limit"),
            "{label} 必须读到主 sink 记下的重试类别：panic 收尾靠它区分 usage_limited 与 blocked"
        );
        assert_eq!(
            side.last_error().as_deref(),
            Some("上游限流后放弃"),
            "{label} 必须读到主 sink 记下的错误文案（否则 runs.error 为空，用户看到「无原因中断」）"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// **run 行已被删的孤儿活跃 entry 必须被回收**。
///
/// 为什么：删会话会级联删 `runs` 行，而执行器要等到下一个协作点才停——中间内存里那个
/// entry 仍然在。旧判据只匹配「读到了 run 且已终态」，`Ok(None)` 不匹配任何分支，
/// 于是 entry 永久留着：它占住「每会话至多一个活跃 run」的位（用户再也提交不了任务），
/// 而 `/api/health` 的 `active_entries` 一直显示有个任务在跑（2026-12 审查 P3）。
///
/// 反向对照：把 `Ok(None) => true` 删掉（回到只认终态）→ 第二条断言红。
#[tokio::test]
async fn 回收run行已被删的孤儿活跃entry() {
    let (rm, _sink, db, run_id, sid, dir) = active_run("prune-deleted-run");
    assert_eq!(rm.active_count(), 1, "前提：entry 在册（{run_id}）");

    db.delete_session(&sid)
        .expect("删会话应成功（级联删 runs 行）");
    assert_eq!(
        rm.prune_stale_entries(),
        1,
        "run 行已被删时那个 entry 必须被回收"
    );
    assert_eq!(rm.active_count(), 0, "回收后不得再占活跃位");

    let _ = std::fs::remove_dir_all(&dir);
}
