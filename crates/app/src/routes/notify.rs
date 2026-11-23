//! 「原生通知」与「把桌面壳叫回来」的端点。
//!
//! # 分工（改这里之前先读）
//!
//! | 端点 | 谁调 | 用途 |
//! |---|---|---|
//! | `GET/POST /api/notify/settings` | 设置页 | 读/写通知开关（存在 settings 表，服务端发通知时自己读） |
//! | `POST /api/notify/test` | 设置页 | 发送一条**真的 Windows 原生通知**，点它会把桌面壳带到前台 |
//! | `POST /api/notify/focus` | 前端 | 只把桌面壳带到前台（不带通知），给设置页的按钮用 |
//!
//! # 为什么通知必须由服务端发
//!
//! 网页的 `Notification` API 在 **WebView2**（Pake 桌面壳）里不可靠，而且它的点击回调
//! 只能 `window.focus()` 到自己那个上下文——拿不到另一个应用的窗口；更要紧的是人切走时
//! 页面可能已被节流或挂起。所以通知源在服务端：`coder.exe` 常驻，用 WinRT 弹原生 Toast，
//! 点击经 `on_activated` 回到本进程再把桌面壳（必要时拉起）带到前台。
//! 详见 [`crate::toast`] 的模块文档。
//!
//! # 拒绝口径
//!
//! 这三个端点都会动本机状态（弹通知 / `CreateProcess` / 抢前台），因此**只允许回环对端**。
//! `auth::exempt` 放行的是非 `/api/` 路径，挡不住「同机任意网页打本机端口」，故这里
//! 再判一次来源；取不到对端地址同样拒绝（fail-closed）。

use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;

/// 端点来源判定：非回环、或取不到对端地址 → 拒绝。
///
/// 返回 `Some(拒绝响应)` 时调用方直接返回它。三个端点共用这一处实现——
/// 各写一份时最容易分叉的就是「取不到地址算不算」这一档（那正是安全缺口）。
fn reject_non_loopback(peer: Option<&ConnectInfo<std::net::SocketAddr>>) -> Option<Response> {
    let loopback = peer.is_some_and(|c| c.0.ip().is_loopback());
    if loopback {
        return None;
    }
    Some(crate::http_respond::error_response(
        StatusCode::FORBIDDEN,
        "只允许本机请求：该端点会弹系统通知 / 启动本机进程",
    ))
}

/// `GET /api/notify/settings`：通知开关与能否发送。
pub(in crate::routes) async fn get_notify_settings(State(state): State<SharedState>) -> Response {
    Json(crate::toast::health_json(&state.db)).into_response()
}

#[derive(Deserialize)]
pub(in crate::routes) struct NotifyToggle {
    /// 目标状态。缺省 `None` = 不改（与 `SettingsPut` 的 `Option` 口径一致）。
    #[serde(default)]
    enabled: Option<bool>,
}

/// `POST /api/notify/settings`：写通知开关。
///
/// 只写不读的开关会让用户每次进设置页都看到一个默认值，所以 `GET` 必须回显生效值
/// （由 [`crate::toast::health_json`] 的 `enabled` 提供）。
pub(in crate::routes) async fn put_notify_settings(
    State(state): State<SharedState>,
    Json(req): Json<NotifyToggle>,
) -> Response {
    let Some(on) = req.enabled else {
        return crate::http_respond::bad_request("需要 enabled 字段");
    };
    if let Err(e) = crate::toast::write_enabled(&state.db, on) {
        return crate::http_respond::server_err(e);
    }
    Json(crate::toast::health_json(&state.db)).into_response()
}

/// `POST /api/notify/test`：**真的**弹一条 Windows 原生通知，点它会把桌面壳带回前台。
///
/// 它是唯一不等任务结束就能验证「Toast 能弹 / 点击有回调 / 壳能被叫回来」的入口；
/// 与真实收尾通知共用 `tag` 之外的独立 tag（不会顶掉真实那条）。
pub(in crate::routes) async fn send_test_notification(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
) -> Response {
    if let Some(resp) = reject_non_loopback(peer.as_ref()) {
        return resp;
    }
    // 读失败**不得**当作「没配」：那会静默回落到默认安装路径并把结果报告成成功。
    // 本端点其余的错（阻塞任务 panic）已走 `server_err`，这一处是同一契约的唯一缺口
    // （2026-11-24）。读不到就如实回 500，不猜「大概用的是默认路径」。
    let pake = match state
        .db
        .get_setting(crate::tools::shell_focus::PAKE_PATH_KEY)
    {
        Ok(v) => v,
        Err(e) => return crate::http_respond::server_err(e),
    };
    // Toast 是同步 WinRT 调用（会走 COM 初始化）：放阻塞池，不占 async worker。
    let out = tokio::task::spawn_blocking(move || {
        crate::toast::show_with_focus(&crate::toast::test_message(), pake)
    })
    .await;
    match out {
        Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
        // 发失败如实回 500 + 原因：静默成功会让用户以为「系统通知没问题」，
        // 而真正的情况是专注模式或通知平台把它丢了。
        Ok(Err(e)) => crate::http_respond::server_err(anyhow::anyhow!("发送系统通知失败: {e}")),
        Err(e) => crate::http_respond::server_err(anyhow::anyhow!("发送系统通知失败: {e}")),
    }
}

