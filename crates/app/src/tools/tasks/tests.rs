//! `tasks` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// `lines_view` 的第三返回值：只有在「缓冲区已被裁剪」且请求 `head` 时才置位，
/// 提示调用方「开头已不可恢复、返回的其实是中段」。
#[test]
fn lines_view_head_lost_语义() {
    // 未超上限：head/tail 都正常，head_lost=false
    let mut b = OutBuf::default();
    b.append("l1\nl2\nl3\n");
    let (t, trunc, lost) = b.lines_view("head", 2);
    assert_eq!(t, "l1\nl2");
    assert!(trunc, "3 行 > max 2 应标记截断");
    assert!(!lost, "未 trim 时 head 未丢失");
    let (t2, _, lost2) = b.lines_view("tail", 2);
    assert_eq!(t2, "l2\nl3");
    assert!(!lost2);

    // 超过 OUT_TEXT_CAP：触发 trim（丢弃头部），此时 head 必须报告丢失
    let mut big = OutBuf::default();
    // 每条 1000 字节、共 1500 条 ≈ 1.5MB > OUT_TEXT_CAP(1MB)
    let chunk = format!("{}\n", "x".repeat(999));
    for _ in 0..1500 {
        big.append(&chunk);
    }
    assert!(big.trimmed, "应触发缓冲裁剪");
    assert!(
        big.total_bytes > OUT_TEXT_CAP as u64,
        "累计字节应记录真实总量"
    );

    let (_, trunc_h, lost_h) = big.lines_view("head", 10);
    assert!(trunc_h);
    assert!(lost_h, "裁剪后请求 head 必须报告「开头已丢失」");

    // tail 不受影响（尾部正是我们所保留的）
    let (tail_text, trunc_t, lost_t) = big.lines_view("tail", 5);
    assert!(trunc_t);
    assert!(!lost_t, "tail 不应报告 head 丢失");
    assert_eq!(tail_text.lines().count(), 5, "tail 应返回 5 行");
}

/// 未裁剪时 head_lost=false，即便 max 小于总行数（常规截断 ≠ 内容丢失）。
#[test]
fn lines_view_常规截断不算丢失() {
    let mut b = OutBuf::default();
    for i in 0..500 {
        b.append(&format!("line{i}\n"));
    }
    let (_, trunc, lost) = b.lines_view("head", 10);
    assert!(trunc, "500 行 > 10 应标记截断");
    assert!(
        !lost,
        "未触发缓冲裁剪时，head 内容仍在（只是被 max 截断），不算丢失"
    );
}

/// 中毒容忍：持锁现场 panic 后，锁被毒化，但 `lock_ok` 仍能取回数据，
/// 后续 wait/get/kill 不会因 Mutex 中毒而级联 panic（旧实现 `lock().unwrap()` 会）。
#[test]
fn lock_ok_容忍中毒() {
    let m = Arc::new(Mutex::new(7i32));
    let m2 = m.clone();
    // 在另一线程持锁时 panic → 毒化该 Mutex
    let _ = std::thread::spawn(move || {
        let _g = m2.lock().unwrap();
        panic!("模拟持锁期间 panic");
    })
    .join();
    assert!(m.lock().is_err(), "前置条件：锁应已被毒化");
    // 中毒后仍可读取/写入内部数据，不 panic
    assert_eq!(*lock_ok(&m), 7);
    *lock_ok(&m) += 1;
    assert_eq!(*lock_ok(&m), 8);
}

/// 中毒的 Task 状态锁不影响任务查询：wait/get 仍返回结果而非 panic。
#[tokio::test]
async fn 中毒后后台任务查询不panic() {
    let tm = TaskManager::new();
    let task = tm.create("echo hi", 60, None, None);
    // 毒化任务状态锁
    let t2 = task.clone();
    let _ = std::thread::spawn(move || {
        let _g = t2.inner.lock().unwrap();
        panic!("模拟持锁期间 panic");
    })
    .join();
    assert!(task.inner.lock().is_err(), "前置条件：状态锁应已毒化");
    // wait_task 对非活跃任务的快速返回路径不应 panic
    let r = wait_task(
        &tm,
        &serde_json::json!({"task_id": task.id, "timeout_secs": 1}),
        &ToolContext::default(),
    )
    .await;
    assert!(r.output.is_some(), "中毒后仍应正常返回任务信息");
}

/// 7x24 有界性：终态任务超过保留窗口后被驱逐，运行中的任务绝不驱逐。
#[test]
fn retain_recent_驱逐超期终态任务保留运行中() {
    let tm = TaskManager::new();
    // 一个「很久以前就结束」的任务
    let old = tm.create("echo old", 60, None, None);
    {
        let mut inner = lock_ok(&old.inner);
        inner.status = "completed".into();
        inner.ended_at = Some(now_ms() - TERMINAL_KEEP_MS - 60_000);
    }
    // 一个刚结束的任务
    let fresh = tm.create("echo fresh", 60, None, None);
    {
        let mut inner = lock_ok(&fresh.inner);
        inner.status = "completed".into();
        inner.ended_at = Some(now_ms());
    }
    // 一个仍在运行的任务
    let live = tm.create("sleep 9999", 60, None, None);

    tm.retain_recent();

    assert!(
        tm.get(&old.id).is_none(),
        "超期终态任务应被驱逐（此前只增不减 → 7x24 必然 OOM）"
    );
    assert!(tm.get(&fresh.id).is_some(), "窗口内终态任务应保留");
    assert!(tm.get(&live.id).is_some(), "运行中任务绝不能被驱逐");
}

