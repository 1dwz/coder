//! Windows 原生对话框的前台化辅助。
//!
//! coder.exe 是后台进程（无窗口），Windows 会阻止非前台进程激活自己的窗口，
//! 导致 rfd 文件夹选择框弹在浏览器后面。这里启动监视线程：轮询找到对话框
//!（标题精确匹配，失败则按「本进程 pid + 类名 #32770」兜底），然后用
//!「模拟 Alt 键解锁前台限制 + SetForegroundWindow + 临时 TOPMOST」拉到最前。

#![cfg(windows)]

use std::time::Duration;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, GetWindowThreadProcessId, IsWindow,
    SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE,
    SWP_NOSIZE, SW_RESTORE,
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

/// 把窗口带到前台（对话框监视线程的唯一落点）。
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

/// 枚举顶层窗口，找到本进程拥有的 #32770 对话框（不依赖标题）。
unsafe fn find_own_dialog(pid: u32) -> HWND {
    let mut ctx = CtxForDialog { pid, found: None };
    // SAFETY: `ctx` 在同步枚举期间存活，回调只写其中的 `found`。
    unsafe { EnumWindows(Some(enum_cb), &mut ctx as *mut CtxForDialog as isize) };
    ctx.found.unwrap_or(std::ptr::null_mut())
}

/// 对话框枚举的上下文（`enum_cb` 专用）。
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
