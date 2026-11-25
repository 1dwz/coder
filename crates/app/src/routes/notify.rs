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

/// `POST /api/notify/event`：前端报告「哪一条 run 需要提醒」，由服务端决定发不发、发什么。
///
/// # 请求体只允许「客户端唯一知道的那件事」
///
/// 服务端知道任务生命周期与会话标题（都在库里），**不知道人的眼睛在哪**——客户端可能是
/// 任意一个浏览器，甚至根本没开。所以请求体只有两个字段：`run_id` 与 `foreground`。
///
/// 早先版本让前端上报 `status` 与 `title`，那是一份**客户端自证的服务端事实**：
/// 服务端只能照抄，前端说「任务完成」它就播「任务完成」，哪怕库里那一条是 error。
/// 现在的判据全部从库读（`runs.status` / `sessions.title`），提问正文从进程内注册表读
/// （[`crate::ask::AskRegistry::pending_ask_texts`]）。`deny_unknown_fields` 让仍按旧契约
/// 上报 `status` / `title` 的客户端**当场 400**，而不是静默被忽略后再弹一条错的状态。
///
/// `foreground === true` 时**不弹**，但仍返回 `ok:true`（不是错误：不弹是正确行为）。
///
/// 不发时的 `reason` 一律说清是哪一档：`unsupported` / `foreground` / `run_missing` /
/// `not_terminal` / `goal_active` / `disabled_or_failed`。
pub(in crate::routes) async fn notify_event(
    State(state): State<SharedState>,
    Json(req): Json<NotifyEventReq>,
) -> Response {
    fn no_send(reason: &str) -> Response {
        Json(serde_json::json!({ "ok": true, "sent": false, "reason": reason })).into_response()
    }

    if !crate::toast::supported() {
        return no_send("unsupported");
    }
    if req.foreground {
        return no_send("foreground");
    }
    // 读失败**不得**塌成「没有这条 run」：那会让一次库故障被报成「任务不存在」。
    let run = match state.db.get_run(&req.run_id) {
        Ok(Some(r)) => r,
        Ok(None) => return no_send("run_missing"),
        Err(e) => return crate::http_respond::server_err(e),
    };
    // 提问正文取第一个问题（服务端本来就有这份注册表），不收客户端给的文案。
    let ask_text = state
        .tools
        .ask_registry()
        .pending_ask_texts()
        .remove(&run.id);
    // 终态只认库里的值。仍在本轮执行中时，唯一值得提醒的是「在等你作答」；
    // 其余一律不发——把 running 当成完成去弹一条 Toast 就是替服务端编造事实。
    let status = match (run.status.as_str(), ask_text) {
        ("done" | "error" | "cancelled" | "interrupted", _) => run.status.clone(),
        ("pending" | "running", Some(text)) => {
            // 提问提醒的正文就是第一个问题本身（与 `toast::run_end_message` 的拼装同源）。
            return send_notify(state, "ask", Some(text)).await;
        }
        ("pending" | "running", None) => return no_send("not_terminal"),
        _ => return no_send("unknown_status"),
    };
    // 目标仍会自动续跑：这一轮的收尾只是「本轮结束」，弹通知会在每个续跑轮刷一条。
    // 判据同样用库里的会话 id，而不是客户端上报的那个。
    if crate::goal::engine::will_continue(&state.db, &run.session_id) {
        return no_send("goal_active");
    }
    // 会话标题是服务端事实：读不到就只播状态（`run_end_message` 对空标题的处理），
    // 但**读失败要留痕**——静默丢掉标题会让「通知里没有标题」无从解释。
    let title = match state.db.get_session(&run.session_id) {
        Ok(Some(s)) => Some(s.title),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(session = %run.session_id, "读会话标题失败，通知只播状态: {e:#}");
            None
        }
    };
    send_notify(state, &status, title).await
}

/// 真正去弹：Toast 是同步 WinRT 调用，放阻塞池。
async fn send_notify(state: SharedState, status: &str, title: Option<String>) -> Response {
    let db = state.db.clone();
    let status = status.to_string();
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

/// 前端上报的收尾/提问信号：**只有客户端才知道的那两件事**。
///
/// `deny_unknown_fields` 是有意的：`status` / `title` / `session_id` 曾经住在这里，
/// 它们是服务端能从库里读到的。留着宽松解析，旧客户端就能继续用一句自证的「任务完成」
/// 覆盖真实终态，而服务端毫无察觉。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct NotifyEventReq {
    /// 要提醒的那一条任务。终态、会话、标题都由服务端从它查。
    run_id: String,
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
