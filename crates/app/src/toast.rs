//! Windows **原生通知**（Toast）：任务结束 / 需要作答时弹系统通知，点它把桌面壳带回前台。
//!
//! # 为什么必须是原生通知，而不是网页的 `Notification` API
//!
//! 前端那套 `new Notification(...)` 在本仓的实际形态下**靠不住**：
//!
//! - 页面跑在 **WebView2**（Pake 桌面壳）里时，网页通知要经浏览器/宿主的中介才能落到
//!   系统通知中心，绝大多数宿主直接丢弃；退一步说，就算弹出来了，**点击回调也只在网页
//!   自己那个上下文里生效**——它 `window.focus()` 不到另一个应用的窗口。
//! - 更要紧的是：通知的意义是「人切走了、回来时任务已经好了」。那个时刻页面可能不在前台、
//!   被节流甚至被挂起，**网页自己是最不该负责发通知的一方**。
//!
//! 所以通知源改到服务端：`coder.exe` 常驻，用 WinRT 的 `ToastNotificationManager` 直接
//! 弹原生 Toast；点击经 `on_activated` 回到本进程，再由
//! [`crate::tools::shell_focus`] 把桌面壳（必要时拉起）带到前台。整条链路不经过浏览器。
//!
//! # 未打包 exe 的 AppUserModelID（实测结论，别换成猜的值）
//!
//! WinRT 的 `CreateToastNotifierWithId` 要求一个**已在开始菜单注册过**的 AUMID；裸 exe
//! （本仓 `coder.exe` 就是）没有自己的注册项，随便编一个 UUID 会让 Toast **静默不显示**
//! 而 `Show()` 仍返回成功——这是这条链路上最容易假绿的地方。本机实测可用的取值是
//! Windows PowerShell 的快捷方式 AUMID（[`APP_ID`]）：它由系统自带、
//! 开始菜单里一定有，Toast 来源显示为 Windows PowerShell。
//!
//! 代价要如实写在用户可见的地方：**通知来源名是「Windows PowerShell」而不是「Coder」**。
//! 想让它显示 Coder 就得给 coder.exe 注册开始菜单快捷方式（带 AUMID），那是安装器的事，
//! 不是这里能补的。
//!
//! # 何时不该发
//!
//! 「在不在看」的判断留给前端（见 [`crate::routes::notify::notify_event`]）：服务端**不知道**
//! 人的前台状态（客户端可能开在任何一个浏览器里），所以前端在本机会话可见且有焦点时**不**调
//! 本端点。服务端只负责「该发就真的发出去」，以及「发失败要能说出来」。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::json;

/// Toast 的 AppUserModelID（Windows PowerShell 的快捷方式 AUMID）。
///
/// **不要换成任意 UUID**：见模块文档——未注册的 AUMID 会让 Toast 静默消失而 `Show()`
/// 仍返回成功。改这个值必须重新做一次「真的看到通知、点击真的有回调」的实测。
pub const APP_ID: &str =
    r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

/// 通知开关的持久化键（settings 表）。与前端旧的 `localStorage` 键**同名同语义**，
/// 只是搬到了服务端——发通知的是服务端，它必须自己读得到这个开关。
pub const ENABLED_KEY: &str = "notify_desktop";

/// 两条通知共用的 `tag`：同一时刻只保留一条「任务结束」，不堆成通知墙。
pub const TAG_RUN_END: &str = "coder-run-end";
/// 测试通知的独立 `tag`：不会顶掉真实的收尾通知。
pub const TAG_TEST: &str = "coder-notify-test";

/// 进程内累计的发送结果（健康读数用）。
///
/// 为什么必须有：Toast 发不出去时**没有任何别的迹象**（界面正常、任务正常），
/// 而它恰恰是「人不在时唯一能通知到他的通道」。读数里至少要有「发了多少、失败多少」。
static SENT_OK: AtomicU64 = AtomicU64::new(0);
static SENT_FAIL: AtomicU64 = AtomicU64::new(0);
static LAST_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// 上一次发送时刻（Unix 秒）。0 = 本次进程还没发过。
static LAST_AT: AtomicU64 = AtomicU64::new(0);
/// 上一次发送时人是否在前台（前端传来的提示，仅用于读数判断，不参与是否发送）。
static LAST_FOREGROUND: AtomicBool = AtomicBool::new(false);

