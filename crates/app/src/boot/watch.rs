//! MCP / 插件 / 局域网监听 三个周期巡检
//!
//! 本模块是 `boot` 的子模块：`use super::*` 取上级导入的子系统条目与兄弟模块函数。

use super::*;

use std::sync::Arc;

use crate::platform::state::SharedState;

use std::sync::atomic::{AtomicBool, Ordering};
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

/// 把「一次可能很慢的重载」从心跳轮里挪出去。
///
/// # 为什么必须挪（不是优化）
///
/// 对账里的 `connect_many` 会 `await` 握手：单 server 默认超时 30s
/// （`mcp/config.rs` / `plugins::DEFAULT_CONNECT_TIMEOUT`），而 `requestTimeoutMs: 0`
/// 时**根本没有上界**。`resident` 的停摆判据是 `age > interval × 3`，而这两个 watch 的
/// 间隔是 5s（阈值 15s）——一次慢握手就让心跳判 `stalled` → `/api/health` 降级 →
/// 外部看门狗按「重启我」处置，**打断正在跑的任务**。
///
/// 这与「外部能力缺失不得算进 status」是同一条道理：连接慢是外部的事，进程本身可用。
/// 心跳轮因此只做两件事：查标志、起任务。
///
/// `busy` 的语义：`true` = 上一次重载还没跑完，本轮直接跳过（代价只是晚一次生效，
/// 5s 后再来）。清标志走 [`BusyGuard`] 的 `Drop`——**含 panic 退出**
/// （`resident::drive` 只隔离循环体的 panic，看不见这里起的任务；标志卡在 true
/// 等于热重载永久停摆）。
/// 单次重载的**上界**：超过就中止本次、下一轮重试。
///
/// 为何必须有上界（而不是「不限时就等着」）：`requestTimeoutMs: 0` 是合法的「不限时」，
/// 而它一旦在握手阶段既不回包也不断开，`busy` 就永远为 `true` —— 热重载与根回收
/// （`prune_roots` 只挂在 `reload_if_changed` 上）一起永久停摆，而 `/api/health` 的读数全绿：
/// 心跳轮本身每轮都 `Ok`。取 300s：远大于「多个 server 串行、每个 30s 默认超时」的正常最坏
/// 情况，又能让停摆在 5 分钟内自愈。
const RELOAD_DEADLINE_SECS: u64 = 300;

#[cfg(test)]
fn detach_round<F>(busy: std::sync::Arc<AtomicBool>, job: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    detach_round_with(
        busy,
        job,
        std::time::Duration::from_secs(RELOAD_DEADLINE_SECS),
        None,
    );
}

/// [`detach_round`] 的实现（上界可变，供测试用毫秒级阀值；可带常驻登记句柄记录 panic）。
fn detach_round_with<F>(
    busy: std::sync::Arc<AtomicBool>,
    job: F,
    max: std::time::Duration,
    track: Option<(
        Arc<crate::platform::resident::ResidentRegistry>,
        crate::platform::resident::ResidentHandle,
    )>,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let _guard = BusyGuard(busy);
        // 多套一层 `spawn` 才能拿到「panic 与否」的结论：调用方在心跳轮里，不能 `await`
        // 任何句柄（那正是要挪出来的原因），所以 panic 只能在这里自省。不套的话 panic 被
        // tokio 吞进丢弃的 `JoinError`：标志照常清（guard 在 unwind 里 drop），但
        // `/api/health` 的 `panics` 与日志全是 0 / 空 —— 每 5 秒静默重演同一个 panic。
        let mut inner = tokio::spawn(job);
        match tokio::time::timeout(max, &mut inner).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) if e.is_panic() => {
                let payload = e.into_panic();
                let msg = crate::engine::agent::panic_message(&payload);
                let loc = crate::engine::agent::take_panic_location();
                let reason = match &loc {
                    Some(l) => format!("{msg}（位置 {l}）"),
                    None => msg,
                };
                tracing::error!("配置热重载任务 panic（本轮放弃，下一轮重试）: {reason}");
                if let Some((registry, handle)) = track.as_ref() {
                    handle.record_panic(registry, &reason);
                }
            }
            Ok(Err(e)) => tracing::error!("配置热重载任务异常结束: {e}"),
            Err(_) => {
                // 超时后必须**真的中止**：否则它一直占着那条连接，而标志已清 ——
                // 下一轮又起一个，慢重载越堆越多。
                inner.abort();
                tracing::error!(
                    secs = max.as_secs(),
                    "配置热重载超过上界仍未完成，已中止本次（握手无上界？检查 requestTimeoutMs），下一轮重试"
                );
            }
        }
    });
}

