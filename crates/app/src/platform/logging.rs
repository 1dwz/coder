//! 日志落盘 + 按天轮转（磁盘有界）。
//!
//! # 为什么必须有
//!
//! `tracing_subscriber::fmt()` 只写 stdout，而本仓的部署形态是「看门狗拉起、
//! 无属主控制台」——stdout 无处可去，**重启即丢**。7x24 服务没有历史日志时，
//! 线上故障只能靠用户复述「它昨天好像报过错」，排查等于从零开始。
//!
//! # 三条不变量（改动时务必保持）
//!
//! 1. **落盘失败不得让进程起不来**：日志是辅助设施，服务可用性优先。开不出文件
//!    就退回纯 stdout（[`init`] 的 `None` 分支），不 panic、不中断启动。
//! 2. **stdout 必须同时保留**：看门狗捕获与手工前台运行时仍要能直接看到输出。
//!    因此本模块的 writer 写**两份**，而不是把 stdout 换掉。
//! 3. **磁盘有界**：按天轮转 + [`LOG_KEEP_DAYS`] 由周期维护删除。
//!    **不得只挂启动期**（`7x24服务器标准` 明令禁止）——7x24 进程几个月不重启，
//!    启动期回收对它等于没有回收。
//!
//! # 为什么轮转判据用文件名而不是 mtime
//!
//! 历史文件名里的日期是**我们自己写进去的**，而 mtime 会被拷库、系统时间调整、
//! 备份还原改掉。清理时信文件名，不信 mtime。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 日志保留天数。磁盘有界的唯一手段。
///
/// 取 7 天：够覆盖「上周同一时间出的问题」，而单日日志量在常态下是百 KB 级
/// （`info` 过滤下），7 天合计不会成为磁盘压力。
pub const LOG_KEEP_DAYS: i64 = 7;

/// 数据目录下的日志子目录名。
pub const LOG_DIR_NAME: &str = "logs";

/// 当日（正在写）的日志文件名。它**永远不被清理**。
pub const CURRENT_LOG: &str = "coder.log";

/// 落盘失败后多久允许再试一次开文件。
///
/// 为什么需要重试，以及为什么是 60 秒：
/// 写失败的原因几乎都是**暂时的**——杀毒软件临时锁文件、一次 EIO、磁盘满之后用户腾了空间。
/// 修前实现是「一次失败就永久放弃」（`self.file = None` 后再也不打开），于是当天剩下的
/// **最长 24 小时**日志全部只进 stdout，而看门狗拉起的进程 stdout 无处可去 ——
/// 事故窗口的日志恰好全丢，且没有任何读数能看见。60 秒是「不让每条日志都打一次盘」
/// 与「恢复后最多丢一分钟日志」之间的取舍：一轮维护周期内必然恢复。
pub const REOPEN_AFTER_SECS: u64 = 60;

/// 落盘降级的进程级读数（`/api/health` 直接读，无需拿到 writer 句柄）。
///
/// 为什么用静态原子量而不是从 `RollingFiles` 里读：writer 被 `tracing_subscriber`
/// 独占持有，健康端点没有它的句柄；而「落盘是不是已经降级」必须能被外部问到
/// （否则「日志里查不到原因」与「事故没日志」无法区分）。
mod sink_state {
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 降级开始时刻（Unix 毫秒）；0 = 正常。
    static DEGRADED_SINCE_MS: AtomicU64 = AtomicU64::new(0);
    /// 累计写失败次数（单调）。
    static FAILED_WRITES: AtomicU64 = AtomicU64::new(0);
    /// 累计成功重新拿到文件句柄的次数（包括跨天轮转与降级后的重开）。
    static REOPENS: AtomicU64 = AtomicU64::new(0);

