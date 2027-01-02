//! 局域网访问门：非回环来源必须出示访问口令。
//!
//! 为什么必须有这道门：`lan_enabled=1` 时服务绑定 `0.0.0.0`，而 agent 的 `run_command`
//! 以服务器进程身份执行任意命令。任何同网段设备只要能 `POST /api/chat` 就等于拿到了
//! 这台机器的 shell——这不是理论风险，开着 LAN 时局域网内 `GET /api/sessions` 直接 200，
//! `GET /api/settings` 还会把 LLM api_key 一起带出去。
//!
//! 口径：
//! - **回环永远放行**：本机浏览器与 Pake 桌面壳不需要任何配置，也不可能被锁在外面。
//! - 其它来源：`Authorization: Bearer <口令>` 或 Cookie `coder_session=<口令>` 任一命中即放行。
//! - **显式开关**：settings 键 `lan_auth_enabled` 写 `"0"` 时关闭口令要求（操作者明确选择
//!   「局域网无鉴权」）；缺省（未写）或读库失败仍要求口令（fail-closed），故障不会静默放行。
//! - `/api/auth` 自身必须未鉴权可达（否则无从登录）；非 `/api/` 的静态资源不鉴权
//!   （前端要先能渲染出口令输入框）。
//! - 取不到对端地址时按「需要鉴权」处理（fail-closed）。`ConnectInfo` 由 `app.rs` 的
//!   `serve_swappable` 注入；漏注入会让本机也 401——那是响亮的失败，不是静默放行。

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::net::IpAddr;

use crate::platform::db::Db;
use crate::platform::state::SharedState;

/// 会话 Cookie 名。
pub const COOKIE_NAME: &str = "coder_session";
/// 口令在 settings 表里的键。
pub const TOKEN_KEY: &str = "lan_token";
/// 局域网鉴权开关在 settings 表里的键：缺省要求口令；显式写入 `"0"` 才关闭。
pub const AUTH_ENABLED_KEY: &str = "lan_auth_enabled";

/// 该来源是否需要口令。回环（127.0.0.0/8 与 ::1）免。
pub fn requires_token(peer: IpAddr) -> bool {
    !peer.is_loopback()
}

/// 非回环来源当前是否仍要求访问口令。
///
/// 缺省为 **true**（设置键未写 = 保持既有安全策略）；只有显式写入 `"0"` 才关闭。
/// 读库失败返回 `Err`，调用方按 fail-closed 处理（拒绝而不是放行）。
pub fn auth_required(db: &Db) -> anyhow::Result<bool> {
    Ok(db.get_setting(AUTH_ENABLED_KEY)?.as_deref() != Some("0"))
}

/// 该路径是否免鉴权：只有登录入口本身与非 API 的静态资源。
pub fn exempt(path: &str) -> bool {
    path == "/api/auth" || !path.starts_with("/api/")
}

/// 从请求头取出口令：`Authorization: Bearer` 优先，其次 Cookie。
pub fn presented(headers: &HeaderMap) -> Option<&str> {
    if let Some(rest) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        let t = rest.trim();
        if !t.is_empty() {
            return Some(t);
        }
    }
    // Cookie 头可含多个条目：`a=1; coder_session=xxx`
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|p| p.trim().strip_prefix(&format!("{COOKIE_NAME}=")))
        .map(str::trim)
        .find(|v| !v.is_empty())
}