/// 7x24 有界性：即便全在保留窗口内，终态任务总数也不超过硬上限（按结束时间淘汰最旧）。
#[test]
fn retain_recent_总数封顶淘汰最旧() {
    let tm = TaskManager::new();
    // 造出 MAX_TASKS + 50 个「刚结束」的任务，结束时间递增以判定最旧者
    let base = now_ms();
    let mut ids = Vec::new();
    for i in 0..(MAX_TASKS + 50) {
        let t = tm.create(&format!("cmd{i}"), 60, None, None);
        {
            let mut inner = lock_ok(&t.inner);
            inner.status = "completed".into();
            inner.ended_at = Some(base + i as i64);
        }
        ids.push(t.id.clone());
    }
    tm.retain_recent();

    let total = lock_ok(&tm.tasks).len();
    assert!(
        total <= MAX_TASKS,
        "终态任务总数应被压回上限内，实际 {total}"
    );
    assert!(tm.get(&ids[0]).is_none(), "结束时间最早的应被优先淘汰");
    assert!(tm.get(ids.last().unwrap()).is_some(), "最新的应保留");
}

// -------------------------------------------------------------------
// get_task_output / kill_task：此前无任何直接测试（工具已注册但行为未验证）
// -------------------------------------------------------------------

/// 构造一个「已结束且带输出」的任务，供读输出 / 终止类测试直接摆状态（不起真实进程）。
fn seeded_task(tm: &TaskManager, out: &str, err: &str, status: &str) -> Arc<Task> {
    let t = tm.create(&format!("seed-{status}"), 60, None, None);
    {
        let mut inner = lock_ok(&t.inner);
        inner.stdout.append(out);
        inner.stderr.append(err);
        inner.status = status.into();
        inner.exit_code = Some(if status == "completed" { 0 } else { 1 });
        inner.started_at = Some(now_ms() - 1500);
        inner.ended_at = Some(now_ms());
    }
    t
}

/// 插入一个「看起来正在跑」的任务到注册表（`created_at` 可回溯若干毫秒），
/// 供 `wait_task` 计时类测试摆状态。不起真实进程：测试靠另一个任务把状态置为完成来观测。
///
/// `created_at` 与真实 `started_at` 刻意拉开差距——这正是要验证的「计时应以启动时刻
/// 而非创建时刻为基准」；若两者相同，测不出基准错误。
fn seeded_running_task(
    tm: &TaskManager,
    name: &str,
    timeout: u64,
    created_at_ms_ago: i64,
) -> Arc<Task> {
    let seed = tm.create(name, timeout, None, None);
    let t = Arc::new(Task {
        id: seed.id.clone(),
        command: seed.command.clone(),
        timeout: seed.timeout,
        created_at: now_ms() - created_at_ms_ago,
        // 归属：本辅助只构造「已运行中」的计时用任务，无会话上下文。
        session_id: None,
        run_id: None,
        inner: Mutex::new(TaskInner {
            status: "running".into(),
            exit_code: None,
            pid: None,
            started_at: Some(now_ms()),
            ended_at: None,
            stdout: OutBuf::default(),
            stderr: OutBuf::default(),
        }),
        done: tokio::sync::watch::channel(false).0,
    });
    lock_ok(&tm.tasks).insert(t.id.clone(), t.clone());
    t
}

/// 起一个「若干秒后把任务置为完成」的看门狗，供计时类测试观测等待是否被钳短。
fn finish_after(tm: TaskManager, task_id: String, after: Duration) {
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        if let Some(tt) = tm.get(&task_id) {
            let mut inner = lock_ok(&tt.inner);
            inner.status = "completed".into();
            inner.exit_code = Some(0);
            inner.ended_at = Some(now_ms());
            drop(inner);
            tt.done.send_replace(true);
        }
    });
}

/// get_task_output 的 head / tail 切片语义：两个方向都必须只返回所请求的行数，
/// 且 head 取自开头、tail 取自结尾（方向搞反会让模型读到错误进度）。
#[tokio::test]
async fn get_task_output_head与tail取对端点() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "L1\nL2\nL3\nL4\nL5\n", "", "completed");

    let head = get_task_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "head", "max_lines": 2}),
    )
    .await;
    let h = head.output.unwrap();
    assert!(h.contains("L1") && h.contains("L2"), "head 应含前两行: {h}");
    assert!(!h.contains("L5"), "head 不应含末行: {h}");

    let tail = get_task_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "tail", "max_lines": 2}),
    )
    .await;
    let tl = tail.output.unwrap();
    assert!(
        tl.contains("L4") && tl.contains("L5"),
        "tail 应含末两行: {tl}"
    );
    assert!(!tl.contains("L1"), "tail 不应含首行: {tl}");

    // 默认 read_mode 是 tail（未传参数时）
    let dflt = get_task_output(&tm, &serde_json::json!({"task_id": t.id})).await;
    let d = dflt.output.unwrap();
    assert!(d.contains("tail"), "默认应为 tail 模式: {d}");
}

