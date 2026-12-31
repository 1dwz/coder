//! `tasks` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
// 工具入口切到 `tasks::tools` 后，`super::*` 不再带出这三项（它们随入口一起搬走了）。
use crate::engine::runs::{RunManager, RunSink};
use crate::platform::db::Db;
use crate::tools::exec::ASYNC_DEFAULT_TIMEOUT;
use crate::tools::ToolContext;

/// `lines_view` 的第三返回值：只有在「缓冲区已被裁剪」且请求 `head` 时才置位，
/// 提示调用方「开头已不可恢复、返回的其实是中段」。
#[test]
fn lines_view_head_lost_语义() {
    // 未超上限：head/tail 都正常，head_lost=false
    let mut b = OutBuf::default();
    b.append("l1\nl2\nl3\n");
    let (t, trunc, lost, _) = b.lines_view("head", 2);
    assert_eq!(t, "l1\nl2");
    assert!(trunc, "3 行 > max 2 应标记截断");
    assert!(!lost, "未 trim 时 head 未丢失");
    let (t2, _, lost2, _) = b.lines_view("tail", 2);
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

    let (_, trunc_h, lost_h, _) = big.lines_view("head", 10);
    assert!(trunc_h);
    assert!(lost_h, "裁剪后请求 head 必须报告「开头已丢失」");

    // tail 不受影响（尾部正是我们所保留的）
    let (tail_text, trunc_t, lost_t, _) = big.lines_view("tail", 5);
    assert!(trunc_t);
    assert!(!lost_t, "tail 不应报告 head 丢失");
    assert_eq!(tail_text.lines().count(), 5, "tail 应返回 5 行");
}

/// **ANSI 剥除（实测缺陷，2026-10-25）**：后台任务输出的每一条读取路径都必须不带控制序列。
///
/// 为什么这条重要：`lines_view` 是后台任务输出的**唯一读取出口**——`background_wait` 正文
/// （`fmt_task`）、`background_output`、任务面板（`list_snapshots`），以及终态快照
/// （`TaskManager::finish` 取尾）经 `background_inject` 回注到会话正文。四条路径全都经过它。
///
/// 修前实测（生产库 3245 条 tool 结果）：**229 条含 CSI**、共 5495 个序列 / 约 57 KB，
/// 全部来自 PowerShell 7 的 `Format-Table` 表头着色（`\x1b[32;1mName\x1b[0m`）。
/// 这些残渣同时污染界面、白占上下文 token，并永久写进 `messages` 表。
///
/// 反向对照：把 `lines_view` 里的 `strip_ansi_str` 改回直接返回 `joined`，本用例即红。
#[test]
fn lines_view_剥掉ANSI颜色转义() {
    let mut b = OutBuf::default();
    // 生产实测形态：Format-Table 表头
    b.append("\x1b[32;1mName\x1b[0m  \x1b[32;1mLength\x1b[0m\nfoo  1\n");

    let (head, _, _, _) = b.lines_view("head", 10);
    assert!(
        !head.contains('\u{1b}'),
        "后台输出不得带 ANSI 控制字符（会进消息正文与之后每一轮请求）: {head:?}"
    );
    assert!(
        head.contains("Name") && head.contains("Length"),
        "剥转义**不得吞正文**: {head:?}"
    );
    assert_eq!(
        head.lines().count(),
        2,
        "剥转义不得改变行数（按行切分与剥除互不影响）: {head:?}"
    );

    // tail 方向同样要剥（`TaskManager::finish` 取尾快照走这条路径）
    let (tail, _, _, _) = b.lines_view("tail", 10);
    assert!(
        !tail.contains('\u{1b}'),
        "tail 方向同样不得带 ANSI: {tail:?}"
    );

    // 统计读数不受剥除影响：`total_bytes` 记的是进程真实产出
    assert_eq!(
        b.total_bytes as usize,
        "\x1b[32;1mName\x1b[0m  \x1b[32;1mLength\x1b[0m\nfoo  1\n".len(),
        "剥除只发生在读取侧，不得改写写入侧的字节统计"
    );
}

/// 未裁剪时 head_lost=false，即便 max 小于总行数（常规截断 ≠ 内容丢失）。
#[test]
fn lines_view_常规截断不算丢失() {
    let mut b = OutBuf::default();
    for i in 0..500 {
        b.append(&format!("line{i}\n"));
    }
    let (_, trunc, lost, _) = b.lines_view("head", 10);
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
    // background_wait 对非活跃任务的快速返回路径不应 panic
    let r = background_wait(
        &tm,
        &serde_json::json!({"task_id": task.id, "timeout_secs": 1}),
        &ToolContext::default(),
    )
    .await;
    assert!(r.output.is_some(), "中毒后仍应正常返回任务信息");
}

/// 7x24 有界性：**运行中的**后台任务撞上限必须拒绝（`retain_recent` 只管终态）。
///
/// 反例（修前）：`retain_recent` 的两条规则都显式跳过 `is_active()`（运行中的绝不驱逐，
/// 因为杀掉在跑的命令是破坏性动作），于是注册表可以任意大——单任务驻留最高约 2 MB
/// （stdout + stderr 各 `OUT_TEXT_CAP`），500 个长命令接近 1 GB，而 `/api/health` 的
/// `tasks.total` 只是如实报 500，没有任何判据会说这是坏状态。
///
/// 判据四段：上限内全部成功；撞上限时**拒绝且文案可执行**；活跃计数如实；一个跑完
/// 就立刻让出名额（收紧过头会让「跑完一批再起新的」被永久拦住）。
///
/// 反向对照：删掉 `try_create` 里的上限判据 → 第二段红（第 33 个也建出来了）。
#[test]
fn 运行中的后台任务撞上限必须拒绝() {
    let tm = TaskManager::new();
    let mut tasks = Vec::new();
    for i in 0..TaskManager::MAX_ACTIVE_TASKS {
        let t = tm
            .try_create(&format!("cmd{i}"), 60, None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 个不该被拒: {e}"));
        tasks.push(t);
    }
    assert_eq!(tm.active_count(), TaskManager::MAX_ACTIVE_TASKS);

    let err = match tm.try_create("one too many", 60, None, None) {
        Ok(_) => panic!("撞上限必须拒绝，而不是继续堆内存"),
        Err(e) => e,
    };
    let text = err.to_string();
    assert!(
        text.contains("上限") && text.contains("background_kill"),
        "拒绝文案必须可执行（先说清楚为什么、再说怎么办）: {text}"
    );
    assert_eq!(
        tm.active_count(),
        TaskManager::MAX_ACTIVE_TASKS,
        "被拒绝的那次不得留下记录"
    );

    // 反向：终态任务不占活跃名额
    {
        let mut inner = lock_ok(&tasks[0].inner);
        inner.status = "completed".into();
        inner.ended_at = Some(now_ms());
    }
    assert!(
        tm.try_create("after one finished", 60, None, None).is_ok(),
        "一个任务跑完后必须立刻能用这个名额，否则「跑完一批再起新的」会被永久拦住"
    );
}

/// 并发创建也必须守住上限。
///
/// 判据是「数在跑几个」与「插进去」在**同一个临界区**：分两处时，多个线程会各自读到
/// `MAX - 1`，然后都插进去——这是**内存**上限（单任务驻留最高约 2 MB），
/// 越过多少就多占多少，而 `/api/health` 只会如实报出那个越界的数。
///
/// 反向对照：把 `try_create` 拆回「`self.active_count()` 判 + `self.new_record()` 插」
/// → 本条红（实测 8 线程抢 4 个名额时全部成功）。
#[test]
fn 并发创建不得越过运行中上限() {
    let tm = std::sync::Arc::new(TaskManager::new());
    const FREE: usize = 4;
    for i in 0..(TaskManager::MAX_ACTIVE_TASKS - FREE) {
        tm.try_create(&format!("fill{i}"), 60, None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 个不该被拒: {e}"));
    }

    const THREADS: usize = 8;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let tm = tm.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                tm.try_create(&format!("race{t}"), 60, None, None).is_ok()
            })
        })
        .collect();
    let created = handles
        .into_iter()
        .map(|h| h.join().expect("并发线程不得 panic"))
        .filter(|ok| *ok)
        .count();

    assert_eq!(
        created, FREE,
        "{THREADS} 个并发抢 {FREE} 个名额，只能成功 {FREE} 个"
    );
    assert_eq!(tm.active_count(), TaskManager::MAX_ACTIVE_TASKS);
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
// background_output / background_kill：此前无任何直接测试（工具已注册但行为未验证）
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
/// 供 `background_wait` 计时类测试摆状态。不起真实进程：测试靠另一个任务把状态置为完成来观测。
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
            delivery: None,
            waiters: 0,
            tree: None,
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

