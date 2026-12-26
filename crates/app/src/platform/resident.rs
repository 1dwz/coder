//! 常驻后台任务的**自愈**与**存活观测**。
//!
//! 为什么需要这个模块：`boot.rs` 里有几个常驻循环（周期维护 / MCP 配置热重载 /
//! 插件配置热重载 / 局域网监听切换），它们此前都是裸
//! `tokio::spawn(async move { loop { … } })`。
//! 各处对「返回 `Result` 的失败」都有处理（记日志后继续），但**对真 panic 没有任何接管**：
//! 一次 panic 就让那个任务永久消失，此后落盘回收、配置热重载、监听切换全部静默停摆，
//! 而 `/api/health` 仍报 `ok`、`uptime_secs` 照样增长 —— 「活着但不可用」正是
//! `.coder/rules/7x24服务器标准.md` 要求必须能被健康端点反映的状态。
//!
//! 本模块提供两件事，缺一不可：
//!
//! 1. [`drive`] 把每轮循环体包进 `catch_unwind`：panic 只记数、不扩散，下一轮照常执行
//!    —— 即「常驻任务异常终止须自恢复，不靠人工重启」；
//! 2. 心跳读数（[`ResidentStatus`]）：每个任务记「最近一次成功完成的时刻」与 panic 次数，
//!    由 `/api/health` 如实报出。只看 `uptime_secs` 无法区分「任务在跑」与「任务早死了」。
//!
//! 心跳为什么取「**成功完成**」而不是「开始执行」：一个每轮都 panic 的循环若按
//! 「开始执行」记心跳，会一直显示为健康。按「成功完成」记，它必然表现为停摆，
//! 与 panic 计数互为佐证。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt as _;

/// 注册表条目上限。
///
/// 常驻任务数量是**代码里写死的**（`boot.rs` 与 `watch.rs` 里的四个循环），本上限远大于它，
/// 只为防「将来有人拿它当通用任务表」时无界增长。超限时按名称序取前 `MAX_RESIDENTS`
/// 个并在调用侧说明省略数，不静默丢弃（见 [`ResidentRegistry::snapshot`]）。
const MAX_RESIDENTS: usize = 32;

/// 最近一次 panic 载荷在读数里的字符上限。
///
/// `/api/health` 被看门狗高频轮询，而 panic 载荷理论上可以很长；截断必须留 `…`，
/// 否则读者会以为原因就只有这么短（与 `health::failed_detail` 同一口径）。
pub const MAX_LAST_PANIC_CHARS: usize = 200;

/// 判定「停摆」的倍数：连续这么多轮没有**成功完成**即视为停摆。
///
/// 取 3 而不取 1，是为了容忍单轮偶发变慢（`VACUUM` 重写整库、磁盘繁忙、
/// 系统休眠唤醒后的首次 tick）。阈值太紧会把正常的长轮次报成停摆，
/// 从而训练出「这个红可以忽略」的习惯 —— 那比没有这条读数更糟。
pub const STALL_TICK_MULTIPLE: u64 = 3;

/// 单个常驻任务的状态（注册表的内部表示）。
#[derive(Debug, Clone)]
struct Entry {
    interval_secs: u64,
    /// 最近一次**跑完**轮次的时刻（Unix 秒；注册时初始化为注册时刻）。
    ///
    /// 成功与失败都会推进它：它回答的是「这个循环还在转吗」，而不是「它干成事了吗」
    /// ——后者由 `failed_rounds` / `last_failure` 回答。两者合并就会把「上游暂时
    /// 连不上」算成「循环停摆」，进而报 `resident_stalled` 让 watchdog 重启进程——
    /// 而重启修不了任何外部故障（与 MCP/插件失败不得改 `status` 是同一条判据）。
    last_tick_secs: u64,
    /// 累计捕获到的 panic 次数
    panics: u64,
    /// 最近一次 panic 的载荷（截断后）
    last_panic: Option<String>,
    /// 累计「这一轮跑了、但没干成」的次数（循环体自己回报的 `Err`，不是 panic）
    failed_rounds: u64,
    /// 最近一次失败轮次的原因（截断后；成功轮次**不**清它）
    last_failure: Option<String>,
    /// 最近一次**成功完成**轮次的墙钟耗时（毫秒）
    last_round_ms: u64,
}