/// get_task_output 必须同时给出 stdout 与 stderr，且分段标注来源；
/// 两者皆空时给出明确的「暂无输出」而不是空白让模型猜。
#[tokio::test]
async fn get_task_output_分离stdout与stderr() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "正常输出", "错误输出", "failed");

    let r = get_task_output(&tm, &serde_json::json!({"task_id": t.id})).await;
    let s = r.output.unwrap();
    assert!(s.contains("--- stdout"), "应标注 stdout 段: {s}");
    assert!(s.contains("正常输出"), "应含 stdout 内容: {s}");
    assert!(s.contains("--- stderr"), "应标注 stderr 段: {s}");
    assert!(s.contains("错误输出"), "应含 stderr 内容: {s}");
    assert!(s.contains("failed"), "应展示任务状态: {s}");

    // 无输出的任务：必须明说，不能返回难以区分的空串
    let empty = tm.create("no-output", 60, None, None);
    {
        let mut inner = lock_ok(&empty.inner);
        inner.status = "completed".into();
    }
    let r2 = get_task_output(&tm, &serde_json::json!({"task_id": empty.id})).await;
    let s2 = r2.output.unwrap();
    assert!(s2.contains("暂无输出"), "空输出应明确说明: {s2}");
}

/// get_task_output 的 max_lines 必须被 clamp 到 [1, 2000]：
/// 传 0 或天文数字不得导致返回空 / 试图构造超大切片。
#[tokio::test]
async fn get_task_output_max_lines被钳制() {
    let tm = TaskManager::new();
    let body: String = (0..50).map(|i| format!("row{i}\n")).collect();
    let t = seeded_task(&tm, &body, "", "completed");

    // max_lines=0 → 钳到 1 行，而不是返回 0 行
    let r = get_task_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "max_lines": 0, "read_mode": "tail"}),
    )
    .await;
    let s = r.output.unwrap();
    assert!(s.contains("row49"), "应返回最后一行: {s}");
    assert!(
        !s.contains("row48"),
        "max_lines=0 被钳为 1，应只有一行: {s}"
    );

    // 超出上限的极大值不 panic，且能取到全部 50 行
    let r2 = get_task_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "max_lines": 999999, "read_mode": "head"}),
    )
    .await;
    let s2 = r2.output.unwrap();
    assert!(
        s2.contains("row0") && s2.contains("row49"),
        "应返回全部行: {s2}"
    );
}

/// get_task_output 的错误分支：缺 task_id 与 ID 不存在都必须给出可操作提示
/// （后者要提醒「任务仅存于内存、重启即丢失」这一真实限制）。
#[tokio::test]
async fn get_task_output_错误分支可操作() {
    let tm = TaskManager::new();
    let missing = get_task_output(&tm, &serde_json::json!({})).await;
    assert!(!missing.ok);
    assert!(missing.error.unwrap().contains("缺少 task_id"));

    let unknown = get_task_output(&tm, &serde_json::json!({"task_id": "t-nope"})).await;
    assert!(!unknown.ok);
    let e = unknown.error.unwrap();
    assert!(e.contains("不存在"), "应说明任务不存在: {e}");
    assert!(e.contains("重启"), "应提醒任务不跨重启保留: {e}");
    assert!(e.contains("（无）"), "空注册表应如实列出: {e}");
}

/// get_task_output 在缓冲区被裁剪（超 OUT_TEXT_CAP）后请求 head，
/// 必须显式说明「开头已不可恢复」——否则模型会把中段当成文件开头。
#[tokio::test]
async fn get_task_output_头部丢失有明确提示() {
    let tm = TaskManager::new();
    let t = tm.create("big", 60, None, None);
    {
        let mut inner = lock_ok(&t.inner);
        // 每条 1000 字节，1500 条 ≈ 1.5MB > OUT_TEXT_CAP，触发裁剪
        let chunk = format!("{}\n", "y".repeat(999));
        for _ in 0..1500 {
            inner.stdout.append(&chunk);
        }
        inner.status = "completed".into();
        assert!(inner.stdout.trimmed, "前置条件：应触发裁剪");
    }
    let r = get_task_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "head", "max_lines": 5}),
    )
    .await;
    let s = r.output.unwrap();
    assert!(
        s.contains("不可恢复") || s.contains("已被丢弃"),
        "头部丢失必须显式告知: {s}"
    );
}

/// kill_task 对非活跃任务是幂等空操作：不重复杀、不改状态，明确回报当前状态。
#[tokio::test]
async fn kill_task_非活跃任务幂等() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "done", "", "completed");
    let r = kill_task(&tm, &serde_json::json!({"task_id": t.id})).await;
    assert!(r.ok);
    let s = r.output.unwrap();
    assert!(s.contains("无需终止"), "应说明无需终止: {s}");
    assert!(s.contains("completed"), "应回报当前状态: {s}");
    // 状态未被改写
    assert_eq!(lock_ok(&t.inner).status, "completed");
}

