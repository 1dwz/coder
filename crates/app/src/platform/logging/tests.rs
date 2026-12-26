//! `logging` 模块的单元测试。
//!
//! 三件事必须被守住：跨天轮转真的换文件、保留窗口外真的删、当天文件永远不删。
//! 轮转判据用**注入的日期**而不是等真实时间，否则这些用例会依赖「今天是几号」，
//! 在跨零点跑全量时会随机红。

use super::*;
use crate::test_support::fresh_temp_dir;

/// 建一个写日志用的目录。
fn dir(tag: &str) -> PathBuf {
    let d = fresh_temp_dir(tag);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 把「读/写降级读数」的用例串行化（实现与理由住 `logging::sink_test_lock`）。
///
/// 不在这里定义是因为 `/api/health` 的用例也要用同一把锁。
fn sink_test_lock() -> std::sync::MutexGuard<'static, ()> {
    super::sink_test_lock()
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

#[test]
fn 跨天轮转把旧内容归到旧日期文件并继续写新文件() {
    let _g = sink_test_lock();
    let d = dir("logging-rotate");
    let w = RollingFiles::new(d.clone()).expect("临时目录可写，必须能开出日志文件");

    w.write_at("2026-10-20", b"first day\n").unwrap();
    // 同一天继续写：不轮转，追加到同一个文件。
    w.write_at("2026-10-20", b"still 20th\n").unwrap();
    assert_eq!(
        read(&d.join(CURRENT_LOG)),
        "first day\nstill 20th\n",
        "同一天内不得轮转"
    );

    // 跨天：旧内容归到 2026-10-20，新内容写进新的 coder.log。
    w.write_at("2026-10-21", b"second day\n").unwrap();
    assert_eq!(
        read(&d.join("coder.log.2026-10-20")),
        "first day\nstill 20th\n",
        "跨天后旧文件必须带上前一天的日期"
    );
    assert_eq!(
        read(&d.join(CURRENT_LOG)),
        "second day\n",
        "跨天后当前文件只含新一天的内容"
    );
}

#[test]
fn 保留窗口内的历史日志不删超窗才删() {
    let _g = sink_test_lock();
    let d = dir("logging-prune-window");
    for day in [
        "2026-10-14", // 距 21 日 = 7 天 → 窗口内（不大于 7）
        "2026-10-15", // 6 天 → 窗口内
        "2026-10-20", // 1 天 → 窗口内
        "2026-10-13", // 8 天 → 超窗，必须删
        "2026-10-01", // 20 天 → 超窗，必须删
    ] {
        fs::write(d.join(format!("coder.log.{day}")), "x").unwrap();
    }

    let removed = prune_old(&d, LOG_KEEP_DAYS, "2026-10-21").unwrap();
    assert_eq!(removed, 2, "只该删掉超出 {LOG_KEEP_DAYS} 天的那两份");
    assert!(d.join("coder.log.2026-10-14").exists(), "满 7 天仍在窗口内");
    assert!(d.join("coder.log.2026-10-20").exists());
    assert!(!d.join("coder.log.2026-10-13").exists(), "8 天必须被删");
    assert!(!d.join("coder.log.2026-10-01").exists());
}

#[test]
fn 正在写的当前日志永远不会被清理() {
    let d = dir("logging-prune-current");
    // 当前文件故意做成「很旧」（内容和 mtime 都可能很旧），它仍不该被删：
    // 判据只看文件名带不带日期后缀，不看 mtime。
    fs::write(d.join(CURRENT_LOG), "current").unwrap();
    fs::write(d.join("coder.log.2020-01-01"), "ancient").unwrap();

    let removed = prune_old(&d, LOG_KEEP_DAYS, "2026-10-21").unwrap();
    assert_eq!(removed, 1, "只删带日期的那份老文件");
    assert!(
        d.join(CURRENT_LOG).exists(),
        "coder.log 没有日期后缀，任何情况下都不许删"
    );
}

#[test]
fn 非日志文件名不参与清理() {
    let d = dir("logging-prune-other");
    // 同一目录里的无关文件与畸形名字（带前缀但不是日期）都必须原样保留。
    fs::write(d.join("notes.txt"), "keep").unwrap();
    fs::write(d.join("coder.log.backup"), "keep").unwrap();
    fs::write(d.join("coder.log.2020-13-99"), "keep").unwrap();

    let removed = prune_old(&d, LOG_KEEP_DAYS, "2026-10-21").unwrap();
    assert_eq!(removed, 0, "不是 coder.log.YYYY-MM-DD 形态的一律不碰");
    assert!(d.join("notes.txt").exists());
    assert!(d.join("coder.log.backup").exists());
    assert!(d.join("coder.log.2020-13-99").exists());
}

#[test]
fn 日期参数非法时不删任何东西而不是报错() {
    let d = dir("logging-prune-bad-today");
    fs::write(d.join("coder.log.2020-01-01"), "x").unwrap();
    // 传入无法解析的「今天」时必须保守地什么都不删（宁可留，不可误删）。
    assert_eq!(prune_old(&d, LOG_KEEP_DAYS, "not-a-date").unwrap(), 0);
    assert!(d.join("coder.log.2020-01-01").exists());
}

#[test]
fn 日志目录建不出来时退回纯stdout而不是panic() {
    let _g = sink_test_lock();
    // 拿一个**文件**当父目录，`create_dir_all` 必然失败 → 必须返回 None（降级），
    // 而不是 panic 或 unwrap。日志是辅助设施，不允许拖垮启动。
    let base = fresh_temp_dir("logging-unwritable");
    fs::create_dir_all(&base).unwrap();
    let blocker = base.join("blocker");
    fs::write(&blocker, "i am a file").unwrap();

    sink_state::reset();
    assert!(
        RollingFiles::new(blocker.join("logs")).is_none(),
        "目录建不出来时必须返回 None 由调用方退回纯 stdout"
    );
    // 同时必须**如实报出降级**：日志一条没落盘时读数还说 disk_ok=true 就是撒谎
    // （2026-12 复核发现的缺陷：降级原先只由「写失败」驱动，这条路径漏了）。
    let snap = disk_sink();
    assert!(
        !snap.disk_ok,
        "目录建不出来 = 根本没在落盘，disk_ok 必须是 false（实际: {snap:?}）"
    );
    assert!(snap.degraded_since_ms.is_some());
    sink_state::reset();
}

/// **日志文件打不开时读数必须如实报降级**。
///
/// 反例（修前，2026-12 复核）：降级只由 `Inner::write_at` 的写失败驱动。而
/// `open_append` 在进程启动时就可能失败（文件被别的程序独占、目录只读、权限不足），
/// 那时 `Inner.file` 是 `None`、`write_at` 走 `None => Ok(())`——**每条日志都静默丢弃**，
/// 而 `/api/health` 仍报 `disk_ok=true / failed_writes=0`。读数是「日志还在写」的唯一证据，
/// 它撒谎比没有更糟。
///
/// 反向对照：把 `new()` 里 `file.is_none()` 分支的 `mark_degraded` 删掉 → 本用例红。
#[test]
fn 日志文件打不开时读数必须如实报降级() {
    let _g = sink_test_lock();
    sink_state::reset();
    let d = dir("logging-cannot-open");
    // 造一个「名字是 coder.log 的目录」：`OpenOptions::open` 必然失败。
    fs::create_dir_all(d.join(CURRENT_LOG)).unwrap();

    let w = RollingFiles::new(d.clone()).expect("目录本身可建，必须返回 Some 以便后续重试");
    let snap = disk_sink();
    assert!(
        !snap.disk_ok,
        "文件打不开 = 没在落盘，disk_ok 必须是 false（实际: {snap:?}）"
    );
    // 写入不会失败（降级是既成事实，不是每次写都报错），但内容确实不在文件里。
    //
    // 日期**必须取 `today()`**，不能写死字面量：`Inner::write_at` 在「注入日期 ≠ 当前日期」
    // 时先走一次 `rotate()`（把 coder.log 改名成 `coder.log.<旧日期>` 再重开新文件）——
    // 而这里的 coder.log 是个**目录**，rotate 会把它改名走、再凭空建出一个真文件，
    // 于是本用例断言「它不是文件」当场变红。2026-12-09 实测：写死 `"2026-12-08"` 的版本
    // 在 12-09 当天红，之前一直是绿的（过一天就坏的用例，报错文案还指着「前置条件」）。
    assert!(w.write_at(&super::today(), b"dropped\n").is_ok());
    assert!(
        !d.join(CURRENT_LOG).is_file(),
        "前置条件：coder.log 是目录，不可能有内容写进去"
    );
    sink_state::reset();
    let _ = fs::remove_dir_all(&d);
}

/// **跨天轮转打不开新文件也必须置降级读数**（否则 `disk_ok=true` 而当天日志全丢）。
///
/// 反向对照：删掉 `rotate` 的 `else { mark_degraded(..) }` → 读数仍 `disk_ok=true`，本用例红。
#[test]
fn 轮转新文件打不开时读数报降级() {
    let _g = sink_test_lock();
    sink_state::reset();
    let d = dir("logging-rotate-fail");
    let w = RollingFiles::new(d.clone()).expect("临时目录可写");
    w.write_at("2026-12-08", b"day one\n").unwrap();
    assert!(disk_sink().disk_ok, "前置条件：正常落盘中");

    // 让轮转必然失败：当前路径与轮转目标都占成非空目录（rename 与 open_append 都失败）。
    {
        let mut g = w.inner.lock().unwrap();
        g.file = None;
    }
    fs::remove_file(d.join(CURRENT_LOG)).unwrap();
    fs::create_dir_all(d.join(CURRENT_LOG)).unwrap();
    fs::write(d.join(CURRENT_LOG).join("keep"), "x").unwrap();
    let rotated = d.join("coder.log.2026-12-08");
    fs::create_dir_all(&rotated).unwrap();
    fs::write(rotated.join("keep"), "x").unwrap();

    // 跨天写 → 走 rotate → open_append 失败
    assert!(
        w.write_at("2026-12-09", b"day two\n").is_ok(),
        "日志写不进去不应向业务抛错"
    );
    let snap = disk_sink();
    assert!(
        !snap.disk_ok,
        "轮转后没有可写文件 = 已降级，disk_ok 必须为 false（实际: {snap:?}）"
    );
    assert!(snap.degraded_since_ms.is_some());
    assert!(snap.failed_writes >= 1, "失败次数要计数: {snap:?}");
    sink_state::reset();
    let _ = fs::remove_dir_all(&d);
}

/// **跨天轮转成功也必须复位降级读数**（否则 `disk_ok` 会永久停在 false）。
///
/// 反例（修前，2026-12 复核）：`mark_reopened` 只在 `reopen()` 里调；降级跨过午夜、
/// 靠 `rotate()` 换到新一天的文件而恢复时，读数一直说「还在降级」，直到下一次
/// 「写失败 + 重开成功」——那可能再也不发生。
///
/// 反向对照：让 `rotate` 只清 `retry_at`（不回复位读数）→ 本用例第二段红。
#[test]
fn 跨天轮转成功也复位降级读数() {
    let _g = sink_test_lock();
    sink_state::reset();
    let d = dir("logging-rotate-heal");
    let w = RollingFiles::new(d.clone()).expect("临时目录可写");
    w.write_at("2026-12-08", b"day one\n").unwrap();

    // 制造一次写失败 → 降级
    {
        let mut g = w.inner.lock().unwrap();
        g.file = Some(File::open(d.join(CURRENT_LOG)).expect("只读打开"));
    }
    assert!(w.write_at("2026-12-08", b"will fail\n").is_err());
    assert!(!disk_sink().disk_ok, "前置条件：已降级");

    // 跨天：轮转会把旧文件改名、重新打开一份新的 → 恢复
    w.write_at("2026-12-09", b"day two\n").unwrap();
    let snap = disk_sink();
    assert!(
        snap.disk_ok,
        "轮转成功意味着「现在有可写文件」，读数必须复位（实际: {snap:?}）"
    );
    assert!(
        fs::read_to_string(d.join(CURRENT_LOG))
            .unwrap_or_default()
            .contains("day two"),
        "恢复后必须真的写进新文件"
    );
    sink_state::reset();
    let _ = fs::remove_dir_all(&d);
}

/// 回归护栏（2026-10-21 实测缺陷）：落盘的日志里**不得含 ANSI 颜色转义**。
///
/// 修前实测写进 `coder.log` 的是
/// `\x1b[2m2026-10-20T18:39:54Z\x1b[0m \x1b[32m INFO\x1b[0m ...`：
/// 人对着一行控制字符读不出东西，日志工具解析也被污染。
/// 反向对照：把 `write` 里的 `strip_ansi(buf)` 改回 `buf`，本用例即红。
#[test]
fn 落盘日志不含ANSI颜色转义() {
    let d = dir("logging-ansi");
    let w = RollingFiles::new(d.clone()).expect("临时目录可写");
    // 造一条与 `tracing_subscriber::fmt` 实际产出一致的事件行。
    let line = "\u{1b}[2m2026-10-20T18:39:54.547705Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \
                \u{1b}[2mcoder\u{1b}[0m\u{1b}[2m:\u{1b}[0m 启动完成\n";
    w.write_at("2026-10-21", line.as_bytes()).unwrap();

    let got = read(&d.join(CURRENT_LOG));
    assert!(
        !got.contains('\u{1b}'),
        "落盘日志不得含 ESC 控制字符，实际内容: {got:?}"
    );
    // 正文必须原样留下——去颜色不等于去内容。
    assert!(
        got.contains("2026-10-20T18:39:54.547705Z")
            && got.contains("INFO")
            && got.contains("启动完成"),
        "去掉的只能是转义序列，正文必须完整: {got:?}"
    );
}

#[test]
fn 去ANSI只吞转义序列不吞正文() {
    assert_eq!(strip_ansi(b"plain"), b"plain");
    assert_eq!(strip_ansi(b"\x1b[32mOK\x1b[0m"), b"OK");
    assert_eq!(strip_ansi(b"a\x1b[1;2mb\x1b[mc"), b"abc");
    // 不完整的序列：原样保留尾部，绝不吞内容。
    assert_eq!(strip_ansi(b"tail\x1b[32"), b"tail\x1b[32");
    // 单独的 ESC 不是 CSI：也原样保留（不猜作者意图）。
    assert_eq!(strip_ansi(b"e\x1bx"), b"e\x1bx");
}

/// **落盘失败到点重开，而不是永久放弃**。
///
/// 反例（修前，2026-12 复核）：`Inner::write_at` 一次写失败就把 `self.file` 置 `None`
/// 并且**再不重试**，注释写的是「避免每条日志都打一次盘」。而唯一的生产调用点是
/// `RollingGuard::write` 里的 `let _ = g.write_at(...)`——这个 Err 被完全丢弃。
/// 后果：一次杀毒锁文件 / 瞬时 EIO / 磁盘写满，当天剩下的**最长 24 小时**日志全部只进
/// stdout，而看门狗拉起的进程 stdout 无处可去，等于全丢；且 `/api/health` 里没有任何
/// 读数能看见「落盘已经降级」。恰恰是事故窗口的日志最需要它。
///
/// 判据四段（缺一段就是假护栏）：
/// 1. 写失败后**降级读数可见**（`disk_ok=false` + `failed_writes` 计数），且排了重试；
/// 2. 未到重试时刻不反复打盘（窗口内写入直接返回 Ok，计数不涨）；
/// 3. 到点后**真的重开并写进去**（文件里能看到新行）；
/// 4. 重开成功后读数回到 `disk_ok=true`，`reopens` 单调证明自愈发生过。
///
/// 反向对照：把 `write_at` 里的 `if self.file.is_none() && self.retry_due() { self.reopen() }`
/// 删掉（回到「永久放弃」）→ 第 3、4 段红。
#[test]
fn 落盘失败后到点重开而不是永久放弃() {
    let _g = sink_test_lock();
    sink_state::reset();
    let d = dir("logging-recover");
    let w = RollingFiles::new(d.clone()).expect("临时目录可写");
    w.write_at("2026-12-08", b"before\n").unwrap();

    // 把内部句柄换成一个**只读**句柄：写入必然失败（Windows 上 access denied）。
    {
        let mut g = w.inner.lock().unwrap();
        let ro = File::open(d.join(CURRENT_LOG)).expect("只读打开当前日志");
        g.file = Some(ro);
    }
    assert!(
        w.write_at("2026-12-08", b"will fail\n").is_err(),
        "只读句柄上的写入必须报错（构造失败场景）"
    );

    let snap = disk_sink();
    assert!(!snap.disk_ok, "写失败后必须如实报出已降级");
    assert_eq!(snap.failed_writes, 1, "失败次数要计数");
    assert!(
        snap.degraded_since_ms.is_some(),
        "降级起点必须可查（否则无法判断「丢了多久的日志」）"
    );
    {
        let g = w.inner.lock().unwrap();
        assert!(
            g.retry_at.is_some(),
            "必须排一次重试，而不是把文件句柄永久丢掉"
        );
    }

    // 窗口内：不反复打盘，也不该被算成又一次失败。
    assert!(w.write_at("2026-12-08", b"within window\n").is_ok());
    assert_eq!(
        disk_sink().failed_writes,
        1,
        "重试窗口内不得每条日志都试一次开文件"
    );

    // 到点：把重试时刻拨到过去，再写必须真的重开并落进文件。
    {
        let mut g = w.inner.lock().unwrap();
        g.retry_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    }
    w.write_at("2026-12-08", b"after reopen\n").unwrap();

    let got = read(&d.join(CURRENT_LOG));
    assert!(
        got.contains("after reopen"),
        "重开之后必须真的写进文件，实际内容: {got:?}"
    );
    let snap = disk_sink();
    assert!(snap.disk_ok, "重开成功后必须回到 disk_ok");
    assert!(snap.reopens >= 1, "重开次数要留下证据");
    sink_state::reset();
}