/// 常驻任务的对外读数（`/api/health` 的 `residents` 段直接序列化它）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ResidentStatus {
    pub name: &'static str,
    /// 轮次间隔（秒）：判读 `age_secs` 的基准
    pub interval_secs: u64,
    /// 距最近一次成功完成轮次已过多少秒
    pub age_secs: u64,
    /// 累计 panic 次数。>0 说明这个任务至少有一轮没干成事（已被自愈接住）
    pub panics: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_panic: Option<String>,
    /// 累计「本轮跑了但没干成」的次数（循环体回报的 `Err`）。
    ///
    /// 与 `panics` 分开计数：panic 是「循环被打断」，失败是「循环跑了、事没成」
    /// （例如局域网监听端口被占用、库的空间回收这一轮不完整、MCP 配置文件损坏还没修）。
    /// 两者的排查动作完全不同——前者看 `last_panic` 的栈信息，后者看 `last_failure` 的原因。
    pub failed_rounds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
    /// 是否已停摆（`age_secs` 超过 `interval_secs × STALL_TICK_MULTIPLE`）。
    /// 该判据被 `/api/health` 汇总为 `resident_stalled` 降级码。
    pub stalled: bool,
    /// 最近一次**成功完成**轮次花了多少毫秒（本进程还没跑完过一轮时为 0）。
    ///
    /// 为什么必须有（`stalled` 单独回答不了）：它只说「最近没成功完成」，而原因可能是
    /// 「卡死了」也可能是「这轮本来就很慢」。有了耗时就能拿 `interval_secs` 做对照：
    /// 例如 `MAINTENANCE_INTERVAL_SECS` = 300s 的维护轮跑 250s，离心跳阈值（900s）还有余量，
    /// 但已经在风险区——没有这个读数就只能等它真撑爆后看一个 `stalled:true` 去猜。
    pub last_round_ms: u64,
}

/// 常驻任务注册表。
///
/// 挂在 `AppState` 上（`Arc<ResidentRegistry>`）而不是做成进程级 `static`：
/// **每个服务实例各说各话**。测试会并发装配多个 `SharedState`，进程级读数会被后开的
/// 那个覆盖，从而让「断言某个任务停摆」的用例随机红（`Db` 的完整性读数踩过同一个坑）。
#[derive(Debug, Default)]
pub struct ResidentRegistry {
    inner: Mutex<BTreeMap<&'static str, Entry>>,
}