/// kill_task 对运行中任务：状态置为 killed、落 ended_at、并放行看门狗（done 置 true），
/// 否则看门狗会空睡满整个 timeout 才醒。
#[tokio::test]
async fn kill_task_标记killed并放行看门狗() {
    let tm = TaskManager::new();
    let t = tm.create("sleep", 3600, None, None);
    {
        let mut inner = lock_ok(&t.inner);
        inner.started_at = Some(now_ms());
        // pid 留 None：测试不真起进程，避免误杀；kill_tree 分支由其他集成测试覆盖
    }
    let done_rx = t.done.subscribe();
    assert!(!*done_rx.borrow(), "前置条件：尚未结束");

    let r = kill_task(&tm, &serde_json::json!({"task_id": t.id})).await;
    assert!(r.ok);
    assert!(r.output.unwrap().contains("已终止"));

    let inner = lock_ok(&t.inner);
    assert_eq!(inner.status, "killed", "状态应置为 killed");
    assert!(inner.ended_at.is_some(), "应落结束时间");
    assert!(!inner.is_active(), "不应再处于运行中");
    drop(inner);
    assert!(*done_rx.borrow(), "done 应置 true 以唤醒看门狗");
}

/// kill_task 的错误分支与其他工具一致（缺参数 / ID 无效）。
#[tokio::test]
async fn kill_task_错误分支() {
    let tm = TaskManager::new();
    let missing = kill_task(&tm, &serde_json::json!({})).await;
    assert!(!missing.ok);
    assert!(missing.error.unwrap().contains("缺少 task_id"));

    let unknown = kill_task(&tm, &serde_json::json!({"task_id": "t-nope"})).await;
    assert!(!unknown.ok);
    assert!(unknown.error.unwrap().contains("不存在"));
}

/// summary 的三条分支：空注册表、≤20 条全列、>20 条只留最近 20 并加省略说明。
/// 该字符串直接出现在「任务不存在」的错误提示里，列错会让模型核对到不存在的 ID。
#[test]
fn summary_空与截断分支() {
    let tm = TaskManager::new();
    assert_eq!(tm.summary(), "（无）", "空注册表应返回（无）");

    let mut ids = Vec::new();
    for i in 0..5 {
        let t = tm.create(&format!("c{i}"), 60, None, None);
        ids.push(t.id.clone());
    }
    let s = tm.summary();
    assert!(!s.contains("仅列最近"), "5 条不应触发截断: {s}");
    for id in &ids {
        assert!(s.contains(id.as_str()), "应列出 {id}: {s}");
    }

    // 加到 25 条 → 超过 20，应截断并说明
    for i in 0..25 {
        tm.create(&format!("d{i}"), 60, None, None);
    }
    let s2 = tm.summary();
    assert!(s2.contains("仅列最近 20 条"), "应说明只列最近 20: {s2}");
    assert_eq!(
        s2.matches("（running）").count(),
        20,
        "应恰好列出 20 条: {s2}"
    );
}