/// 通知能发得出去的运行条件是否满足（非 Windows 一律不行）。
pub fn supported() -> bool {
    cfg!(windows)
}

/// 开关是否开启（settings 表里的 `'1'`，缺省 = 关）。
///
/// 缺省关：发系统通知会打断人，不该在用户没同意时就开始弹。与提示音**默认值相反**
/// （那个默认开），两边写反的症状是「关不掉 / 开不起来」而界面看着正常。
pub fn enabled(db: &crate::db::Db) -> bool {
    match db.get_setting(ENABLED_KEY) {
        Ok(Some(v)) => v.trim() == "1",
        // 读不到按关处理：宁可少发一条，也不要因为一次读库失败就长期弹通知
        _ => false,
    }
}

/// 读失败与「没配」在这里**不同**：读失败不得被当成「用户关掉了」写回。
pub fn write_enabled(db: &crate::db::Db, on: bool) -> anyhow::Result<()> {
    if on {
        db.set_setting(ENABLED_KEY, "1")
    } else {
        // 关 = 删键（缺省即关），与前端旧实现的持久化方向一致
        db.set_setting(ENABLED_KEY, "")
    }
}

/// 一条通知的内容。纯数据，便于单测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub title: String,
    pub body: String,
    pub tag: String,
}

/// 终态 → 中文标签。未知状态回落「已结束」，不编造。
fn status_label(status: &str) -> &'static str {
    match status {
        "done" => "任务完成",
        "error" => "任务失败",
        "cancelled" => "任务已取消",
        "interrupted" => "任务被中断",
        "ask" => "需要你作答",
        _ => "已结束",
    }
}

/// 收尾通知的正文：`任务完成：<会话标题>`；标题缺失/空白时只说状态。
///
/// 不产出「任务完成：（空）」——那是一句假话，且看起来像缺陷。
pub fn run_end_message(status: &str, title: Option<&str>) -> ToastMessage {
    let label = status_label(status);
    let t = title.map(str::trim).unwrap_or_default();
    ToastMessage {
        title: "Coder".to_string(),
        body: if t.is_empty() {
            label.to_string()
        } else {
            format!("{label}：{t}")
        },
        tag: TAG_RUN_END.to_string(),
    }
}

/// 测试通知：让用户不必等任务结束就能确认「系统通知中心 / 专注模式」这一环。
pub fn test_message() -> ToastMessage {
    ToastMessage {
        title: "Coder".to_string(),
        body: "测试通知：桌面通知已配置成功，点它会打开桌面端窗口".to_string(),
        tag: TAG_TEST.to_string(),
    }
}

/// 健康读数：`{supported, enabled, sent_ok, sent_fail, last_error, last_at, last_foreground}`。
pub fn health_json(db: &crate::db::Db) -> serde_json::Value {
    let last_err = LAST_ERROR.lock().ok().and_then(|g| g.clone());
    json!({
        "supported": supported(),
        "enabled": enabled(db),
        "sent_ok": SENT_OK.load(Ordering::Relaxed),
        "sent_fail": SENT_FAIL.load(Ordering::Relaxed),
        // 只报**最近一次**失败原因（历史上失败过但已经恢复时，这里仍是旧值——
        // 它回答「上一次为什么没弹」，与 `sent_fail` 的累计数分开看）
        "last_error": last_err,
        "last_at": match LAST_AT.load(Ordering::Relaxed) {
            0 => serde_json::Value::Null,
            v => json!(v),
        },
        "last_foreground": LAST_FOREGROUND.load(Ordering::Relaxed),
    })
}

