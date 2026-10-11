//! `autopilot` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

#[test]
fn task_status_serde_roundtrip() {
    for st in [
        TaskStatus::Pending,
        TaskStatus::Running,
        TaskStatus::Done,
        TaskStatus::Failed,
        TaskStatus::Cancelled,
    ] {
        let json = serde_json::to_string(&st).unwrap();
        // serde rename_all = "snake_case" → 小写形式
        assert_eq!(json, format!("\"{}\"", st.as_str()));
        let back: TaskStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, st);
    }
    // 未知字符串回落 pending（from_db 行为）
    assert_eq!(TaskStatus::from_db("bogus"), TaskStatus::Pending);
    // 终态判定
    assert!(TaskStatus::Done.is_terminal());
    assert!(TaskStatus::Failed.is_terminal());
    assert!(TaskStatus::Cancelled.is_terminal());
    assert!(!TaskStatus::Running.is_terminal());
}

#[test]
fn task_crud_roundtrip() {
    let dir = std::env::temp_dir().join("coder-test-autopilot");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    ensure_schema(&db).unwrap();
    // 幂等：重复建表不报错
    ensure_schema(&db).unwrap();

    // insert → get
    let ts = crate::clock::now_rfc3339();
    let task = Task {
        id: "ap-test-0001".into(),
        cwd: r"D:\tmp\demo".into(),
        input: "整理文档".into(),
        status: TaskStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        created_at: ts.clone(),
        updated_at: ts,
    };
    db_insert_task(&db, &task).unwrap();
    let got = db_get_task(&db, &task.id).unwrap().unwrap();
    assert_eq!(got.id, task.id);
    assert_eq!(got.cwd, task.cwd);
    assert_eq!(got.input, task.input);
    assert_eq!(got.status, TaskStatus::Pending);
    assert_eq!(got.attempts, 0);

    // save → 状态流转 pending → running → done（含 result / attempts / session_id）
    let mut t = got;
    t.status = TaskStatus::Running;
    t.session_id = Some("sess-1".into());
    t.attempts = 1;
    t.updated_at = crate::clock::now_rfc3339();
    db_save_task(&db, &t).unwrap();
    let mut t = db_get_task(&db, &task.id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Running);
    assert_eq!(t.session_id.as_deref(), Some("sess-1"));
    assert_eq!(t.attempts, 1);

    t.status = TaskStatus::Done;
    t.result = Some("全部完成".into());
    t.updated_at = crate::clock::now_rfc3339();
    db_save_task(&db, &t).unwrap();
    let t = db_get_task(&db, &task.id).unwrap().unwrap();
    assert_eq!(t.status, TaskStatus::Done);
    assert_eq!(t.result.as_deref(), Some("全部完成"));

    // list：新任务 created_at 更晚，应排在前面
    let ts2 = crate::clock::now_rfc3339();
    let t2 = Task {
        id: "ap-test-0002".into(),
        cwd: r"D:\tmp\demo2".into(),
        input: "第二个任务".into(),
        status: TaskStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        created_at: ts2.clone(),
        updated_at: ts2,
    };
    db_insert_task(&db, &t2).unwrap();
    let list = db_list_tasks(&db).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "ap-test-0002");

    // 不存在的任务返回 None
    assert!(db_get_task(&db, "no-such-task").unwrap().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态（含 failed/cancelled）都必须产出结果文件——外部脚本靠轮询该文件消费结果，
/// 旧实现只在 done 时写，失败/取消会让轮询方永久阻塞。
/// payload 含 status / error / attempts，轮询方可区分成功与失败。
#[test]
fn 失败与取消任务也写结果文件() {
    // 用 CODER_DATA_DIR 把数据目录指向临时目录（write_result_file 走 paths::data_dir）。
    // env 是进程级全局：与其他改动 CODER_DATA_DIR 的测试（identity/agents，
    // 均持 paths::ENV_LOCK）并行时会互相踩踏（set/remove 竞态导致读到别人的目录），
    // 必须持 ENV_LOCK 串行化。旧注释声称串行但未加锁——全量并行跑时偶发 FAIL。
    // 测试专用：故意跨 await 持锁，串行化整个用例（含异步执行段）。
    // 生产代码不持此锁，故不影响 runtime。
    let _guard = crate::paths::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("CODER_DATA_DIR").ok();
    let data = std::env::temp_dir().join(format!("coder-autopilot-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::env::set_var("CODER_DATA_DIR", &data);
    let ts = crate::clock::now_rfc3339();
    let mk = |id: &str, status: TaskStatus, result: Option<&str>, error: Option<&str>| Task {
        id: id.into(),
        cwd: r"D:\tmp\demo".into(),
        input: "x".into(),
        status,
        result: result.map(String::from),
        error: error.map(String::from),
        session_id: None,
        attempts: 2,
        created_at: ts.clone(),
        updated_at: ts.clone(),
    };

    // failed：必须写文件且 error 存在
    let failed = mk(
        "t-failed",
        TaskStatus::Failed,
        None,
        Some("全部 3 次尝试均失败"),
    );
    let p = write_result_file(&failed).expect("failed 也应写结果文件");
    let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(f["status"], "failed", "结果文件应含 status=failed: {f}");
    assert_eq!(f["error"], "全部 3 次尝试均失败", "应含 error: {f}");
    assert_eq!(f["attempts"], 2);

    // cancelled：同样写文件
    let cancelled = mk("t-cancel", TaskStatus::Cancelled, None, None);
    let p2 = write_result_file(&cancelled).expect("cancelled 也应写结果文件");
    let f2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&p2).unwrap()).unwrap();
    assert_eq!(f2["status"], "cancelled");

    // done：result 落盘 + status 并存
    let done = mk("t-done", TaskStatus::Done, Some("完成啦"), None);
    let p3 = write_result_file(&done).expect("done 写结果文件");
    let f3: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&p3).unwrap()).unwrap();
    assert_eq!(f3["status"], "done");
    assert_eq!(f3["result"], "完成啦");

    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// 终态任务与结果文件必须有界：超过保留上限的旧记录会被回收，且