/// `POST /api/notify/event`：前端报告「这一轮结束了 / 需要你作答」，由服务端决定发不发 Toast。
///
/// # 为什么“人在不在看”要由前端告诉服务端
///
/// 服务端只知道任务生命周期，**不知道人的眼睛在哪**（客户端可能是任意一个浏览器，甚至
/// 根本没开）。而「不在前台才提醒」正是这套功能的全部意义：人在前台时再叠一条系统通知
/// 只是噪声（徽标照计，那不需要任何授权）。
///
/// `foreground === true` 时**不弹**，但仍返回 `ok:true`（不是错误：不弹是正确行为）。
///
/// 开关关着时也不弹，`sent` 为 `false` 且 `reason` 说明原因（缺省原因不编造）。
pub(in crate::routes) async fn notify_event(
    State(state): State<SharedState>,
    Json(req): Json<NotifyEventReq>,
) -> Response {
    if !crate::toast::supported() {
        return Json(serde_json::json!({
            "ok": true,
            "sent": false,
            "reason": "unsupported",
        }))
        .into_response();
    }
    if req.foreground {
        return Json(serde_json::json!({
            "ok": true,
            "sent": false,
            "reason": "foreground",
        }))
        .into_response();
    }
    // 目标仍会自动续跑：这一轮的收尾只是「本轮结束」，弹通知会在每个续跑轮刷一条。
    // 判据在后端（`will_continue` 读的是目标行），前端不可能知道得更准。
    if req
        .session_id
        .as_deref()
        .is_some_and(|sid| crate::goal::engine::will_continue(&state.db, sid))
    {
        return Json(serde_json::json!({
            "ok": true,
            "sent": false,
            "reason": "goal_active",
        }))
        .into_response();
    }
    // 真的去弹：Toast 是同步 WinRT 调用，放阻塞池。
    let db = state.db.clone();
    let status = req.status.clone();
    let title = req.title.clone();
    let sent = tokio::task::spawn_blocking(move || {
        crate::toast::notify_run_end(&db, &status, title.as_deref())
    })
    .await
    .unwrap_or(false);
    Json(serde_json::json!({
        "ok": true,
        "sent": sent,
        // 没发时的原因只有两种：开关关着，或发送失败（失败原因看 /api/notify/settings）
        "reason": if sent { serde_json::Value::Null } else { serde_json::json!("disabled_or_failed") },
    }))
    .into_response()
}

/// 前端上报的收尾/提问信号。
#[derive(Deserialize)]
pub(in crate::routes) struct NotifyEventReq {
    /// `done` / `error` / `cancelled` / `interrupted` / `ask`（未知值按「已结束」处理）。
    status: String,
    /// 会话标题（缺失时不编造「：（空）」）。
    #[serde(default)]
    title: Option<String>,
    /// 所属会话：用于判定「目标仍会续跑」——那种收尾不应弹通知。
    #[serde(default)]
    session_id: Option<String>,
    /// 人是否正在看这个页面（可见**且**有焦点）。前台就不弹。
    #[serde(default)]
    foreground: bool,
}

/// `POST /api/notify/focus`：把桌面壳带到前台（必要时拉起），不带通知。
///
/// 响应体 `outcome` 五档：`focused` / `launched` / `starting` / `missing` / `launch_failed`，
/// 语义见 [`crate::tools::shell_focus`]。
pub(in crate::routes) async fn focus_shell(
    State(state): State<SharedState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
) -> Response {
    if let Some(resp) = reject_non_loopback(peer.as_ref()) {
        return resp;
    }
    // 读失败**不得**当作「没配」（2026-11-24 改）：旧实现回落默认安装路径，
    // 于是一次读库故障会被报成 `missing`（「壳没装」）——用户照着提示去重装，
    // 而真相是库读不出来。本端点底部的 `Err` 分支已把阻塞任务 panic 报成 500，
    // 这里对齐同一契约。`Ok(None)`（确实没配）仍回落默认路径，那是正常情形。
    let configured = match state
        .db
        .get_setting(crate::tools::shell_focus::PAKE_PATH_KEY)
    {
        Ok(v) => v,
        Err(e) => return crate::http_respond::server_err(e),
    };
    // 焦点抢占与进程创建是**同步** Win32 调用（枚举进程 + 枚举窗口），放阻塞池，
    // 不占 async worker（与 `/api/pick-workspace` 同一口径）。`configured` 必须
    // **own 进闭包**（`spawn_blocking` 要求 `'static`），因此先转成 owned String。
    let out = tokio::task::spawn_blocking(move || {
        crate::tools::shell_focus::bring_to_front(
            &crate::tools::shell_focus::WindowsShellIo,
            configured.as_deref(),
            true,
        )
    })
    .await;
    match out {
        Ok(v) => Json(v).into_response(),
        // 阻塞任务 panic：如实报错，不得把「没做成」报告成成功
        Err(e) => crate::http_respond::server_err(anyhow::anyhow!("带回桌面壳失败: {e}")),
    }
}
