//! Windows 原生对话框前台化辅助。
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
    EnumWindows, FindWindowW, GetClassNameW, GetWindowThreadProcessId, SetForegroundWindow,
    SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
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

unsafe fn bring_to_front(hwnd: HWND) {
    // Alt 键模拟解除 SetForegroundWindow 的前台锁定限制
    keybd_event(VK_MENU as u8, 0, 0, 0);
    keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
    let _ = SetForegroundWindow(hwnd);
    // 临时置顶再还原，确保视觉上盖住浏览器
    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
}

struct Ctx {
    pid: u32,
    found: Option<HWND>,
}

/// 枚举顶层窗口，找到本进程拥有的 #32770 对话框（不依赖标题）。
unsafe fn find_own_dialog(pid: u32) -> HWND {
    let mut ctx = Ctx { pid, found: None };
    EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as isize);
    ctx.found.unwrap_or(std::ptr::null_mut())
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: isize) -> i32 {
    let ctx = &mut *(lparam as *mut Ctx);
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
