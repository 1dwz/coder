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
