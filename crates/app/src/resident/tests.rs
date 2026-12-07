//! `resident` 模块的单元测试。
//!
//! 这里守的是两条**没有别的防线能兜住**的性质：
//! 1. 常驻循环单轮 panic 之后必须继续跑（否则维护/热重载从此静默停摆）；
//! 2. 停摆必须能从读数看出来（否则「活着但不可用」在 `/api/health` 上是一片绿）。

use super::*;

/// 造一个注册表 + 句柄（间隔取 1 秒：`drive` 用 `tokio::time::interval`，其首 tick 立即返回，
/// 因此无需真正等待就能跑完一轮）。
fn reg(name: &'static str, interval: u64) -> (Arc<ResidentRegistry>, ResidentHandle) {
    let r = Arc::new(ResidentRegistry::new());
    let h = r.register(name, interval);
    (r, h)
}

#[test]
fn 注册幂等且间隔不被后续注册改写() {
    let r = ResidentRegistry::new();
    let a = r.register("t", 60);
    let b = r.register("t", 5);
    assert_eq!(a.name(), b.name());
    assert_eq!(
        a.interval_secs(),
        60,
        "同名重复注册不得静默改掉间隔（心跳判据的基准）"
    );
    assert_eq!(r.len(), 1, "同名只占一条");
}

#[test]
fn 刚注册的任务不算停摆() {
    let (r, _) = reg("fresh", 60);
    let (list, omitted) = r.snapshot();
    assert_eq!(omitted, 0);
    assert_eq!(list.len(), 1);
    // 注册时就把心跳置为「当下」，否则刚启动的服务会被判成停摆（假红）
    assert!(!list[0].stalled, "刚注册不应停摆: {list:?}");
    assert!(list[0].age_secs < 5, "年龄应接近 0: {list:?}");
    assert_eq!(list[0].panics, 0);
    assert!(list[0].last_panic.is_none());
}

#[test]
fn 心跳过期即判停摆_阈值是间隔的三倍() {
    let (r, h) = reg("stall", 10);
    // 直接改内部时刻，避免用例真的睡 30 秒（判据本身是纯算术）
    r.backdate_for_test("stall", 3 * 10 + 1); // 刚好越过阈值
    let (list, _) = r.snapshot();
    assert!(list[0].stalled, "超过 3 倍间隔必须判停摆: {list:?}");

    // 推进一轮心跳后立刻恢复（自愈可见）
    h.complete(&r);
    let (list, _) = r.snapshot();
    assert!(!list[0].stalled, "成功完成一轮后必须恢复: {list:?}");
}

#[test]
fn panic计数与最近原因进读数且原因被截断() {
    let (r, h) = reg("boom", 60);
    h.record_panic(&r, "短的");
    let (list, _) = r.snapshot();
    assert_eq!(list[0].panics, 1);
    assert_eq!(list[0].last_panic.as_deref(), Some("短的"));

    let long = "长".repeat(MAX_LAST_PANIC_CHARS + 50);
    h.record_panic(&r, &long);
    let (list, _) = r.snapshot();
    assert_eq!(list[0].panics, 2);
    let p = list[0].last_panic.as_deref().unwrap();
    assert!(
        p.chars().count() <= MAX_LAST_PANIC_CHARS + 1,
        "原因必须被截断，实际 {} 字符",
        p.chars().count()
    );
    assert!(p.ends_with('…'), "截断必须留标记: {p}");
    assert!(
        long.chars().count() > MAX_LAST_PANIC_CHARS,
        "用例本身要能失败：构造的字符串必须真的超限"
    );
}

/// 条目数上限：超限截断并如实报出省略数（不得静默少一行）。
#[test]
fn 超上限时截断并报出省略数() {
    let r = ResidentRegistry::new();
    for i in 0..(MAX_RESIDENTS + 3) {
        // 借用泄漏只为构造足量具名条目；进程内总量受本用例限制
        let name: &'static str = Box::leak(format!("t{i:02}").into_boxed_str());
        r.register(name, 60);
    }
    let (list, omitted) = r.snapshot();
    assert_eq!(list.len(), MAX_RESIDENTS);
    assert_eq!(omitted, 3, "省略数必须报出来");
    // 顺序稳定（BTreeMap 按名称序）
    assert_eq!(list[0].name, "t00");
}

