//! 电脑控制底层能力：屏幕截图、鼠标、键盘、窗口/显示器枚举。
//!
//! # 为什么单独成模块
//!
//! 工具层（`tools/computer.rs`）只做参数校验与结果组装，把「怎么操作系统和驱动接口」
//! 留在本模块。这样：
//! - 非 Windows 平台只需在本模块给出「不支持」的明确错误，工具层代码零分支；
//! - 手工验证（离线调试坐标换算/DPI 处理）可以直接对着本模块写单元测试，
//!   不必绕经 agent 循环。
//!
//! # 平台范围
//!
//! 仅 Windows 实现。非 Windows 编译出**同签名**的桩函数，一律返回
//! [`ComputerError::Unsupported`]，保证上层不必 `cfg` 分支即可编译。
//!
//! # DPI 约定（最容易踩的坑）
//!
//! 进程未声明 DPI 感知时，Windows 会对 `GetSystemMetrics` / `GetCursorPos` 等做
//! **虚拟化缩放**：在 150% 缩放屏上 `GetSystemMetrics(SM_CXSCREEN)` 返回的是逻辑像素
//! （例如 1280），而 `BitBlt` 抓到的图片是物理像素（1920）。两者混用会让
//! 「截图 → 看图 → 点坐标」整条链路系统性偏移，且偏移量随缩放比变化、极难归因。
//!
//! 因此本模块在**首次调用**前执行 [`ensure_dpi_awareness`]，让所有坐标与尺寸统一为
//! 物理像素，并与截图尺寸同一坐标系。

use std::sync::Once;

/// 电脑控制相关错误。
#[derive(Debug)]
pub enum ComputerError {
    /// 当前平台不支持该能力（非 Windows，或系统调用失败）。
    Unsupported(String),
    /// 系统调用失败（附带 Win32 错误码）。
    Os(String),
    /// 参数非法（坐标越界等）。
    Invalid(String),
}

impl std::fmt::Display for ComputerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComputerError::Unsupported(m) => write!(f, "{m}"),
            ComputerError::Os(m) => write!(f, "系统调用失败: {m}"),
            ComputerError::Invalid(m) => write!(f, "参数非法: {m}"),
        }
    }
}

impl ComputerError {
    /// 转成工具结果里的 `error` 文案（统一前缀，便于模型识别可操作性）。
    pub fn message(&self) -> String {
        match self {
            ComputerError::Unsupported(m) => format!("当前环境不支持该操作: {m}"),
            ComputerError::Os(m) => format!("系统调用失败: {m}"),
            ComputerError::Invalid(m) => format!("参数非法: {m}"),
        }
    }
}

/// 一张屏幕截图（PNG 字节）。
pub struct Screenshot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 截图对应的屏幕区域（物理像素）：`[left, top, right, bottom]`（右下为开区间）。
    /// 模型据此把看图得到的坐标换算回屏幕坐标——**没有它，多显示器下坐标无从对齐**。
    pub region: [i32; 4],
    /// 该区域所属显示器索引（0 起）。
    pub monitor: usize,
}

/// 显示器信息。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    /// 工作区（去掉任务栏等保留区），物理像素 `[left, top, right, bottom]`
    pub work_area: [i32; 4],
    /// 全区域（含任务栏），物理像素
    pub bounds: [i32; 4],
    pub is_primary: bool,
}

/// 顶层窗口信息。
#[derive(Debug, Clone, serde::Serialize)]
pub struct WindowInfo {
    /// 窗口句柄（十进制字符串，供后续 `focus_window` 精确定位）。
    pub handle: String,
    pub title: String,
    pub class: String,
    /// 进程 id
    pub pid: u32,
    /// 是否最小化（最小化窗口无法截图/聚焦，如实告知模型）
    pub minimized: bool,
    /// 窗口矩形 `[left, top, right, bottom]`（物理像素）
    pub rect: [i32; 4],
}

/// 鼠标按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    /// 从工具参数解析（缺省左键）。
    pub fn parse(s: &str) -> Result<Self, ComputerError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "left" | "l" => Ok(MouseButton::Left),
            "right" | "r" => Ok(MouseButton::Right),
            "middle" | "m" => Ok(MouseButton::Middle),
            other => Err(ComputerError::Invalid(format!(
                "未知按键 `{other}`（可选 left / right / middle）"
            ))),
        }
    }
}

/// 当前主显示器尺寸（物理像素）。
pub fn screen_size() -> Result<(u32, u32), ComputerError> {
    platform::screen_size()
}

/// 枚举显示器（按系统顺序，索引即 `index` 字段）。
pub fn list_monitors() -> Result<Vec<MonitorInfo>, ComputerError> {
    platform::list_monitors()
}

/// 枚举可见的顶层窗口（有标题、非工具窗口、非本进程窗口）。
pub fn list_windows() -> Result<Vec<WindowInfo>, ComputerError> {
    platform::list_windows()
}