/// 定长时间比较：不把「第几个字节开始不同」泄露给能测时序的同网段观测者。
pub fn token_eq(got: &str, want: &str) -> bool {
    if got.len() != want.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in got.bytes().zip(want.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 生成新口令：32 位十六进制（128 bit 熵，系统 CSPRNG）。
pub fn new_token() -> anyhow::Result<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).map_err(|e| anyhow::anyhow!("取随机数失败: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// 读出口令；库里没有则生成并落库。
///
/// 进程启动时调用一次，保证「任何时候开 LAN 都已经有口令可用」——若改成「用到才生成」，
/// 第一次 LAN 请求会面对一个还不存在的口令，只能选择放行（漏洞）或永久锁死。
pub fn ensure_token(db: &Db) -> anyhow::Result<String> {
    if let Some(v) = db.get_setting(TOKEN_KEY)? {
        if !v.trim().is_empty() {
            return Ok(v);
        }
    }
    let t = new_token()?;
    db.set_setting(TOKEN_KEY, &t)?;
    tracing::info!("已生成局域网访问口令，请在「设置」页查看并复制到需要访问的设备");
    Ok(t)
}

/// 中间件：非回环来源必须出示口令。
pub async fn gate(
    State(state): State<SharedState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let ip = peer.ip();
    if !requires_token(ip) || exempt(req.uri().path()) {
        return next.run(req).await;
    }
    // 显式关闭开关：操作者选择「局域网无鉴权」。缺省（以及读库失败）仍走口令校验。
    match auth_required(&state.db) {
        Ok(true) => {}
        Ok(false) => {
            tracing::debug!(peer = %ip, "lan_auth_enabled=0，局域网请求免口令放行");
            return next.run(req).await;
        }
        Err(e) => {
            tracing::error!(peer = %ip, "读取局域网鉴权开关失败，按需要口令处理: {e:#}");
            return unauthorized();
        }
    }
    let want = match state.db.get_setting(TOKEN_KEY) {
        Ok(Some(v)) => v,
        // 口令缺失 = 从未有局域网访问的实例；此处不放行（宁可拒绝并留日志）。
        Ok(None) => {
            tracing::warn!(peer = %ip, "局域网请求到达，但访问口令尚未生成");
            return unauthorized();
        }
        Err(e) => {
            tracing::error!(peer = %ip, "读取访问口令失败，拒绝请求: {e:#}");
            return unauthorized();
        }
    };
    let got = presented(req.headers());
    if got.is_some_and(|g| token_eq(g, &want)) {
        return next.run(req).await;
    }
    tracing::info!(peer = %ip, path = %req.uri().path(), "拒绝未鉴权的局域网请求");
    unauthorized()
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "需要访问口令" })),
    )
        .into_response()
}

/// `POST /api/auth`：校验口令并下发会话 Cookie。
///
/// 为什么用 Cookie 而不是让前端自己带 header：任务事件流走 `EventSource`
/// （见 `frontend/src/api/sse.ts`），浏览器不给它加自定义头，只有 Cookie 会自动带上。
#[derive(serde::Deserialize)]
pub struct LoginReq {
    #[serde(default)]
    pub token: String,
}

pub async fn login(State(state): State<SharedState>, Json(req): Json<LoginReq>) -> Response {
    let want = match state.db.get_setting(TOKEN_KEY) {
        Ok(Some(v)) => v,
        Ok(None) => return unauthorized(),
        Err(e) => return crate::api::respond::server_err(e),
    };
    if !token_eq(&req.token, &want) {
        return unauthorized();
    }
    (
        [(
            header::SET_COOKIE,
            format!("{COOKIE_NAME}={want}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000"),
        )],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

/// `POST /api/auth/rotate`：换一个新口令并返回（同时更新本会话 Cookie）。
///
/// 必须有：口令一旦泄露（截图、聊天记录）就只能靠改配置目录里的库才能换，
/// 而没有轮换路径的长效凭据等于「泄露即失去访问」。
pub async fn rotate(State(state): State<SharedState>) -> Response {
    let token = match new_token().and_then(|t| state.db.set_setting(TOKEN_KEY, &t).map(|_| t)) {
        Ok(t) => t,
        Err(e) => return crate::api::respond::server_err(e),
    };
    tracing::info!("局域网访问口令已重新生成");
    (
        [(
            header::SET_COOKIE,
            format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000"),
        )],
        Json(serde_json::json!({ "ok": true, "token": token })),
    )
        .into_response()
    // 注意：轮换会把**其它**已登录设备下线（它们的 Cookie 里是旧值），这是有意为之——
    // 换口令的目的就是把未知设备踢掉。本机回环不受影响。
}

#[cfg(test)]
mod tests;