impl ResidentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个常驻任务并返回驱动句柄。同名重复注册返回同一任务（幂等）。
    ///
    /// **间隔下限 1 秒，在注册处就钳住**（2026-11-17）。`drive` 的 ticker 用
    /// `interval_secs.max(1)` 兜这个 0，而停摆判据（[`ResidentStatus::stalled`]）
    /// 用的是 `interval_secs × STALL_TICK_MULTIPLE`——不钳的话 `0 × 3 = 0`，
    /// 于是「注册后 1 秒」就永久判停摆，`/api/health` 一直 degraded。
    /// 两个消费者各自钳一次是两份判据；钳在注册处它们就只有一个事实源。
    /// （现有四个调用点的常量都 ≥2，本条防的是**将来**新增一项时踩到。）
    pub fn register(&self, name: &'static str, interval_secs: u64) -> ResidentHandle {
        let interval_secs = interval_secs.max(1);
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(name).or_insert_with(|| Entry {
            interval_secs,
            last_tick_secs: crate::platform::clock::unix_secs(),
            panics: 0,
            last_panic: None,
            failed_rounds: 0,
            last_failure: None,
            last_round_ms: 0,
        });
        // 注册已存在时不改写 interval：后者要么是同名误注册（应修调用点），
        // 要么是测试重复注册；无论哪种，静默改掉间隔都会让心跳判据失去参照。
        ResidentHandle {
            name,
            interval_secs: entry.interval_secs,
        }
    }

    /// 取全部任务的读数（按名称排序，顺序稳定便于逐次比对）。
    ///
    /// 返回 `(读数, 被省略数)`：条目数超过 `MAX_RESIDENTS` 时截断并如实报出省略数，
    /// 不静默丢弃（读数面板上「少一行」是最容易骗人的形态）。
    pub fn snapshot(&self) -> (Vec<ResidentStatus>, usize) {
        let now = crate::platform::clock::unix_secs();
        let map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let total = map.len();
        let list: Vec<ResidentStatus> = map
            .iter()
            .take(MAX_RESIDENTS)
            .map(|(name, e)| {
                let age = now.saturating_sub(e.last_tick_secs);
                ResidentStatus {
                    name,
                    interval_secs: e.interval_secs,
                    age_secs: age,
                    panics: e.panics,
                    last_panic: e.last_panic.clone(),
                    failed_rounds: e.failed_rounds,
                    last_failure: e.last_failure.clone(),
                    stalled: age > e.interval_secs.saturating_mul(STALL_TICK_MULTIPLE),
                    last_round_ms: e.last_round_ms,
                }
            })
            .collect();
        let omitted = total.saturating_sub(list.len());
        (list, omitted)
    }

    /// 已注册的任务数（不含截断），健康读数的 `total` 用它。
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 记录一轮成功完成（推进心跳，并记下这一轮的耗时）。
    ///
    /// `round_ms` 是**成功**轮次的耗时：panic 轮次不经过这里（原因同心跳——
    /// 它没干成事，把它当成一次「耗时读数」会让人以为这一轮跑完了）。
    fn complete_round(&self, name: &'static str, round_ms: u64) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = map.get_mut(name) {
            e.last_tick_secs = crate::platform::clock::unix_secs();
            e.last_round_ms = round_ms;
        }
    }

    /// 记录一次被捕获的 panic（**不**推进心跳：见模块文档的理由）。
    fn record_panic(&self, name: &'static str, payload: &str) {
        let text = truncate_chars(payload, MAX_LAST_PANIC_CHARS);
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = map.get_mut(name) else { return };
        e.panics = e.panics.saturating_add(1);
        e.last_panic = Some(text);
    }

    /// 记录一轮**跑完但没干成**（推进心跳，但**不**刷新 `last_round_ms`）。
    ///
    /// 为何推进心跳：心跳回答的是「循环还在转吗」。这一轮确实转了、也把留下的状态
    /// 交给下一轮重试了；如果失败也算停摆，一个端口被占用的局域网开关就会让
    /// `/api/health` 永久 `degraded` 并让 watchdog 无限重启进程——而那重启修不好端口。
    /// 为何不刷 `last_round_ms`：它是「单轮最坏耗时」的验收基准（< `interval × 3`），
    /// 而失败轮往往秒回，混进去只会把最坏耗时读数抹小。
    fn record_failure(&self, name: &'static str, reason: &str) {
        let text = truncate_chars(reason, MAX_LAST_PANIC_CHARS);
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = map.get_mut(name) else { return };
        e.failed_rounds = e.failed_rounds.saturating_add(1);
        e.last_failure = Some(text);
        e.last_tick_secs = crate::platform::clock::unix_secs();
    }

    /// 把某任务的心跳往回拨 `secs` 秒（**仅测试**：让停摆判定可被确定性构造）。
    ///
    /// 为什么不用「注册一个短间隔的任务然后真等」：那要求最短间隔是 1 秒，
    /// 等满 3 倍就是 3 秒 —— 一条断言付 3 秒对 700+ 用例的套件不划算；
    /// 而把间隔调成 0 又会落入 `interval.max(1)` 的兜底。本方法只改时间戳，
    /// 不改变任何生产语义（`cfg(test)` 下才存在）。
    #[cfg(test)]
    pub fn backdate_for_test(&self, name: &str, secs: u64) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = map.get_mut(name) {
            e.last_tick_secs = e.last_tick_secs.saturating_sub(secs);
        }
    }
}

/// 按字符数截断并补 `…`（UTF-8 安全；未超限时原样返回，不补标记）。
///
/// **勿与 [`crate::platform::text::truncate_chars`] 合并**：两者口径差 1——本函数总长上限为 `max`
/// （取 `max` 个字符再补省略号，结果 max+1），text 版总长不超过 `max`（取 max-1 再补）。
/// `resident/tests.rs` 有断言依赖本口径，合并会静默改变截断长度。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// 常驻任务的驱动句柄（由 [`ResidentRegistry::register`] 产出）。
///
/// 只携带名称与间隔：注册表本体经 `Arc` 传入 [`drive`]，
/// 因此句柄是 `Copy` 的，可以自由跨 `tokio::spawn` 移动。
#[derive(Debug, Clone, Copy)]
pub struct ResidentHandle {
    name: &'static str,
    interval_secs: u64,
}

impl ResidentHandle {
    /// 任务名（读数里的 `name`）。仅供测试断言使用。
    #[cfg(test)]
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// 轮次间隔（秒）。仅供测试断言使用。
    #[cfg(test)]
    pub fn interval_secs(&self) -> u64 {
        self.interval_secs
    }

