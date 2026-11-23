//! Windows 原生对话框与桌面壳窗口的前台化辅助。
//!
//! coder.exe 是后台进程（无窗口），Windows 会阻止非前台进程激活自己的窗口，
//! 导致 rfd 文件夹选择框弹在浏览器后面。这里启动监视线程：轮询找到对话框
//!（标题精确匹配，失败则按「本进程 pid + 类名 #32770」兜底），然后用
//!「模拟 Alt 键解锁前台限制 + SetForegroundWindow + 临时 TOPMOST」拉到最前。
//!
//! 同一套「解锁前台限制」的动作也被 [`crate::tools::shell_focus`] 复用：点通知要把
//! 桌面壳窗口带到前台，而 coder 同样不是前台进程——两处各写一份时，漏掉
//! Alt 键解锁那一侧就会表现为「点了通知没反应」（`SetForegroundWindow` 静默返回 false，
//! 且不报任何错）。所以公开入口统一成 [`bring_to_front`]。

#![cfg(windows)]

use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST,
    HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE,
};

const DIALOG_CLASS: &str = "#32770"; // 标准对话框窗口类

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 启动监视线程（最多轮询 5s），找到对话框后拉到前台。
pub fn bring_to_front_when_seen(title: &'static str) {
    std::thread::spawn(move || {
        let pid = std::process::id();
        let class = wide(DIALOG_CLASS);
        let name = wide(title);
        for _ in 0..160 {
            std::thread::sleep(Duration::from_millis(30));
            // SAFETY: 两个指针都来自本函数的 `wide()` 产生的 `Vec<u16>`（UTF-16 + 结尾 NUL，
            // 正是 Win32 要求的形态），且 `class` / `name` 在本作用域内一直存活、不会被释放
            // 或改写，所以指针在调用期间有效。返回值是句柄，按 null 判定即安全。
            unsafe {
                let mut hwnd = FindWindowW(class.as_ptr(), name.as_ptr());
                if hwnd.is_null() {
                    hwnd = find_own_dialog(pid);
                }
                if !hwnd.is_null() {
                    bring_to_front(hwnd);
                    return;
                }
            }
        }
    });
}

/// 把窗口带到前台（**唯一实现**：对话框监视线程与「点通知拉起桌面壳」共用）。
///
/// - 先 `SW_RESTORE`：托盘态 / 最小化的窗口必须先还原，否则 `SetForegroundWindow`
///   只把标题栏点亮、窗口仍是收起状态。
/// - Alt 键模拟解除 `SetForegroundWindow` 的前台锁定限制（后台进程请求前台通常被拒）。
/// - 临时置顶再还原，确保视觉上真的盖住浏览器。
///
/// 句柄无效时静默返回：调用方已按「拿到了一个非零句柄」做过判定，这里再报错也无从补救。
pub fn bring_to_front(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: 全部是「传一个句柄、不做指针解引用」的窗口操作。`hwnd` 已按 null 判过，
    // 且 `IsWindow` 再确认一次它仍是有效窗口；即便它在两次调用之间被别的线程销毁，
    // 这些 API 的行为也只是返回失败，不会造成内存不安全。`keybd_event` 不接受指针。
    unsafe {
        if IsWindow(hwnd) == 0 {
            return;
        }
        ShowWindow(hwnd, SW_RESTORE);
        keybd_event(VK_MENU as u8, 0, 0, 0);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
        SetForegroundWindow(hwnd);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }
}

