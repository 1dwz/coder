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

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

#[test]
fn 跨天轮转把旧内容归到旧日期文件并继续写新文件() {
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
    // 拿一个**文件**当父目录，`create_dir_all` 必然失败 → 必须返回 None（降级），
    // 而不是 panic 或 unwrap。日志是辅助设施，不允许拖垮启动。
    let base = fresh_temp_dir("logging-unwritable");
    fs::create_dir_all(&base).unwrap();
    let blocker = base.join("blocker");
    fs::write(&blocker, "i am a file").unwrap();

    assert!(
        RollingFiles::new(blocker.join("logs")).is_none(),
        "目录建不出来时必须返回 None 由调用方退回纯 stdout"
    );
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