/// **核心护栏**：`drive` 驱动的循环在闭包 panic 之后必须继续跑。
///
/// 这是本模块存在的全部理由——此前四个常驻任务都是裸 `tokio::spawn(loop { … })`，
/// 一次 panic 即永久停摆且无人知晓。反向对照：把 `drive` 里的 `catch_unwind` 去掉，
/// 本用例会因为「第 2、3 轮没有发生」而超时/断言失败。
#[tokio::test]
async fn drive在单轮panic后继续执行后续轮次() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let (r, h) = reg("drive-panic", 1);
    let rounds = Arc::new(AtomicU64::new(0));
    let seen = rounds.clone();
    let task = tokio::spawn(async move {
        drive(r, h, move || {
            let seen = seen.clone();
            async move {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                // 第 1 轮 panic；其后各轮正常
                if n == 0 {
                    panic!("人为注入的单轮 panic");
                }
                Ok(())
            }
        })
        .await;
    });

    // 等到第 3 轮（首 tick 立即返回，通常几毫秒内完成）
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while rounds.load(Ordering::SeqCst) < 3 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let n = rounds.load(Ordering::SeqCst);
    task.abort();
    assert!(
        n >= 3,
        "panic 后循环必须继续执行（实际只跑了 {n} 轮）——catch_unwind 被去掉了？"
    );
}

