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

/// 当前进程常驻内存（RSS，字节）；**取不到时返回 None**（序列化为 `null`）。
///
/// Windows 下用 `GetProcessMemoryInfo`；其他平台或调用失败返回 None。
/// 不用 0 表示「取不到」：0 会被读成「内存占用为 0（很健康）」，
/// 与「不可测」混淆会掩盖真实内存问题（与 `integrity_ok` 的「未知≠坏」同一口径）。
/// 这是判断「长期运行内存是否无界增长」最直接的单个指标。
#[cfg(windows)]
fn rss_bytes() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            Some(counters.WorkingSetSize as u64)
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn rss_bytes() -> Option<u64> {
    None
}

/// 健康自省快照（JSON）。`/api/health` 直接返回。
///
/// `status` 为总判定：`ok` = HTTP、DB 探针、完整性校验与外部工具（插件）均正常；
/// `degraded` = HTTP 活着但 DB 探针失败、完整性校验未通过，**或插件存在连接失败**
/// （前者对外服务大多会 500，后者数据已不可信/工具集残缺，外部 watchdog 都应据此重启或告警）。
///
/// 完整性读数是**缓存值**（见 [`crate::db::Db::integrity_status`]）：刚启动、或校验尚未
/// 运行过时为 `null`，此时不参与判定——「未知」不等于「坏」，不应误判为降级。
///
/// `db.wal_bytes` / `db.main_bytes` 的比值是**数据丢失风险的可见信号**：WAL 模式下已提交
/// 数据可能绝大部分只在 `-wal` 里（实测线上 4.14MB vs 主库 647KB），此时 `-wal` 一旦丢失，
/// 历史会静默蒸发而 `quick_check` 仍为 `ok`。故当 `wal > main` 时置 `db.wal_dominant=true`，
/// 供外部 watchdog 观察（而非依赖某个不可能被目视的常量）。
pub async fn snapshot(state: &SharedState) -> serde_json::Value {
    let db_ok = state.db.health_probe().is_ok();
    let disk = state.db.disk_usage();
    let forensic = state.db.file_stats();
    let integrity = state.db.integrity_status();
    let msgs = state.db.message_stats();
    // -wal 显著大于主库 = 已提交数据主要停留在未合并的 WAL 中，暴露面偏大。
    // 只作可见性信号，不参与 status 判定：维护任务会把 WAL 压回主库，属可自愈的瞬态。
    let wal_dominant = db_ok && disk.wal_bytes > disk.main_bytes && disk.main_bytes > 0;
    let (tasks_total, tasks_active) = state.tools.task_stats();
    let (mcp_total, mcp_connected, mcp_idle, mcp_failed) = state.mcp.health_stats().await;
    let (plugins_total, plugins_connected, plugins_idle, plugins_failed) =
        state.plugins.health_stats().await;
    // 插件失败即降级：插件「配置了但连不上」是永久性能力缺失（工具集残缺），
    // 且不会自行恢复，必须让 watchdog 可见（对齐 MCP 的语义）。
    let degraded = !db_ok || integrity == Some(false) || plugins_failed > 0;
    json!({
        "status": if degraded { "degraded" } else { "ok" },
        "uptime_secs": uptime_secs(),
        "rss_bytes": rss_bytes(),
        "db": {
            "ok": db_ok,
            // null = 尚未校验；true/false = 通过/失败
            "integrity_ok": integrity,
            "main_bytes": disk.main_bytes,
            "wal_bytes": disk.wal_bytes,
            "shm_bytes": disk.shm_bytes,
            "total_bytes": disk.total_bytes(),
            // true = 未合并的 WAL 大于主库（数据集中在 WAL 里，丢失风险偏高；下一轮维护会压回）
            "wal_dominant": wal_dominant,
            // 主库创建时间（Unix 毫秒）。**必须配合本次开机时刻解读**：开机后首次启动
            // coder 且 `data.db` 不存在时，创建时间就等于那一刻（= 正常启动信号，
            // 不是「事故指纹」）。若与 `-wal`/`-shm` 创建时间完全相同 → 三者是一起新建的。
            // 判读方法见 `.coder/memory/数据库丢失取证.md`。
            "main_created_ms": forensic.main_created_ms,
            "wal_exists": forensic.wal_exists,
            "active_runs": state.db.active_run_count(),
        },
        "messages": {
            // 会话历史的**逻辑**增长（与 db.main_bytes 的物理占用互补）。
            //
            // 物理占用会因为回收/交还空闲页而回落，掩盖「历史只增不减」这一长期风险；
            // 而压缩采用**替换语义**（被摘要的历史行标记 superseded_by 但不删除，
            // 供 UI/审计查看全量），因此 `superseded` 随压缩次数单增。
            // 判读：`superseded / total` 持续上升且 `bytes` 单增 = 压缩在累积死重。
            // 不参与 status 判定：这是**容量趋势**信号，不是当前故障。
            "total": msgs.total,
            "superseded": msgs.superseded,
            "bytes": msgs.bytes,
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
        "autopilot": {
            // 终态任务行数：超过保留上限（100）说明周期回收未生效，磁盘会无界增长。
            // 查询失败序列化为 null（「读不到」≠「0 条」，不得把故障伪装成健康值）。
            "terminal_tasks": crate::autopilot::terminal_task_count(&state.db),
        },
        "mcp": {
            // MCP server 规模与连接状态：反映「MCP 活着但全不可用」这类半死状态。
            // total 为配置条目数（含 disabled），connected/idle/failed 为运行时计数。
            "total": mcp_total,
            "connected": mcp_connected,
            "idle": mcp_idle,
            "failed": mcp_failed,
        },
        "plugins": {
            // 插件（`ex__<plugin>__<tool>`）规模与连接状态。total 为配置条目数（含 disabled）；
            // connected/idle/failed 只统计启用条目，failed > 0 时 status 为 degraded。
            "total": plugins_total,
            "connected": plugins_connected,
            "idle": plugins_idle,
            "failed": plugins_failed,
        },
        "tool_policy": {
            // 工具开关（`<cwd>/.coder/tools.json`，按工作区解析）的真实读数。
            //
            // 全局端点没有会话 cwd，故这里汇报**注册表层面**的事实，而不是某个具体
            // 工作区的策略——后者只会是「进程工作目录」的读数，与任何真实会话无关，
            // 属于「看起来正常但无意义」的值。
            //
            // - `cached_workspaces`：已缓存工作区数（LRU 有界，见 MAX_CACHED_WORKSPACES）。
            // - `global_sources`：已登记的 `scope: "global"` 策略来源数。
            //   该值**不随普通工作区的 LRU 淘汰而下降**（全局约束独立登记）。
            //
            // 某个具体工作区的生效策略请看 `GET /api/tools/policy?cwd=<目录>`。
            "cached_workspaces": state.tool_policy.cached_workspaces(),
            "global_sources": state.tool_policy.global_sources(),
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

    /// 完整性读数缓存是**进程级全局**（生产中一进程一库）。三个相关测试都会改动它，
    /// 并行运行时会互相干扰，故用一把锁串行化。用 tokio 的异步锁：测试体跨 `await`，
    /// 标准库锁的 guard 跨 await 会被 clippy 判定为隐患。
    static INTEGRITY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// 构建一个最小 SharedState（共享临时库），供快照测试使用。
    /// `plugins_json` 为 `Some` 时写入该目录的 `plugins.json`（用于验证插件指标为真实读数）。
    fn tmp_state_with(name: &str, plugins_json: Option<&str>) -> (SharedState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(text) = plugins_json {
            std::fs::write(dir.join("plugins.json"), text).unwrap();
        }
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        (state, dir)
    }

    fn tmp_state(name: &str) -> (SharedState, std::path::PathBuf) {
        tmp_state_with(name, None)
    }

    /// 健康快照必须暴露完整性读数，且「校验通过」不得降级。
    #[tokio::test]
    async fn 快照暴露完整性读数且通过时不降级() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state("coder-health-integrity-ok");
        crate::db::clear_integrity_status_for_test(); // 清除覆盖，回落真实缓存（新库已通过校验）
        assert!(state.db.quick_check().unwrap(), "新库应通过完整性校验");
        let snap = snapshot(&state).await;
        assert_eq!(snap["status"], "ok");
        assert_eq!(snap["db"]["ok"], true);
        assert_eq!(
            snap["db"]["integrity_ok"], true,
            "通过的校验必须暴露为 true"
        );
        // 插件指标必须是真实读数（未配置任何插件 → total 恰为 0，不得是缺失/null）
        assert_eq!(snap["plugins"]["total"], 0, "未配置插件时 total 为真实值 0");
        assert_eq!(snap["plugins"]["connected"], 0);
        assert_eq!(snap["plugins"]["idle"], 0);
        assert_eq!(snap["plugins"]["failed"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `messages` 读数必须是**真实值**且随压缩正确变化：压缩只标记 `superseded_by`、
    /// 不删行，因此 `total` 增加（多出摘要行）而 `superseded` 也增加，`bytes` 包含新旧内容。
    ///
    /// 这是「历史只增不减」风险的观测点：物理占用会因回收而回落，只有本读数能反映它。
    #[tokio::test]
    async fn 快照消息读数随压缩变化且为真实值() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state("coder-health-messages");
        crate::db::clear_integrity_status_for_test();
        let s = state.db.create_session(r"D:\tmp\health-msgs").unwrap();

        // 空会话：真实值应为 0（不得是缺失/null）
        let snap0 = snapshot(&state).await;
        assert_eq!(snap0["messages"]["total"], 0, "空库 total 应为真实值 0");
        assert_eq!(snap0["messages"]["superseded"], 0);
        assert_eq!(snap0["messages"]["bytes"], 0);

        // 插入 4 条并压缩前 2 条：total 4+1=5，superseded=2，bytes>0
        let mut ids = Vec::new();
        for text in ["u1", "a1", "u2", "a2"] {
            ids.push(
                state
                    .db
                    .insert_message(&s.id, crate::db::NewMessage::user(text))
                    .unwrap()
                    .id,
            );
        }
        state
            .db
            .apply_compaction(&s.id, "摘要正文", &ids[..2], 2, 100, 10)
            .unwrap();

        let snap = snapshot(&state).await;
        assert_eq!(snap["messages"]["total"], 5, "4 条原文 + 1 条摘要");
        assert_eq!(snap["messages"]["superseded"], 2, "被取代的行数");
        assert!(
            snap["messages"]["bytes"].as_i64().unwrap() > 0,
            "bytes 应统计正文与工具结果: {snap}"
        );
        // 容量趋势信号不得影响健康判定
        assert_eq!(snap["status"], "ok", "仅容量趋势不应降级");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 插件的 `total` 必须是配置条目数的真实读数（而非恒定 0 / 缺失字段）。
    #[tokio::test]
    async fn 快照插件total为真实配置条目数() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state_with(
            "coder-health-plugins-total",
            Some(
                r#"{ "plugins": [
                    { "name": "a", "url": "http://127.0.0.1:1" },
                    { "name": "b", "url": "http://127.0.0.1:1", "enabled": false }
                ] }"#,
            ),
        );
        crate::db::clear_integrity_status_for_test();
        let snap = snapshot(&state).await;
        assert_eq!(
            snap["plugins"]["total"], 2,
            "total 应反映配置条目数（含 disabled）: {snap}"
        );
        // 尚未连接：启用的条目为 idle，禁用条目只计入 total
        assert_eq!(snap["plugins"]["idle"], 1);
        assert_eq!(snap["plugins"]["failed"], 0);
        assert_eq!(snap["status"], "ok", "无失败插件时不应降级");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 插件连接失败必须使健康判定降级——外部 watchdog 据此重启/告警。
    /// 同时验证 `plugins.failed` 与 `total` 为真实读数。
    #[tokio::test]
    async fn 插件失败时快照降级() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state_with(
            "coder-health-plugins-degraded",
            Some(r#"{ "plugins": [ { "name": "bad", "url": "http://127.0.0.1:1" } ] }"#),
        );
        // DB 侧必须正常，否则无法证明降级源于插件失败
        assert!(state.db.health_probe().is_ok());
        crate::db::clear_integrity_status_for_test();
        // 连接前：idle，不降级
        let before = snapshot(&state).await;
        assert_eq!(before["status"], "ok", "连接前不应降级: {before}");
        assert_eq!(before["plugins"]["total"], 1);
        assert_eq!(before["plugins"]["failed"], 0);

        // 端口 1 必然连不上 → failed
        state.plugins.connect_eager().await;
        let after = snapshot(&state).await;
        assert_eq!(
            after["status"], "degraded",
            "插件失败必须降级（路由据此返回 503）: {after}"
        );
        assert_eq!(after["plugins"]["failed"], 1, "failed 为真实读数");
        assert_eq!(after["plugins"]["total"], 1);
        assert_eq!(after["plugins"]["idle"], 0);
        assert_eq!(after["db"]["ok"], true, "降级只因插件失败");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 完整性校验失败必须使健康判定降级——外部 watchdog 据此重启/告警。
    /// 直接置缓存为失败态（`quick_check` 的检测能力已由 db 模块的单测覆盖）。
    #[tokio::test]
    async fn 完整性失败时快照降级() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state("coder-health-integrity-bad");
        // 先确保探针本身正常（避免把「连接失败」误当成本用例要验的「完整性失败」）
        assert!(state.db.health_probe().is_ok());

        crate::db::set_integrity_status_for_test(Some(false));
        let snap = snapshot(&state).await;
        assert_eq!(
            snap["status"], "degraded",
            "完整性失败必须降级（路由据此返回 503）"
        );
        assert_eq!(snap["db"]["integrity_ok"], false);
        assert_eq!(snap["db"]["ok"], true, "探针仍正常，降级只因完整性失败");
        assert_eq!(snap["plugins"]["total"], 0, "插件指标为真实读数");

        // 复原：清除覆盖，避免污染同进程其它测试的读数
        crate::db::clear_integrity_status_for_test();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 「未知」不等于「坏」：完整性读数缺失（null）时不得降级。
    #[tokio::test]
    async fn 完整性未知时不降级() {
        let _guard = INTEGRITY_TEST_LOCK.lock().await;
        let (state, dir) = tmp_state("coder-health-integrity-unknown");
        crate::db::set_integrity_status_for_test(None); // 强制未知读数
        let snap = snapshot(&state).await;
        assert_eq!(snap["status"], "ok", "未知读数不应误判为降级");
        assert!(snap["db"]["integrity_ok"].is_null(), "未知应序列化为 null");
        assert_eq!(snap["plugins"]["total"], 0, "插件指标为真实读数");
        crate::db::clear_integrity_status_for_test(); // 清除覆盖，避免污染同进程其它测试
        let _ = std::fs::remove_dir_all(&dir);
    }
}