/// 端到端回归：模拟非 PowerShell shell（GBK 控制台）的后台任务输出采集路径。
///
/// 这是 GBK 缺陷的真实生产形态：`spawn_pipe_collector` 用 8192 字节块读管道，
/// `PipeDecoder::new(false)` 解 GBK 字节。旧实现下该路径产出恒为空串，
/// 表现为「后台任务跑完了但 get_task_output 什么都读不到」。
/// 这里用真实管道（tokio duplex）跑完整的「写字节 → 采集 → 读回」链路。
#[tokio::test]
async fn gbk_后台输出经真实管道不丢内容() {
    use tokio::io::AsyncWriteExt;

    let tm = TaskManager::new();
    let task = tm.create("gbk-producer", 60, None, None);
    // 真实管道：一端写 GBK 字节，另一端作为 spawn_pipe_collector 的输入
    let (mut wr, rd) = tokio::io::duplex(64 * 1024);
    spawn_pipe_collector(rd, task.clone(), false, PipeKind::Stdout);

    let src = "GBK 中文输出：构建成功，产物已写入 dist。OK";
    let (gbk, _, had) = encoding_rs::GBK.encode(src);
    assert!(!had);
    wr.write_all(&gbk).await.unwrap();
    // 关闭写端 → 采集任务读到 EOF 并 flush
    wr.shutdown().await.unwrap();
    drop(wr);

    // 等采集任务把内容落到缓冲（轮询，避免固定 sleep 的脆性）
    for _ in 0..100 {
        if !lock_ok(&task.inner).stdout.text.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let inner = lock_ok(&task.inner);
    assert_eq!(
        inner.stdout.text, src,
        "GBK 后台输出必须完整采集（旧实现恒为空串）"
    );
    assert!(!inner.stdout.text.contains('\u{FFFD}'), "不得掺入替换字符");
}

/// 端到端：stderr 也必须走同一逻辑，且与 stdout 互不串道。
#[tokio::test]
async fn gbk_后台stderr独立采集() {
    use tokio::io::AsyncWriteExt;

    let tm = TaskManager::new();
    let task = tm.create("gbk-stderr", 60, None, None);
    let (mut wr, rd) = tokio::io::duplex(64 * 1024);
    spawn_pipe_collector(rd, task.clone(), false, PipeKind::Stderr);

    let src = "警告：中文错误信息";
    let (gbk, _, _) = encoding_rs::GBK.encode(src);
    wr.write_all(&gbk).await.unwrap();
    wr.shutdown().await.unwrap();
    drop(wr);

    for _ in 0..100 {
        if !lock_ok(&task.inner).stderr.text.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let inner = lock_ok(&task.inner);
    assert_eq!(inner.stderr.text, src, "GBK stderr 应完整采集");
    assert!(
        inner.stdout.text.is_empty(),
        "stderr 内容不得串入 stdout 缓冲"
    );
}

/// fmt_dur 的三个量级分支：毫秒 / 秒 / 分秒。
#[test]
fn fmt_dur_三个量级() {
    assert_eq!(fmt_dur(0), "0ms");
    assert_eq!(fmt_dur(999), "999ms");
    assert_eq!(fmt_dur(1000), "1.0s");
    assert_eq!(fmt_dur(59_999), "60.0s");
    assert_eq!(fmt_dur(60_000), "1m 0s");
    assert_eq!(fmt_dur(125_000), "2m 5s");
}

/// OutBuf::append 的多字节边界：裁剪点落在多字节字符中间时必须前移到字符边界，
/// 否则 `drain` 会把一个汉字劈成两半（产生 U+FFFD 或 panic）。
/// 旧测试用纯 ASCII（`"x".repeat(999)`），`is_char_boundary` 恒真，回退循环从未进入。
///
/// 有界性契约：裁剪只在超过 `OUT_TEXT_CAP` 时触发，且一次砍到 `OUT_TAIL_KEEP` 附近；
/// 因此稳态上界是 `OUT_TEXT_CAP + 单次 append 量`（下一次 append 才触发裁剪），
/// 而非 `OUT_TAIL_KEEP`。取 400 条 × 3000 字节验证「不随追加总量单调增长」。
#[test]
fn outbuf_裁剪落在多字节边界() {
    let mut b = OutBuf::default();
    // 每个汉字 3 字节；条目长度取不整除 3 的值，强制裁剪点落在字符中间
    let chunk = "中".repeat(1000); // 3000 字节，无换行
    let single = chunk.len();
    for _ in 0..400 {
        b.append(&chunk);
    }
    assert!(b.trimmed, "应触发裁剪");
    assert!(
        !b.text.contains('\u{FFFD}'),
        "裁剪不得劈开多字节字符（产生替换字符）"
    );
    assert!(
        b.text.len() <= OUT_TEXT_CAP + single,
        "保留长度应被钉在上限 + 单次追加量内，实际 {}",
        b.text.len()
    );
    // 关键：总追加量（1.2MB）已超过上限，但驻留量被钉住、不随之增长
    assert_eq!(
        b.total_bytes,
        400 * single as u64,
        "累计量应为真实追加总量（不被裁剪影响）"
    );
    assert!(
        b.total_bytes > OUT_TEXT_CAP as u64,
        "累计量应已超过缓冲上限，实际 {}",
        b.total_bytes
    );
    assert!(
        (b.text.len() as u64) < b.total_bytes,
        "驻留量必须显著小于累计量，否则裁剪未生效"
    );
    assert!(
        b.text.chars().all(|c| c == '中'),
        "裁剪后应仍是完整汉字序列（无半个字符残留）"
    );
}

/// TaskInner::duration 的三条分支：起止俱全→差值；仅起始→至今；缺起始→None。
#[test]
fn task_inner_duration_三分支() {
    let mut inner = TaskInner {
        status: "running".into(),
        exit_code: None,
        pid: None,
        started_at: None,
        ended_at: None,
        stdout: OutBuf::default(),
        stderr: OutBuf::default(),
    };
    assert_eq!(inner.duration(), None, "缺起始时间应返回 None");
    inner.started_at = Some(1000);
    inner.ended_at = Some(3000);
    assert_eq!(inner.duration(), Some(2000), "起止俱全应取差值");
    inner.ended_at = None;
    let d = inner.duration().expect("运行中应返回至今耗时");
    assert!(d > 0, "运行中的 duration 应为正，实际 {d}");
}

/// fmt_task 的报告：状态/退出码/耗时/输出预览俱全；stderr 单独标注；
/// 无输出时不应留下空白的「最近输出」标题。
#[test]
fn fmt_task_输出预览与空输出() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "hello stdout", "oops stderr", "failed");
    let s = fmt_task(&t, 20);
    assert!(s.contains(&t.id), "应含任务 ID: {s}");
    assert!(s.contains("failed"), "应含状态: {s}");
    assert!(s.contains("1"), "应含退出码: {s}");
    assert!(s.contains("hello stdout"), "应含输出预览: {s}");
    assert!(s.contains("最近错误"), "stderr 应标注: {s}");
    assert!(s.contains("oops stderr"), "应含错误内容: {s}");

    // 无输出的任务：不应出现空的预览标题
    let empty = tm.create("quiet", 60, None, None);
    {
        let mut inner = lock_ok(&empty.inner);
        inner.status = "completed".into();
        inner.exit_code = Some(0);
    }
    let s2 = fmt_task(&empty, 20);
    assert!(!s2.contains("最近输出"), "无输出不应留空标题: {s2}");
    assert!(!s2.contains("最近错误"), "无错误不应留空标题: {s2}");
    assert!(s2.contains("N/A"), "缺耗时/退出码应显示 N/A: {s2}");
}