/// panic 必须真的被记上，且**不推进心跳**（否则「自愈了但你看不见」+ 停摆永远报不出来）。
///
/// 这里的判据是**机制**而不是「等 3 秒看它变停摆」：`drive` 的 `Ok` 分支才调
/// `complete_round`，`Err` 分支只记数。因此退一步说：把心跳回拨到阈值之外后，
/// 继续跑若干轮 panic **不得**把停摆状态清掉；反之成功轮次会立刻清掉它
/// （后者由 `drive成功轮次推进心跳` 验证）。两半合起来才证明心跳确实只在成功时推进。
#[tokio::test]
async fn drive记录panic次数且不推进心跳() {
    let (r, h) = reg("drive-count", 1);
    // 先造成「已停摆」状态：若 panic 会推进心跳，下面的断言就会看到 stalled 被清掉
    r.backdate_for_test("drive-count", STALL_TICK_MULTIPLE + 2);
    assert!(r.snapshot().0[0].stalled, "前置条件：应已处于停摆");

    let r2 = r.clone();
    let task = tokio::spawn(async move {
        drive(r2, h, move || async move { panic!("注入") }).await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while r.snapshot().0[0].panics < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (list, _) = r.snapshot();
    task.abort();
    assert!(
        list[0].panics >= 2,
        "每轮 panic 都要计数，实际 {}",
        list[0].panics
    );
    assert_eq!(
        list[0].last_panic.as_deref(),
        Some("注入"),
        "原因要如实带上来"
    );
    // 关键：跑了几轮 panic，心跳仍停在原处（没被 panic 推进）
    assert!(
        list[0].stalled,
        "panic 不得推进心跳：心跳取「成功完成」而非「开始执行」，\
         否则一个每轮都 panic 的循环会永远显示健康: {list:?}"
    );
    assert!(
        list[0].age_secs > STALL_TICK_MULTIPLE,
        "心跳时刻必须原封不动（只被 complete_round 推进）: {list:?}"
    );
}

/// 正常完成的轮次要推进心跳（否则所有任务都会看起来停摆）。
#[tokio::test]
async fn drive成功轮次推进心跳() {
    let (r, h) = reg("drive-ok", 1);
    r.backdate_for_test("drive-ok", 4 * 60); // 先造一个停摆态
    let r2 = r.clone();
    let task = tokio::spawn(async move { drive(r2, h, move || async move { Ok(()) }).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while r.snapshot().0[0].stalled && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (list, _) = r.snapshot();
    task.abort();
    assert!(!list[0].stalled, "成功轮次必须推进心跳: {list:?}");
    assert_eq!(list[0].panics, 0);
}

/// **失败轮次必须与 panic 分开记，且不得把失败算成停摆**。
///
/// 失败模式（修前，2026-12 架构评审）：`drive` 的循环体返回 `()`，"这一轮跑了但没干成"
/// 无处可去——只能沉在一行 `warn!` 里。于是两件事都做不到：
/// ① 判断「常驻维护/热重载是不是一直在失败」要翻日志；
/// ② 循环体无法回报失败，`stalled` 只能是「循环还在转」的同义词。
///
/// 为什么失败**不**能算成停摆：`stalled` 会被汇总成 `resident_stalled` → `/api/health` 503
/// → watchdog 重启进程。而失败那一族几乎全是外部条件（端口被占用、这一轮库空间回收不完整），
/// 重启修不好它们，只会得到「不停重启 → 什么都没修好」。
///
/// 反向对照：把 `Ok(Err(_))` 分支改成调 `record_panic`（或改成 `complete_round`）→
/// 第一段（`failed_rounds` 计数 / `panics` 恒零）或第二段（心跳仍前进）红。
#[tokio::test]
async fn drive失败轮次入读数且不算停摆() {
    let (r, h) = reg("drive-fail", 1);
    let r2 = r.clone();
    let task = tokio::spawn(async move {
        drive(r2, h, move || async move { Err("端口被占用".to_string()) }).await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while r.snapshot().0[0].failed_rounds < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (list, _) = r.snapshot();
    task.abort();

    assert!(
        list[0].failed_rounds >= 2,
        "每轮失败都要计数（实际 {}）",
        list[0].failed_rounds
    );
    assert_eq!(
        list[0].last_failure.as_deref(),
        Some("端口被占用"),
        "原因要如实带上来（与 `last_panic` 分开：排查动作不同）"
    );
    assert_eq!(
        list[0].panics, 0,
        "失败不是 panic——两者混为一谈会把「外部条件」报成「本仓缺陷」"
    );
    assert!(
        !list[0].stalled && list[0].age_secs < 3,
        "失败轮也要推进心跳：它确实跑了，只是没成事。\
         否则一次端口占用就会让 health 永久 degraded 并让 watchdog 无限重启: {list:?}"
    );
    assert_eq!(
        list[0].last_round_ms, 0,
        "失败轮不得写耗时（那是「单轮最坏耗时」的基准，失败轮秒回会把它抹小）"
    );
}

/// 最近一轮的**耗时**必须进读数，且只由**成功**轮次刷新。
///
/// 为什么需要这个读数（`stalled` 单独回答不了）：停摆只说「最近没有成功完成」，而原因可能是
/// 卡死，也可能是这一轮本来就很慢——例如 300s 间隔的维护轮跑了 250s，离心跳阈值（900s）
/// 还有余量但已在风险区。没有耗时读数就只能等它真撞线后看一个 `stalled:true` 去猜。
///
/// 反向对照：把 `drive` 里的 `round_started.elapsed()` 换回固定 `0` →
/// 第一段断言（耗时要 ≥ 注入的 30ms）即红。
#[tokio::test]
async fn drive记下最近一轮耗时_且只由成功轮次刷新() {
    let (r, h) = reg("drive-duration", 1);
    let r2 = r.clone();
    let task = tokio::spawn(async move {
        drive(r2, h, move || async move {
            // 人为让这一轮真的花时间（低于 interval 上限，不影响后续 tick）
            tokio::time::sleep(Duration::from_millis(30)).await;
            Ok(())
        })
        .await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while r.snapshot().0[0].last_round_ms == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (list, _) = r.snapshot();
    task.abort();
    assert!(
        list[0].last_round_ms >= 30,
        "最近一轮耗时必须是真测出来的（注入 30ms）: {list:?}"
    );

    // panic 轮次不得刷新耗时（它没干成事）：把 panic 的耗时写成「最近一轮」与
    // 「每轮 panic 也推进心跳」是同一类谎。
    let (r, h) = reg("drive-duration-panic", 1);
    let r2 = r.clone();
    let task = tokio::spawn(async move {
        drive(r2, h, move || async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            panic!("注入");
        })
        .await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while r.snapshot().0[0].panics < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (list, _) = r.snapshot();
    task.abort();
    assert!(
        list[0].last_round_ms == 0,
        "panic 轮次不得写入耗时（否则看起来像跑完了一次）: {list:?}"
    );
}

/// 间隔 0 必须在**注册处**就被钳成 1（停摆判据与 ticker 共用同一个事实）。
///
/// 反例（2026-11-17 修）：`drive` 的 ticker 用 `interval_secs.max(1)` 兜 0，而
/// `snapshot` 的停摆判据用原始 `interval_secs × STALL_TICK_MULTIPLE` —— 不钳时
/// `0 × 3 = 0`，注册后 1 秒就永久 `stalled`，`/api/health` 一直 degraded。
/// 两个消费者各自钳一次是两份判据；钳在注册处只剩一个事实源。
///
/// 现有四个常驻任务的常量都 ≥2，所以这条防的是**将来**新增一项时踩到。
/// 反向对照：把 `register` 里的 `.max(1)` 去掉，本用例红（判成停摆）。
#[test]
fn 间隔零在注册处钳成一秒_不会立刻判停摆() {
    let r = ResidentRegistry::new();
    let h = r.register("zero-interval", 0);
    assert_eq!(h.interval_secs(), 1, "0 间隔必须在注册处钳成 1");
    let (list, _) = r.snapshot();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].interval_secs, 1,
        "读数里的间隔必须是钳后值（判停摆用的就是它）"
    );
    assert!(
        !list[0].stalled,
        "刚注册不得判停摆：0 × 3 = 0 会让它在第一秒就永远 degraded: {list:?}"
    );
}