/// background_output 的 head / tail 切片语义：两个方向都必须只返回所请求的行数，
/// 且 head 取自开头、tail 取自结尾（方向搞反会让模型读到错误进度）。
#[tokio::test]
async fn background_output_head与tail取对端点() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "L1\nL2\nL3\nL4\nL5\n", "", "completed");

    let head = background_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "head", "max_lines": 2}),
    )
    .await;
    let h = head.output.unwrap();
    assert!(h.contains("L1") && h.contains("L2"), "head 应含前两行: {h}");
    assert!(!h.contains("L5"), "head 不应含末行: {h}");

    let tail = background_output(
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
    let dflt = background_output(&tm, &serde_json::json!({"task_id": t.id})).await;
    let d = dflt.output.unwrap();
    assert!(d.contains("tail"), "默认应为 tail 模式: {d}");
}

/// **`read_mode` 非法值必须报错，不得静默按 tail 处理**（2026-11-17）。
///
/// 反例：`mode` 只判 `== "head"`，其余一律走 tail 分支。于是 `read_mode: "middle"` /
/// `"first"` / `"begin"` 这类拼错会拿到**另一端**的输出，而回执里没有任何线索——
/// 模型据此断言「开头没有报错」，而开头根本没给过它。与「读不到 ≠ 没有」同一族，
/// 只是伪装成了一次成功调用。
///
/// 判据三档：非法值报错且点名可选值；`head`/`tail` 照常；缺省仍是 `tail`（既有契约）。
/// 反向对照：把 match 改回 `unwrap_or("tail")` → 第一条红。
#[tokio::test]
async fn background_output的read_mode非法值要报错而不是默默给另一端() {
    let tm = TaskManager::new();
    let t = seeded_task(
        &tm,
        "L1
L2
L3
",
        "",
        "completed",
    );

    for bad in ["middle", "first", "begin", "HEAD", ""] {
        let r =
            background_output(&tm, &serde_json::json!({"task_id": t.id, "read_mode": bad})).await;
        assert!(
            !r.ok,
            "read_mode={bad:?} 必须报错，不能静默按 tail 给出另一端的内容"
        );
        let e = r.error.unwrap_or_default();
        assert!(
            e.contains("head") && e.contains("tail"),
            "报错必须点名两个合法取值（否则模型只会再猜一次）: {e}"
        );
    }

    // 两个合法值照常工作（别把正常路径也拒了）
    for good in ["head", "tail"] {
        let r = background_output(
            &tm,
            &serde_json::json!({"task_id": t.id, "read_mode": good}),
        )
        .await;
        assert!(r.ok, "read_mode={good:?} 必须可用");
    }
    // 缺省仍为 tail
    let d = background_output(&tm, &serde_json::json!({"task_id": t.id}))
        .await
        .output
        .unwrap();
    assert!(d.contains("tail"), "缺省应为 tail: {d}");
}

/// background_output 必须同时给出 stdout 与 stderr，且分段标注来源；
/// 两者皆空时给出明确的「暂无输出」而不是空白让模型猜。
#[tokio::test]
async fn background_output_分离stdout与stderr() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "正常输出", "错误输出", "failed");

    let r = background_output(&tm, &serde_json::json!({"task_id": t.id})).await;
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
    let r2 = background_output(&tm, &serde_json::json!({"task_id": empty.id})).await;
    let s2 = r2.output.unwrap();
    assert!(s2.contains("暂无输出"), "空输出应明确说明: {s2}");
}

/// **截断提示里的字节数必须属于「被截断的那一侧」，不能是两侧里较大的那个。**
///
/// 反向对照：把 `inner.stdout.total_bytes.max(inner.stderr.total_bytes)` 改回原样
/// （取 max），本用例红。
///
/// 为什么：`lines_view` 的 `truncated` 是**逐侧**的。真实后台任务常见「stdout 很大、
/// stderr 只有几行警告」：取 max 会报出 stdout 的字节数——一个与被截断内容无关的数字。
/// 模型据此判断「还剩多少要看」，而那个数说的是另一条流。报错数字比不报更糟：
/// 不报它至少知道自己不知道。
///
/// 构造上必须让**只有一侧**被截断（`max_lines` 大于 stderr 的行数、小于 stdout 的行数），
/// 否则「取 max」与「取被截断侧」在结果上分不开（两侧都被截断时取谁都看似合理）。
#[tokio::test]
async fn 截断提示报的是被截断那一侧的字节数() {
    let tm = TaskManager::new();
    // stdout 100 行（≈1.1KB）；stderr 只有 2 行（≈20 字节）。
    let big_out: String = (0..100).map(|i| format!("out-line-{i:03}\n")).collect();
    let t = seeded_task(&tm, &big_out, "warn-a\nwarn-b\n", "completed");
    let (out_bytes, err_bytes) = {
        let inner = lock_ok(&t.inner);
        (inner.stdout.total_bytes, inner.stderr.total_bytes)
    };
    assert!(
        out_bytes > err_bytes * 10,
        "前提：stdout 必须远大于 stderr（{out_bytes} vs {err_bytes}）"
    );
    // 注：`total_bytes` 是**全部**输出的累计字节，而提示里的字节数是本次窗口内
    // 实际给出的量（口径不同，不能直接拼）。本用例守的是「报的是**哪一侧**」——
    // stdout 必须出现截断提示，而**完整的 stderr** 不能有。

    // max_lines: 50 → stdout(100 行) 被截断；stderr(2 行) **没有**被截断。
    // 注意 `max_lines` 的上限是 2000，50 与 60 都合法；这里 50 已能让 stdout 超过它。
    let r = background_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "tail", "max_lines": 50}),
    )
    .await;
    let s = r.output.unwrap();
    // 提示形状已换成 [`crate::tools::limit::Fit::note`]（说清谁先到、下次传什么），
    // 但**本条用例要守的东西没变**：报的必须是**被截断那一侧**的字节数。
    let hint = s
        .split("[stdout ")
        .nth(1)
        .unwrap_or_else(|| panic!("stdout 被截断，必须给出提示: {s}"));
    assert!(
        hint.contains("全文"),
        "提示必须报出这一侧的总量（模型靠它判断还剩多少要看）: {hint}"
    );
    assert!(
        !s.contains("[stderr "),
        "stderr 只有 2 行、未被截断，不得为它报截断: {s}"
    );

    // 反向场景：**只有 stderr 被截断**，而 stdout 字节数更大（一行超长文本）。
    // 这样「取 max」会报 stdout 的字节数，而真正被截断的是 stderr——两种实现分得开。
    let big_err: String = (0..100).map(|i| format!("e{i:02}\n")).collect(); // 100 行、约 500 字节
    let long_one_line = format!("{}\n", "x".repeat(5_000)); // 1 行、5001 字节
    let t2 = seeded_task(&tm, &long_one_line, &big_err, "failed");
    let (out2, err2) = {
        let inner = lock_ok(&t2.inner);
        (inner.stdout.total_bytes, inner.stderr.total_bytes)
    };
    assert!(
        out2 > err2,
        "前提：stdout 字节数必须更大（{out2} vs {err2}），否则「取 max」恰好等于正确答案"
    );
    let r2 = background_output(
        &tm,
        &serde_json::json!({"task_id": t2.id, "read_mode": "tail", "max_lines": 50}),
    )
    .await;
    let s2 = r2.output.unwrap();
    let hint2 = s2
        .split("[stderr ")
        .nth(1)
        .unwrap_or_else(|| panic!("stderr 被截断（100 行 > 50），必须给出提示: {s2}"));
    assert!(hint2.contains("全文"), "stderr 侧提示要报总量: {hint2}");
    // 反向对照的重点在于**报的口径**：旧实现是取两侧 `total_bytes` 的较大值
    // （5001），而它说的是 stdout——一条**根本没被截断**的流。
    // 断言这个数字不得出现在 stderr 的提示里。
    assert!(
        !hint2.contains(&out2.to_string()),
        "stderr 的提示里不得出现 stdout 的 {out2} 字节（那是另一条流的总量）"
    );
}