/// 记录一次发送尝试的结果（纯计数，供读数与测试）。
fn record(ok: bool, err: Option<String>, foreground: bool) {
    LAST_AT.store(now_secs(), Ordering::Relaxed);
    LAST_FOREGROUND.store(foreground, Ordering::Relaxed);
    if ok {
        SENT_OK.fetch_add(1, Ordering::Relaxed);
        return;
    }
    SENT_FAIL.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut g) = LAST_ERROR.lock() {
        *g = err;
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 发一条通知（**不**绑定点击行为）：只回答「能不能弹到系统」。
///
/// 生产收尾走 [`notify_run_end`]，它额外绑上「点它把桌面壳带回前台」。两者分开：
/// 「弹不出来」与「弹出来但点击没反应」是两个不同的故障，混成一条路径就分不清。
// 只在非 Windows 的测试里被调用（Windows 上 `supported()` 恒 true，那条断言被 cfg 跳过）。
// 保留它而不是删掉：它是「非 Windows 不得假装发送成功」这条判据的唯一被测入口。
#[cfg(not(windows))]
pub fn show(msg: &ToastMessage) -> Result<(), String> {
    let sent = show_impl(msg);
    record(
        sent.is_ok(),
        sent.as_ref().err().cloned(),
        last_foreground_flag(),
    );
    sent
}

fn last_foreground_flag() -> bool {
    LAST_FOREGROUND.load(Ordering::Relaxed)
}

/// 发一条通知，并让**点击它**把桌面壳带回前台。
///
/// 点击回调在 WinRT 的事件线程里执行：那里不能阻塞，所以真正的「找窗口 / 拉起进程」
/// 交给一个独立线程（[`crate::tools::shell_focus::bring_to_front`] 内部就是同步 Win32
/// 调用，本身很快，但 `CreateProcess` 可能几百毫秒——放独立线程不占 UI 线程）。
///
/// `pake_path` 是设置项 `pake_path` 的当前值（空 = 用默认安装路径）：每次现读，
/// 改完设置下一次点击就生效。
pub fn show_with_focus(msg: &ToastMessage, pake_path: Option<String>) -> Result<(), String> {
    let sent = show_impl_with(Some(msg), msg, move || {
        let out = crate::tools::shell_focus::bring_to_front(
            &crate::tools::shell_focus::WindowsShellIo,
            pake_path.as_deref(),
            true,
        );
        tracing::info!(outcome = %out["outcome"], "点通知：带回桌面壳");
    });
    record(
        sent.is_ok(),
        sent.as_ref().err().cloned(),
        last_foreground_flag(),
    );
    sent
}

/// 收尾通知的**唯一生产入口**：开关关着就什么都不做，开着就弹一条“点它能叫回壳”的通知。
///
/// 返回是否真的发出（关着 = `false`，但不报错）。读库失败当关闭处理：
/// 宁可少发一条，也不要因为一次瞬时读失败就弹到人脸上。
pub fn notify_run_end(db: &crate::db::Db, status: &str, title: Option<&str>) -> bool {
    if !enabled(db) {
        return false;
    }
    let msg = run_end_message(status, title);
    // 设置项现读：用户改了壳路径后下一次点击即生效（不必重启）。
    let pake = db
        .get_setting(crate::tools::shell_focus::PAKE_PATH_KEY)
        .ok()
        .flatten();
    show_with_focus(&msg, pake).is_ok()
}

/// 平台分派：非 Windows 直接报不支持（不假装成功）。
#[cfg(not(windows))]
fn show_impl(msg: &ToastMessage) -> Result<(), String> {
    show_impl_with(None, msg, || {})
}

/// 构造 Toast 并显示。`on_click` 在点击时于 WinRT 线程里执行（非 Windows 不调用）。
///
/// `on_click` 包在 `Arc<Mutex<Option<F>>>` 里：WinRT 的回调是 `FnMut`（可能被调多次），
/// 而我们的动作只能执行一次（同一个 Toast 被点两下不该拉起两个进程）。
fn show_impl_with<F>(
    _click: Option<&ToastMessage>,
    msg: &ToastMessage,
    on_click: F,
) -> Result<(), String>
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(windows)]
    {
        let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(on_click)));
        let toast = tauri_winrt_notification::Toast::new(APP_ID)
            .title(&msg.title)
            .text1(&msg.body)
            // 用 `on_activated` 而不是按钮：点通知主体是人的第一反应，
            // 要求他去点一个多出来的按钮只是把成功率做低。
            .on_activated(move |_args| {
                // WinRT 线程里不做重活：取出一次动作转交独立线程。
                let taken = slot.lock().ok().and_then(|mut g| g.take());
                if let Some(f) = taken {
                    std::thread::spawn(f);
                }
                Ok(())
            });
        toast.show().map_err(|e| format!("{e:?}"))
    }
    #[cfg(not(windows))]
    {
        let _ = msg;
        // 非 Windows 上「点击」没有意义，但仍要消耗掉闭包以免编译告警。
        let _ = _click;
        let _ = on_click;
        Err("仅 Windows 支持系统通知".to_string())
    }
}

#[cfg(test)]
mod tests;