    /// 记录一轮成功完成（供不便走 [`drive`] 的调用点手工推进心跳）。
    ///
    /// 生产路径由 [`drive`] 在每轮 `Ok` 分支自动调用；这两个入口保留给测试
    /// 与将来需要手工驱动循环的调用点（`cfg(test)`：避免在生产 bin 里报 dead_code）。
    #[cfg(test)]
    pub fn complete(&self, registry: &ResidentRegistry) {
        registry.complete_round(self.name, 0);
    }

    /// 记录一次 panic（供 [`drive`] 之外需要转交 panic 的场景与测试使用）。
    pub fn record_panic(&self, registry: &ResidentRegistry, payload: &str) {
        registry.record_panic(self.name, payload);
    }
}

/// 驱动一个常驻循环：定时 + 心跳 + panic 隔离。
///
/// `body` 每轮被调用一次；它 panic 时只记数，下一轮照常执行，因此本函数**永不返回**
/// （任务被整体取消除外）。
///
/// 用 `FnMut() -> Future` 而不是单个 `async` 块：四个调用点的循环体形状一致，
/// 但局域网监听那个循环还要跨轮保存 `current` 状态，闭包形式能容纳两种形态。
///
/// # 三种轮次结局必须分开记
///
/// | 结局 | `age_secs` | `last_round_ms` | 计数 |
/// | --- | --- | --- | --- |
/// | `Ok(())` | 推进 | 刷新 | 不动 |
/// | `Err(原因)` | **推进** | 不刷 | `failed_rounds+1` + `last_failure` |
/// | panic | **不推进** | 不刷 | `panics+1` + `last_panic` |
///
/// 为何 `Err` 推进心跳而 panic 不推：`stalled` 会被汇总成 `resident_stalled` →
/// `/api/health` 503 → watchdog 重启进程。panic 是本仓自己的缺陷，重启确实可能就好；
/// 而 `Err` 那一族几乎全是**外部条件**（端口被占用、这一轮空间回收不完整、配置文件损坏）。
/// 把它们算成停摆，会得到「端口被占用 → 不停重启 → 什么也没修好」的循环，
/// 而真正要回答的「跑了但没成，原因是什么」只有 `failed_rounds` / `last_failure` 能答。
pub async fn drive<B, Fut>(registry: Arc<ResidentRegistry>, handle: ResidentHandle, mut body: B)
where
    B: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut ticker = tokio::time::interval(Duration::from_secs(handle.interval_secs.max(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // 同一失败原因只打首次 warn（每 2 秒一条永久告警会把其它有效日志淹没）；
    // 读数仍每轮记（`failed_rounds` 累加），成功一轮后重置以便下次复发再次告警。
    let mut last_logged_failure: Option<String> = None;
    loop {
        ticker.tick().await;
        let round_started = std::time::Instant::now();
        // `AssertUnwindSafe`：循环体捕获的都是 `Arc` 句柄与自身局部状态，
        // 单轮 panic 后不再使用它们，因此不存在「继续使用可能不一致状态」的风险
        // （与 `agent::spawn_run` 的用法同一判断）。
        match std::panic::AssertUnwindSafe(body()).catch_unwind().await {
            Ok(Ok(())) => {
                last_logged_failure = None;
                registry.complete_round(handle.name, round_started.elapsed().as_millis() as u64);
            }
            Ok(Err(reason)) => {
                // 循环体自己已记了具体日志（它知道是哪一步失败）；这里只负责把
                // 「这一轮没成」变成一个对外可查的记账，而不是沉在一行 warn 里。
                // 同原因连续失败在日志侧节流（首条 warn，后续 debug），记账仍逐轮累加。
                if last_logged_failure.as_deref() != Some(reason.as_str()) {
                    tracing::warn!(task = handle.name, "常驻任务本轮未完成: {reason}");
                    last_logged_failure = Some(reason.clone());
                } else {
                    tracing::debug!(task = handle.name, "常驻任务仍以同一原因失败（日志节流中）");
                }
                registry.record_failure(handle.name, &reason);
            }
            Err(panic) => {
                last_logged_failure = None;
                let msg = crate::engine::agent::panic_message(&panic);
                let location = crate::engine::agent::take_panic_location();
                let reason = match &location {
                    Some(loc) => format!("{msg}（位置 {loc}）"),
                    None => msg,
                };
                tracing::error!(
                    task = handle.name,
                    "常驻任务单轮 panic，已隔离并继续下一轮: {reason}"
                );
                registry.record_panic(handle.name, &reason);
            }
        }
    }
}

#[cfg(test)]
mod tests;
