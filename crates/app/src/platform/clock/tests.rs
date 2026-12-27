use super::*;

/// 落库口径必须是本地偏移（`+08:00` 这类），不是 UTC——两者混用会破坏字符串比较。
#[test]
fn 落库时间戳为本地偏移() {
    let s = now_rfc3339();
    assert!(!s.ends_with("+00:00"), "落库时间不得是 UTC: {s}");
    assert!(s.contains('T'), "应是 RFC3339: {s}");
}

/// 可读时间戳形状固定：`YYYYMMDD-HHMMSSmmm`（8-6-3 三段，总长 18）。
#[test]
fn 可读时间戳形状固定() {
    let s = stamp_millis();
    assert_eq!(s.len(), 18, "形状应为 YYYYMMDD-HHMMSSmmm: {s}");
    assert_eq!(s.as_bytes()[8], b'-', "第 9 位应是分隔符: {s}");
    assert!(s.chars().all(|c| c.is_ascii_digit() || c == '-'), "{s}");
}

/// `unix_secs` 必须是**当前**的 Unix 秒，不是任意单调数。
///
/// 为什么必须有这条（2026-11 实测）：把它改成 `.as_secs() / 1000`（即「1970 年附近的
/// 天数」量级）后，全仓 1092 条用例**一条都没红**——这个函数此前零覆盖。
/// 它的消费方（健康读数的 uptime、限流窗口的 `last_attempt`、通知节流）都只用**差值**，
/// 于是「单位错了」在差值里几乎不可见：除以 1000 只是把秒变成「千秒」，差值仍然单调。
/// 唯一能抓住它的是「与真实时钟同量级」这条断言。
///
/// 下界取 2020-01-01（毫秒/微秒/纳秒误用会显著偏离），上界取 2100 年
/// （避免用 `now()+1` 这类会与时钟精度打架的判据）。
#[test]
fn unix_secs_是当前秒级时间() {
    const Y2020: u64 = 1_577_836_800;
    const Y2100: u64 = 4_102_444_800;
    let s = unix_secs();
    assert!(
        (Y2020..Y2100).contains(&s),
        "unix_secs 应落在 [2020, 2100) 的秒级区间内，实际 {s}（单位或纪元可能错了）"
    );
}

/// `unix_millis` 必须是**当前**的毫秒级 Unix 时间，且与 `unix_secs` 同一刻度。
///
/// 反向对照：把实现改成 `.as_secs()`（秒当毫秒）→ 掉出毫秒级区间，第一条红；
/// 换成另一套时钟 / 另一个纪元 → 第二条红。
#[test]
fn unix_millis_是当前毫秒级时间() {
    const Y2020_MS: u64 = 1_577_836_800_000;
    const Y2100_MS: u64 = 4_102_444_800_000;
    let ms = unix_millis();
    assert!(
        (Y2020_MS..Y2100_MS).contains(&ms),
        "unix_millis 应落在 [2020, 2100) 的毫秒级区间内，实际 {ms}（单位或纪元可能错了）"
    );
    let secs = unix_secs();
    assert!(
        (ms / 1000).abs_diff(secs) <= 5,
        "unix_millis 与 unix_secs 应同一刻度，实际 ms={ms} secs={secs}"
    );
}

/// 与 `stamp_millis` 的**年**一致：两条独立取时路径不能各走各的时钟。
///
/// 判据故意只比年份而不是精确秒：两次调用之间有真实时间流逝，
/// 比精确值会变成脆断言（跨秒/跨毫秒即红）。比年份能抓住「一处用 UTC 一处用本地」
/// 或「一处单位错」这类真正的分叉，而不会因为跑得慢而红。
#[test]
fn unix_secs_与可读时间戳同年() {
    let secs = unix_secs();
    let year = 1970 + (secs / 31_556_952) as i64; // 平均年长，仅用于粗略年份
    let stamp = stamp_millis();
    let stamp_year: i64 = stamp[0..4].parse().expect("stamp 前四位应是年份");
    assert!(
        (year - stamp_year).abs() <= 1,
        "unix_secs 推出的年份 {year} 与 stamp_millis 的 {stamp_year} 相差超过 1 年"
    );
}
