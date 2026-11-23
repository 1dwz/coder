//! 把桌面壳（`pake-coder.exe`）带回前台：探测 → 拉起 → 聚焦。
//!
//! 通知被点击时，人期望「窗口就在眼前」。本机有三种常见状态，处理方式各不相同：
//!
//! | 状态 | 判据 | 动作 |
//! |---|---|---|
//! | 壳在运行 | 进程可查到且窗口句柄非空 | 直接 `bring_to_front` |
//! | 进程在跑但没窗口 | 查到进程、句柄为 0（还在初始化 / 已在托盘中销毁） | 不拉起第二个实例，返回 `starting` |
//! | 壳没运行 | 进程列表里查不到 | `Start-Process` 拉起安装路径下的 exe |
//!
//! **副作用全部注入在 [`ShellIo`] 里**（查进程、拉起、聚焦），所以判定与调用计数可在
//! 无桌面环境的 CI / 单测里完整验证——真去拉一个 GUI 进程是测不动的。
//!
//! 为什么不用「等它出现再聚焦」的轮询线程：壳冷启动到窗口可见约 1~3 秒，轮询只为了让
//! 我们自己确认成功，而用户此刻已经看到窗口起来了；线程还要为「用户中途手动关掉」准备
//! 退出条件（`win_dialog` 那种 5 秒 160 次轮询对短命窗口的代价就在这里）。留一行
//! 返回 `launched` 就够了。

use std::path::PathBuf;

use serde_json::json;

/// 桌面壳在 Windows 上的默认安装路径（`Coder.msi` 的安装位置）。
///
/// 这是**默认值**，可被设置项 `pake_path` 覆盖（见 [`exe_path`]）——用户把 MSI 装到别的
/// 目录时，硬编码一个路径就等于让「点击通知拉起壳」静默失效。
pub const DEFAULT_PAKE_PATH: &str = r"C:\Program Files\Coder\pake-coder.exe";

/// 设置项键名：桌面壳 exe 路径（空 = 用 [`DEFAULT_PAKE_PATH`]）。
pub const PAKE_PATH_KEY: &str = "pake_path";

/// 本次「带回前台」实际走到了哪一档。
///
/// 用枚举而不是 bool：`launched`（刚拉起、还没有窗口）与 `focused`（真把窗口带到前台）
/// 对调用方是两件事——前者不能报「已聚焦」，后者才能。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOutcome {
    /// 壳已在运行，且窗口已带到前台。
    Focused,
    /// 壳刚被拉起（窗口由它自己创建，此刻还没有句柄）。
    Launched,
    /// 进程在跑但没有窗口句柄（初始化中 / 托盘态）。
    Starting,
    /// 找不到安装的壳，且没有可用的拉起路径。
    Missing,
    /// 拉起失败（权限、路径错误等），附原因。
    LaunchFailed,
}

impl FocusOutcome {
    /// 对外（HTTP 响应）的稳定字符串值。前端按它决定提示文案。
    pub fn as_str(self) -> &'static str {
        match self {
            FocusOutcome::Focused => "focused",
            FocusOutcome::Launched => "launched",
            FocusOutcome::Starting => "starting",
            FocusOutcome::Missing => "missing",
            FocusOutcome::LaunchFailed => "launch_failed",
        }
    }

    /// 是否算「做到了」：两档成功（聚焦 / 刚拉起）为真。
    ///
    /// `starting` 不算失败也不算成功——窗口还没出现，如实报状态即可。
    ///
    /// 生产路径直接读 JSON 体的 `ok`（那是给前端看的契约）；这里留给调用方做**代码侧**
    /// 判定（例如将来要在收尾链上按结果记一行日志）。测试覆盖它，不靠 `#[allow]` 掩盖。
    pub fn is_ok(self) -> bool {
        matches!(self, FocusOutcome::Focused | FocusOutcome::Launched)
    }
}