/// 回归护栏：`wait_task` 的剩余等待量必须以**进程实际启动时刻**为基准，
/// 与看门狗的计时时钟一致；用 `created_at` 起算会低估剩余时间。
///
/// 旧实现的危害：`create()` 与进程真正 launch 之间有真实工作（spawn 进程、
/// 接管两条管道、起 stdin 任务）。若这段耗时接近 timeout，`elapsed` 偏大 →
/// `remaining` 被 `.max(1)` 抬成 1 秒 → `wait_task` 在任务远未超时前就返回
/// 「等待超时，任务仍在运行」。模型据此误判任务卡死，或空转重试浪费轮次。
///
/// 判据是**行为**：调用方可显式要求等待 30 秒，任务只需 2 秒就结束。
/// 修复后 `remaining` 按启动时刻算（≈30s）→ `clamp_timeout` 放行 30 秒请求 →
/// `wait_task` 一直等到任务结束并返回 `completed` 结果。
/// 旧实现 `remaining` 被压低到 ≤5 秒（`created_at` 已过 25 秒）→
/// `clamp_timeout(30, 5, hard)` 把等待钳到 5 秒之内，而不是按请求等待。
#[tokio::test]
async fn wait_task_以启动时刻而非创建时刻计剩余等待() {
    let tm = TaskManager::new();
    // 创建于 25 秒前、但进程刚刚启动的运行中任务（timeout=30s）
    let t = seeded_running_task(&tm, "long-job", 30, 25_000);

    // 关键断言：`wait_task` 内部据以计算 remaining 的基准必须是 started_at。
    // 直接调用真实函数并要求等待 30 秒；用 3 秒后把任务置为完成来观测「是否被钳短」。
    finish_after(tm.clone(), t.id.clone(), Duration::from_secs(3));

    let started = std::time::Instant::now();
    // 刻意**不传** timeout_secs：此时默认值 = `remaining`（由时钟决定），
    // 正是暴露旧实现缺陷的路径（传了 timeout_secs 会绕过 remaining 的作用）。
    let resp = wait_task(
        &tm,
        &serde_json::json!({"task_id": t.id}),
        &ToolContext::default(),
    )
    .await;
    let waited = started.elapsed();
    let text = resp.output.unwrap_or_default();

    assert!(
        text.contains("completed"),
        "等待应覆盖任务实际完成并返回 completed: {text}"
    );
    assert!(
        !text.contains("等待超时"),
        "任务在等待窗口内结束，不应报等待超时（旧实现 remaining 被低估会导致该误报）: {text}"
    );
    assert!(
        waited >= Duration::from_secs(2),
        "应真实等待任务结束（≥2s），实际 {:?}",
        waited
    );
}

/// 紧邻上一条的极端场景：创建时刻已超出 timeout（create→launch 延迟 ≥ timeout）。
/// 旧实现 `remaining` 会被 `saturating_sub` 打到 0 再被 `.max(1)` 抬成 1 秒，
/// 于是无论调用方要求等多久，都只等 1 秒就报「仍在运行」；修复后按启动时刻算，
/// 仍能等满调用方请求的时长。这里用一个 2 秒后完成的「已过期」任务验证。
#[tokio::test]
async fn wait_task_创建超期但刚启动时仍能等待到完成() {
    let tm = TaskManager::new();
    // 创建于 60 秒前（远超 timeout=10s），但进程刚刚启动
    let t = seeded_running_task(&tm, "stale-then-start", 10, 60_000);

    let tm2 = tm.clone();
    let tid = t.id.clone();
    let finisher = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Some(tt) = tm2.get(&tid) {
            let mut inner = lock_ok(&tt.inner);
            inner.status = "completed".into();
            inner.exit_code = Some(0);
            inner.ended_at = Some(now_ms());
            drop(inner);
            tt.done.send_replace(true);
        }
    });

    // 同样不传 timeout_secs：默认 = remaining。旧实现（created_at 已过 60s）会把
    // remaining 压成 1 秒 → 2 秒后才完成的任务会被误报「仍在运行」。
    let resp = wait_task(
        &tm,
        &serde_json::json!({"task_id": t.id}),
        &ToolContext::default(),
    )
    .await;
    let text = resp.output.unwrap_or_default();
    finisher.await.unwrap();

    assert!(
        text.contains("completed"),
        "创建时刻超期不等于任务超时；应等到真实完成: {text}"
    );
    assert!(
        !text.contains("仍在运行"),
        "旧实现 remaining=1s 会在此误报仍在运行: {text}"
    );
}

/// 任务快照：只读视图必须包含状态/耗时/输出尾，并按创建时间倒序、受 limit 约束。
///
/// 这是任务面板的数据源；字段缺失会让面板显示空白行，排序错则最新任务不在最前。
#[test]
fn list_snapshots_字段完整且倒序() {
    let tm = TaskManager::new();
    let t1 = tm.create("echo one", 60, None, None);
    let t2 = tm.create("echo two", 60, None, None);

    let all = tm.list_snapshots(None, 100);
    assert_eq!(all.len(), 2);
    // 倒序：后创建的 t2 在前（同毫秒时以 id 稳定次序，t2 的 id 更大）
    assert_eq!(all[0]["id"].as_str().unwrap(), t2.id.as_str());

    // 字段完整性：面板逐项使用这些键
    for k in [
        "id",
        "command",
        "status",
        "exit_code",
        "pid",
        "timeout",
        "created_at",
        "started_at",
        "ended_at",
        "duration_ms",
        "active",
        "stdout_bytes",
        "stderr_bytes",
        "stdout_tail",
        "output_truncated",
    ] {
        assert!(all[0].get(k).is_some(), "快照缺字段 {k}: {}", all[0]);
    }
    // 新建但未 launch：status=running、active=true、pid=None（如实反映未启动）
    assert_eq!(all[0]["status"], "running");
    assert_eq!(all[0]["active"], true);
    assert!(all[0]["pid"].is_null());

    // limit 生效（夹到 >=1）
    assert_eq!(tm.list_snapshots(None, 1).len(), 1);

    // 状态过滤：全部置为 completed 后，按 running 过滤应为空
    for t in [&t1, &t2] {
        let mut inner = lock_ok(&t.inner);
        inner.status = "completed".into();
        inner.ended_at = Some(now_ms());
    }
    assert!(tm.list_snapshots(Some("running"), 100).is_empty());
    assert_eq!(tm.list_snapshots(Some("completed"), 100).len(), 2);
}

