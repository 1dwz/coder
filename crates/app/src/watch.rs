//! MCP / 插件 / 局域网监听 三个周期巡检
//!
//! **这里用 `use crate::*` 而不是 `use super::*`**：本模块声明在 `lib.rs`
//! （library crate 根）下，`crate::` 直接可达根上的条目，与子模块的私有绑定无关。

use crate::*;
/// MCP 配置监测轮询间隔（秒）。
///
/// 远小于人工编辑感知延迟，又足够廉价：每轮只做两次 `metadata`（不读盘、不连网），
/// 仅在指纹变化时才重读并差量对账。
const MCP_WATCH_INTERVAL_SECS: u64 = 5;

/// 插件配置监测轮询间隔（秒）。
///
/// 与 `mcp.json` 同口径：每轮只做一次 `metadata`（不读盘、不连网），
/// 仅在指纹变化时才重读并差量对账 + 重连。取 5 秒让「AI 写完 plugins.json 立刻调用」的
/// 等待短到无感。
const PLUGIN_WATCH_INTERVAL_SECS: u64 = 5;

/// 局域网开关的检查间隔（秒）。
///
/// 判定成本仅为一次 `settings` 主键查询（走 SQLite 主键索引，微秒级），可放心高频。
/// 取 2s：设置页保存后最迟 2 秒内生效，且远小于人类「保存后立刻用手机打开」的间隔。
const LAN_WATCH_INTERVAL_SECS: u64 = 2;

/// 把「每轮做一次的活」挂到常驻任务表并启动。
///
/// 三个巡检任务的脚手架此前逐行相同：注册句柄 → 克隆注册表 → `tokio::spawn` +
/// [`resident::drive`]，循环体每轮拿到一份 `SharedState` 克隆。收在一处后，新增一项只写
/// 循环体——少一步就少一种「忘了注册 → `/api/health` 里看不到它停摆」的沉默故障。
fn spawn_resident<F, Fut>(state: &SharedState, name: &'static str, interval_secs: u64, mut body: F)
where
    F: FnMut(SharedState) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    let handle = state.residents.register(name, interval_secs);
    let registry = state.residents.clone();
    let initial = state.clone();
    tokio::spawn(async move {
        resident::drive(registry, handle, move || body(initial.clone())).await;
    });
}