/// 枚举「可执行文件名（不含 `.exe`，不区分大小写）等于 `name`」的进程，返回 pid 列表。
///
/// 为什么按**镜像名**而不是 `Get-Process` 式的 `ProcessName`：crate 名与 exe 名不同
/// （本仓 crate 叫 `app`、产物叫 `coder.exe`；桌面壳同理叫 `pake-coder.exe`），
/// 按进程名猜会在改名后静默失效。这里读的是进程自己的 `szExeFile`。
pub fn processes_by_exe_name(name: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let want = format!("{}.exe", name.to_lowercase());
    // SAFETY: 快照句柄由本函数创建、由本函数 `CloseHandle` 关闭，不逃逸；
    // `PROCESSENTRY32W` 是 POD，`mem::zeroed()` 后按文档先写 `dwSize` 再交给
    // `Process32FirstW/NextW` 填充。两个 API 都只写结构体内部、不持有它的指针。
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let exe = entry
                .szExeFile
                .iter()
                .take_while(|c| **c != 0)
                .copied()
                .collect::<Vec<u16>>();
            if String::from_utf16_lossy(&exe).to_lowercase() == want {
                out.push(entry.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out
}

/// 主窗口句柄的输出槽（`EnumWindows` 回调只能拿一个 `isize` 当上下文）。
struct WindowSlot {
    pid: u32,
    found: HWND,
}

/// 进程的主窗口句柄；没有可见窗口时返回 0。
///
/// 枚举该 pid 的**可见顶层窗口**，而不是读 `Get-Process` 的 `.MainWindowHandle`：
/// 后者对「窗口被隐藏」的进程返回 0，而 Tauri 的托盘态正是这个形态。
///
/// **必须跳过 Tauri 的 WebView 宿主窗口** —— 实测（本仓 2026-11-17，`pake-coder.exe`）：
/// 同一个 pid 至少有四个可见顶层窗口，其中 `class="c"` 的那个是 WebView2 的实现层窗口
/// （标题是 `com.pake.afc29a3-siw`），而人要的是标题为 `Coder` 的外框（`class="T"`）。
/// 枚举顺序不保证——先撞上宿主窗口就会把一个**最小化后永远拉不起来**的窗口当目标。
/// 判据：标题非空且类名不是 `c`（标题是区分两者最稳的事实）。
pub fn main_window(pid: u32) -> usize {
    let mut slot = WindowSlot {
        pid,
        found: std::ptr::null_mut(),
    };
    // SAFETY: `slot` 是本栈上的 `&mut`，在 `EnumWindows` 返回前一直存活，且枚举是
    // **同步**的（Win32 保证回调在该调用返回前全部执行完毕）——所以把它的裸指针交给
    // 回调是安全的。回调 `enum_visible_of_pid` 只从 `isize` 还原成 `&mut WindowSlot`
    // 并写 `found`，不跨线程、不保存指针。
    unsafe {
        EnumWindows(
            Some(enum_visible_of_pid),
            &mut slot as *mut WindowSlot as isize,
        );
    }
    slot.found as usize
}

/// 枚举顶层窗口，找到本进程拥有的 #32770 对话框（不依赖标题）。
unsafe fn find_own_dialog(pid: u32) -> HWND {
    let mut ctx = CtxForDialog { pid, found: None };
    // SAFETY: 与 `main_window` 同一条不变量——`ctx` 在同步枚举期间存活，
    // 回调只写其中的 `found`。
    unsafe { EnumWindows(Some(enum_cb), &mut ctx as *mut CtxForDialog as isize) };
    ctx.found.unwrap_or(std::ptr::null_mut())
}

/// 对话框枚举的上下文（`enum_cb` 专用，与 [`WindowSlot`] 分开：两者的 `found` 语义不同）。
struct CtxForDialog {
    pid: u32,
    found: Option<HWND>,
}

/// # Safety
///
/// 只能作为 `EnumWindows` 的回调传入，且 `lparam` 必须是 [`find_own_dialog`] 里那个
/// `&mut CtxForDialog` 的地址——本函数立刻把它还原成 `&mut` 并写 `found`。
unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: isize) -> i32 {
    let ctx = &mut *(lparam as *mut CtxForDialog);
    let mut out_pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut out_pid);
    if out_pid != ctx.pid {
        return 1;
    }
    let mut buf = [0u16; 32];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == DIALOG_CLASS {
        ctx.found = Some(hwnd);
        return 0;
    }
    1
}

/// 枚举窗口，取该 pid 的**主可见顶层窗口**（带标题、且不是 WebView 宿主窗口）。
///
/// # Safety
///
/// 只能作为 `EnumWindows` 的回调传入，且 `lparam` 必须是 [`main_window`] 里那个
/// `&mut WindowSlot` 的地址——本函数立刻把它还原成 `&mut` 并写 `found`。
unsafe extern "system" fn enum_visible_of_pid(hwnd: HWND, lparam: isize) -> i32 {
    let slot = &mut *(lparam as *mut WindowSlot);
    let mut out_pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut out_pid);
    if out_pid != slot.pid || IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    // 只要**有标题**的窗口：没标题的是辅助窗口（`HintWnd` / IME / 托盘隐藏窗 /
    // WebView 宿主），人要的那个外框标题就是应用名。
    if GetWindowTextLengthW(hwnd) <= 0 {
        return 1;
    }
    // 类名 `c` 是 WebView2 的宿主实现窗口（见 [`main_window`] 的实测记录）。
    let mut buf = [0u16; 32];
    let cn = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if cn == 1 && buf[0] == b'c' as u16 {
        return 1;
    }
    slot.found = hwnd;
    0
}
