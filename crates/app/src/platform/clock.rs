//! 时间戳与可读 id 的统一来源。
//!
//! 此前 `db.rs` 等模块各自定义了一份完全相同的
//! `fn now() -> String { Local::now().to_rfc3339() }`；新增表/模块时还要再抄一份。
//! 时间戳的口径（时区、精度、序列化格式）必须**全库一致**，否则会出现
//! 「同一行数据两种时间格式」导致字符串比较即时间比较的前提失效
//! （见 `.coder/memory/代码质量基线.md`：存储/查询/统计/清理统一用本地偏移 RFC3339）。
//!
//! 因此时间取值集中到本模块，各处只做调用。

use chrono::Local;

/// 本地时区的 RFC3339 时间戳（带偏移，如 `2026-09-17T20:03:04.567+08:00`）。
///
/// **落库的统一口径**：SQLite 里存字符串，排序/比较即时间比较，前提是所有写入方
/// 都用同一格式与同一时区。
pub fn now_rfc3339() -> String {
    Local::now().to_rfc3339()
}

/// 现在 + `secs` 秒的 RFC3339 时间戳（与 [`now_rfc3339`] 同口径）。
///
/// 给「到点再试」这类**持久排期**用：截止时刻必须落库并可被字符串比较，
/// 所以它不能是 `Instant`（重启即失）也不能是另一套格式（比较即失效）。
pub fn now_rfc3339_after_secs(secs: u64) -> String {
    (Local::now() + chrono::Duration::seconds(secs as i64)).to_rfc3339()
}

/// 现在 - `secs` 秒的 RFC3339 时间戳（与 [`now_rfc3339`] 同口径）。
///
/// 给「超过保留窗口就该回收」这类判据用：截止时刻必须与落库值**同格式同精度**，
/// 否则字符串比较即时间比较的前提失效（清理要么永不动手，要么一次清空）。
pub fn now_rfc3339_before_secs(secs: u64) -> String {
    // 溢出只可能来自调用方传入荒谬的秒数：夹到 i64 能表示的范围内再减，
    // 减不动时退回「现在」（保守方向：宁可这轮不清理，也不清掉不该清的）。
    let back = chrono::Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX / 1000));
    Local::now()
        .checked_sub_signed(back)
        .unwrap_or_else(Local::now)
        .to_rfc3339()
}

/// `YYYYMMDD-HHMMSSmmm` 形式的时间戳（毫秒精度），用于拼接人可读的 id。
///
/// 不含时区标记，只作可读前缀；唯一性由调用方附带的进程内单调序号保证。
pub fn stamp_millis() -> String {
    Local::now().format("%Y%m%d-%H%M%S%3f").to_string()
}

/// 当前 Unix 秒（自 1970 起的整秒数）。
///
/// # 为什么集中在这里（而不是各模块自己写一遍）
///
/// 这条取值在本仓被抄过 **4 份**（`health` 两处、`llm/http`、`resident`），
/// 其中几处还各自起了同名私有函数 `fn now_secs()`。
/// 它们逐字相同，但这正是本模块文档开头写的那类问题：「时间戳的口径必须全库一致…
/// 因此时间取值集中到本模块」。抄五份的代价不是今天的字节，而是有人只想在一处
/// 加时钟偏移/测试注入时，剩下五份继续走真实时钟——症状是「一处修了、别处照旧」，
/// 不报错。
///
/// **取不到时返回 0**（系统时钟早于 epoch，物理上不可能）。调用侧凡是拿它做
/// 差值/排期的，都已按「0 = 时钟异常」处理（例如 `routes/files.rs` 的粘贴文件名
/// 另有进程内序号兜底，见那里的注释）。
pub fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 当前 Unix 毫秒（自 1970 起的毫秒数）。
///
/// 给「前端实时计时」用（`block_start.data.started_at_ms`）：秒级精度下 `3.2s` 的读数
/// 只能显示成整秒。取不到时返回 0（与 [`unix_secs`] 同口径：0 = 时钟异常，调用方按它
/// 不显示计时处理，不伪装成「刚开始」）。
pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