/// 进程外部世界的三件副作用（**唯一**与操作系统交互的地方，便于单测注入）。
pub trait ShellIo {
    /// 查桌面壳进程，返回 `Some(进程 id, 主窗口句柄)`；未运行时 `None`。
    ///
    /// 句柄为 0 表示进程在但还没有/已经没有窗口（托盘态、还在初始化）。
    fn find_pake(&self) -> Option<(u32, usize)>;
    /// 拉起 exe，返回 spawn 结果。
    fn launch(&self, exe: &std::path::Path) -> std::io::Result<()>;
    /// 把窗口带到前台。
    fn focus(&self, hwnd: usize);
}

/// 桌面壳 exe 路径：设置项非空则用它，否则用默认安装路径。
pub fn exe_path(configured: Option<&str>) -> PathBuf {
    match configured.map(str::trim) {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => PathBuf::from(DEFAULT_PAKE_PATH),
    }
}

/// 把桌面壳带回前台。
///
/// 返回的 `serde_json::Value` 直接作为 `/api/notify/focus` 的响应体：`ok` 只在真的
/// 聚焦或真的拉起过时为真，绝不把「没找到」报告成成功。
pub fn bring_to_front(
    io: &dyn ShellIo,
    configured_path: Option<&str>,
    focus_if_running: bool,
) -> serde_json::Value {
    if let Some((pid, hwnd)) = io.find_pake() {
        // 进程在跑：不拉起第二个实例（Pake 是单实例应用，第二个实例只会多一个进程空转）。
        if hwnd != 0 && focus_if_running {
            if !take_action_slot() {
                return json!({
                    "ok": true,
                    "outcome": FocusOutcome::Focused.as_str(),
                    "pid": pid,
                    "throttled": true,
                });
            }
            io.focus(hwnd);
            return json!({
                "ok": true,
                "outcome": FocusOutcome::Focused.as_str(),
                "pid": pid,
            });
        }
        return json!({
            "ok": false,
            "outcome": FocusOutcome::Starting.as_str(),
            "pid": pid,
        });
    }
    let exe = exe_path(configured_path);
    if !exe.is_file() {
        // 先把判定结果落成枚举再拼 JSON：`is_ok()` 与响应体的 `ok` 必须是同一件事，
        // 两处各写一遍 `matches!` 时，改一处漏一处会让前端收到「ok 但 outcome=failed」。
        let outcome = FocusOutcome::Missing;
        return json!({
            "ok": outcome.is_ok(),
            "outcome": outcome.as_str(),
            "path": exe.to_string_lossy(),
        });
    }
    // 冷却只在**真会 spawn** 时分流：路径不存在这类确定失败不占冷却窗口。
    if !take_action_slot() {
        return json!({
            "ok": true,
            "outcome": FocusOutcome::Launched.as_str(),
            "path": exe.to_string_lossy(),
            "throttled": true,
        });
    }
    match io.launch(&exe) {
        Ok(()) => json!({
            "ok": true,
            "outcome": FocusOutcome::Launched.as_str(),
            "path": exe.to_string_lossy(),
        }),
        Err(e) => json!({
            "ok": false,
            "outcome": FocusOutcome::LaunchFailed.as_str(),
            "path": exe.to_string_lossy(),
            "error": e.to_string(),
        }),
    }
}

/// 生产实现：真查进程、真拉起、真聚焦。
#[cfg(windows)]
pub struct WindowsShellIo;

#[cfg(windows)]
impl ShellIo for WindowsShellIo {
    fn find_pake(&self) -> Option<(u32, usize)> {
        // 按**可执行文件名**枚举而不是看 `MainWindowHandle`：托盘态下 Tauri 会销毁主
        // 窗口，句柄为 0——那种状态恰恰是「点了通知该把窗口弹回来」的最常见场景，
        // 用「有主窗口的进程」当判据会把它误判成「壳没运行」再拉一个实例。
        //
        // 只取第一个 pid：Pake 是单实例应用，多个同镜像名进程只可能是残留的僵尸启动
        // （第一个的窗口才是人会看到的那一个）。
        let pid = crate::win_dialog::processes_by_exe_name(PAKE_EXE_NAME)
            .into_iter()
            .next()?;
        Some((pid, crate::win_dialog::main_window(pid)))
    }