    pub(super) fn mark_degraded(at_ms: u64) {
        // 只在**进入**降级时记时刻：连续失败不该把降级起点一直往后推。
        let _ = DEGRADED_SINCE_MS.compare_exchange(
            0,
            at_ms.max(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        FAILED_WRITES.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn mark_file_ok() {
        DEGRADED_SINCE_MS.store(0, Ordering::Relaxed);
        REOPENS.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn snapshot() -> super::DiskSink {
        let ms = DEGRADED_SINCE_MS.load(Ordering::Relaxed);
        super::DiskSink {
            disk_ok: ms == 0,
            degraded_since_ms: (ms != 0).then_some(ms),
            failed_writes: FAILED_WRITES.load(Ordering::Relaxed),
            reopens: REOPENS.load(Ordering::Relaxed),
        }
    }

    /// 测试用：把读数复位，避免全局状态串到别的用例。
    #[cfg(test)]
    pub(super) fn reset() {
        DEGRADED_SINCE_MS.store(0, Ordering::Relaxed);
        FAILED_WRITES.store(0, Ordering::Relaxed);
        REOPENS.store(0, Ordering::Relaxed);
    }
}

/// 日志落盘的当前状态（`/api/health` 的 `logging` 分区）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSink {
    /// `false` = 已降级为「只进 stdout」，文件没在写。
    pub disk_ok: bool,
    /// 降级开始时刻（Unix 毫秒）；`None` = 正常。
    pub degraded_since_ms: Option<u64>,
    /// 累计写失败次数。
    pub failed_writes: u64,
    /// 累计成功重新拿到文件句柄的次数（含跨天轮转与降级后的重开）——自愈发生过的证据。
    pub reopens: u64,
}

/// 读日志落盘状态（供 `/api/health`；不参与 `status` 判定，见 `health::snapshot`）。
pub fn disk_sink() -> DiskSink {
    sink_state::snapshot()
}

/// 轮转后的历史日志前缀，完整形态 `coder.log.YYYY-MM-DD`。
const ROTATED_PREFIX: &str = "coder.log.";

/// 日志目录（`<数据目录>/logs`，不含创建）。
pub fn log_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(LOG_DIR_NAME)
}

/// 今天（本地时区）的 `YYYY-MM-DD`。
pub fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// 当前 Unix 毫秒（取不到时退化为 0；只用于读数，不参与判定）。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_date(s: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// 文件修改时刻的本地日期（`YYYY-MM-DD`）。
fn mtime_date(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let local: chrono::DateTime<chrono::Local> = modified.into();
    Some(local.format("%Y-%m-%d").to_string())
}

// ---------------------------------------------------------------- 写入侧

struct Inner {
    dir: PathBuf,
    /// 当前 `coder.log` 属于哪一天。
    date: String,
    /// `None` = 当前没有可用文件（降级为纯 stdout，**到 [`REOPEN_AFTER_SECS`] 后重试**）。
    file: Option<File>,
    /// 下次允许重开文件的时刻（`None` = 不需要重开）。
    retry_at: Option<std::time::Instant>,
}

impl Inner {
    /// 写一次；跨天则先轮转。
    ///
    /// 文件写入失败**不上抛**：日志写不进去不该影响业务，降级为仅 stdout —— 但降级是
    /// **可恢复且有读数**的（2026-12 修的两处）：
    /// 1. 到 [`REOPEN_AFTER_SECS`] 后重试开文件。修前是「一次失败永久放弃」，
    ///    当天下余下最长 24 小时的日志全丢，而看门狗拉起的进程 stdout 无处可去——
    ///    恰恰是事故窗口的日志最需要它；
    /// 2. 降级状态与计数进 [`disk_sink`]，`/api/health` 的 `logging` 分区如实报出。
    ///    修前 `RollingGuard::write` 里是 `let _ = ...`，失败连日志都没有（因为日志系统
    ///    本身就是坏的那一个），外面无从得知。
    ///
    /// ANSI 去色放在这里而不是 writer 层：这是**文件内容**的属性，与「谁在写」
    /// 无关。放 writer 层时，测试直接调本函数就会绕过去色，出现「用例红但生产对」
    /// 的假红（2026-10-21 实际踩到）。
    fn write_at(&mut self, today: &str, buf: &[u8]) -> io::Result<()> {
        if self.date != today {
            self.rotate(today);
        }
        // 降级中且已到重试时刻 → 试一次重开（不是每条日志都试，那会把「日志坏了」
        // 放大成「日志系统在自杀」）。
        if self.file.is_none() && self.retry_due() {
            self.reopen();
        }
        match self.file.as_mut() {
            Some(f) => {
                if let Err(e) = f.write_all(&strip_ansi(buf)) {
                    self.file = None;
                    sink_state::mark_degraded(now_ms());
                    // 首次失败后才排重试；后续失败沿用原时刻，避免把起点一直往后推。
                    if self.retry_at.is_none() {
                        self.retry_at = Some(
                            std::time::Instant::now()
                                + std::time::Duration::from_secs(REOPEN_AFTER_SECS),
                        );
                    }
                    return Err(e);
                }
                Ok(())
            }
            // 仍处于降级窗口内：正文由调用方写 stdout，这里无事可做且**不算失败**。
            None => Ok(()),
        }
    }

    /// 是否到了可以重开文件的时刻（`retry_at` 为 `None` 时视为可以）。
    fn retry_due(&self) -> bool {
        match self.retry_at {
            Some(at) => std::time::Instant::now() >= at,
            None => true,
        }
    }

    /// 重新打开当日文件；成功则清掉降级读数并计数。
    fn reopen(&mut self) {
        let cur = self.dir.join(CURRENT_LOG);
        match open_append(&cur) {
            Some(f) => {
                self.file = Some(f);
                self.on_file_ok();
            }
            // 还是打不开：把重试推迟一个窗口，别让紧接着的每条日志都打一次盘；
            // 同时必须置降级读数——否则 `/api/health` 仍报 `disk_ok=true`。
            None => {
                sink_state::mark_degraded(now_ms());
                self.retry_at = Some(
                    std::time::Instant::now() + std::time::Duration::from_secs(REOPEN_AFTER_SECS),
                );
            }
        }
    }

    /// 把当前文件归到它自己那一天，再开一份新的。
    ///
    /// 顺序不能颠倒：Windows 上打开着的文件不能 rename，所以先丢句柄。
    ///
    /// 归档日期取自 `self.date`（我们**正在以哪一天在写**这个文件），不取 mtime：
    /// mtime 是对外部信号的推断，拷库、改系统时钟、备份还原都会污染它；
    /// 而 `self.date` 是写这份日志时就确定下来的事实。
    fn rotate(&mut self, today: &str) {
        self.file = None;
        let cur = self.dir.join(CURRENT_LOG);
        if cur.exists() {
            let day = self.date.clone();
            let _ = fs::rename(&cur, self.dir.join(format!("{ROTATED_PREFIX}{day}")));
        }
        self.date = today.to_string();
        self.file = open_append(&cur);
        // 轮转成功与重开成功是同一条事实（「现在有可写的文件」），共用一份收尾：
        // 修前这里只清 `retry_at`，降级跨过午夜、靠轮转恢复时 `disk_ok` 会永久停在 false。
        if self.file.is_some() {
            self.on_file_ok();
        } else {
            // 轮转失败 = 当天日志只进 stdout：必须报降级并排重试，不能静默丢整份文件日志。
            sink_state::mark_degraded(now_ms());
            self.retry_at =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(REOPEN_AFTER_SECS));
        }
    }

    /// 拿到可写文件句柄后的统一收尾：清掉重试计划并把降级读数复位。
    ///
    /// [`Self::reopen`] 与 [`Self::rotate`] 都必须走它——两处各写一遍就会出现
    /// 「换了一种恢复方式，读数却没跟着恢复」这类静默不一致。
    fn on_file_ok(&mut self) {
        self.retry_at = None;
        sink_state::mark_file_ok();
    }
}

fn open_append(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// 日志 writer：**同一份内容同时写文件与 stdout**。
///
/// 为什么不用 `tracing_appender`：那需要新增依赖，而这里只需要「按天换文件」
/// 一件小事；自己实现让「stdout + 文件双写」与「跨天轮转」都在一处可读。
pub struct RollingFiles {
    inner: Mutex<Inner>,
}

impl RollingFiles {
    /// 准备写日志；目录建不出来或文件开不出来时返回 `None`（调用方退回纯 stdout）。
    pub fn new(dir: PathBuf) -> Option<Self> {
        if let Err(e) = fs::create_dir_all(&dir) {
            // 「目录建不出来」= 根本没在落盘：必须置降级读数，否则 `/api/health`
            // 会报 `disk_ok=true` 而实际上一条日志也没写（2026-12 复核发现的读数撒谎）。
            sink_state::mark_degraded(now_ms());
            tracing::warn!(dir = %dir.display(), "日志目录不可创建，已降级为仅 stdout: {e}");
            return None;
        }
        let cur = dir.join(CURRENT_LOG);
        let today = today();
        // 上一次进程运行留下的 `coder.log`：若属于更早的一天，先归到那一天。
        // 同一天重启则不动它（继续 append），避免一天里堆出多份同日期文件。
        if let Some(day) = mtime_date(&cur) {
            if day != today {
                let _ = fs::rename(&cur, dir.join(format!("{ROTATED_PREFIX}{day}")));
            }
        }
        let file = open_append(&cur);
        if file.is_none() {
            // 目录在、文件打不开（被独占 / 只读 / 权限不足）：同样是「没在落盘」。
            sink_state::mark_degraded(now_ms());
            tracing::warn!(path = %cur.display(), "日志文件打不开，已降级为仅 stdout");
        }
        Some(Self {
            inner: Mutex::new(Inner {
                dir,
                date: today,
                file,
                retry_at: None,
            }),
        })
    }

    /// 按指定日期写（供测试注入；生产路径走 `MakeWriter` 取真实日期）。
    #[cfg(test)]
    fn write_at(&self, today: &str, buf: &[u8]) -> io::Result<()> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.write_at(today, buf)
    }
}

/// 去掉 ANSI 颜色转义序列（`ESC [ ... m` 一类）。
///
/// **唯一实现在 [`crate::platform::text::strip_ansi_bytes`]**（两处出口共用：本模块的落盘日志 + agent
/// 里的工具结果净化）。这里只做转出，保持 `logging::strip_ansi` 这个名字——它已被
/// `logging/tests.rs` 与 `7x24-long-running.md` 按名引用。
///
/// 为什么落盘必须去色：stdout 是给人看的终端，带颜色没问题；但**落盘文件是要被 grep、
/// 被日志工具解析、被贴进 issue 的**，实测写进去的是
/// `\x1b[2m2026-10-20T18:39:54Z\x1b[0m \x1b[32m INFO\x1b[0m`——同一行里全是
/// 控制字符，`grep INFO` 仍能命中但人读与工具解析都被污染。
///
/// 判据（只吞完整 CSI、不完整序列原样保留）随实现一起落在 `text::tests`。
pub use crate::platform::text::strip_ansi_bytes as strip_ansi;

/// 单次事件的 writer：持锁写入，stdout 在文件之后写（文件失败不影响 stdout）。
pub struct RollingGuard<'a> {
    owner: &'a RollingFiles,
    today: String,
}