/// 生产路径的重载派发：附带常驻任务登记，后台任务 panic 时计入 `/api/health` 的 `panics`。
fn detach_round_tracked<F>(
    busy: std::sync::Arc<AtomicBool>,
    job: F,
    registry: Arc<crate::platform::resident::ResidentRegistry>,
    handle: crate::platform::resident::ResidentHandle,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    detach_round_with(
        busy,
        job,
        std::time::Duration::from_secs(RELOAD_DEADLINE_SECS),
        Some((registry, handle)),
    );
}

/// 自动清 [`detach_round`] 的重入标志（含 unwind）。
struct BusyGuard(std::sync::Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 把「每轮做一次的活」挂到常驻任务表并启动。
///
/// 三个巡检任务的脚手架此前逐行相同：注册句柄 → 克隆注册表 → `tokio::spawn` +
/// [`resident::drive`]，循环体每轮拿到一份 `SharedState` 克隆。收在一处后，新增一项只写
/// 循环体——少一步就少一种「忘了注册 → `/api/health` 里看不到它停摆」的沉默故障。
fn spawn_resident<F, Fut>(state: &SharedState, name: &'static str, interval_secs: u64, mut body: F)
where
    F: FnMut(SharedState, crate::platform::resident::ResidentHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    let handle = state.residents.register(name, interval_secs);
    let registry = state.residents.clone();
    let initial = state.clone();
    tokio::spawn(async move {
        resident::drive(registry, handle, move || body(initial.clone(), handle)).await;
    });
}

/// 「局域网开关当前该是什么」的唯一判据。
///
/// **三态不可合并**：`Ok(Some("1"))` = 开；`Ok(Some(_))` / `Ok(None)` = 关（用户确实没开）；
/// `Err` = **读不出来**——它不是「关」。
///
/// 把 `Err` 压成 `false` 的后果：一次瞬时读库失败就把已在服务的局域网访问切回
/// 127.0.0.1，同网段设备当场掉线，而日志里只有一行「已关闭」，与用户真的关掉它
/// 完全同形。启动路径（`boot.rs`）的做法是 `?` 直接失败退出，两边同一口径：
/// 「读不出来」必须能被归因，不能被当成一个正常取值。
pub(crate) fn lan_want(v: Result<Option<String>, impl std::fmt::Display>) -> Result<bool, String> {
    match v {
        Ok(v) => Ok(v.as_deref() == Some("1")),
        Err(e) => Err(format!("读取 lan_enabled 失败，本轮保持当前监听不变: {e}")),
    }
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
        move |state, _handle| {
            let listener = listener.clone();
            let current = current.clone();
            async move {
                use std::sync::atomic::Ordering;
                // 读库失败 ≠ 用户关掉了（2026-12 对抗审查第十四轮 P2）。
                // 旧写法 `.ok().flatten()` 把瞬时读失败压成「关」，于是发一次就把已在服务的
                // 局域网访问切回 127.0.0.1——同网段设备当场掉线，而日志里只有一行
                // 「已关闭」，与用户真的关掉它完全同形。现在失败就是失败：本轮不动，
                // 由本轮心跳记 `last_failure`（不进 `status`：重启修不好库读不出来）。
                let want = lan_want(state.db.get_setting("lan_enabled"))?;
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
                        // 失败原因经 `Err` 交 `resident::drive` 记账；drive 对同一失败原因只打
                        // 首条 warn（每 2 秒重复一条会把其它有效告警淹没），这里不再额外打日志。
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
    // 重载会在对账时 `await` 连接（单 server 默认 30s，`requestTimeoutMs: 0` 时无上界）。
    // 把它留在心跳轮里会让 `stalled` 判成真 —— 详见 `detach_round` 的文档。
    let busy = std::sync::Arc::new(AtomicBool::new(false));
    spawn_resident(
        &state,
        RESIDENT_MCP_WATCH,
        MCP_WATCH_INTERVAL_SECS,
        move |state, handle| {
            let busy = busy.clone();
            let registry = state.residents.clone();
            async move {
                // 上一轮的重载还在飞（正在连某个慢 server）：本轮跳过，5s 后再来。
                if busy.swap(true, Ordering::SeqCst) {
                    return Ok(());
                }
                detach_round_tracked(
                    busy,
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
                    },
                    registry,
                    handle,
                );
                // 单个 server 的连接失败属于「外部能力缺一块」，由 `mcp` 分区自己报；
                // 本轮的职责（起一次对账）已经完成，所以总是 `Ok`。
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
    let busy = std::sync::Arc::new(AtomicBool::new(false));
    spawn_resident(
        &state,
        RESIDENT_PLUGIN_WATCH,
        PLUGIN_WATCH_INTERVAL_SECS,
        move |state, handle| {
            let busy = busy.clone();
            let registry = state.residents.clone();
            async move {
                if busy.swap(true, Ordering::SeqCst) {
                    return Ok(());
                }
                detach_round_tracked(
                    busy,
                    async move {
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
                    },
                    registry,
                    handle,
                );
                // 同 `spawn_mcp_watch`：本轮的对账已交出去，单个插件连不上由 `plugins` 分区报。
                Ok(())
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`detach_round`]：任务在后台跑（调用方不等），且标志在结束后清掉。
    ///
    /// 这条守的是「重载慢不得拖住心跳」的另一半：把慢活挪出去之后，如果标志不清，
    /// **下一轮永远跳过**——热重载从此永久停摆，而界面上表现与「配置写错了」完全一样。
    ///
    /// 反向对照：把 `detach_round` 里的 `let _guard = BusyGuard(busy);` 删掉 → 第二条断言红。
    #[tokio::test]
    async fn detach_round_不阻塞调用方且结束即清标志() {
        let busy = std::sync::Arc::new(AtomicBool::new(true));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        detach_round(busy.clone(), async move {
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            let _ = tx.send(());
        });
        // 调用方立刻拿回控制权：任务还在飞，标志必然仍是 true
        assert!(busy.load(Ordering::SeqCst), "任务在飞时标志必须为 true");
        let _ = rx.await;
        for _ in 0..50 {
            if !busy.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            !busy.load(Ordering::SeqCst),
            "任务结束后必须清标志，否则热重载永久停摆"
        );
    }

    /// 在飞热重载任务 panic 必须计入常驻读数的 `panics` / `last_panic`（含原因）。
    ///
    /// 反向对照：把 `detach_round_tracked` 传 `None` → `panics` 为 0，本用例红。
    #[tokio::test]
    async fn detach_round_tracked_记录panic到常驻读数() {
        let (state, dir) = crate::test_support::state("detach-tracked-panic");
        let handle = state.residents.register("probe_reload", 60);
        let busy = std::sync::Arc::new(AtomicBool::new(true));
        detach_round_tracked(
            busy.clone(),
            async move {
                panic!("热重载故意 panic");
            },
            state.residents.clone(),
            handle,
        );
        for _ in 0..100 {
            if !busy.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!busy.load(Ordering::SeqCst), "panic 后标志必须清");
        let (list, _) = state.residents.snapshot();
        let row = list
            .iter()
            .find(|r| r.name == "probe_reload")
            .expect("应登记常驻读数");
        assert_eq!(row.panics, 1, "热重载 panic 必须计入 panics");
        assert!(
            row.last_panic
                .as_deref()
                .unwrap_or("")
                .contains("热重载故意 panic"),
            "last_panic 必须留下原因: {:?}",
            row.last_panic
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 任务 panic 时标志也必须清：`BusyGuard` 走的是 `Drop`，unwind 同样经过它。
    ///
    /// 反向对照：把 `Drop for BusyGuard` 改成只在正常结束时清 → 本用例红。
    #[tokio::test]
    async fn detach_round_任务panic也清标志() {
        let busy = std::sync::Arc::new(AtomicBool::new(true));
        detach_round(busy.clone(), async move {
            panic!("故意 panic：验证 unwind 也清标志");
        });
        for _ in 0..100 {
            if !busy.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!busy.load(Ordering::SeqCst), "panic 退出也必须清标志");
    }

    /// 超上界必须中止本次并清标志：`requestTimeoutMs: 0` 的握手**没有上界**，
    /// 不中的话 `busy` 永远为 true——热重载与根回收（`prune_roots` 只挂在 `reload_if_changed`
    /// 上）一起永久停摆，而 `/api/health` 全绿（心跳轮每轮都 `Ok`）。
    ///
    /// 反向对照：去掉 `detach_round_with` 里的 `timeout`（直接 `let _ = inner.await;`）
    /// 或去掉 `inner.abort()`，第一条断言不再成立。
    #[tokio::test]
    async fn detach_round_超上界中止本次并清标志() {
        let busy = std::sync::Arc::new(AtomicBool::new(true));
        let started = std::sync::Arc::new(AtomicBool::new(false));
        let s2 = started.clone();
        detach_round_with(
            busy.clone(),
            async move {
                s2.store(true, Ordering::SeqCst);
                // 永不返回：模拟 “既不回包也不断开” 的握手
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            },
            std::time::Duration::from_millis(80),
            None,
        );
        for _ in 0..100 {
            if !busy.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(started.load(Ordering::SeqCst), "任务必须真的起来过");
        assert!(
            !busy.load(Ordering::SeqCst),
            "超上界中止后标志必须清，否则一次不返回的握手让热重载永久停摆"
        );
    }

    /// 局域网开关的三态不可合并：**读不出来 ≠ 关**。
    ///
    /// 守的失败模式：一次瞬时读库失败被压成 `false`，于是已在服务的局域网访问被切回
    /// 127.0.0.1——同网段设备当场掉线，日志里只有一行「已关闭」，与用户真的关掉它同形。
    ///
    /// 反向对照：把 `lan_want` 的 `Err` 分支改成 `Ok(false)` → 第 3 条断言红。
    #[test]
    fn 局域网开关读不出来不得当成关() {
        let yes: Result<Option<String>, String> = Ok(Some("1".to_string()));
        let no: Result<Option<String>, String> = Ok(Some("0".to_string()));
        let unset: Result<Option<String>, String> = Ok(None);
        let broken: Result<Option<String>, String> = Err("database is locked".to_string());
        assert!(lan_want(yes).unwrap(), "配了 1 就是开");
        assert!(!lan_want(no).unwrap(), "配了 0 就是关");
        assert!(
            !lan_want(unset).unwrap(),
            "没配过仍是关（这是正常情形，不是故障）"
        );
        let err = lan_want(broken).expect_err("读失败必须是 Err——压成 false 就会静默下线");
        assert!(
            err.contains("lan_enabled"),
            "错误必须点名是哪个开关读不出来，实际: {err}"
        );
    }
}
