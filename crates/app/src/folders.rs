//! 文件夹选择器辅助：默认基础路径（文档目录）、盘符枚举、目录书签存取。
//!
//! - 默认基础路径：打开「选择工作区目录」时落在 Windows 文档目录（Known Folder），
//!   缺失时回落用户主目录，再回落当前目录 —— 替代旧版「默认工作区」按钮的 cwd。
//! - 盘符：Windows 用 GetLogicalDrives 枚举逻辑盘并取卷标，供前端快速切换盘根。

use std::path::PathBuf;

/// 默认基础路径：Windows 文档目录；非 Windows 回落用户主目录/当前目录。
pub fn default_base_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(d) = win::known_folder(&win::FOLDERID_DOCUMENTS) {
            return d;
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let h = PathBuf::from(home.trim());
        if h.is_dir() {
            return h;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 本机逻辑盘符（卷标, 盘根），如 ("本地磁盘 (C:)", "C:\")。
pub fn drives() -> Vec<(String, String)> {
    #[cfg(windows)]
    {
        win::drives()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 规范化用户输入的目录路径：去首尾空白与尾部斜杠，**但盘根 `X:\` 必须保留尾斜杠**。
///
/// 关键坑：`D:\` 去掉尾斜杠会变成 `D:` —— 在 Windows 上它是「D 盘的当前目录」
/// （即跟随进程 cwd），而不是 D 盘根，会导致选择器列出完全错误的目录。
pub fn normalize_dir_input(s: &str) -> String {
    let t = s.trim().trim_end_matches(['/', '\\']);
    // 形如 `D:` / `d:` 的短盘符：补回尾斜杠作为盘根
    let b = t.as_bytes();
    if b.len() == 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return format!("{t}\\");
    }
    t.to_string()
}

#[cfg(windows)]
mod win {
    use std::path::PathBuf;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    // FOLDERID_Documents（windows-sys 常量，直接内联 GUID）
    pub const FOLDERID_DOCUMENTS: GUID = GUID::from_u128(0xfdd39ad0_238f_46af_adb4_6c85480369c7);

    /// 已知文件夹路径（如 文档/用户主目录），失败返回 None。
    pub fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: `SHGetKnownFolderPath` 成功时（`hr >= 0`）把一块由 **COM 分配器**
        // 持有的 NUL 结尾 UTF-16 串写进 `p`，所有权转移给调用方，必须用 `CoTaskMemFree`
        // 释放——本函数正是这么做的，且失败路径直接 return（那时不写 `p`）。
        // 扫长度用的是同一次调用给出的串；`from_raw_parts` 的 `len` 由扫描得出，
        // 不越界。
        unsafe {
            let mut p: *mut u16 = std::ptr::null_mut();
            // KF_FLAG_DEFAULT = 0，htoken = 当前用户
            let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p);
            if hr < 0 || p.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            CoTaskMemFree(p as *const core::ffi::c_void);
            let pb = PathBuf::from(s);
            if pb.is_dir() {
                Some(pb)
            } else {
                None
            }
        }
    }

    // Win32 磁盘类型常量（公开稳定值）
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_RAMDISK: u32 = 6;

    pub fn drives() -> Vec<(String, String)> {
        // SAFETY: `GetLogicalDrives` 无参数、无指针，返回位图，永远是安全的。
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let wroot: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wroot` 是刚构造的 UTF-16 + 结尾 NUL，形态正是 `GetDriveTypeW`
            // 要求的；它在本作用域内不被修改或释放，调用期间指针有效。
            let ty = unsafe { GetDriveTypeW(wroot.as_ptr()) };
            if !matches!(
                ty,
                DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_REMOTE | DRIVE_RAMDISK
            ) {
                continue;
            }
            // 卷标（网络盘/异常时可能失败，回落简单标签）
            let mut buf = [0u16; 128];
            // SAFETY: 输入 `wroot` 同上一处（UTF-16 + NUL、作用域内存活）；
            // 输出缓冲 `buf` 是 `[u16; 128]`，`buf.len()` 如实传入，API 不会写出边界。
            // 其余四个 `null_mut()` 参数文档允许为空（表示不取该项）。
            let ok = unsafe {
                GetVolumeInformationW(
                    wroot.as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            let mut label = String::new();
            if ok != 0 {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                label = String::from_utf16_lossy(&buf[..n]);
            }
            let label = if label.trim().is_empty() {
                format!("磁盘 ({letter}:)")
            } else {
                format!("{label} ({letter}:)")
            };
            out.push((label, root));
        }
        out
    }
}