/// 局域网开关的**唯一持有者**：常驻任务，按固定间隔读取 `lan_enabled` 并就地切换监听器。
///
/// 为何需要：`lan_enabled` 原先只在进程启动时读一次，设置页保存后必须重启服务器才生效。
/// 对 7x24 不重启的服务（见 `.coder/rules/7x24服务器标准.md`）而言，这等于「配置改了但不生效」，
/// 且用户无任何提示。本任务使该开关成为**活配置**。
///
/// 切换方式：在同一次改动内完成「解绑旧地址 → 绑定新地址 → 交换共享监听器」。
/// 因为 accept 循环每轮从共享句柄取当前 listener，交换后下一轮 accept 即用新地址，
/// 不会出现两个监听器抢同一端口，也不会出现「旧监听器仍持有端口、新地址绑不上」。
///
/// # 防火墙规则也只在这里施加（唯一权威写点）
///
/// 此前 `routes/settings.rs` 在保存开关时**另外**起一个线程调 `apply_lan_firewall`，
/// 与本任务的那一次成对并发：两个 `netsh advfirewall` 同时操作同名规则，谁后落地谁说了算，
/// 而 `netsh` 的输出被忽略，于是「开关拨了、规则却是反的」这种情况既不会报错也不会被察觉。
/// 现在 HTTP 路由只写 settings，规则由本任务按「想要的状态 vs 当前状态」收敛——天然幂等。
///
/// 失败处理（关键：不能让开关卡在不可用态）：
/// - 新地址绑定失败（如端口被别的进程占用）→ **保持旧监听器不动**，记录错误并在下一轮重试；
///   绝不先解绑再绑定，否则一次失败就会让服务彻底不可达。
/// - 防火墙规则同步失败只记日志（需要管理员权限，见 [`apply_lan_firewall`]）。
///
/// 单轮读取/切换失败只记录并跳过，循环继续；真 panic 由 [`resident::drive`] 隔离
/// （该守卫的 `current` 跨轮持有，若被 panic 打断而丢掉，表现会是「开关拨了没反应」）。
pub(crate) fn spawn_lan_supervisor(state: SharedState, port: u16, initial: bool) {
    // 共享监听器：`serve_swappable` 每轮从它取「当前」监听器，本任务负责替换。
    let listener = lan_listener();
    // `current` 必须放在 `Arc<AtomicBool>` 里跨轮共享：`drive` 的闭包每轮返回一个
    // `async move` 块，而 `bool` 是 `Copy` 的——把状态留在闭包局部变量里会被每轮的
    // 异步块**拷贝一份**，块内的写入下一轮就看不见了（结果：每轮都重新 bind 一次）。
    let current = Arc::new(std::sync::atomic::AtomicBool::new(initial));
    spawn_resident(
        &state,
        RESIDENT_LAN_SUPERVISOR,
        LAN_WATCH_INTERVAL_SECS,
        move |state| {
            let listener = listener.clone();
            let current = current.clone();
            async move {
                use std::sync::atomic::Ordering;
                let want = state
                    .db
                    .get_setting("lan_enabled")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1");
                if want == current.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let addr = lan_bind_addr(port, want);
                match tokio::net::TcpListener::bind(&addr).await {
                    Ok(next) => {
                        // 先装新监听器、再解绑旧地址：新地址此前未被占用（bind 成功即证明），
                        // 因此交换点之后 accept 立即走新地址，不存在「两头都断」的窗口。
                        *listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
                        current.store(want, Ordering::Relaxed);
                        let port = server_port();
                        let apply = want;
                        tokio::task::spawn_blocking(move || apply_lan_firewall(port, apply));
                        if want {
                            tracing::info!(
                                "局域网访问已开启（即时生效，无需重启）: http://0.0.0.0:{port}"
                            );
                        } else {
                            tracing::info!("局域网访问已关闭（即时生效，仅监听 127.0.0.1）");
                        }
                    }
                    Err(e) => {
                        // 保持旧监听器可用，下一轮重试；不得让一次失败把服务变成不可达。
                        // 同时把它当成「本轮没干成」上报：这是用户能看见的异常
                        //（开关拨了却没反应），而不只是一个日志行——但**不**算停摆，
                        // 重启修不好一个被占用的端口（见 `resident::drive` 的三种结局）。
                        tracing::warn!(
                            addr = %addr,
                            err = %e,
                            "切换监听地址失败（端口可能被占用），保持当前监听不变，稍后重试"
                        );
                        return Err(format!("切换监听地址失败（{addr}）: {e}"));
                    }
                }
                Ok(())
            }
        },
    );
}

/// 共享监听器类型：`None` 表示尚未安装（启动早期）。
///
/// 用 `Arc<Mutex<Option<..>>>` 而非裸 `TcpListener`：`main` 安装首个监听器后，
/// supervisor 需要**在运行期整体替换**它才能让局域网开关立即生效。
pub(crate) type LanListener = Arc<std::sync::Mutex<Option<tokio::net::TcpListener>>>;

/// 进程级共享监听器句柄。用 `OnceLock` 而非在 `main` 里层层传参：
/// accept 循环与开关切换者需要同一份句柄，而两者都活在 `tokio::spawn` 的任务里。
static LAN_LISTENER: std::sync::OnceLock<LanListener> = std::sync::OnceLock::new();

/// 取出（首次调用时创建）共享监听器句柄。
pub(crate) fn lan_listener() -> LanListener {
    LAN_LISTENER
        .get_or_init(|| Arc::new(std::sync::Mutex::new(None)))
        .clone()
}

