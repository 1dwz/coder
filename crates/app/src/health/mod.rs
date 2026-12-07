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
    let now = crate::clock::unix_secs();
    let _ = START_SECS.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
}

/// 已运行秒数；尚未记录时返回 0。
fn uptime_secs() -> u64 {
    let start = START_SECS.load(Ordering::Relaxed);
    if start == 0 {
        return 0;
    }
    let now = crate::clock::unix_secs();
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
    // SAFETY: `PROCESS_MEMORY_COUNTERS` 是 POD，`zeroed()` 合法；按文档先写 `cb`（结构体
    // 大小）再交给 `GetProcessMemoryInfo`，它只写结构体内部、不持有指针。
    // `GetCurrentProcess()` 返回伪句柄，不需要关闭。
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

/// 编译期构建标识（`crates/app/build.rs` 写入 `CODER_BUILD`）：`git short sha[+dirty]`，
/// 无 git 环境退化为编译时间戳。
///
/// **前后端同源**：前端构建用同一条 git 命令算出自己的 `__BUILD__`，与
/// `/api/health.frontend_build` 不等就提示「新版本已部署 · 刷新」。
/// 为什么不是运行期算：运行期算出来的是「当前仓库状态」，而这里要回答的是
/// 「这个二进制是什么时候编的」——看门狗重启后浏览器仍持旧 bundle 的场景，
/// 正需要这个区别。
pub fn build_id() -> &'static str {
    option_env!("CODER_BUILD").unwrap_or("dev")
}
/// `/api/health` 里失败条目的展示上限。
///
/// 两个上限都必须有：`/api/health` 被看门狗**高频轮询**，而失败原因可能是整段 stderr
/// （子进程启动失败会带上命令行与环境）；不设限等于让一条报错撑大每一次读数。
/// 截断标记 `…` 明确告诉读者后面还有内容，不要伪装成完整原因。
const FAILED_DETAIL_MAX: usize = 20;
const FAILED_REASON_MAX_CHARS: usize = 200;

/// 把 `(名称, 原因)` 摊成 JSON 数组，带上限（顺序由调用方保证稳定）。
fn failed_detail(items: Vec<(String, String)>) -> serde_json::Value {
    let list: Vec<serde_json::Value> = items
        .into_iter()
        .take(FAILED_DETAIL_MAX)
        .map(|(name, error)| {
            let mut reason: String = error.chars().take(FAILED_REASON_MAX_CHARS).collect();
            if error.chars().count() > FAILED_REASON_MAX_CHARS {
                reason.push('…')
            }
            serde_json::json!({ "name": name, "error": reason })
        })
        .collect();
    serde_json::Value::from(list)
}

/// MCP 失败条目：在 `(名称, 原因)` 之上多给一个 **`kind`**。
///
/// 为什么不能只给原因串：人要看的是「该做什么」——`permanent` = 改配置（可执行文件不存在 /
/// 缺字段），`transient` = 下一轮重连可能就好。原因串本身答不了这个问题，
/// 得靠人从一长串 `connection closed` 里猜。
fn mcp_failed_detail(
    items: Vec<(String, String, crate::mcp::McpFailureKind)>,
) -> serde_json::Value {
    let list: Vec<serde_json::Value> = items
        .into_iter()
        .take(FAILED_DETAIL_MAX)
        .map(|(name, error, kind)| {
            let mut reason: String = error.chars().take(FAILED_REASON_MAX_CHARS).collect();
            if error.chars().count() > FAILED_REASON_MAX_CHARS {
                reason.push('…')
            }
            serde_json::json!({
                "name": name,
                "error": reason,
                "kind": kind.as_str(),
            })
        })
        .collect();
    serde_json::Value::from(list)
}

