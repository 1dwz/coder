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

/// 健康自省快照（JSON）。`/api/health` 直接返回。
///
/// `status` 为总判定：`ok` = HTTP、DB 探针、完整性校验与外部工具（MCP / 插件）均正常；
/// `degraded` = HTTP 活着但 DB 探针失败、完整性校验未通过，**或 MCP / 插件存在连接失败**
/// （前者对外服务大多会 500，后者数据已不可信/工具集残缺，外部 watchdog 都应据此重启或告警）。
///
/// 降级时 `degraded_because` 给出**触发的判据码**（`db_probe_failed` /
/// `integrity_check_failed` / `mcp_failed` / `plugins_failed`），正常时是空数组。
/// 加它是因为一个光秃秃的 `"degraded"` 会把两件性质完全不同的事长得一样：
/// 「DB 探针失败」= 数据路径坏了，必须立刻处理；「某个外部 MCP 没连上」= 少一批工具，
/// 进程本身好好的（配置里指向一个本机不存在的可执行文件时，它会**永远**停在 degraded）。
/// 而「要不要重启这个进程」恰恰只取决于这两者的区分。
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
    // 快照读数取不到（表还没建/库不可用）时报 null，不能让 /api/health 因此 500。
    let snaps = state.db.snapshot_stats().ok();
    // -wal 显著大于主库 = 已提交数据主要停留在未合并的 WAL 中，暴露面偏大。
    // 只作可见性信号，不参与 status 判定：维护任务会把 WAL 压回主库，属可自愈的瞬态。
    let wal_dominant = db_ok && disk.wal_bytes > disk.main_bytes && disk.main_bytes > 0;
    let (tasks_total, tasks_active) = state.tools.task_stats();
    let ask = state.tools.ask_registry().stats();
    let (mcp_total, mcp_connected, mcp_idle, mcp_failed) = state.mcp.health_stats().await;
    let (plugins_total, plugins_connected, plugins_idle, plugins_failed) =
        state.plugins.health_stats().await;
    // 「哪一个失败了」比「有几个失败了」有用：计数只能触发告警，名字才回答得了问题。
    let mcp_failed_detail = failed_detail(state.mcp.failed_summaries().await);
    let plugins_failed_detail = failed_detail(state.plugins.failed_summaries().await);
    // MCP / 插件失败即降级：「配置了但连不上」是能力缺失（工具集残缺），
    // 且不会自行恢复，必须让 watchdog 可见。idle/lazy 未连不算 failed。
    let mut reasons: Vec<&'static str> = Vec::new();
    if !db_ok {
        reasons.push("db_probe_failed");
    }
    if integrity == Some(false) {
        reasons.push("integrity_check_failed");
    }
    if mcp_failed > 0 {
        reasons.push("mcp_failed");
    }
    if plugins_failed > 0 {
        reasons.push("plugins_failed");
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
    // 最近一次 LLM 调用：**被动**记录的真实结果，不参与 `status` 判定。
    // 两条理由：① 它是历史事实而不是当前状态 —— 一次失败会一直留在这里直到被下一次成功
    //   盖掉，拿它判 degraded 会让体检页在上游早已恢复之后仍长期报红；
    // ② 主动探测在这里给不出可信答案 —— 实测上游 chat 连续报错时 `GET /v1/models` 仍返回 200，
    //   探测会把红说成绿。宁可只报告「上一次真的发生了什么」。
    let last_llm = crate::llm::last_llm_call();
    let llm_age_secs = last_llm.as_ref().and_then(|c| {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        now_ms.checked_sub(c.at_unix_ms).map(|ms| ms / 1000)
    });
    json!({
        "status": if degraded { "degraded" } else { "ok" },
        // 到底是**哪一条**判据触发了降级。只有 `status: "degraded"` 的体检报告等于没报告：
        // 「DB 探针失败」（数据路径坏了，必须立刻处理）与「一个外部 MCP 没连上」（少一批工具，
        // 进程本身好好的）在这里长得一模一样，而「该不该重启」只取决于这个区分。
        // 计数不在这里重复报一遍 —— 它们已在各自分区（`db.ok` / `mcp.failed` / `plugins.failed`）。
        "degraded_because": reasons,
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
            "total": msgs.as_ref().map(|m| m.total),
            "superseded": msgs.as_ref().map(|m| m.superseded),
            "bytes": msgs.as_ref().map(|m| m.bytes),
            // 图片 base64 的合计，与 `bytes` **分开**报：混在一起就看不出「库是被图片撑大的」。
            // 实测两次全屏截图写入 9.97 MB，而同期 `bytes` 只有 35 KB。
            // 回收上限：每会话只保留最近若干张工具图片（`db::TOOL_IMAGE_KEEP_LAST`），
            // 用户上传的图不在回收范围内。
            "images_bytes": msgs.as_ref().map(|m| m.images_bytes),
        },
        "snapshots": {
            // 文件快照镜像的规模——「撤销上一条任务的改动」这项能力还有多少可用。
            // 必须单独读数：预算淘汰是静默的，只看数据目录大小说不清是被预算清空了
            // 还是本来就没改过文件（与 messages.images_bytes 同一教训：不可观测=没有回收）。
            // 上界：单文件 32 MB、总量 512 MB（`snapshots::SNAPSHOT_BUDGET_BYTES`）。
            "count": snaps.as_ref().map(|(c, _)| *c),
            "bytes": snaps.as_ref().map(|(_, b)| *b),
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
        "subagents": subagents_health(),
        "goal_draft": {
            // 挂起中的目标草稿审批数：有界（`goal::draft::MAX_PENDING_DRAFTS`）。
            //
            // 为何要看它：草稿轮会**阻塞**等审批，而它的超时是 180 秒——长期有值不等于故障
            // （人正在看），但与 `ask.pending` 一起看就能区分「界面没渲染出卡片」与
            // 「人只是慢」。两者都是长期结构，上限也都在代码里写死。
            "pending": state.tools.draft_registry().pending(),
        },
        "autopilot": {
            // 终态任务行数：超过保留上限（100）说明周期回收未生效，磁盘会无界增长。
            // 查询失败序列化为 null（「读不到」≠「0 条」，不得把故障伪装成健康值）。
            "terminal_tasks": crate::autopilot::terminal_task_count(&state.db),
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
            "total": mcp_total,
            "connected": mcp_connected,
            "idle": mcp_idle,
            "failed": mcp_failed,
            // 失败的是**哪一个**、为什么：只有计数时人还得去翻启动日志。
            "failed_detail": mcp_failed_detail,
        },
        "plugins": {
            // 插件（`ex__<plugin>__<tool>`）规模与连接状态。total 为配置条目数（含 disabled）；
            // connected/idle/failed 只统计启用条目，failed > 0 时 status 为 degraded。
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

/// 子代理的并发读数：全局闸门的 `(上限, 占用, 排队)`。
///
/// 为何必须有：`subagent::MAX_CONCURRENCY` 是**每批次**的闸门，N 个任务各派一批就是
/// `5 × N` 个并发子代理，而在这之前 `/api/health` 里**一个数都看不到**——
/// 「全进程同时跑着 60 个子代理」与「一个都没跑」长得完全一样。
/// 这是 7x24 标准里「有界性必须可观测」的直接要求。
///
/// 为何不返回 `null`：闸门恒存在（`OnceLock` 首次访问即建），读不到的情形不存在；
/// 这里的 0 是真实的 0，不是「读不到」。这与 `db.active_runs` 刻意保留
/// `Option` 的理由相反——那个查库会失败，这个只是读内存计数。
fn subagents_health() -> serde_json::Value {
    let (limit, in_use, waiting) = crate::subagent::global_gate_stats();
    json!({
        // 上限（经设置键 `subagent_max_concurrency` 可调，钳制在 1..=64）
        "limit": limit,
        // 当前真正在执行 runner 的子任务数（退避等待期不占槽）
        "in_use": in_use,
        // 排队等全局槽的子任务数：持续 >0 说明上限偏小或上游变慢
        "waiting": waiting,
        // 每批次的闸门上限：与 limit 分开报，否则看不出「单批有界、全进程无界」这个区别
        "per_batch_limit": crate::subagent::MAX_CONCURRENCY,
    })
}

/// 首次访问时惰性记录起点（幂等）。测试用。
#[cfg(test)]
fn ensure_started() {
    mark_start();
}

#[cfg(test)]
mod tests;