impl Write for RollingGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        {
            let mut g = self.owner.inner.lock().unwrap_or_else(|e| e.into_inner());
            // 文件失败刻意忽略：stdout 必须照写，否则「日志坏了」会变成「界面也看不到」。
            // 去 ANSI 在 `Inner::write_at` 里做（文件内容的属性，与谁在写无关）。
            let _ = g.write_at(&self.today, buf);
        }
        let mut out = io::stdout();
        out.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        {
            let mut g = self.owner.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(f) = g.file.as_mut() {
                let _ = f.flush();
            }
        }
        io::stdout().flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RollingFiles {
    type Writer = RollingGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        RollingGuard {
            owner: self,
            today: today(),
        }
    }
}

// ---------------------------------------------------------------- 初始化

/// 初始化 `tracing`：stdout + 落盘（按天轮转）。
///
/// 落盘不可用（目录不可写等）时退回纯 stdout，**不让进程起不来**：
/// 日志是辅助设施，服务可用性优先。
pub fn init(data_dir: &Path) {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    match RollingFiles::new(log_dir(data_dir)) {
        Some(writer) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(writer)
                .init();
        }
        None => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .init();
        }
    }
}

// ---------------------------------------------------------------- 回收侧

/// 删除超出保留窗口的历史日志，返回删除个数。
///
/// 判据只看文件名里的日期（[`ROTATED_PREFIX`] 之后那段），**不看 mtime**：
/// 文件名是我们自己写的，mtime 会被拷库/改系统时间/备份还原污染。
/// 正在写的 [`CURRENT_LOG`] 不带日期后缀，因此**永远不会被这里删掉**。
pub fn prune_old(dir: &Path, keep_days: i64, today: &str) -> io::Result<usize> {
    let Some(today_date) = parse_date(today) else {
        return Ok(0);
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(0);
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(dated) = name.strip_prefix(ROTATED_PREFIX) else {
            continue;
        };
        let Some(date) = parse_date(dated) else {
            continue;
        };
        if (today_date - date).num_days() > keep_days && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// 周期维护用的入口：按 [`LOG_KEEP_DAYS`] 清理今天之前的历史日志。
pub fn prune_old_now(dir: &Path) -> io::Result<usize> {
    prune_old(dir, LOG_KEEP_DAYS, &today())
}

/// 测试专用：串行化「制造/读降级读数」的用例。
///
/// 降级读数住进程级原子量（`sink_state`），并发用例会互相清掉读数：
/// 用例 A 刚制造降级，用例 B 的 `reset()` 就把它抹了。**`--test-threads=1` 遮不住这个**
/// ——全量套件默认并发，2026-12 实测这就是一条真红
/// （`落盘失败后到点重开而不是永久放弃` 在并发下随机失败）。
/// 放在生产模块而不是 `tests.rs` 里，是为了让 `/api/health` 的用例也能拿同一把锁
/// （它要断言「health 里的 logging 段与 `disk_sink()` 同源」）。
#[cfg(test)]
pub(crate) fn sink_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 测试专用：把降级读数制造出来（真的降级要有一个打不开/写不进的文件，
/// 而「健康读数如实报降级」这条只能在一个**已知降级**的状态下判）。
#[cfg(test)]
pub(crate) fn degrade_for_test() {
    sink_state::mark_degraded(now_ms());
}

/// 测试专用：把降级读数清干净（住进程级原子量，不清会污染其他用例）。
#[cfg(test)]
pub(crate) fn reset_sink_for_test() {
    sink_state::reset();
}

#[cfg(test)]
mod tests;