/// background_output 的 max_lines 必须被 clamp 到 [1, 2000]：
/// 传 0 或天文数字不得导致返回空 / 试图构造超大切片。
#[tokio::test]
async fn background_output_max_lines被钳制() {
    let tm = TaskManager::new();
    let body: String = (0..50).map(|i| format!("row{i}\n")).collect();
    let t = seeded_task(&tm, &body, "", "completed");

    // max_lines=0 → 钳到 1 行，而不是返回 0 行
    let r = background_output(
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
    let r2 = background_output(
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

/// **字节预算必须真的生效**（旧实现只有 `max_lines`，单行长度无上界）。
///
/// 反向对照：把 [`TASK_VIEW_MAX_BYTES`] 改成 `usize::MAX`（等于退回「只看行数」），
/// 本用例即红——结果会带着整段 400KB 长的单行回来。
#[tokio::test]
async fn background_output_字节预算生效且说明原因() {
    let tm = TaskManager::new();
    // 20 行，每行 20KB ≈ 400KB，远大于单侧 64KB 预算。
    let body: String = (0..20)
        .map(|i| format!("L{i:02}-{}\n", "z".repeat(20_000)))
        .collect();
    let t = seeded_task(&tm, &body, "", "completed");
    let r = background_output(
        &tm,
        &serde_json::json!({"task_id": t.id, "read_mode": "tail", "max_lines": 2000}),
    )
    .await;
    let s = r.output.unwrap();
    // 不能写 `TASK_VIEW_MAX_BYTES + 4096`：反向对照时预算被改成 `usize::MAX`，
    // 加法溢出会把用例“红在一个与主题无关的地方”（已实测踩到）。
    let cap = super::view::TASK_VIEW_MAX_BYTES.saturating_add(4096);
    assert!(
        s.len() < cap,
        "单侧输出必须被字节预算裁住（实际 {} 字节，预算 {}）",
        s.len(),
        super::view::TASK_VIEW_MAX_BYTES
    );
    assert!(
        s.contains("L19-"),
        "tail 模式必须保住最后一行（报错通常在最后）: …{}",
        &s[s.len().saturating_sub(120)..]
    );
    assert!(!s.contains("L00-"), "头部应被切掉，否则说明预算没生效");
    assert!(
        s.contains("字节上限"),
        "字节预算先到时必须说清是谁先到的（而不是建议调大行数）: …{}",
        &s[s.len().saturating_sub(200)..]
    );
}

/// background_output 的错误分支：缺 task_id 与 ID 不存在都必须给出可操作提示
/// （后者要提醒「任务仅存于内存、重启即丢失」这一真实限制）。
#[tokio::test]
async fn background_output_错误分支可操作() {
    let tm = TaskManager::new();
    let missing = background_output(&tm, &serde_json::json!({})).await;
    assert!(!missing.ok);
    assert!(missing.error.unwrap().contains("缺少 task_id"));

    let unknown = background_output(&tm, &serde_json::json!({"task_id": "t-nope"})).await;
    assert!(!unknown.ok);
    let e = unknown.error.unwrap();
    assert!(e.contains("不存在"), "应说明任务不存在: {e}");
    assert!(e.contains("重启"), "应提醒任务不跨重启保留: {e}");
    assert!(e.contains("（无）"), "空注册表应如实列出: {e}");
}

/// background_output 在缓冲区被裁剪（超 OUT_TEXT_CAP）后请求 head，
/// 必须显式说明「开头已不可恢复」——否则模型会把中段当成文件开头。
#[tokio::test]
async fn background_output_头部丢失有明确提示() {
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
    let r = background_output(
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

/// background_kill 对非活跃任务是幂等空操作：不重复杀、不改状态，明确回报当前状态。
#[tokio::test]
async fn background_kill_非活跃任务幂等() {
    let tm = TaskManager::new();
    let t = seeded_task(&tm, "done", "", "completed");
    let r = background_kill(&tm, &serde_json::json!({"task_id": t.id})).await;
    assert!(r.ok);
    let s = r.output.unwrap();
    assert!(s.contains("无需终止"), "应说明无需终止: {s}");
    assert!(s.contains("completed"), "应回报当前状态: {s}");
    // 状态未被改写
    assert_eq!(lock_ok(&t.inner).status, "completed");
}

/// background_kill 对运行中任务：状态置为 killed、落 ended_at、并放行看门狗（done 置 true），
/// 否则看门狗会空睡满整个 timeout 才醒。
#[tokio::test]
async fn background_kill_标记killed并放行看门狗() {
    let tm = TaskManager::new();
    let t = tm.create("sleep", 3600, None, None);
    {
        let mut inner = lock_ok(&t.inner);
        inner.started_at = Some(now_ms());
        // pid 留 None：测试不真起进程，避免误杀；kill_tree 分支由其他集成测试覆盖
    }
    let done_rx = t.done.subscribe();
    assert!(!*done_rx.borrow(), "前置条件：尚未结束");

    let r = background_kill(&tm, &serde_json::json!({"task_id": t.id})).await;
    assert!(r.ok);
    assert!(r.output.unwrap().contains("已终止"));

    let inner = lock_ok(&t.inner);
    assert_eq!(inner.status, "killed", "状态应置为 killed");
    assert!(inner.ended_at.is_some(), "应落结束时间");
    assert!(!inner.is_active(), "不应再处于运行中");
    drop(inner);
    assert!(*done_rx.borrow(), "done 应置 true 以唤醒看门狗");
}

/// background_kill 的错误分支与其他工具一致（缺参数 / ID 无效）。
#[tokio::test]
async fn background_kill_错误分支() {
    let tm = TaskManager::new();
    let missing = background_kill(&tm, &serde_json::json!({})).await;
    assert!(!missing.ok);
    assert!(missing.error.unwrap().contains("缺少 task_id"));

    let unknown = background_kill(&tm, &serde_json::json!({"task_id": "t-nope"})).await;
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
/// 表现为「后台任务跑完了但 background_output 什么都读不到」。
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
        delivery: None,
        waiters: 0,
        tree: None,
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

/// 回归护栏：`background_wait` 的剩余等待量必须以**进程实际启动时刻**为基准，
/// 与看门狗的计时时钟一致；用 `created_at` 起算会低估剩余时间。
///
/// 旧实现的危害：`create()` 与进程真正 launch 之间有真实工作（spawn 进程、
/// 接管两条管道、起 stdin 任务）。若这段耗时接近 timeout，`elapsed` 偏大 →
/// `remaining` 被 `.max(1)` 抬成 1 秒 → `background_wait` 在任务远未超时前就返回
/// 「等待超时，任务仍在运行」。模型据此误判任务卡死，或空转重试浪费轮次。
///
/// 判据是**行为**：调用方可显式要求等待 30 秒，任务只需 2 秒就结束。
/// 修复后 `remaining` 按启动时刻算（≈30s）→ `clamp_timeout` 放行 30 秒请求 →
/// `background_wait` 一直等到任务结束并返回 `completed` 结果。
/// 旧实现 `remaining` 被压低到 ≤5 秒（`created_at` 已过 25 秒）→
/// `clamp_timeout(30, 5, hard)` 把等待钳到 5 秒之内，而不是按请求等待。
#[tokio::test]
async fn background_wait_以启动时刻而非创建时刻计剩余等待() {
    let tm = TaskManager::new();
    // 创建于 25 秒前、但进程刚刚启动的运行中任务（timeout=30s）
    let t = seeded_running_task(&tm, "long-job", 30, 25_000);

    // 关键断言：`background_wait` 内部据以计算 remaining 的基准必须是 started_at。
    // 直接调用真实函数并要求等待 30 秒；用 3 秒后把任务置为完成来观测「是否被钳短」。
    finish_after(tm.clone(), t.id.clone(), Duration::from_secs(3));

    let started = std::time::Instant::now();
    // 刻意**不传** timeout_secs：此时默认值 = `remaining`（由时钟决定），
    // 正是暴露旧实现缺陷的路径（传了 timeout_secs 会绕过 remaining 的作用）。
    let resp = background_wait(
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
async fn background_wait_创建超期但刚启动时仍能等待到完成() {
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
    let resp = background_wait(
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

/// 回归护栏（实测缺陷，2026-10-28）：任务结束后 `background_wait` 必须**立即**返回，
/// 不得空睡满当前退避档。
///
/// 旧实现只等 `sleep(interval)`：任务什么时候结束它不知道，只能等下一档退避睡完再去探
/// `is_active`。退避指数翻倍封顶 60s，于是在 60~120s 这个最常见的时长区间里，探测延迟
/// 可以长达 40s。生产库两条真实读数为证：任务实际 56.5s → `duration_ms: 75033`；
/// 任务实际 52.2s → `duration_ms: 75030`。两者都精确落在 `5+10+20+40=75s`。
///
/// 判据用**退避档位**而非固定秒数：`poll_interval_secs` 取 30，任务 300ms 就结束。
/// 修复后靠 `done` 通道立即醒（等待 ≪ 1 个轮询周期）；旧实现要睡完 30s。
/// 这样断言与时序阀值脱钩，测试不会因机器快慢而假红。
#[tokio::test]
async fn background_wait_任务结束立即醒而不空睡满退避档() {
    let tm = TaskManager::new();
    let t = seeded_running_task(&tm, "quick-job", 120, 0);
    // 300ms 后置终态（走真实通知路径：置位 + `done.send_replace`）
    finish_after(tm.clone(), t.id.clone(), Duration::from_millis(300));

    let started = std::time::Instant::now();
    let resp = background_wait(
        &tm,
        // 轮询间隔 30s：旧实现再怎么快也得睡完这一档才能发现任务已结束。
        // 同时不传 `timeout_secs`（让它取 remaining=120s，不会提前时限返回）。
        &serde_json::json!({"task_id": t.id, "poll_interval_secs": 30}),
        &ToolContext::default(),
    )
    .await;
    let waited = started.elapsed();
    let text = resp.output.unwrap_or_default();

    assert!(text.contains("completed"), "应返回完成态: {text}");
    assert!(
        !text.contains("等待超时"),
        "任务已完成，不得报等待超时: {text}"
    );
    assert!(
        waited < Duration::from_secs(5),
        "任务结束后应立即返回（旧实现会空睡满 30s 的轮询档），实际 {waited:?}"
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

    let all = tm.list_snapshots(None, 100, None);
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
    assert_eq!(tm.list_snapshots(None, 1, None).len(), 1);

    // 状态过滤：全部置为 completed 后，按 running 过滤应为空
    for t in [&t1, &t2] {
        let mut inner = lock_ok(&t.inner);
        inner.status = "completed".into();
        inner.ended_at = Some(now_ms());
    }
    assert!(tm.list_snapshots(Some("running"), 100, None).is_empty());
    assert_eq!(tm.list_snapshots(Some("completed"), 100, None).len(), 2);
}

/// 按会话过滤：只返回该会话名下的任务，stats 同口径；不传会话时仍为全局。
///
/// 反向对照：去掉 `list_snapshots` 里的 `session_id` 过滤 → 第一条 len 断言红
/// （右栏就会再次显示整台服务器的后台任务）。
#[test]
fn list_snapshots_按会话过滤且stats同口径() {
    let tm = TaskManager::new();
    tm.create("cmd-a1", 60, Some("s-a".into()), Some("r-a".into()));
    tm.create("cmd-a2", 60, Some("s-a".into()), Some("r-a".into()));
    tm.create("cmd-b", 60, Some("s-b".into()), Some("r-b".into()));
    tm.create("cmd-none", 60, None, None);

    let all = tm.list_snapshots(None, 100, None);
    assert_eq!(all.len(), 4, "不传会话时是全局清单");
    let a = tm.list_snapshots(None, 100, Some("s-a"));
    assert_eq!(a.len(), 2, "只应返回 s-a 的两个任务: {a:?}");
    assert!(a.iter().all(|t| t["session_id"] == "s-a"));
    let b = tm.list_snapshots(None, 100, Some("s-b"));
    assert_eq!(b.len(), 1, "只应返回 s-b 的一个任务: {b:?}");
    assert!(tm.list_snapshots(None, 100, Some("ghost")).is_empty());

    assert_eq!(tm.stats_for(None), (4, 4), "全局 stats 不变");
    assert_eq!(tm.stats_for(Some("s-a")), (2, 2), "stats 按会话过滤");
    assert_eq!(tm.stats_for(Some("s-b")), (1, 1));
    assert_eq!(tm.stats_for(Some("ghost")), (0, 0));
}

/// **`background_wait` / 终态回执里的尾巴被截断时，必须说出来。**
///
/// 反向对照：把 `fmt_task` 里 `lines_view` 的截断标志改回 `_`（丢弃），本用例红。
///
/// 为什么：`fmt_task` 是 `background_wait` 与「已终态直接返回」两条出口的正文，
/// 固定只取尾 20 行。一个跑了几百行的构建/测试任务，模型看到的是最后 20 行——
/// 而**没有**任何标记说明前面还有内容。它会据此判断「任务成功、没有报错」，
/// 而真正的问题（例如第 3 行的 `error:`）根本不在视野里。`background_output` 会给
/// 「已截断」提示、`finish()` 的注入也带 `output_truncated`，这里却不带——
/// 同一个事实在三处有两个口径。
///
/// 判据：尾巴被截断时正文必须出现可执行的提示（告诉模型去看完整输出）。
#[tokio::test]
async fn 终态回执的尾巴被截断时必须说明() {
    let tm = TaskManager::new();
    // 300 行输出 ≫ 20 行尾巴；错误在第 1 行，模型看不到它。
    let mut lines = String::from("error: this must be at the top\n");
    for i in 0..300 {
        lines.push_str(&format!("ok-line-{i:03}\n"));
    }
    let t = seeded_task(&tm, &lines, "", "completed");

    // 已终态 → 直接返回 `fmt_task` 正文（这是 background_wait 的第一条出口）。
    let r = background_wait(
        &tm,
        &serde_json::json!({"task_id": t.id}),
        &crate::tools::ToolContext::new(".", false),
    )
    .await;
    let text = r.output.unwrap_or_default();
    assert!(
        text.contains("ok-line-299") || text.contains("ok-line-280"),
        "尾巴应是最新内容: {text}"
    );
    assert!(
        !text.contains("this must be at the top"),
        "前提：错误行确实不在 20 行尾巴里（否则本用例没测到截断）: {text}"
    );
    assert!(
        text.contains("截断") || text.contains("完整"),
        "尾巴被截断时必须提示去看完整输出，否则模型会把 20 行当成全部、\
         看不到顶部的 error 行: {text}"
    );
}

///
/// 反向对照：删掉快照里的 `stderr_tail`（或把它写死成空串），本用例红。
///
/// 为什么：`list_snapshots` 是任务面板（`Runtime.tsx`）的唯一数据源，它只给出
/// `stdout_tail`。而真实失败模式里最常见的一种恰恰是「stdout 为空、错误全在 stderr」
/// ——`cargo build 2>&1 >/dev/null`、`git` 的报错、PowerShell 的 Write-Error 都是这样。
/// 面板于是给出一行「失败」加零内容，用户只能自己猜；而同一个任务的 `background_output`
/// 明明能同时给两条流。快照是**只看不改**的运维视图，缺这一半等于让它读不出故障原因。
#[test]
fn list_snapshots_带出stderr的尾巴() {
    let tm = TaskManager::new();
    let err_text = "error: cannot find crate `foo`\n";
    let t = seeded_task(&tm, "", err_text, "failed");

    let items = tm.list_snapshots(None, 10, None);
    let row = items
        .iter()
        .find(|v| v["id"] == serde_json::json!(t.id))
        .expect("任务应在快照里");
    let tail = row["stderr_tail"]
        .as_str()
        .unwrap_or_else(|| panic!("快照必须带 stderr_tail（否则面板看不到失败原因）: {row}"));
    assert!(
        tail.contains("cannot find crate"),
        "stderr 内容必须出现在快照里: {row}"
    );
    assert_eq!(
        row["stderr_bytes"].as_u64(),
        Some(err_text.len() as u64),
        "stderr 字节数应等于写入的字节数（用输入长度自证，不抄常数）"
    );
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
    let items = tm.list_snapshots(None, 10, None);
    let item = items.first().expect("应有快照");
    assert_eq!(item["session_id"], "s-9");
    assert_eq!(item["run_id"], "run-9");
}

/// 无归属时快照字段为 null（不是空串：空串会被误当成「有归属但为空」）。
#[test]
fn 快照无归属时为null() {
    let tm = TaskManager::new();
    tm.create("cmd", 60, None, None);
    let items = tm.list_snapshots(None, 10, None);
    assert!(items[0]["session_id"].is_null());
    assert!(items[0]["run_id"].is_null());
}

// ---------------------------------------------------------------------------
// 终态交付归属（`Delivery`）：同一份结果只允许交付一次
// ---------------------------------------------------------------------------

/// **核心回归（生产实测缺陷）**：`background_wait` 在等时，终态**不得**再注入会话。
///
/// 现场（本机 `data.db`，会话 `e6a31b78…`，2026-10-28T22:25:11）：
/// `263570` = `background_wait` 的 tool 结果（整段任务输出），
/// `263571` = `kind=background_task` 的 user 消息（同一段输出），相隔 0.2ms。
/// 模型随后在同一件事上又跑了一轮（日志：「收尾边界发现未注入的补入输入，已注入并继续本轮任务」）。
///
/// 反向对照：把 `finish()` 里的 `inner.waiters > 0` 分支删掉 → 本用例立刻变红（计数变 1）。
#[test]
fn 有background_wait在等时终态不注入会话() {
    let tm = TaskManager::new();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    tm.set_finish_hook(Arc::new(move |_f| {
        h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let t = running_task(&tm, Some("s-1"));
    // 模拟一个在飞的 `background_wait`（它就是这条登记的唯一生产者）
    let _waiter = WaiterGuard::new(&t);
    tm.finish(&t, "completed", Some(0));
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "有工具在等时结果由工具结果交付；再注入一份就是同一件事说两遍"
    );
}

/// 没人等 → 必须注入（否则结果没人送进会话，用户永远看不到）。
///
/// 与上一条互为反向：两条一起才能固定「有等则工具交付、无等则注入」这个分档。
#[test]
fn 无人等待时终态必须注入() {
    let tm = TaskManager::new();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    tm.set_finish_hook(Arc::new(move |_f| {
        h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let t = running_task(&tm, Some("s-1"));
    tm.finish(&t, "completed", Some(0));
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "没人在等就必须注入，否则结果无处可去"
    );
}

/// 已由工具拉走的终态，事后不得再补注入。
///
/// 形态：`kill()` / 看门狗先置终态，随后 `background_wait` 拿到它并认领成 `Tool`——
/// 之后任何路径都不得再往会话里补一份。
#[test]
fn 已由工具认领的终态不再注入() {
    let tm = TaskManager::new();
    let t = running_task(&tm, Some("s-1"));
    // 工具先拉走（把终态写进去并认领）
    {
        let mut inner = lock_ok(&t.inner);
        inner.status = "completed".into();
        inner.exit_code = Some(0);
        inner.ended_at = Some(now_ms());
    }
    assert!(
        claim_delivery(&t, Delivery::Tool),
        "首个认领必须成功（否则下面的断言就测不到东西）"
    );
    // 认领是幂等的：再来一次拿不到
    assert!(
        !claim_delivery(&t, Delivery::Inject),
        "已归属的终态不得被后来者抢走（抢占会让上一条交付变成「没发生过」）"
    );
    assert_eq!(
        lock_ok(&t.inner).delivery,
        Some(Delivery::Tool),
        "先认领者赢，归属不得被覆盖"
    );
}

/// `WaiterGuard` 必须**在所有出口**都注销（含 panic 展开）。
///
/// 反向对照：把 `Drop for WaiterGuard` 里的递减删掉 → 本用例红，且**连带**
/// 「无人等待时终态必须注入」也会红——这正是这个字段一旦泄漏就会造成的后果：
/// 该任务的 `waiters` 永远不为 0，注入永远不发生，而它是静默的。
#[test]
fn 等待登记在所有出口都注销() {
    let tm = TaskManager::new();
    let t = running_task(&tm, Some("s-1"));
    {
        let _g = WaiterGuard::new(&t);
        assert_eq!(lock_ok(&t.inner).waiters, 1, "登记后应为 1");
    }
    assert_eq!(lock_ok(&t.inner).waiters, 0, "离开作用域必须归零");

    // panic 展开路径：`catch_unwind` 之后也必须归零
    let t2 = running_task(&tm, Some("s-1"));
    let t2c = t2.clone();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = WaiterGuard::new(&t2c);
        panic!("模拟工具执行中的 panic");
    }));
    assert_eq!(
        lock_ok(&t2.inner).waiters,
        0,
        "panic 展开也必须注销，否则这个任务永远不再注入（静默）"
    );
}

/// 启动回执不得把模型引向「一启动就 `background_wait` 干等」。
///
/// 守的失败模式（操作者观测到的真实行为）：每次 `background_run` 之后模型立刻
/// `background_wait` 原地干等。引导就在旧回执里——「用 background_wait(task_id=…) 自动等待完成」
/// 是模型每次启动都能看到的一句指令，比工具描述更靠前。
///
/// 反向对照：把回执改回「用 background_wait(…) 自动等待完成」→ 本用例第一条断言即红。
#[test]
fn 启动回执不得引导立刻background_wait() {
    let n = super::tools::started_notice("t-1", "ping -n 60 127.0.0.1", 600);
    assert!(
        !n.contains("自动等待完成") && !n.contains("等它（"),
        "回执不得把 background_wait 写成默认下一步: {n}"
    );
    assert!(
        n.contains("不要立刻 background_wait"),
        "回执必须把口径说白：启动后接着做别的，不要立刻 background_wait: {n}"
    );
    assert!(
        n.contains("依赖"),
        "回执必须给出唯一的等待条件：后续步骤确实依赖它的输出: {n}"
    );
    assert!(
        n.contains("自动") && n.contains("送进会话"),
        "回执必须说明「没人在等时任务结束会自动回注」，否则模型没有不等的理由: {n}"
    );
}

/// 等待超时的回执必须带**进展读数**（输出涨了多少），否则模型只能盲等或盲杀。
///
/// 现场：生产日志里一次 `background_wait` 前后隔了 2 分 21 秒，而期间任务的输出一直在涨；
/// 旧文案只说「任务仍在运行」，模型无法区分「在干活」与「挂死」。
#[tokio::test]
async fn 等待超时的回执带输出增长读数() {
    let tm = TaskManager::new();
    let t = seeded_running_task(&tm, "slow-job", 3600, 0);
    // 只等 1 秒（显式传，绕开默认值）；期间不产出任何新输出
    let resp = background_wait(
        &tm,
        &serde_json::json!({"task_id": t.id, "timeout_secs": 1, "poll_interval_secs": 1}),
        &ToolContext::default(),
    )
    .await;
    let text = resp.output.unwrap_or_default();
    assert!(text.contains("等待超时"), "应如实报超时: {text}");
    assert!(
        text.contains("没有增长"),
        "零增长必须显式说出来（那才是「可能挂死」的判据）: {text}"
    );
    assert!(
        text.contains("字节"),
        "必须给出累计字节数这个可核对读数: {text}"
    );
}

/// 默认等待量必须**有界**，不得退化成「任务的整个剩余超时」。
///
/// 旧实现不传 `timeout_secs` 时默认 = `remaining`（`background_run` 缺省 3600s）——
/// 一次工具就消耗一小时，期间没有轮边界、模型改不了做法、界面只挂一行 running。
///
/// 常量关系用 **`const { assert!(..) }`**（编译期求值）：它比运行时 `assert!` 更早、更强——
/// 把 `DEFAULT_WAIT_SECS` 改大到接近 `ASYNC_DEFAULT_TIMEOUT` 这种改动**编译不过**，
/// 而不是靠某次跑测试才发现（clippy 也会把运行时常量断言判为无用代码）。
#[tokio::test]
async fn 默认等待量有界且比任务超时短() {
    const {
        assert!(DEFAULT_WAIT_SECS < ASYNC_DEFAULT_TIMEOUT);
        assert!(DEFAULT_WAIT_SECS <= 300);
    }

    // 行为面：不传 timeout_secs 时，短任务仍能等到完成
    let tm = TaskManager::new();
    let t = seeded_running_task(&tm, "quick", 3600, 0);
    finish_after(tm.clone(), t.id.clone(), Duration::from_millis(300));
    let resp = background_wait(
        &tm,
        &serde_json::json!({"task_id": t.id, "poll_interval_secs": 30}),
        &ToolContext::default(),
    )
    .await;
    let text = resp.output.unwrap_or_default();
    assert!(text.contains("completed"), "短任务应等到完成: {text}");
    assert!(
        !text.contains("等待超时"),
        "默认 {DEFAULT_WAIT_SECS}s 对 300ms 的任务足够，不得报超时: {text}"
    );
}

/// `timeout_secs=0` = 等到任务终态（长编译 / 大测试一次等到结束，不拿默认 120s 反复轮询）。
///
/// 反向对照：把 `background_wait` 的 `Some(0)` 分支删掉（0 会落进 clamp_timeout 被抬到下限 1s）
/// → 700ms 后结束的任务对 30s 轮询间隔会等满 1s 就报「等待超时」，本用例红。
#[tokio::test]
async fn background_wait_timeout零等到终态() {
    let tm = TaskManager::new();
    let t = seeded_running_task(&tm, "long-build", 3600, 0);
    // 1.2s > 1s：若 0 被当成 1 秒（clamp 下限），30s 轮询间隔下会先报「等待超时」。
    finish_after(tm.clone(), t.id.clone(), Duration::from_millis(1200));
    let resp = background_wait(
        &tm,
        &serde_json::json!({"task_id": t.id, "timeout_secs": 0, "poll_interval_secs": 30}),
        &ToolContext::default(),
    )
    .await;
    let text = resp.output.unwrap_or_default();
    assert!(resp.ok, "等到终态应成功: {text}");
    assert!(
        text.contains("completed"),
        "timeout_secs=0 必须等到任务结束，而不是 1s 就超时: {text}"
    );
    assert!(!text.contains("等待超时"), "不应报超时: {text}");
}

/// **后台任务的截断提示必须报「真实总量」，且建议值必须是模型真能设的**。
///
/// 失败模式（2026-12 复核）：`fit_side` 只拿 `requested + 1` 行去判断「后面还有没有」，
/// 再把那段交给 `tools::limit::fit` 算「全文 N 行」。`fit` 只看得到传给它的文本，
/// 于是回执上写着「全文 201 行 / 还有 1 行未给出：把 max_lines 调到 400」——而真正
/// 被挡在窗口外的是后面几千行（包括那几行 `error:`）。模型据此断定「只剩 1 行没看」。
/// 在 `max_lines` 已经钳到 2000 时，旧实现还在建议「调到 4000」：一句**必然失败**的指令。
///
/// 反向对照：把 `fit_side` 里 `Some((total_lines, buf.text.len()))` 改回 `None`，
/// 本用例前两条断言红（报的是窗口的 201 行）；把 `Some(MAX_OUTPUT_LINES as usize)`
/// 改回 `None`，后两条红（开始建议 4000）。
#[test]
fn 后台任务截断提示报真实总量且建议不超上限() {
    let mut b = OutBuf {
        text: String::new(),
        total_bytes: 0,
        trimmed: false,
    };
    for i in 0..5000 {
        b.append(&format!("line-{i}\n"));
    }

    // ① 总量必须是 5000，不是窗口的 201。
    let f = super::view::fit_side(&b, "tail", 200);
    assert!(f.truncated, "200 行窗口对 5000 行必然截断");
    assert!(
        f.note.contains("全文 5000 行"),
        "必须报真实总行数（旧实现报的是窗口的 201）：{}",
        f.note
    );
    assert!(
        !f.note.contains("全文 201 行"),
        "不得把窗口当成全文：{}",
        f.note
    );
    // ② 余量必须是真实余量：5000 - 200 = 4800（旧实现写「还有 1 行」）。
    assert!(
        f.note.contains("还有 4800 行"),
        "余量必须是真实余量 4800：{}",
        f.note
    );

    // ③ 已在 `max_lines` 上限（2000）时，不得建议调到 4000；必须改说另一条出路。
    let f2 = super::view::fit_side(&b, "tail", MAX_OUTPUT_LINES as usize);
    assert!(f2.truncated, "5000 行对 2000 行上限仍截断");
    assert!(
        !f2.note.contains("调到 4000"),
        "建议值超过调用方 clamp 的上限就是一句必然失败的话：{}",
        f2.note
    );
    assert!(
        f2.note.contains("已到上限") || f2.note.contains("写进文件"),
        "已在上限时必须改说别的出路（写入文件后分段读）：{}",
        f2.note
    );
}

/// `background_wait` 的**每一条**出口都必须经 [`super::settle`]，包括「进入等待前已取消」那条。
///
/// 为什么这是静态判据而不是行为用例：那条窗口只跨一次 `ctx.is_cancelled()` 判断，
/// 要让任务恰好在这几纳秒里终态，单测没有确定性手段（与 `text::tests::生产路径不得有裸文件写`
/// 同一条理由）。而漏掉它的后果是**丢结果**：`finish()` 在锁内看到 `waiters=1` 便跳过注入，
/// 工具这边又只带回一句「等待已中止」——那份终态从此没人交付，也再等不到人来取。
///
/// 反向对照：把那条出口改回 `return ExecuteResponse::ok(cancelled_notice(&task));`
/// → 本用例红（`bad` 非空），已实测。
#[test]
fn 取消分支也必须经settle而不是裸返回取消提示() {
    let src = include_str!("tools.rs");
    let bad: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("ExecuteResponse::ok(cancelled_notice"))
        .collect();
    assert!(
        bad.is_empty(),
        "取消出口必须走 settle（先重查终态：谁最后离开谁负责交付）：{bad:?}"
    );
    // 自检：那条「经 settle 的取消出口」确实存在——否则上一条对着空气成立。
    assert!(
        src.lines()
            .any(|l| l.contains("settle(") && l.contains("cancelled_notice")),
        "没找到经 settle 的取消出口（判据已失联）"
    );
}

/// 清理失败必须如实返回，不得让调用方无条件说「整个进程树已杀」
/// （2026-12 对抗审查第十六轮 P2）。
///
/// 守的失败模式：`kill_tree` 把 `taskkill` / `kill` 的输出整个 `let _ =` 丢掉，
/// 而三处调用方都无条件回报「已终止（整个进程树已杀）」。权限不足或进程已不存在时
/// 用户看到「已终止」、托盘却还列着它——两边不一致，且没有任何线索可归因。
///
/// 用一个几乎不可能存在的 PID：`taskkill /PID 4000000000` 与 `kill -9 -4000000000`
/// 都必然失败，于是这条断言与平台无关。
///
/// 反向对照：把 `kill_tree` 的返回值改回 `()`（或恒 `true`）→ 本用例红。
#[test]
fn 清理失败时kill_tree必须返回false() {
    assert!(
        !exec::kill_tree(4_000_000_000),
        "杀一个不存在的 PID 必须返回 false——这个返回值是「已杀」文案的唯一依据"
    );
}

/// 清理失败时**不得说成「已杀」**：文案必须与日志指向同一个事实。
///
/// 把 task 的 pid 换成一个不存在的值来构造失败（真实的 `echo` 子进程照常跑完，
/// 本用例只断言文案与状态，不断言那个进程）。
///
/// 反向对照：把 `kill` 里的 `Some(_) if killed` 改回 `Some(_)`（无条件说已杀）→ 本用例红。
#[test]
fn 清理失败时kill不得谎报已杀() {
    let tm = TaskManager::new();
    let t = tm.create("echo hi", 60, None, None);
    // 伪造一个杀不掉的 pid：进程树清理必然失败
    lock_ok(&t.inner).pid = Some(4_000_000_000);

    let (found, msg) = tm.kill(&t.id);
    assert!(found, "找到任务时仍应 found=true（状态确实被置了）");
    assert_eq!(lock_ok(&t.inner).status, "killed");
    assert!(
        !msg.contains("整个进程树已杀"),
        "清理失败时不得说成已杀，否则用户以为了干净、实际残留: {msg}"
    );
    assert!(
        msg.contains("未成功"),
        "必须如实说明清理没成功（否则无从归因）: {msg}"
    );
}

/// 正常结束的路径也要清一次进程组（2026-12 对抗审查第十六轮 P2）。
///
/// 守的失败模式：子进程是 `sh -c "…"` / `cmd /c …`，它 fork 出去的孙进程不受
/// `child.wait()` 管辖。两条路径会留下孤儿：
/// ① 正常结束——shell 退出，但它启动的后台命令（`cmd &`、启动器 → 真实进程）还活着；
/// ② shell 被外部杀掉而孙进程存活。
/// 它们不在任何任务表里，注册表 1 小时后驱逐掉 pid 就彻底无从回收（占端口 / 持锁 / 吃 CPU）。
///
/// 静态判据（行为上难做：要构造「孤儿孙进程」依赖各平台的进程组 / `start /b` 语义，
/// 且用例本身得去枚举系统进程，慢且脆。本仓同类判据一律走这个形态，理由写在
/// `agent/tests/reasoning.rs` 同一处）：在「结束回收」那个 spawn 块里，
/// `tm_w.finish(` 之后必须出现 `exec::kill_tree(`。
///
/// 反向对照：把那段 `if let Some(pid) = … { exec::kill_tree(pid); }` 删掉 → 本用例红。
#[test]
fn 正常结束也要清一次进程组() {
    let src = include_str!("mod.rs");
    let start = src
        .find("// 结束回收")
        .expect("找不到「结束回收」注释（改名前先改本判据）");
    let end = src[start..]
        .find("// 看门狗：超时终止整个进程树")
        .map(|i| start + i)
        .expect("找不到看门狗段的开头（判据已失联）");
    let body = &src[start..end];

    let finish = body
        .find("tm_w.finish(")
        .expect("找不到 `tm_w.finish(` —— 结束回收块被改写了");
    let kill = body.find("exec::kill_tree(").unwrap_or_else(|| {
        panic!("正常结束路径必须清一次进程组，否则 shell 留下的孙进程永远无从回收:\n{body}")
    });
    assert!(
        finish < kill,
        "顺序必须是先 finish 再杀（先杀后 finish 会让「任务刚好已结束」的窗口里\n\
         杀掉一个已被回收的 PID——它可能已被系统分配给别的进程）"
    );
}

// ---------------------------------------------------------------------------
// 「运行中插入」立即打断 `background_wait`（任务继续运行、不丢终态）
// ---------------------------------------------------------------------------

/// 造一个带「运行中插入」通道的场景：返回 `(RunManager, RunSink, Db, run_id, session_id, 临时目录)`。
/// 与 `engine/runs/tests.rs` 的 `active_run` 同一套装配：建库 → 建会话 → 建 run → `ensure_active`。
fn insert_run(tag: &str) -> (RunManager, RunSink, Db, String, String, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-tasks-insert-{tag}-{}", std::process::id()));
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

/// 从 `background_run` 的返回文本里提取任务 ID（格式「任务 ID: t<毫秒>-<序号>」）。
fn task_id_of(out: &str) -> String {
    out.lines()
        .find(|l| l.trim_start().starts_with("任务 ID:"))
        .and_then(|l| {
            l.trim_start()
                .trim_start_matches("任务 ID:")
                .split_whitespace()
                .next()
        })
        .expect("返回应含任务 ID")
        .to_string()
}

/// 回归护栏：「运行中插入」必须**立即**结束 `background_wait` 的等待，返回「被打断（不是失败）」回执，
/// 后台任务继续运行（不杀、终态照常交付）。
///
/// 守的失败模式：等待中的工具卡在 `.await` 上时主循环没有机会回到轮边界读 inbox，
/// 用户插入的新消息要等到任务结束（最长 24 小时）才被消费——插入功能在等待期间形同虚设。
///
/// 反向对照：删掉 `select!` 的 `ctx.insert_arrived()` 分支 → 本用例在
/// `timeout(10s, waiter).await.expect("插入后 background_wait 必须及时返回…")` 处红
/// （会一直等到任务结束或 30s 超时）。
#[tokio::test]
async fn background_wait_被运行中插入立即打断且任务仍在运行() {
    let (rm, sink, _db, run_id, _sid, dir) = insert_run("wait-insert");
    let ctx = ToolContext::default().with_insert(sink.insert_watch());

    // 真实后台进程睡 60s：远长于本测试允许的插入响应时间
    let tm = TaskManager::new();
    let sh = crate::tools::shell::detect();
    let r = background_run(
        &tm,
        &sh,
        std::env::temp_dir(),
        &serde_json::json!({
            "command": "Start-Sleep -Seconds 60; Write-Output 'never'",
            "timeout_secs": 120
        }),
        &ctx,
    )
    .await;
    let out = r.output.clone().unwrap_or_default();
    let id = task_id_of(&out);

    // 100ms 后发出「运行中插入」，然后等 background_wait（上限 30s，若不被插入打断会一直等下去）
    let tm2 = tm.clone();
    let id2 = id.clone();
    let ctx2 = ctx.clone();
    let waiter = tokio::spawn(async move {
        background_wait(
            &tm2,
            &serde_json::json!({ "task_id": id2, "timeout_secs": 30 }),
            &ctx2,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    rm.request_input(&run_id, "插入", None, None)
        .unwrap()
        .expect("活跃 entry 应受理");

    let res = tokio::time::timeout(Duration::from_secs(10), waiter)
        .await
        .expect("插入后 background_wait 必须及时返回（不得继续等到任务结束或等待超时）")
        .expect("等待任务不应 panic");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "插入后应在数秒内返回，实际 {elapsed:?}"
    );
    let text = res.output.unwrap_or_default();
    assert!(
        text.contains("等待被插入的新消息打断"),
        "必须明确说明等待被新消息打断: {text}"
    );
    assert!(
        text.contains("不是失败"),
        "必须说明这不是失败（后台任务未被终止）: {text}"
    );
    assert!(
        !text.contains("等待超时"),
        "插入打断不得伪装成等待超时: {text}"
    );

    let t = tm.get(&id).expect("任务应仍在注册表");
    let (active, waiters, status) = {
        let inner = lock_ok(&t.inner);
        (inner.is_active(), inner.waiters, inner.status.clone())
    };
    assert!(
        active,
        "打断的是等待而非任务——后台任务必须仍在 running，实际 {status}"
    );
    assert_eq!(
        waiters, 0,
        "离开等待后 waiter 计数必须归零（否则该任务终态永远不再注入）"
    );

    // 清理：杀进程树，避免测试留下一个睡 60s 的进程
    let _ = background_kill(&tm, &serde_json::json!({ "task_id": id })).await;
    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 进入等待前队列里已有待消费的用户插入：`background_wait` 不得进入等待，必须立即返回打断回执。
///
/// 反向对照：删掉入口的 `if ctx.has_pending_insert()` 检查后，`select!` 的 insert 分支仍会
/// 立即命中（`wait_pending()` 先查 `pending()`）——两条出口同语义，行为断言保持绿；
/// 这条用例守的是「不等满 timeout_secs=30 才返回」。
#[tokio::test]
async fn background_wait_进入前已有待生效插入立即返回打断回执() {
    let (rm, sink, _db, run_id, _sid, dir) = insert_run("pre-insert");
    let ctx = ToolContext::default().with_insert(sink.insert_watch());
    // 先插入：调用进入时队列里已有一条待消费的用户插入
    rm.request_input(&run_id, "先插入的消息", None, None)
        .unwrap()
        .expect("活跃 entry 应受理");

    let tm = TaskManager::new();
    let t = seeded_running_task(&tm, "long-job", 3600, 0);
    let started = std::time::Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        background_wait(
            &tm,
            &serde_json::json!({ "task_id": t.id, "timeout_secs": 30 }),
            &ctx,
        ),
    )
    .await
    .expect("进入前已有待生效插入时不得进入等待（2s 内必须返回）");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "有插入时应立即返回，实际 {elapsed:?}"
    );
    let text = res.output.unwrap_or_default();
    assert!(
        text.contains("等待被插入的新消息打断"),
        "必须明确说明等待被新消息打断: {text}"
    );
    assert!(
        text.contains("不是失败"),
        "必须说明这不是失败（后台任务未被终止）: {text}"
    );
    assert!(
        !text.contains("等待超时"),
        "插入打断不得伪装成等待超时: {text}"
    );
    let (active, waiters) = {
        let inner = lock_ok(&t.inner);
        (inner.is_active(), inner.waiters)
    };
    assert!(active, "后台任务应仍为 running");
    assert_eq!(waiters, 0, "离开等待后 waiter 计数必须归零");

    rm.finish(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `background_wait` 的插入打断出口必须经 [`super::settle`]，不得裸返回打断提示。
///
/// 为什么是静态判据：与 `取消分支也必须经settle而不是裸返回取消提示` 同一理由——
/// 插入与任务终态可能在这段窗口里同时发生：裸返回会让 `finish()` 在锁内看到 `waiters=1`
/// 跳过注入，而工具又没有交付那份终态（丢结果）。窗口只有几纳秒，单测无法确定性造出时序。
///
/// 反向对照：把任一条 `return settle(&task, || interrupted_notice(&task));` 改回
/// `return ExecuteResponse::ok(interrupted_notice(&task));` → 本用例红（`bad` 非空）。
#[test]
fn 插入打断分支也必须经settle而不是裸返回打断提示() {
    let src = include_str!("tools.rs");
    let bad: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("ExecuteResponse::ok(interrupted_notice"))
        .collect();
    assert!(
        bad.is_empty(),
        "插入打断出口必须走 settle（先重查终态：谁最后离开谁负责交付）：{bad:?}"
    );
    // 自检：那条「经 settle 的插入打断出口」确实存在——否则上一条对着空气成立。
    assert!(
        src.lines()
            .any(|l| l.contains("settle(") && l.contains("interrupted_notice")),
        "没找到经 settle 的插入打断出口（判据已失联）"
    );
}