    fn launch(&self, exe: &std::path::Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        // `CREATE_NO_WINDOW`：GUI 程序本来就不建控制台窗口，但这个标志还能避免
        // 从服务端（无控制台的父进程）继承一个附着的控制台——否则每次点通知都会
        // 在任务栏闪一下黑窗。
        std::process::Command::new(exe)
            .creation_flags(crate::tools::exec::CREATE_NO_WINDOW)
            .spawn()
            .map(|_child| ()) // 不等待：壳是常驻 GUI，`wait` 会挂住调用线程
    }

    fn focus(&self, hwnd: usize) {
        crate::win_dialog::bring_to_front(hwnd as windows_sys::Win32::Foundation::HWND);
    }
}

/// `/api/health` 的只读探针：与 [`ShellIo::find_pake`] **同一实现**，不另写一份枚举。
///
/// 单独一个固有方法而不是让调用方自己 `impl ShellIo`：健康快照在别的模块里，
/// 让它持有 trait 对象只会把「怎么查进程」这件 Win32 细节扩散出去。
impl WindowsShellIo {
    pub fn running(&self) -> Option<(u32, usize)> {
        <Self as ShellIo>::find_pake(self)
    }
}

/// 桌面壳的**可执行文件名**（不含 `.exe`）：`find_pake` 的唯一判据来源。
pub const PAKE_EXE_NAME: &str = "pake-coder";

/// 两次真实动作（spawn / 聚焦窗口）之间的最小间隔。
///
/// 通知会被连点，而 `launch` 是一次 `CreateProcess`、`focus` 是一次前台抢占；连点十下
/// 变成十次进程创建尝试在任务栏上就是十次黑窗闪。冷却窗口内的请求**如实返回**上一次的
/// 结局并标注 `throttled: true`，而不是伪造一次成功——「不做」与「做了」必须能分辨。
pub const ACTION_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(3);

/// 上次真实动作的发生时刻（进程级）。
///
/// 进程级而不是挂在 `AppState` 上：它描述的是「这个进程最近有没有动过别人的窗口」，
/// 与哪个 `Db` / 哪份配置无关。测试要重置它，走 [`reset_cooldown_for_test`]。
static LAST_ACTION: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// 距离上次真实动作是否已超过 [`ACTION_COOLDOWN`]（并顺带记录本次时刻）。
///
/// 语义是「取走这次机会」：返回 `true` 时已经把当前时刻记为最近一次动作，
/// 因此调用方不必再记一次（也不该在会失败的分支里提前调用它，否则失败的尝试
/// 也会占掉一个冷却窗口——那会让第二次点击被无谓地挡掉）。
fn take_action_slot() -> bool {
    let now = std::time::Instant::now();
    let Ok(mut last) = LAST_ACTION.lock() else {
        // 锁中毒（某次调用 panic）时**放行**：宁可多动一次，也不要永久卡住这个功能。
        return true;
    };
    match *last {
        Some(t) if now.duration_since(t) < ACTION_COOLDOWN => false,
        _ => {
            *last = Some(now);
            true
        }
    }
}

/// 重置冷却（仅测试）：避免用例之间互相挡。
#[cfg(test)]
pub fn reset_cooldown_for_test() {
    if let Ok(mut last) = LAST_ACTION.lock() {
        *last = None;
    }
}

/// 到不了 Windows API 的平台：一律报 `missing`，不假装成功。
#[cfg(not(windows))]
pub struct WindowsShellIo;

#[cfg(not(windows))]
impl ShellIo for WindowsShellIo {
    fn find_pake(&self) -> Option<(u32, usize)> {
        None
    }
    fn launch(&self, _exe: &std::path::Path) -> std::io::Result<()> {
        Err(std::io::Error::other("仅 Windows 支持拉起桌面壳"))
    }
    fn focus(&self, _hwnd: usize) {}
}

#[cfg(test)]
mod tests;