/// 启动 MCP 配置监测任务：周期检查全局与**每个已登记工作区根**的 `mcp.json` 指纹，
/// 变化即热重载；同轮把根注册表收敛到「活跃根集合」（登记新根、回收无引用的根）。
///
/// 为何必须有：MCP 配置原先只在进程启动时读一次，外部新增/编辑/恢复 `mcp.json`
/// （例如误删后找回）时运行中的进程毫无感知，必须重启才能生效——对 7x24 不重启的
/// 服务器等于配置永久漂移。本任务使配置文件成为“活”配置。
///
/// **根集合每轮从 DB 重算**（[`active_roots`]），不累积：历史工作区若一直留在内存里，
/// 每个根都占着一批 MCP 连接，那是随会话数单调增长的无界内存。
///
/// 单轮失败（文件被占用、权限、JSON 损坏等）由 `reload_if_changed` 自己记日志并刷新指纹，
/// 不会每轮重复触发；真 panic 由 [`resident::drive`] 隔离并计入 `/api/health` 读数
/// ——热重载停摆的表现是「改了配置却不生效」，没有读数时完全无法与「配置写错了」区分。
pub(crate) fn spawn_mcp_watch(state: SharedState) {
    spawn_resident(
        &state,
        RESIDENT_MCP_WATCH,
        MCP_WATCH_INTERVAL_SECS,
        |state| {
            async move {
                // 每轮重算活跃根：它由「有活跃任务的会话 cwd ∪ 置顶工作区」决定，
                // 不是增量追加的集合（追加就会随历史增长）。
                let active = mcp::active_roots(&state.db);
                match state.mcp.reload_if_changed(&active).await {
                    Some(outcome) if outcome.has_changes() => {
                        tracing::info!(
                            added = outcome.added.len(),
                            changed = outcome.changed.len(),
                            removed = outcome.removed.len(),
                            "MCP 配置文件变化，已热重载"
                        );
                    }
                    Some(_) => tracing::debug!("MCP 配置文件指纹变化但条目无差异"),
                    None => {}
                }
                // 单个 server 的连接失败属于「外部能力缺一块」，由 `mcp` 分区自己报；
                // 本轮的职责（指纹对账 + 热重载）已经完成，所以总是 `Ok`。
                Ok(())
            }
        },
    );
}

/// 插件配置监测任务：周期检查 `plugins.json` 的指纹，变化即热重载。
///
/// 为何必须有：插件配置原先只在进程启动时读一次，外部新增/编辑/恢复 `plugins.json` 时
/// 运行中的进程毫无感知，必须重启才能生效——对 7x24 不重启的服务器等于配置永久漂移。
///
/// 更关键的用途（AI 自举）：**让 AI 能自己给自己写插件**。AI 可以
/// ① 起一个本地 HTTP 插件服务器（实现 `GET /manifest` + `POST /tools/<t>/invoke`）；
/// ② 写 `plugins.json` 指向它；③ 不重启就获得 `ex__<name>__<tool>` 工具并能立刻调用调试；
/// ④ 改插件代码/改 url/改 vars 后同样无需重启即生效。整条闭环不需要人工介入。
///
/// 单轮失败的处理与读数口径同 [`spawn_mcp_watch`]。
pub(crate) fn spawn_plugin_watch(state: SharedState) {
    spawn_resident(
        &state,
        RESIDENT_PLUGIN_WATCH,
        PLUGIN_WATCH_INTERVAL_SECS,
        |state| async move {
            if let Some(outcome) = state.plugins.reload_if_changed().await {
                if outcome.has_changes() {
                    tracing::info!(
                        added = outcome.added.len(),
                        changed = outcome.changed.len(),
                        removed = outcome.removed.len(),
                        "插件配置文件变化，已热重载"
                    );
                } else {
                    tracing::debug!("插件配置文件指纹变化但条目无差异");
                }
            }
            // 同 `spawn_mcp_watch`：本轮的对账已完成，单个插件连不上由 `plugins` 分区报。
            Ok(())
        },
    );
}
