//! 健康自省：为 7x24 无人值守运行提供**可观测信号**。
//!
//! `/api/health` 的裸 `"ok"` 无法区分「健康」「僵死」「半死（DB 写失败但 HTTP 仍活着）」，
//! 长期运行下的内存缓慢增长、后台任务静默死亡、队列堆积也都无任何观测点，运维只能靠
//! 用户报障发现。本模块补齐这些指标，供外部 watchdog / 监控判定是否该重启或告警。
//!
//! 进程起始时间在本模块首次被访问时记录（`bootstrap` 会主动调用 [`mark_start`]，
//! 使 uptime 从服务启动算起而非首次健康探测算起）。

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use crate::state::SharedState;

/// 进程起始时刻（Unix 秒）。`0` 表示尚未记录。
static START_SECS: AtomicU64 = AtomicU64::new(0);

/// 记录进程起始时刻（幂等，只记第一次）。`bootstrap` 调用，使 uptime 语义正确。
pub fn mark_start() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = START_SECS.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
}

/// 已运行秒数；尚未记录时返回 0。
fn uptime_secs() -> u64 {
    let start = START_SECS.load(Ordering::Relaxed);
    if start == 0 {
        return 0;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now.saturating_sub(start)
}

/// 当前进程常驻内存（RSS，字节）。取不到时返回 0（不影响健康判定）。
///
/// Windows 下用 `GetProcessMemoryInfo`（`windows-sys` 已在依赖里）；其他平台返回 0。
/// 这是判断「长期运行内存是否无界增长」最直接的单个指标。
#[cfg(windows)]
fn rss_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            counters.WorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn rss_bytes() -> u64 {
    0
}

/// 健康自省快照（JSON）。`/api/health` 直接返回。
///
/// `status` 为总判定：`ok` = HTTP 与 DB 均正常；`degraded` = HTTP 活着但 DB 探针失败
/// （此时对外服务大多会 500，外部 watchdog 应据此重启或告警）。
pub async fn snapshot(state: &SharedState) -> serde_json::Value {    let db_ok = state.db.health_probe().is_ok();
    let disk = state.db.disk_usage();
    let (tasks_total, tasks_active) = state.tools.task_stats();
    json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "uptime_secs": uptime_secs(),
        "rss_bytes": rss_bytes(),
        "db": {
            "ok": db_ok,
            "main_bytes": disk.main_bytes,
            "wal_bytes": disk.wal_bytes,
            "shm_bytes": disk.shm_bytes,
            "total_bytes": disk.total_bytes(),
            "active_runs": state.db.active_run_count(),
        },
        "runs": {
            // 内存活跃 entry 数：长期运行下持续上涨即 entry 未释放
            "active_entries": state.runs.active_count(),
        },
        "tasks": {
            // 后台任务注册表规模（有界，见 TaskManager::retain_recent）
            "total": tasks_total,
            "running": tasks_active,
        },
    })
}

/// 首次访问时惰性记录起点（幂等）。测试用。
#[cfg(test)]
fn ensure_started() {
    mark_start();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_未记录时为0_记录后非负() {
        // 不依赖全局初值（其他测试可能已记录），只验证 mark_start 后读数单调合理
        assert!(START_SECS.load(Ordering::Relaxed) > 0 || uptime_secs() == 0);
        mark_start();
        assert!(
            START_SECS.load(Ordering::Relaxed) > 0,
            "mark_start 后起始时刻应被记录"
        );
        // mark_start 幂等：重复调用不改变已记录的起点
        let first = START_SECS.load(Ordering::Relaxed);
        mark_start();
        assert_eq!(START_SECS.load(Ordering::Relaxed), first);
        // 刚启动时 uptime 应为很小的值（不设上界，只保证不发散）
        assert!(uptime_secs() < 60, "刚启动 uptime 不应很大");
    }

    #[test]
    fn ensure_started_幂等不panic() {
        ensure_started();
        ensure_started();
    }
}