/// 抓取屏幕。
///
/// - `monitor`: `Some(i)` 只抓第 `i` 个显示器；`None` 抓整个虚拟屏幕（所有显示器拼接）。
/// - `region`: 可选裁剪区域（物理像素，相对 `monitor` 的左上前一坐标系）；`None` 抓全区域。
/// - `max_width`: 输出图片的最大宽度（等比缩放，`0` 表示不缩放）。**必须有上界**：
///   4K 全屏 PNG（base64 后数 MB）会直接顶穿上下文与 DB（与 `MAX_READ_BYTES` 同属一类防护）。
pub fn capture(
    monitor: Option<usize>,
    region: Option<[i32; 4]>,
    max_width: u32,
) -> Result<Screenshot, ComputerError> {
    platform::capture(monitor, region, max_width)
}

/// 读取剪贴板文本（图片/文件等非文本内容返回说明性文案）。
pub fn clipboard_text() -> Result<String, ComputerError> {
    platform::clipboard_text()
}

/// 移动鼠标到绝对坐标（物理像素）。
pub fn mouse_move(x: i32, y: i32) -> Result<(), ComputerError> {
    platform::mouse_move(x, y)
}

/// 在当前位置按下/抬起按键。
pub fn mouse_button(button: MouseButton, down: bool) -> Result<(), ComputerError> {
    platform::mouse_button(button, down)
}

/// 滚轮：`delta` 为「格数」（正 = 向上，负 = 向下，1 格 = 120 单位）。
pub fn mouse_wheel(delta: i32) -> Result<(), ComputerError> {
    platform::mouse_wheel(delta)
}

/// 敲键序列。
///
/// `chord` 形如 `ctrl+shift+a`、`enter`、`f5`、`cmd+c`。修饰键一次性按住再放开，
/// 保证 `ctrl` 不会在目标按键按下前被释放（这是「组合键变成单键」的最常见成因）。
pub fn key_chord(chord: &str) -> Result<(), ComputerError> {
    platform::key_chord(chord)
}

/// 输入文本（逐字符，支持中文等非 ASCII：走 `SendInput` 的 unicode 扫描码）。
pub fn type_text(text: &str) -> Result<(), ComputerError> {
    platform::type_text(text)
}

/// 聚焦某窗口（`handle` 为 [`list_windows`] 返回的十进制句柄字符串）。
pub fn focus_window(handle: &str) -> Result<(), ComputerError> {
    platform::focus_window(handle)
}

/// 进程级一次性 DPI 感知设置（幂等）。
fn ensure_dpi_awareness_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(platform::set_dpi_awareness);
}

#[cfg(windows)]
mod platform {
    use super::*;

    use windows_sys::Win32::Foundation::{BOOL, FALSE, HWND, LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
        MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_WHEEL, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VIRTUAL_KEY, VK_BACK, VK_DELETE,
        VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
        VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetSystemMetrics, GetWindowLongW,
        GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible,
        SetForegroundWindow, ShowWindow, SW_RESTORE, WS_EX_TOOLWINDOW,
        GWL_EXSTYLE,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    /// 物理屏幕坐标的最大值（Windows 的虚拟桌面坐标空间）。
    /// `MOUSEEVENTF_ABSOLUTE` 的坐标被归一化到 0..65535 的 16 位值，
    /// 该换算用的是 `SM_CXVIRTUALSCREEN` / `SM_CYVIRTUALSCREEN`，**不是主屏尺寸**——
    /// 用主屏尺寸换算会让多显示器或非主屏上的点击系统性偏移。
    const MOUSE_ABS_MAX: i64 = 65535;

    /// 声明进程级 DPI 感知（每显示器 V2）。
    ///
    /// 失败（旧系统不支持该上下文）不是致命错误：退化为默认虚拟化行为，
    /// 但**必须**留日志，否则「坐标与截图系统性偏移」会变成无从归因的谜题。
    pub(super) fn set_dpi_awareness() {
        let ok = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if ok == 0 {
            tracing::warn!(
                "设置 DPI 感知失败（屏幕截图/点击坐标可能按缩放比缩放，与截图尺寸不一致）"
            );
        }
    }

    fn metric(index: i32) -> i32 {
        unsafe { GetSystemMetrics(index) }
    }

    pub(super) fn virtual_metrics() -> (i32, i32, i32, i32) {
        // SM_XVIRTUALSCREEN=76, SM_YVIRTUALSCREEN=77, SM_CXVIRTUALSCREEN=78, SM_CYVIRTUALSCREEN=79
        (
            metric(76),
            metric(77),
            metric(78).max(1),
            metric(79).max(1),
        )
    }

    pub(super) fn screen_size() -> Result<(u32, u32), ComputerError> {
        ensure_dpi_awareness_once();
        // SM_CXSCREEN=0 / SM_CYSCREEN=1：主显示器
        let (w, h) = (metric(0), metric(1));
        if w <= 0 || h <= 0 {
            return Err(ComputerError::Os("读取主显示器尺寸失败".into()));
        }
        Ok((w as u32, h as u32))
    }

    /// 枚举显示器：用 `EnumDisplayMonitors` 而不是 `GetSystemMetrics`，
    /// 后者只给一个聚合矩形，无法区分多屏边界（多屏下的窗口/截图范围就没法判断）。
    pub(super) fn list_monitors() -> Result<Vec<MonitorInfo>, ComputerError> {
        use windows_sys::Win32::Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, MONITORINFO, MONITORINFOEXW,
        };

        // MONITORINFOF_PRIMARY = 1（windows-sys 未导出，按 Win32 文档定义）
        const MONITORINFOF_PRIMARY: u32 = 1;

        ensure_dpi_awareness_once();

        /// 显示器枚举回调：把 `MONITORINFOEXW` 转成 [`MonitorInfo`]。
        ///
        /// 主显示器判据用 `MONITORINFOF_PRIMARY` 标志（系统权威答案），
        /// **不用**「左上角在 (0,0) 且尺寸等于主屏」——那是巧合推断：把主屏设为非 0 原点
        /// （多屏排列方式之一）时会全盘判错。
        unsafe extern "system" fn cb(
            hmon: *mut core::ffi::c_void,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let out = &mut *(lparam as *mut Vec<MonitorInfo>);
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, (&mut mi as *mut MONITORINFOEXW).cast::<MONITORINFO>()) != 0 {
                let name_len = mi
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(mi.szDevice.len());
                let name = String::from_utf16_lossy(&mi.szDevice[..name_len]);
                let b = mi.monitorInfo.rcMonitor;
                let w = mi.monitorInfo.rcWork;
                out.push(MonitorInfo {
                    index: out.len(),
                    name,
                    work_area: [w.left, w.top, w.right, w.bottom],
                    bounds: [b.left, b.top, b.right, b.bottom],
                    is_primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
            TRUE
        }

        let mut out: Vec<MonitorInfo> = Vec::new();
        let ok = unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(cb),
                &mut out as *mut Vec<MonitorInfo> as LPARAM,
            )
        };
        if ok == 0 {
            return Err(ComputerError::Os("枚举显示器失败".into()));
        }
        if out.is_empty() {
            // 无显示器（无头会话）：如实报错，不要伪造一个假屏
            return Err(ComputerError::Unsupported(
                "未检测到任何显示器（当前会话可能运行在无桌面环境中）".into(),
            ));
        }
        Ok(out)
    }