/// `kill` 的幂等与「不存在」区分：
/// - 不存在的 id → found=false（HTTP 层据此回 404，不能回 200 假装成功）；
/// - 已终态 → found=true 且如实说明当前状态（不重复杀、不误报已终止）；
/// - 运行中 → 状态置 killed 且释放看门狗。
#[test]
fn kill_幂等且区分不存在() {
    let tm = TaskManager::new();

    // 不存在
    let (found, _) = tm.kill("t-does-not-exist");
    assert!(!found, "不存在的任务必须回 found=false");

    // 运行中 → 置 killed
    let t = tm.create("echo hi", 60, None, None);
    let (found, msg) = tm.kill(&t.id);
    assert!(found);
    assert!(msg.contains("已终止"), "运行中应报告已终止: {msg}");
    assert_eq!(lock_ok(&t.inner).status, "killed");
    assert!(*t.done.subscribe().borrow(), "kill 后必须放掉看门狗");

    // 再次 kill：幂等，found 仍为 true 但状态说明不同
    let (found2, msg2) = tm.kill(&t.id);
    assert!(found2);
    assert!(
        msg2.contains("无需终止"),
        "已终态应如实回报而非重复杀: {msg2}"
    );
}

/// 回归护栏：任务结束后的「置完成」必须在**无接收者**时也生效。
///
/// 看门狗是延迟 spawn 的（任务先结束、看门狗后订阅是真实存在的窗口）。若用
/// `watch::Sender::send`，该窗口里 `receiver_count()==0` → 返回 Err 且**不改值**，
/// 看门狗随后 `subscribe()` 读到旧值 `false`，于是空睡满整个 timeout
/// （与「任务早已结束仍占用一个长定时器」的缺陷等价）。
/// 本测试先 `send_replace`（无人订阅）再订阅，断言读到 true。
#[test]
fn 任务完成置位在无接收者时也生效() {
    let tm = TaskManager::new();
    let t = tm.create("echo no-subscriber", 60, None, None);
    // 此刻没有任何 receiver（create 里 channel(false).0 已丢弃 rx）
    assert_eq!(t.done.receiver_count(), 0, "前提：创建后无接收者");

    t.done.send_replace(true);
    // 晚到的订阅者必须看到 true，而不是旧值 false
    assert!(
        *t.done.subscribe().borrow(),
        "无接收者时置位也必须被记住（send 会静默丢值）"
    );
}

/// 造一个「运行中」的任务（不起真进程：pid 留 None，避免误杀）。
fn running_task(tm: &TaskManager, session: Option<&str>) -> Arc<Task> {
    tm.create("echo hi", 60, session.map(String::from), None)
}

// ---------------------------------------------------------------------------
// 终态收敛点（`TaskManager::finish`）
// ---------------------------------------------------------------------------

/// `finish` 必须**幂等**：重复调用只第一次真完成，之后的不得覆盖状态、不得重复触发回调。
///
/// 为什么这是硬要求：看门狗与结束回收会并发竞争同一个任务（任务恰好在超时那一刻结束），
/// 没有幂等闸时后到的那个会把 `completed` 覆盖成 `timed_out`——用户看到「明明成功却报超时」。
#[test]
fn finish_幂等只第一次生效() {
    let tm = TaskManager::new();
    let t = running_task(&tm, None);
    let first = tm.finish(&t, "completed", Some(0));
    assert!(first.is_some(), "第一次必须真的完成");
    assert_eq!(first.unwrap().status, "completed");

    // 第二次（模拟看门狗后到）：不得把 completed 覆盖成 timed_out
    let second = tm.finish(&t, "timed_out", None);
    assert!(second.is_none(), "已终态时不得重复生效");
    let inner = lock_ok(&t.inner);
    assert_eq!(inner.status, "completed", "状态不得被后到者覆盖");
    assert_eq!(inner.exit_code, Some(0), "退出码不得被后到者清掉");
}

/// 终态快照必须带出归属：那是「结果该送到哪」的唯一依据。
#[test]
fn finish_快照带出归属与会话() {
    let tm = TaskManager::new();
    let t = tm.create("echo hi", 300, Some("s-abc".into()), Some("run-xyz".into()));
    let f = tm.finish(&t, "failed", Some(2)).expect("应完成");
    assert_eq!(f.session_id.as_deref(), Some("s-abc"));
    assert_eq!(f.run_id.as_deref(), Some("run-xyz"));
    assert_eq!(f.status, "failed");
    assert_eq!(f.exit_code, Some(2));
    assert_eq!(f.timeout, 300, "超时上限须进快照（文案里要如实写）");
}