/// **running 任务绝不被删**（外部脚本正在轮询，删掉会让它永久阻塞）。
///
/// 为何必须有：`autopilot_tasks` 只 INSERT、`<data>/autopilot/*.json` 只写入，
/// 二者长期运行前**都没有任何删除路径** → 磁盘无界增长，违反
/// `.coder/rules/7x24服务器标准.md`。本用例钉住「有回收 + 边界正确」。
#[test]
fn 过期终态任务与结果文件被回收_running_不动() {
    let _guard = crate::paths::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("CODER_DATA_DIR").ok();
    let data = std::env::temp_dir().join(format!("coder-autopilot-retain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::env::set_var("CODER_DATA_DIR", &data);

    let db = Db::open(&data.join("data.db")).unwrap();
    ensure_schema(&db).unwrap();

    // 上限 +1 条终态任务：id 按创建时间递增（t000 最旧，t100 最新）。
    let total = TERMINAL_TASKS_KEEP as usize + 1;
    for i in 0..total {
        let created = format!("2026-01-01T00:00:{:02}", i % 60) + &format!("{:03}", i);
        let t = Task {
            id: format!("t{i:03}"),
            cwd: r"D:\tmp\demo".into(),
            input: "x".into(),
            status: TaskStatus::Done,
            result: Some("ok".into()),
            error: None,
            session_id: None,
            attempts: 1,
            created_at: created.clone(),
            updated_at: created,
        };
        db_insert_task(&db, &t).unwrap();
        // 每条终态任务都应有结果文件（模拟真实写入路径的顺序）
        write_result_file(&t).unwrap();
    }
    // 一条 running：无论多旧都不得被删
    let running = Task {
        id: "t-run".into(),
        cwd: r"D:\tmp\demo".into(),
        input: "x".into(),
        status: TaskStatus::Running,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        created_at: "2020-01-01T00:00:00".into(), // 故意最旧
        updated_at: "2020-01-01T00:00:00".into(),
    };
    db_insert_task(&db, &running).unwrap();

    let removed = crate::autopilot::retain_terminal_db(&db);
    assert_eq!(removed, 1, "应恰好删掉最旧的 1 条终态任务");

    let left = db_list_tasks(&db).unwrap();
    assert_eq!(
        left.iter().filter(|t| t.status == TaskStatus::Done).count(),
        TERMINAL_TASKS_KEEP as usize,
        "终态任务应精确保留 {TERMINAL_TASKS_KEEP} 条"
    );
    // running 任务必须仍在库中。注意不能断言它出现在 db_list_tasks 里：
    // 该函数带 `LIMIT 100`，而 t-run 的 created_at 最旧（2020），排在 101 行之外。
    assert!(
        db_get_task(&db, "t-run").unwrap().is_some(),
        "running 任务绝不能被回收"
    );

    let dir = data.join("autopilot");
    assert!(
        !dir.join("t000.json").exists(),
        "被删任务的结果文件也应一并回收"
    );
    assert!(
        dir.join(format!("t{:03}.json", total - 1)).exists(),
        "最新任务的结果文件必须保留"
    );
    // running 也有文件时不得被删（本例未写 running 文件，故只断言目录内文件数）
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        TERMINAL_TASKS_KEEP as usize,
        "结果文件数应与保留的终态任务数一致"
    );

    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// 内部错误响应不得回显内部错误原文（DB 路径 / 锁状态 / SQL 片段）。
///
/// 与 `routes::server_err` 同一策略：autopilot 路由被 merge 进监听 0.0.0.0 的主服务，
/// 同网段设备都能看到响应体；泄露内部细节既是信息泄露，也让错误文案随实现漂移。
#[tokio::test]
async fn 内部错误响应不回显原文() {
    use axum::body::to_bytes;
    let e = anyhow::anyhow!("数据库连接锁已中毒");
    let resp = internal_error("test_scope", &e);
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"], "服务端内部错误");
    let dumped = v.to_string();
    assert!(!dumped.contains("中毒"), "不得回显内部错误原文: {dumped}");
    // 带可关联的 id（便于在日志里定位同一次错误）
    assert!(
        v["id"].as_str().is_some_and(|s| s.starts_with("err-")),
        "应带 err_id: {dumped}"
    );
}

/// 回归护栏（§94）：尝试执行期间取消到达（DB 已标 cancelled、runner 仍返回成功
/// 文本）时，终态必须是 Cancelled——不得被 Done 覆盖（旧实现静默吞掉用户取消，
/// 任务照常完成并写 done 结果文件）。
// 见上方说明：测试串行化需要跨 await 持 std Mutex。
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn 取消竞态_执行中取消不被done覆盖() {
    // 测试专用：故意跨 await 持锁，串行化整个用例（含异步执行段）。
    // 生产代码不持此锁，故不影响 runtime。
    let _guard = crate::paths::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("CODER_DATA_DIR").ok();
    let data = std::env::temp_dir().join(format!("coder-auto-cancelrace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::env::set_var("CODER_DATA_DIR", &data);

    let state = crate::test_support::state_with_dir(&data);
    ensure_schema(&state.db).unwrap();
    let db = state.db.clone();
    let ts = crate::clock::now_rfc3339();
    let task = Task {
        id: "ap-cancelrace".into(),
        cwd: r"D:\tmp\demo".into(),
        input: "x".into(),
        status: TaskStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        created_at: ts.clone(),
        updated_at: ts,
    };
    db_insert_task(&db, &task).unwrap();

    let runner_db = db.clone();
    set_runner(std::sync::Arc::new(move |_state, _session_id, input| {
        let db = runner_db.clone();
        Box::pin(async move {
            // 模拟 cancel_task 在尝试执行期间把 DB 标 cancelled，然后 runner 返回。
            // 按 input 区分：FAIL-ME 走失败路径（验证 failed 不得覆盖 cancelled），
            // 其余走成功路径（验证 done 不得覆盖 cancelled）。复用同一 runner，
            // 因为 RUNNER 是 OnceLock、进程内只生效一次，不能注册两次。
            let cancel_one = |id: &str| {
                if let Some(mut t) = db_get_task(&db, id).unwrap() {
                    t.status = TaskStatus::Cancelled;
                    t.updated_at = crate::clock::now_rfc3339();
                    let _ = db_save_task(&db, &t);
                }
            };
            if input.contains("FAIL-ME") {
                cancel_one("ap-cancelrace-fail");
                return Err::<String, anyhow::Error>(anyhow::anyhow!("模拟执行失败"));
            }
            cancel_one("ap-cancelrace");
            Ok::<_, anyhow::Error>("runner 返回的成功文本".into())
        })
    }));

    let finished = run_with_retry(state.clone(), task).await;
    assert_eq!(
        finished.status,
        TaskStatus::Cancelled,
        "执行中取消不得被 Done 覆盖: {:?}",
        finished.status
    );

    // 失败路径同样不得覆盖取消（旧实现：失败路径以 failed 覆盖 cancelled）
    let ts2 = crate::clock::now_rfc3339();
    let task2 = Task {
        id: "ap-cancelrace-fail".into(),
        cwd: r"D:\tmp\demo".into(),
        input: "FAIL-ME".into(),
        status: TaskStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        created_at: ts2.clone(),
        updated_at: ts2,
    };
    db_insert_task(&db, &task2).unwrap();
    let finished2 = run_with_retry(state, task2).await;
    assert_eq!(
        finished2.status,
        TaskStatus::Cancelled,
        "执行中取消不得被 failed 覆盖: {:?}",
        finished2.status
    );

    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// 孤儿结果文件回收：无对应 DB 行的 `.json` 超期后必须被清掉，
/// 未超期的非 `.json` 内容不得被碰。
///
/// 为何需要：仅按 DB 行驱动的回收扫不到「文件写入成功但行已不存在」的孤儿，
/// 长期运行时目录会无界增长（违反 7x24 磁盘有界）。
#[test]
fn 孤儿结果文件按mtime回收() {
    let dir = std::env::temp_dir().join(format!("coder-autopilot-orphan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 一个超期的孤儿 .json（无对应 DB 行）
    let orphan = dir.join("orphan-no-db-row.json");
    std::fs::write(&orphan, "{}").unwrap();
    // 一个超期的非 .json 文件（不属于本模块，不得碰）
    let other = dir.join("keep.txt");
    std::fs::write(&other, "x").unwrap();

    // keep=0 秒：仅当文件存在时间**严格大于** 0 秒时才回收；
    // 刚写入的文件 age=0，应保留（这是正确行为：不得删刚写的内容）。
    let kept = prune_orphan_result_files(&dir, 0);
    assert_eq!(kept, 0, "刚写入的文件不应被回收（age 尚未超过窗口）");
    assert!(orphan.exists(), "未超期的孤儿 .json 应保留");

    // 把 mtime 往前拨：Windows 下用 `File::set_modified` 不便于跨版本，
    // 故以「等待 + 极小窗口」验证：睡 1.1s 后窗口取 0 秒，age=1 > 0 必超期。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let removed = prune_orphan_result_files(&dir, 0);
    assert!(removed >= 1, "超期孤儿 .json 必须被回收: {removed}");
    assert!(!orphan.exists(), "超期无 DB 行的孤儿 .json 必须被删");
    assert!(other.exists(), "非 .json 内容不属于本模块，不得删除");

    let _ = std::fs::remove_dir_all(&dir);
}