    struct WindowCtx {
        own_pid: u32,
        out: Vec<WindowInfo>,
        limit: usize,
    }

    pub(super) fn list_windows() -> Result<Vec<WindowInfo>, ComputerError> {
        ensure_dpi_awareness_once();
        const LIMIT: usize = 200; // 与工具输出上界一致：避免巨型桌面枚举撑爆工具结果

        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut WindowCtx);
            if ctx.out.len() >= ctx.limit {
                return FALSE; // 达到上限即停止枚举
            }
            if IsWindowVisible(hwnd) == 0 {
                return TRUE;
            }
            // 工具窗口（托盘图标、输入法候选等）不是用户可操作对象，列出只会误导模型
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW != 0 {
                return TRUE;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return TRUE; // 无标题窗口（多为容器/隐藏面板）
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return TRUE;
            }
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            let mut pid = 0u32;
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd, &mut pid,
            );
            // 排除自身：coder 自己的窗口（含原生对话框）不该成为「电脑控制」的目标——
            // 让模型去点自己会形成自指循环，且通常并非用户意图。
            if pid == ctx.own_pid {
                return TRUE;
            }
            let mut class_buf = [0u16; 256];
            let cn = windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(
                hwnd,
                class_buf.as_mut_ptr(),
                class_buf.len() as i32,
            );
            let class = if cn > 0 {
                String::from_utf16_lossy(&class_buf[..cn as usize])
            } else {
                String::new()
            };
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) == 0 {
                return TRUE;
            }
            ctx.out.push(WindowInfo {
                handle: format!("{}", hwnd as isize),
                title,
                class,
                pid,
                minimized: IsIconic(hwnd) != 0,
                rect: [r.left, r.top, r.right, r.bottom],
            });
            TRUE
        }

        let mut ctx = WindowCtx {
            own_pid: unsafe { GetCurrentProcessId() },
            out: Vec::new(),
            limit: LIMIT,
        };
        let ok = unsafe {
            EnumWindows(
                Some(cb),
                &mut ctx as *mut WindowCtx as LPARAM,
            )
        };
        if ok == 0 && ctx.out.is_empty() {
            return Err(ComputerError::Os("枚举窗口失败".into()));
        }
        Ok(ctx.out)
    }

    /// 计算截图区域（物理像素，绝对屏幕坐标）+ 该区域所属显示器索引。
    pub(super) fn resolve_region(
        monitor: Option<usize>,
        region: Option<[i32; 4]>,
    ) -> Result<([i32; 4], usize), ComputerError> {
        let monitors = list_monitors()?;
        let base = match monitor {
            Some(i) => {
                let m = monitors.get(i).ok_or_else(|| {
                    ComputerError::Invalid(format!(
                        "显示器索引 {i} 越界（共 {} 个，索引从 0 开始）",
                        monitors.len()
                    ))
                })?;
                (m.bounds, i)
            }
            None => {
                let (x, y, w, h) = virtual_metrics();
                ([x, y, x + w, y + h], 0)
            }
        };
        let (bounds, index) = base;
        let full_w = (bounds[2] - bounds[0]).max(1);
        let full_h = (bounds[3] - bounds[1]).max(1);
        let mut r = match region {
            Some(v) => v,
            None => [0, 0, full_w, full_h],
        };
        if r[2] <= r[0] || r[3] <= r[1] {
            return Err(ComputerError::Invalid(format!(
                "region 非法：{r:?}（需满足 left < right 且 top < bottom）"
            )));
        }
        // 裁剪到该显示器范围内：越界区域在 `BitBlt` 下会得到黑边，不如明确拒绝/收敛
        r[0] = r[0].max(0);
        r[1] = r[1].max(0);
        r[2] = r[2].min(full_w);
        r[3] = r[3].min(full_h);
        if r[2] <= r[0] || r[3] <= r[1] {
            return Err(ComputerError::Invalid(format!(
                "region 不在显示器 {index} 范围内（可用 0..{full_w} x 0..{full_h}）"
            )));
        }
        Ok((
            [
                bounds[0] + r[0],
                bounds[1] + r[1],
                bounds[0] + r[2],
                bounds[1] + r[3],
            ],
            index,
        ))
    }

    /// 抓屏 → BGRA 像素缓冲。
    fn grab_bgra(region: [i32; 4]) -> Result<(Vec<u8>, u32, u32), ComputerError> {
        let w = region[2] - region[0];
        let h = region[3] - region[1];
        unsafe {
            let screen_dc = GetDC(std::ptr::null_mut());
            if screen_dc.is_null() {
                return Err(ComputerError::Os("GetDC 失败".into()));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bitmap: HBITMAP = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bitmap);

            // CAPTUREBLT：把分层窗口（部分带透明/半透明的浮层）一并抓进来，
            // 否则某些窗口会以「空白」出现在截图里，模型据此判断不了界面。
            let blt_ok = BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                region[0],
                region[1],
                SRCCOPY | CAPTUREBLT,
            );
            // BitBlt 的返回值只表示「是否发生位块传输」（远距传输成功时可能返回 0），
            // 因此**不作为失败判据**；真正的判据是 GetDIBits 是否取回全部扫描行。
            // 这里保留该调用结果仅用于日志诊断。
            if blt_ok == 0 {
                tracing::debug!("BitBlt 返回 0（可能是远距传输），继续校验 GetDIBits 结果");
            }

            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            // 负高度 = 自顶向下 DIB。**必须如此**：正高度得到的是自底向上位图，
            // 转 PNG 时会上下翻转（截图看起来「镜像」），且不同 DPI 下表现不一致。
            info.bmiHeader.biHeight = -h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;

            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let copied = GetDIBits(
                mem_dc,
                bitmap,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                &mut info,
                DIB_RGB_COLORS,
            );

            // 无论成功与否都要释放 GDI 对象：抓屏是高频操作（GUI 自动化每秒可能多次），
            // 泄漏 DC/位图会很快耗尽 GDI 句柄（系统级上限 10000，撞上后整个进程画不出任何界面）。
            SelectObject(mem_dc, old);
            DeleteObject(bitmap);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);

            if copied == 0 {
                return Err(ComputerError::Os("BitBlt/GetDIBits 抓屏失败".into()));
            }
            Ok((buf, w as u32, h as u32))
        }
    }

    /// BGRA → PNG（可选等比缩放到 `max_width` 以内）。
    pub(super) fn encode_png(
        bgra: &[u8],
        w: u32,
        h: u32,
        max_width: u32,
    ) -> Result<(Vec<u8>, u32, u32), ComputerError> {
        let (out_w, out_h) = if max_width > 0 && w > max_width {
            let scale = max_width as f64 / w as f64;
            ((max_width).max(1), ((h as f64 * scale).round() as u32).max(1))
        } else {
            (w, h)
        };
        // BGRA → RGB（PNG 编码器按 RGB 解释字节；不换序会出现红蓝互换）
        //
        // 为什么丢掉 alpha：屏幕没有透明通道。旧写法先把第 4 字节填成 255「以便查看器显示」，
        // 再让压缩器去消掉这份恒定值——每像素白付 1 字节的原始数据。
        // PNG 的 RGB 色彩类型本就表示不透明图，语义完全等价。
        let mut rgb = vec![0u8; (out_w as usize) * (out_h as usize) * 3];
        for y in 0..out_h {
            // 最近邻采样：缩放只用于「让整屏塞进上下文」，不需要高质量重采样，
            // 而最近邻是纯整数运算、无浮点抖动，也便于单测断言。
            let sy = (y as u64 * h as u64 / out_h as u64) as u32;
            for x in 0..out_w {
                let sx = (x as u64 * w as u64 / out_w as u64) as u32;
                let si = ((sy as usize) * (w as usize) + sx as usize) * 4;
                let di = ((y as usize) * (out_w as usize) + x as usize) * 3;
                rgb[di] = bgra[si + 2];
                rgb[di + 1] = bgra[si + 1];
                rgb[di + 2] = bgra[si];
            }
        }
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, out_w, out_h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            // 桌面截图的字节数主要由这两项决定（默认是 deflate 普通档 + 固定 Sub 滤波）：
            // 屏幕内容以「大段近似重复的像素行」为主，逐行自适应挑预测器能明显变小。
            // 实测 1600x900 全屏：3,737,117 字节 → 2,815,871 字节（base64 4.98 MB → 3.75 MB）。
            // 注意这仍只是常数级改善——数量级的改善要靠「每会话图片保留上限」
            // （见 `db::TOOL_IMAGE_KEEP_LAST`）与更小的 `max_width`。
            enc.set_compression(png::Compression::Best);
            enc.set_filter(png::FilterType::Paeth);
            enc.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
            let mut writer = enc
                .write_header()
                .map_err(|e| ComputerError::Os(format!("PNG 编码失败: {e}")))?;
            writer
                .write_image_data(&rgb)
                .map_err(|e| ComputerError::Os(format!("PNG 写入失败: {e}")))?;
        }
        Ok((png, out_w, out_h))
    }

    pub(super) fn capture(
        monitor: Option<usize>,
        region: Option<[i32; 4]>,
        max_width: u32,
    ) -> Result<Screenshot, ComputerError> {
        ensure_dpi_awareness_once();
        let (abs, index) = resolve_region(monitor, region)?;
        let (bgra, w, h) = grab_bgra(abs)?;
        let (png, out_w, out_h) = encode_png(&bgra, w, h, max_width)?;
        Ok(Screenshot {
            png,
            width: out_w,
            height: out_h,
            region: abs,
            monitor: index,
        })
    }

    /// 读剪贴板文本。
    ///
    /// 只支持 `CF_UNICODETEXT`：剪贴板里的图片/文件列表没有「文本语义」，
    /// 硬转成字节流给模型看只会误导；此时明确告知不支持。
    pub(super) fn clipboard_text() -> Result<String, ComputerError> {
        ensure_dpi_awareness_once();
        // CF_UNICODETEXT = 13（windows-sys 未导出该常量，按 Win32 文档定义）
        const CF_UNICODETEXT: u32 = 13;
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err(ComputerError::Os("打开剪贴板失败（可能被其它程序占用）".into()));
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                CloseClipboard();
                return Err(ComputerError::Unsupported(
                    "剪贴板中没有文本内容（图片/文件等非文本格式暂不支持读取）".into(),
                ));
            }
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                CloseClipboard();
                return Err(ComputerError::Os("锁定剪贴板内存失败".into()));
            }
            let mut len = 0usize;
            let p = ptr as *const u16;
            while *p.add(len) != 0 {
                len += 1;
                // 防御：异常剪贴板内容可能不带结束符，硬扫会读越界。上限 1M 字符
                // （远超正常文本，且与工具结果上界同一量级）。
                if len > 1_048_576 {
                    break;
                }
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            GlobalUnlock(handle);
            CloseClipboard();
            Ok(text)
        }
    }

    /// 绝对坐标 → `SendInput` 归一化坐标。
    pub(super) fn abs_norm(x: i32, y: i32) -> (i32, i32) {
        let (vx, vy, vw, vh) = virtual_metrics();
        // 归一化公式与 Windows 文档一致：((absolute - virtual_origin) * 65535) / (size - 1)。
        // 分母必须减 1，否则右下角 1 像素永远点不到（经典 off-by-one）。
        let nx = ((x - vx) as i64 * MOUSE_ABS_MAX / (vw as i64 - 1).max(1)) as i32;
        let ny = ((y - vy) as i64 * MOUSE_ABS_MAX / (vh as i64 - 1).max(1)) as i32;
        (nx.clamp(0, MOUSE_ABS_MAX as i32), ny.clamp(0, MOUSE_ABS_MAX as i32))
    }

    fn send_mouse(dx: i32, dy: i32, flags: u32, data: u32) -> Result<(), ComputerError> {
        let input = INPUT {
            r#type: INPUT_KEYBOARD, // 结构体联合体：MOUSEINPUT 与 KEYBDINPUT 共用同一块内存
            Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        if sent != 1 {
            return Err(ComputerError::Os("SendInput(鼠标) 失败".into()));
        }
        Ok(())
    }

    pub(super) fn mouse_move(x: i32, y: i32) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        let (nx, ny) = abs_norm(x, y);
        // VIRTUALDESK 必须与 ABSOLUTE 同用：否则坐标按主屏解释，副屏点击全部落在主屏上
        send_mouse(nx, ny, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, 0)
    }

    pub(super) fn mouse_button(button: MouseButton, down: bool) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        let flag = match (button, down) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        send_mouse(0, 0, flag, 0)
    }

    pub(super) fn mouse_wheel(delta: i32) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        const WHEEL_DELTA: i32 = 120;
        send_mouse(0, 0, MOUSEEVENTF_WHEEL, (delta * WHEEL_DELTA) as u32)
    }

    /// 修饰键名 → VK 码。
    pub(super) fn modifier_vk(name: &str) -> Option<VIRTUAL_KEY> {
        // 只接受修饰键；普通按键走 `key_vk`
        Some(match name {
            "ctrl" | "control" => 0x11,
            "shift" => 0x10,
            "alt" | "menu" => 0x12,
            "win" | "lwin" | "cmd" | "super" | "meta" => 0x5B, // VK_LWIN
            _ => return None,
        })
    }

    /// 单键名 → VK 码（大小写不敏感；支持 a-z / 0-9 / 常用功能键与符号别名）。
    pub(super) fn key_vk(name: &str) -> Option<VIRTUAL_KEY> {
        let n = name.trim().to_ascii_lowercase();
        if n.len() == 1 {
            let c = n.chars().next()?;
            if c.is_ascii_alphabetic() {
                return Some(c.to_ascii_uppercase() as u16);
            }
            if c.is_ascii_digit() {
                return Some(c as u16);
            }
        }
        Some(match n.as_str() {
            "enter" | "return" => VK_RETURN,
            "esc" | "escape" => VK_ESCAPE,
            "tab" => VK_TAB,
            "space" => VK_SPACE,
            "backspace" | "back" => VK_BACK,
            "delete" | "del" => VK_DELETE,
            "up" => VK_UP,
            "down" => VK_DOWN,
            "left" => VK_LEFT,
            "right" => VK_RIGHT,
            "home" => VK_HOME,
            "end" => VK_END,
            "pageup" | "pgup" => 0x21,
            "pagedown" | "pgdn" => 0x22,
            "insert" | "ins" => 0x2D,
            "capslock" => 0x14,
            "printscreen" | "prtsc" => 0x2C,
            "f1" => 0x70,
            "f2" => 0x71,
            "f3" => 0x72,
            "f4" => 0x73,
            "f5" => 0x74,
            "f6" => 0x75,
            "f7" => 0x76,
            "f8" => 0x77,
            "f9" => 0x78,
            "f10" => 0x79,
            "f11" => 0x7A,
            "f12" => 0x7B,
            _ => return None,
        })
    }

    fn send_key(vk: VIRTUAL_KEY, up: bool) -> Result<(), ComputerError> {
        let flags: KEYBD_EVENT_FLAGS = if up { KEYEVENTF_KEYUP } else { 0 };
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
                ki: windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
        if sent != 1 {
            return Err(ComputerError::Os("SendInput(键盘) 失败".into()));
        }
        Ok(())
    }

    pub(super) fn key_chord(chord: &str) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        let raw = chord.trim();
        if raw.is_empty() {
            return Err(ComputerError::Invalid("keys 不能为空".into()));
        }
        let parts: Vec<&str> = raw
            .split('+')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Err(ComputerError::Invalid(format!("无法解析按键组合 `{chord}`")));
        }
        let (last, mods) = parts.split_last().expect("非空已保证");
        let mut mod_vks: Vec<VIRTUAL_KEY> = Vec::new();
        for m in mods {
            let vk = modifier_vk(&m.to_ascii_lowercase()).ok_or_else(|| {
                ComputerError::Invalid(format!(
                    "`{m}` 不是修饰键（修饰键只能是 ctrl / shift / alt / win）"
                ))
            })?;
            mod_vks.push(vk);
        }
        let key = key_vk(last)
            .ok_or_else(|| ComputerError::Invalid(format!("无法识别的按键名 `{last}`")))?;

        // 按住全部修饰键 → 敲主键 → **逆序**放开修饰键。
        // 逆序释放是 Windows 期望的顺序；顺序颠倒时部分应用（尤其老式 Win32 程序）
        // 会收不到完整组合。
        for vk in &mod_vks {
            send_key(*vk, false)?;
        }
        let press = send_key(key, false).and_then(|_| send_key(key, true));
        for vk in mod_vks.iter().rev() {
            // 即使主键发送失败也必须释放修饰键，否则会留下「ctrl 永久按下」的粘滞状态，
            // 用户后续所有输入都被污染（比本次失败严重得多）。
            let _ = send_key(*vk, true);
        }
        press
    }

    pub(super) fn type_text(text: &str) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        if text.is_empty() {
            return Err(ComputerError::Invalid("text 不能为空".into()));
        }
        for ch in text.chars() {
            if ch == '\r' {
                continue; // CRLF 中的 CR 跳过：Enter 由 \n 分支单独发送，避免双回车
            }
            if ch == '\n' {
                send_key(VK_RETURN, false)?;
                send_key(VK_RETURN, true)?;
                continue;
            }
            // 走 KEYEVENTF_UNICODE：wVk=0 + wScan=该字符的 UTF-16 码元。
            // 这样中文/emoji 也能输入；用 VkKeyScan 的字符映射只能覆盖当前键盘布局下的 ASCII。
            let mut units = [0u16; 2];
            let encoded = ch.encode_utf16(&mut units);
            for u in encoded.iter() {
                let mut ki: windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYBDINPUT =
                    unsafe { std::mem::zeroed() };
                ki.wVk = 0;
                ki.wScan = *u;
                ki.dwFlags = KEYEVENTF_UNICODE;
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 { ki },
                };
                let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
                if sent != 1 {
                    return Err(ComputerError::Os("SendInput(文本) 失败".into()));
                }
                let mut up = ki;
                up.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
                let input_up = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 { ki: up },
                };
                let sent_up =
                    unsafe { SendInput(1, &input_up, std::mem::size_of::<INPUT>() as i32) };
                if sent_up != 1 {
                    return Err(ComputerError::Os("SendInput(文本·抬起) 失败".into()));
                }
            }
        }
        Ok(())
    }

    pub(super) fn focus_window(handle: &str) -> Result<(), ComputerError> {
        ensure_dpi_awareness_once();
        let hwnd: HWND = handle
            .trim()
            .parse::<isize>()
            .map_err(|_| {
                ComputerError::Invalid(format!(
                    "窗口句柄 `{handle}` 不是合法数值（应为 list_windows 返回的 handle 字段）"
                ))
            })? as HWND;
        if hwnd.is_null() {
            return Err(ComputerError::Invalid("窗口句柄不能为空".into()));
        }
        unsafe {
            // 最小化窗口必须先还原：`SetForegroundWindow` 对最小化窗口无效（界面不会出现，
            // 后续点击会落在别处，表现为「点了没反应」）。
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd) == 0 {
                // 失败通常是前台锁定（本进程不是当前前台进程）。如实告知，并给出
                // 可行的绕过方式——谎报成功会让模型以为后续点击有效。
                return Err(ComputerError::Unsupported(format!(
                    "无法把窗口 {handle} 切到前台（Windows 前台锁定：本进程当前不是前台进程）。\
                     可先点击该窗口可见区域使其获得焦点，或改用 click 直接点击其界面元素。"
                )));
            }
            let _ = SW_RESTORE; // 常量引用（保持导入语义清晰）：最小化窗口的还原标志
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub(super) fn set_dpi_awareness() {}

    fn unsupported<T>() -> Result<T, ComputerError> {
        Err(ComputerError::Unsupported(
            "电脑控制工具目前仅支持 Windows".into(),
        ))
    }

    pub(super) fn screen_size() -> Result<(u32, u32), ComputerError> {
        unsupported()
    }
    pub(super) fn list_monitors() -> Result<Vec<MonitorInfo>, ComputerError> {
        unsupported()
    }
    pub(super) fn list_windows() -> Result<Vec<WindowInfo>, ComputerError> {
        unsupported()
    }
    pub(super) fn capture(
        _monitor: Option<usize>,
        _region: Option<[i32; 4]>,
        _max_width: u32,
    ) -> Result<Screenshot, ComputerError> {
        unsupported()
    }
    pub(super) fn clipboard_text() -> Result<String, ComputerError> {
        unsupported()
    }
    pub(super) fn mouse_move(_x: i32, _y: i32) -> Result<(), ComputerError> {
        unsupported()
    }
    pub(super) fn mouse_button(_b: MouseButton, _down: bool) -> Result<(), ComputerError> {
        unsupported()
    }
    pub(super) fn mouse_wheel(_delta: i32) -> Result<(), ComputerError> {
        unsupported()
    }
    pub(super) fn key_chord(_chord: &str) -> Result<(), ComputerError> {
        unsupported()
    }
    pub(super) fn type_text(_text: &str) -> Result<(), ComputerError> {
        unsupported()
    }
    pub(super) fn focus_window(_handle: &str) -> Result<(), ComputerError> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按键/修饰键解析是纯逻辑，任何平台都可测。
    #[cfg(windows)]
    #[test]
    fn 修饰键与按键名解析() {
        // 修饰键：常见别名都要认
        for n in ["ctrl", "control"] {
            assert!(platform::modifier_vk(n).is_some(), "{n} 应识别为修饰键");
        }
        assert!(platform::modifier_vk("shift").is_some());
        assert!(platform::modifier_vk("alt").is_some());
        assert!(platform::modifier_vk("win").is_some());
        // 非修饰键不得被误认为修饰键
        assert!(platform::modifier_vk("a").is_none());
        assert!(platform::modifier_vk("enter").is_none());

        // 单字符：字母大小写无关、数字支持
        assert_eq!(platform::key_vk("A"), platform::key_vk("a"));
        assert!(platform::key_vk("7").is_some());
        // 功能键与常用键
        for n in ["f1", "f12", "enter", "escape", "tab", "space", "pagedown"] {
            assert!(platform::key_vk(n).is_some(), "{n} 应可识别");
        }
        // 无法识别的名字必须返回 None（由调用方报「无法识别的按键名」），不得静默当作某个键
        assert!(platform::key_vk("nosuchkey").is_none());
    }

    /// 越界显示器索引必须报错，不得静默回落到主屏——静默回落会让模型以为
    /// 「我截的是副屏」而实际拿到主屏，据此做的判断全错。
    #[cfg(windows)]
    #[test]
    fn 显示器索引越界报错() {
        let err = platform::resolve_region(Some(999), None).unwrap_err();
        assert!(
            matches!(err, ComputerError::Invalid(_)),
            "越界索引应为参数错误: {err:?}"
        );
    }

    /// region 校验：反向/零面积区域必须拒绝（BitBlt 对这类输入行为未定义）。
    #[cfg(windows)]
    #[test]
    fn region非法被拒绝() {
        let err = platform::resolve_region(None, Some([100, 100, 100, 200])).unwrap_err();
        assert!(matches!(err, ComputerError::Invalid(_)), "{err:?}");
        let err2 = platform::resolve_region(None, Some([10, 10, 20, 10])).unwrap_err();
        assert!(matches!(err2, ComputerError::Invalid(_)), "{err2:?}");
    }

    /// 鼠标绝对坐标归一化的 off-by-one：右下角必须可达（归一化分母为 size-1）。
    #[cfg(windows)]
    #[test]
    fn 坐标归一化覆盖全屏且不越界() {
        let (vx, vy, vw, vh) = platform::virtual_metrics();
        let (nx, ny) = platform::abs_norm(vx, vy);
        assert_eq!((nx, ny), (0, 0), "左上角应归一化为 (0,0)");
        let (mx, my) = platform::abs_norm(vx + vw - 1, vy + vh - 1);
        assert_eq!(
            (mx, my),
            (65535, 65535),
            "右下角像素必须归一化为 65535（分母用 size-1）"
        );
        // 越界输入被 clamp，不得回绕成负值（回绕会把「右下角」点到「左上角」）
        let (cx, cy) = platform::abs_norm(vx + vw * 4, vy + vh * 4);
        assert!(cx <= 65535 && cy <= 65535 && cx >= 0 && cy >= 0);
    }

    /// DPI 感知设置必须幂等且不 panic（多次调用只生效一次）。
    #[test]
    fn dpi感知幂等() {
        ensure_dpi_awareness_once();
        ensure_dpi_awareness_once();
    }

    /// 截图 PNG：必须是**合法且颜色正确**的 RGB 图，且比默认编码档显著更小。
    ///
    /// 为什么钉这条：一次全屏截图的字节数直接决定库体积与每次请求体（实测默认档
    /// 1600x900 是 3,737,117 字节，base64 后 4.98 MB）。改动的两个旋钮——去掉恒为 255 的
    /// alpha、开自适应滤波 + 最高压缩——都必须可验证：
    /// * 颜色类型与像素值要断言，否则「丢 alpha」写错就是红蓝互换或整图错位；
    /// * 尺寸收益要断言，否则将来有人把配置改回默认，这条静默通过而库里继续存 5 MB/张。
    #[cfg(windows)]
    #[test]
    fn 截图PNG是合法RGB且比默认档明显更小() {
        let (w, h) = (1280u32, 800u32);
        // 造一张「像桌面」的图：大块平坦底色 + 几个窗口 + 高频文字行。
        // 用同一份像素去比两种编码配置，才是可比的。
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 4;
                let in_window = (200..900).contains(&x) && (120..600).contains(&y);
                let title_bar = in_window && (120..148).contains(&y);
                let text_row = in_window && y % 7 == 0 && x % 3 != 0;
                let (b, g, r) = if title_bar {
                    (120u8, 90u8, 40u8)
                } else if text_row {
                    (245, 243, 240)
                } else if in_window {
                    (252, 252, 252)
                } else {
                    (160, 120, 60) // 壁纸
                };
                bgra[i] = b;
                bgra[i + 1] = g;
                bgra[i + 2] = r;
                bgra[i + 3] = 255;
            }
        }

        let (png, ow, oh) = platform::encode_png(&bgra, w, h, 0).unwrap();
        assert_eq!((ow, oh), (w, h));

        // 解码回来：色彩类型必须是 RGB（无 alpha），且像素与源一致（防红蓝互换/错位）
        let mut reader = png::Decoder::new(&png[..]).read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(
            info.color_type,
            png::ColorType::Rgb,
            "屏幕截图不该带恒为 255 的 alpha 通道"
        );
        assert_eq!((info.width, info.height), (w, h));
        for (x, y) in [(5u32, 5u32), (640, 130), (300, 400), (1275, 799)] {
            let src = ((y as usize) * (w as usize) + x as usize) * 4;
            let dst = ((y as usize) * (w as usize) + x as usize) * 3;
            assert_eq!(
                &buf[dst..dst + 3],
                &[bgra[src + 2], bgra[src + 1], bgra[src]],
                "像素 ({x},{y}) 通道顺序或对齐错了"
            );
        }

        // 与「旧写法」同像素对比：RGBA + 默认压缩 + 默认固定滤波
        let mut legacy = Vec::new();
        {
            let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
            for k in 0..(w as usize) * (h as usize) {
                rgba[k * 4] = bgra[k * 4 + 2];
                rgba[k * 4 + 1] = bgra[k * 4 + 1];
                rgba[k * 4 + 2] = bgra[k * 4];
                rgba[k * 4 + 3] = 255;
            }
            let mut enc = png::Encoder::new(&mut legacy, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&rgba)
                .unwrap();
        }
        assert!(
            png.len() * 2 < legacy.len(),
            "同一份像素，本档应显著小于默认档（改回默认配置即红）；实测 {} vs {} 字节",
            png.len(),
            legacy.len()
        );
    }

    /// 错误文案必须带可操作前缀（模型据此判断是环境问题还是参数问题）。
    #[test]
    fn 错误文案带前缀() {
        assert!(ComputerError::Unsupported("x".into())
            .message()
            .starts_with("当前环境不支持该操作"));
        assert!(ComputerError::Invalid("x".into())
            .message()
            .starts_with("参数非法"));
    }
}
