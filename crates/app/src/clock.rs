//! 时间戳与可读 id 的统一来源。
//!
//! 此前 `db.rs` / `subagent.rs` / `autopilot.rs` 各自定义了一份完全相同的
//! `fn now() -> String { Local::now().to_rfc3339() }`，`goal.rs` 又各自写
//! `chrono::Utc::now().to_rfc3339()`；新增表/模块时还要再抄一份。
//! 时间戳的口径（时区、精度、序列化格式）必须**全库一致**，否则会出现
//! 「同一行数据两种时间格式」导致字符串比较即时间比较的前提失效
//! （见 `.coder/memory/代码质量基线.md`：存储/查询/统计/清理统一用本地偏移 RFC3339）。
//!
//! 因此时间取值集中到本模块，各处只做调用。

use chrono::{Local, Utc};

/// 本地时区的 RFC3339 时间戳（带偏移，如 `2026-09-17T20:03:04.567+08:00`）。
///
/// **落库的统一口径**：SQLite 里存字符串，排序/比较即时间比较，前提是所有写入方
/// 都用同一格式与同一时区。
pub fn now_rfc3339() -> String {
    Local::now().to_rfc3339()
}

/// UTC 的 RFC3339 时间戳（带 `Z`）。
///
/// 仅用于对外契约明确要求 UTC 的场景（当前是 goal 状态，与前端约定一致）。
/// 不要混用到落库时间上——本库其余时间列均为本地偏移。
pub fn now_utc_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

/// `YYYYMMDD-HHMMSSmmm` 形式的时间戳（毫秒精度），用于拼接人可读的 id。
///
/// 不含时区标记，只作可读前缀；唯一性由调用方附带的进程内单调序号保证。
pub fn stamp_millis() -> String {
    Local::now().format("%Y%m%d-%H%M%S%3f").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 落库口径必须是本地偏移（`+08:00` 这类），不是 UTC——两者混用会破坏字符串比较。
    #[test]
    fn 落库时间戳为本地偏移() {
        let s = now_rfc3339();
        assert!(!s.ends_with("+00:00"), "落库时间不得是 UTC: {s}");
        assert!(s.contains('T'), "应是 RFC3339: {s}");
    }

    /// UTC 口径的偏移量必须是零（chrono 的 `to_rfc3339` 输出 `+00:00` 而非 `Z`），
    /// 与本地偏移可区分，避免两者被当成同一格式混用。
    #[test]
    fn utc时间戳偏移为零() {
        let s = now_utc_rfc3339();
        assert!(s.ends_with("+00:00"), "UTC 应带零偏移: {s}");
        assert_ne!(s, now_rfc3339(), "UTC 与本地口径不应混同");
    }

    /// 可读时间戳形状固定：`YYYYMMDD-HHMMSSmmm`（8-6-3 三段，总长 18）。
    #[test]
    fn 可读时间戳形状固定() {
        let s = stamp_millis();
        assert_eq!(s.len(), 18, "形状应为 YYYYMMDD-HHMMSSmmm: {s}");
        assert_eq!(s.as_bytes()[8], b'-', "第 9 位应是分隔符: {s}");
        assert!(s.chars().all(|c| c.is_ascii_digit() || c == '-'), "{s}");
    }
}