/// 终态回调必须**恰好触发一次**（重复 finish 不得重复注入）。
///
/// 反向对照：去掉 `finish` 里的 `is_active()` 幂等闸，本用例立刻变红（计数变 2）。
#[test]
fn finish_触发回调恰好一次() {
    let tm = TaskManager::new();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    tm.set_finish_hook(Arc::new(move |_f| {
        h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let t = running_task(&tm, Some("s-1"));
    tm.finish(&t, "completed", Some(0));
    tm.finish(&t, "killed", None); // 重复调用
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "回调必须恰好一次（重复注入会让会话里出现两条同样的结果）"
    );
}

/// 未登记回调时 `finish` 仍须正常完成（单测 / 未接入路径不得 panic）。
#[test]
fn 未登记回调时仍能完成() {
    let tm = TaskManager::new();
    let t = running_task(&tm, Some("s-1"));
    let f = tm.finish(&t, "completed", Some(0));
    assert!(f.is_some(), "未登记 hook 不影响终态写入");
    assert_eq!(lock_ok(&t.inner).status, "completed");
}

/// 回调拿到的快照里输出尾部必须已经在场（回调不应回头锁任务）。
#[test]
fn finish_快照含输出尾部() {
    let tm = TaskManager::new();
    let t = running_task(&tm, None);
    append_to(&t, PipeKind::Stdout, "第一行\n第二行\n");
    append_to(&t, PipeKind::Stderr, "错误行\n");
    let f = tm.finish(&t, "completed", Some(0)).unwrap();
    assert!(
        f.stdout_tail.contains("第二行"),
        "stdout 尾部应在场: {}",
        f.stdout_tail
    );
    assert!(
        f.stderr_tail.contains("错误行"),
        "stderr 尾部应在场: {}",
        f.stderr_tail
    );
}

// ---------------------------------------------------------------------------
// 按会话终止（`TaskManager::kill_by_session`）
// ---------------------------------------------------------------------------

/// 核心回归：**只杀目标会话**的任务。误杀别的会话是用户立刻会察觉的缺陷。
#[test]
fn 按会话终止不误杀其它会话() {
    let tm = TaskManager::new();
    let a1 = tm.create("a1", 60, Some("s-A".into()), None);
    let a2 = tm.create("a2", 60, Some("s-A".into()), None);
    let b1 = tm.create("b1", 60, Some("s-B".into()), None);
    let orphan = tm.create("no-session", 60, None, None);

    let n = tm.kill_by_session("s-A");
    assert_eq!(n, 2, "s-A 的两个任务都应被终止");

    assert_eq!(lock_ok(&a1.inner).status, "killed");
    assert_eq!(lock_ok(&a2.inner).status, "killed");
    assert_eq!(
        lock_ok(&b1.inner).status,
        "running",
        "别的会话的任务不得被误杀"
    );
    assert_eq!(
        lock_ok(&orphan.inner).status,
        "running",
        "无归属的任务不得被误杀"
    );
}

/// 幂等：已终态的任务不计入终止数，也不报错。
#[test]
fn 按会话终止幂等() {
    let tm = TaskManager::new();
    let t = tm.create("done-already", 60, Some("s-A".into()), None);
    tm.finish(&t, "completed", Some(0));

    assert_eq!(tm.kill_by_session("s-A"), 0, "已终态的任务不该被计入");
    assert_eq!(
        lock_ok(&t.inner).status,
        "completed",
        "已终态的状态不得被改成 killed"
    );
    // 再调一次（会话已无运行中任务）→ 仍是 0
    assert_eq!(tm.kill_by_session("s-A"), 0);
}

/// 无匹配会话时返回 0（删一个没有后台任务的会话不该有任何副作用）。
#[test]
fn 按会话终止无匹配时返回零() {
    let tm = TaskManager::new();
    tm.create("x", 60, Some("s-A".into()), None);
    assert_eq!(tm.kill_by_session("s-nonexistent"), 0);
    assert_eq!(tm.kill_by_session(""), 0);
}

/// 终止必须**放行看门狗**（`done` 置位），否则它空睡满整个 timeout 才退出。
#[test]
fn 按会话终止放行看门狗() {
    let tm = TaskManager::new();
    let t = tm.create("long", 3600, Some("s-A".into()), None);
    tm.kill_by_session("s-A");
    assert!(
        *t.done.subscribe().borrow(),
        "done 必须已置位，否则看门狗要空等一小时"
    );
}

// ---------------------------------------------------------------------------
// 归属记录
// ---------------------------------------------------------------------------

/// 快照要带出归属（运维据此核对「这个任务属于哪个会话」）。
#[test]
fn 快照含归属字段() {
    let tm = TaskManager::new();
    tm.create("cmd", 60, Some("s-9".into()), Some("run-9".into()));
    let items = tm.list_snapshots(None, 10);
    let item = items.first().expect("应有快照");
    assert_eq!(item["session_id"], "s-9");
    assert_eq!(item["run_id"], "run-9");
}

/// 无归属时快照字段为 null（不是空串：空串会被误当成「有归属但为空」）。
#[test]
fn 快照无归属时为null() {
    let tm = TaskManager::new();
    tm.create("cmd", 60, None, None);
    let items = tm.list_snapshots(None, 10);
    assert!(items[0]["session_id"].is_null());
    assert!(items[0]["run_id"].is_null());
}
