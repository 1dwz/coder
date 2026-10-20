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
    /// `None` = 开不出文件（降级为纯 stdout，不再重试，避免每条日志都打一次盘）。
    file: Option<File>,
}

impl Inner {
    /// 写一次；跨天则先轮转。
    ///
    /// 文件写入失败**不上抛**：日志写不进去不该影响业务，静默降级为仅 stdout
    /// （`self.file` 置 `None` 后不再尝试，避免反复失败刷屏）。
    ///
    /// ANSI 去色放在这里而不是 writer 层：这是**文件内容**的属性，与「谁在写」
    /// 无关。放 writer 层时，测试直接调本函数就会绕过去色，出现「用例红但生产对」
    /// 的假红（2026-10-21 实际踩到）。
    fn write_at(&mut self, today: &str, buf: &[u8]) -> io::Result<()> {
        if self.date != today {
            self.rotate(today);
        }
        match self.file.as_mut() {
            Some(f) => {
                if let Err(e) = f.write_all(&strip_ansi(buf)) {
                    self.file = None;
                    return Err(e);
                }
                Ok(())
            }
            // 已降级：正文仍由调用方写 stdout，这里无事可做且**不算失败**。
            None => Ok(()),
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
        fs::create_dir_all(&dir).ok()?;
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
        Some(Self {
            inner: Mutex::new(Inner {
                dir,
                date: today,
                file,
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
/// 为什么必须去：stdout 是给人看的终端，带颜色没问题；但**落盘文件是要被 grep、
/// 被日志工具解析、被贴进 issue 的**，实测写进去的是
/// `\x1b[2m2026-10-20T18:39:54Z\x1b[0m \x1b[32m INFO\x1b[0m`——同一行里全是
/// 控制字符，`grep INFO` 仍能命中但人读与工具解析都被污染。
///
/// 只处理 CSI 形态（`ESC [` … 终止字节 `@`–`~`），这也是 `fmt` 唯一的着色方式；
/// 遇到不完整的序列原样保留（宁可留一个字符，也不吞掉正文）。
pub fn strip_ansi(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x1b && i + 1 < buf.len() && buf[i + 1] == b'[' {
            // CSI：跳到终止字节（0x40..=0x7E）
            let mut j = i + 2;
            while j < buf.len() && !(0x40..=0x7e).contains(&buf[j]) {
                j += 1;
            }
            if j < buf.len() {
                i = j + 1;
                continue;
            }
            // 序列不完整：剩下的原样保留
            out.extend_from_slice(&buf[i..]);
            break;
        }
        out.push(buf[i]);
        i += 1;
    }
    out
}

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

#[cfg(test)]
mod tests;