/// 健康自省快照（JSON）。`/api/health` 直接返回。
///
/// `status` 回答的是**一个**问题：**这个进程还能不能对外服务、要不要重启它**。
/// `ok` = 能；`degraded` = 不能（DB 探针失败 / 完整性校验未通过 / 常驻任务停摆），
/// 路由据此返回 503。**外部能力缺失（MCP / 插件连不上）不算**——理由见下面的判据分族。
///
/// 降级时 `degraded_because` 给出**触发的判据码**（`db_probe_failed` /
/// `integrity_check_failed` / `resident_stalled`），正常时是空数组。加它是因为一个光秃秃的
/// `"degraded"` 答不了「该做什么」：DB 探针失败要立刻查数据路径，常驻任务停摆要看是哪个循环死了。
///
/// **为什么 MCP / 插件失败不在这份清单里**（2026-12 修正，本机真实事故）：
/// 判据码分两族，只有第一族能进 `status`——
/// - **进程可用性**（`db_probe_failed` / `integrity_check_failed` / `resident_stalled`）：
///   坏了就是「活着但不可用」，重启进程是有意义的处方（或重启后仍坏 → 报警）。
/// - **外部能力缺失**（MCP / 插件连不上）：进程本身**完全可用**——HTTP、DB、SSE、任务都在跑，
///   坏的是我们自己起的一个子进程 / 一个外部 HTTP 服务。重启进程对它是**错误处方**：
///   重启既修不好外部程序，还会打断正在跑的任务。
///
/// 第一版的错误是把两族都压进 `status`，于是本机出现过这样的死局：一个 `lazy` MCP server
/// 被按需连接过一次、握手失败（`connection closed`），此后**没有任何自动重试路径**
/// （`connect::ensure_eager_connected` 只重试 eager），`status` 就永远停在 `degraded`——
/// 界面顶部那条「后端降级：mcp_failed」挂了 95 分钟，而进程一切正常。它不会自愈、
/// 重启也白搭，唯一效果是训练用户忽略**所有**降级提示。
/// 可见性没有丢：谁失败了、为什么、是永久还是瞬态，仍由 `mcp` / `plugins` 分区的
/// `failed` / `failed_detail` 与 `GET /api/mcp/servers` 点名；外部监控要盯外部能力就读那两个读数，
/// **不要**拿 HTTP 状态码当「MCP 是否健康」的代理。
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
    let ask = state.tools.ask_registry().stats();
    let (mcp_total, mcp_connected, mcp_idle, mcp_failed) = state.mcp.health_stats().await;
    let (plugins_total, plugins_connected, plugins_idle, plugins_failed) =
        state.plugins.health_stats().await;
    // 「哪一个失败了」比「有几个失败了」有用：计数只能触发告警，名字才回答得了问题。
    // MCP 侧连失败种类一起给（永久 = 改配置 / 瞬态 = 再等等），插件侧不需要这个区分
    // （插件是 HTTP，连不上几乎总是「服务没起」，重试本来就有意义）。
    let mcp_failed_detail = mcp_failed_detail(state.mcp.failed_details().await);
    let plugins_failed_detail = failed_detail(state.plugins.failed_summaries().await);
    // 失败**能不能自己好**：永久失败（配置指向不存在的可执行文件）重连一万次也一样，
    // 瞬态失败（握手超时、子进程崩了一次）下一轮可能就好。两者的可执行动作完全不同
    // ——「改配置」 vs 「再等等」——所以 `failed_detail[].kind` 必须分开给。
    let (mcp_permanent, mcp_transient) = state.mcp.failure_kinds().await;
    // **只收「进程可用性」判据**（见 `snapshot` 的文档：外部能力缺失属于另一族）。
    // `mcp.failed` / `plugins.failed` 照旧如实报在各自分区里，但它们不进 `status`：
    // 一个按需加载的外部工具没连上，既不需要、也不能靠重启这个进程解决，
    // 而 `status` 与 HTTP 503 是同一件事——那是给「重启 / 不重启」的回答。
    let mut reasons: Vec<&'static str> = Vec::new();
    if !db_ok {
        reasons.push("db_probe_failed");
    }
    if integrity == Some(false) {
        reasons.push("integrity_check_failed");
    }
    // 常驻任务停摆也必须降级（见 `resident` 模块）：周期维护 / MCP 热重载 /
    // 插件热重载 / 局域网监听一旦静默死掉，服务「活着」但已不再回收磁盘、
    // 不再感知配置变化 —— 只看 uptime 与 rss 完全看不出来，而外部 watchdog
    // 该不该重启这个进程恰好只取决于这件事。
    let (residents, residents_omitted) = state.residents.snapshot();
    if residents.iter().any(|r| r.stalled) {
        reasons.push("resident_stalled");
    }
    let degraded = !reasons.is_empty();
    // 外部能力（MCP / 插件）的失败**只**报在各自的 `mcp` / `plugins` 分区（`failed` +
    // `failed_detail` 点名），这里不另造一个汇总布尔：那是同一件事实的第二个作者。
    // 要盯外部能力的外部监控直接读 `mcp.failed` / `plugins.failed`，
    // **不要**拿 `status` / HTTP 状态码当它的代理——那两件东西回答的不是同一个问题。
    // 最近一次 LLM 调用：**被动**记录的真实结果，不参与 `status` 判定。
    // 两条理由：① 它是历史事实而不是当前状态 —— 一次失败会一直留在这里直到被下一次成功
    //   盖掉，拿它判 degraded 会让体检页在上游早已恢复之后仍长期报红；
    // ② 主动探测在这里给不出可信答案 —— 实测上游 chat 连续报错时 `GET /v1/models` 仍返回 200，
    //   探测会把红说成绿。宁可只报告「上一次真的发生了什么」。
    let last_llm = crate::llm::last_llm_call();
    // 日志落盘的降级读数（进程级静态量，见 `logging::disk_sink`）。
    let log_disk = crate::logging::disk_sink();
    let llm_age_secs = last_llm.as_ref().and_then(|c| {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        now_ms.checked_sub(c.at_unix_ms).map(|ms| ms / 1000)
    });
    json!({
        "status": if degraded { "degraded" } else { "ok" },
        // 到底是**哪一条**判据让 `status` 变成 `degraded`（只有进程可用性那一族会出现在这里）。
        // 只有 `status: "degraded"` 的体检报告等于没报告：数据路径坏了、后台维护死光了、
        // 完整性校验没过——三件该做的事完全不同。
        // 计数不在这里重复报一遍 —— 它们已在各自分区（`db.ok` / `mcp.failed` / `plugins.failed`）。
        "degraded_because": reasons,
        // 构建标识（ADR-19）：前端与后端用**同一条 git 命令**算，前端每 60s 比一次。
        // 为什么必须有：看门狗重启后浏览器仍持旧 bundle，症状是「新功能没出现」而界面上
        // 没有任何提示（本仓已发生过多次「部署了但看不出」）。只增这一个字段，其余不动。
        "frontend_build": build_id(),
        // 服务端版本（`Cargo.toml` 的 `version`，唯一来源）。
        // 与 `frontend_build` 分工：那个回答「部署的是哪次提交」，这个回答「跑的是哪个发版」。
        // 1.0 起重启健康检查的人都该能一眼看出「装的是不是我要的那版」。
        "version": env!("CARGO_PKG_VERSION"),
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
            // 最近一次「schema 版本不符 → 归档并重建」留下的副本时间戳（null = 从未重建）。
            // 重建是成功路径，只有这一条读数能让「会话怎么全没了」在界面上直接可查；
            // 旧数据在 `<数据目录>/data.db.rebuild-<该时间戳>` 里。见 `docs/CONFIGURATION.md` §8.1。
            "last_rebuild_stamp": forensic.last_rebuild_stamp,
            // 最近一次就地迁移前的回滚副本（null = 从未迁移）。数据仍在活库里；
            // 副本在 `<数据目录>/data.db.premigrate-<该时间戳>`。与 rebuild 区分：那是历史已弃。
            "last_premigrate_stamp": forensic.last_premigrate_stamp,
            // 当前库结构版本（null = 读不出来，不得压成 0）。
            "schema_version": forensic.schema_version,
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
            "total": msgs.as_ref().map(|m| m.total),
            "superseded": msgs.as_ref().map(|m| m.superseded),
            "bytes": msgs.as_ref().map(|m| m.bytes),
            // 图片 base64 的合计，与 `bytes` **分开**报：混在一起就看不出「库是被图片撑大的」。
            // 实测两次全屏截图写入 9.97 MB，而同期 `bytes` 只有 35 KB。
            // 回收上限：每会话只保留最近若干张工具图片（`db::TOOL_IMAGE_KEEP_LAST`），
            // 用户上传的图不在回收范围内。
            "images_bytes": msgs.as_ref().map(|m| m.images_bytes),
        },
        "runs": {
            // 内存活跃 entry 数：长期运行下持续上涨即 entry 未释放
            "active_entries": state.runs.active_count(),
            // 待执行队列深度（全局）：队列堆积（如 promote 卡住）的唯一全局信号，
            // 供外部 watchdog 观测，不必逐会话翻。
            "queued_total": state.db.queued_total().ok(),
        },
        "tasks": {
            // 后台任务注册表规模（有界，见 TaskManager::retain_recent）
            "total": tasks_total,
            "running": tasks_active,
        },
        "ask": {
            // 挂起中的用户提问（ask_user_question 的等待数）：有界（`ask::MAX_PENDING_ASKS`）。
            // 7x24 运行下必须可见：长期 >0 说明有人在界面上一直没作答（或卡片没渲染出来，
            // 例如前端缺了提问卡），而那个 run 会一直占着会话的活跃位直到超时。
            // `answered_total` 是单调计数，只看趋势用（判断投递通道是否真的在工作）。
            "pending": ask.pending,
            "answered_total": ask.answered_total,
        },
        "logging": {
            // 落盘日志的状态（`coder.log` 是否还在写）。
            //
            // 为何必须有：写文件失败时实现会降级为「只进 stdout」，而看门狗拉起的进程
            // stdout 无处可去——降级期间**所有日志都丢**，恰好是事故窗口最需要它的时刻。
            // 没有这个分区，「日志里查不到原因」与「事故没日志」无法区分。
            // `disk_ok=false` 表示当前没有可写的日志文件：`degraded_since_ms` 是起点，
            // `reopens` 单调增长、证明恢复真的发生过（实现每 `retry_after_secs` 重试一次开文件，
            // 跨天轮转成功也会让它增长）。
            // **不影响 `status`**：日志丢了进程仍然可用，重启也修不好一个被占用的文件。
            "disk_ok": log_disk.disk_ok,
            "degraded_since_ms": log_disk.degraded_since_ms,
            "failed_writes": log_disk.failed_writes,
            "reopens": log_disk.reopens,
            "retry_after_secs": crate::logging::REOPEN_AFTER_SECS,
        },
        "residents": {
            // 常驻后台任务的存活读数。
            //
            // 为何必须有：这四个循环（周期维护 / MCP 热重载 / 插件热重载 / 局域网监听）
            // 原先都是裸 `tokio::spawn(loop { … })`，一次 panic 就永久停摆，而 `/api/health`
            // 仍报 ok、`uptime_secs` 照样增长。「活着但不可用」是 7x24 标准里要求必须
            // 被健康端点反映的状态，而这是唯一能回答「后台还在干活吗」的读数。
            //
            // 判读：`panics > 0` = 至少有一轮没干成事（已被自愈接住，值得看 last_panic）；
            // `stalled = true` = 已连续三倍间隔没成功完成，会被汇总成 `resident_stalled` 降级。
            "total": state.residents.len(),
            // 超上限时的省略数（读数面板上「少一行」最容易骗人，必须报出来）
            "omitted": residents_omitted,
            "list": residents,
        },
        "mcp": {
            // MCP server 规模与连接状态：反映「MCP 活着但全不可用」这类半死状态。
            // total 为配置条目数（含 disabled），connected/idle/failed 为运行时计数。
            // **`failed > 0` 不影响 `status`**（见 `snapshot` 的判据分族）：它是「外部能力缺一块」，
            // 不是「进程坏了」。要盯它就看这个读数，别去看 HTTP 状态码。
            "total": mcp_total,
            "connected": mcp_connected,
            "idle": mcp_idle,
            "failed": mcp_failed,
            // 失败按「能不能自愈」拆开：`failed_permanent` = 改配置才有用（可执行文件不存在 /
            // 配置缺字段），`failed_transient` = 下一轮重连可能就好。两者之和恒于 `failed`
            // （这是拆分数，不是另一份计数口径）。
            "failed_permanent": mcp_permanent,
            "failed_transient": mcp_transient,
            // 失败的是**哪一个**、为什么：只有计数时人还得去翻启动日志。
            "failed_detail": mcp_failed_detail,
        },
        "plugins": {
            // 插件（`ex__<plugin>__<tool>`）规模与连接状态。total 为配置条目数（含 disabled）；
            // connected/idle/failed 只统计启用条目。与 `mcp` 同一口径：`failed > 0` 不改 `status`。
            "total": plugins_total,
            "connected": plugins_connected,
            "idle": plugins_idle,
            "failed": plugins_failed,
            "failed_detail": plugins_failed_detail,
        },
        "llm": {
            // null = 本次进程还没调用过 LLM（不等于「好的」，也不等于「坏的」）。
            // mode 区分「非流式一整次」与「流式的建立阶段」：后者的正文失败发生在通道里，
            // 建立成功不代表整轮成功。
            "last_call": last_llm,
            "age_secs": llm_age_secs,
        },
        // models.dev 模型目录缓存（设置页自动填充的上游事实源）。
        // 不参与 `status` 判定：它只是一份**可选**的便利数据 —— 拉不到时用户手填
        // 一样能配好模型，把它接进降级判据会让离线环境永远报红。
        "catalog": state.catalog.health_json(),
    })
}

#[cfg(test)]
mod tests;
