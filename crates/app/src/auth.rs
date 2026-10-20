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
//! - `/api/auth` 自身必须未鉴权可达（否则无从登录）；非 `/api/` 的静态资源不鉴权
//!   （前端要先能渲染出口令输入框）。
//! - 取不到对端地址时按「需要鉴权」处理（fail-closed）。`ConnectInfo` 由 main.rs 的
//!   `serve_swappable` 注入；漏注入会让本机也 401——那是响亮的失败，不是静默放行。

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::net::IpAddr;

use crate::db::Db;
use crate::state::SharedState;

/// 会话 Cookie 名。
pub const COOKIE_NAME: &str = "coder_session";
/// 口令在 settings 表里的键。
pub const TOKEN_KEY: &str = "lan_token";

/// 该来源是否需要口令。回环（127.0.0.0/8 与 ::1）免。
pub fn requires_token(peer: IpAddr) -> bool {
    !peer.is_loopback()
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
/// （见 `frontend/src/api.js`），浏览器不给它加自定义头，只有 Cookie 会自动带上。
#[derive(serde::Deserialize)]
pub struct LoginReq {
    #[serde(default)]
    pub token: String,
}

pub async fn login(State(state): State<SharedState>, Json(req): Json<LoginReq>) -> Response {
    let want = match state.db.get_setting(TOKEN_KEY) {
        Ok(Some(v)) => v,
        Ok(None) => return unauthorized(),
        Err(e) => return crate::routes::server_err(e),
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
        Err(e) => return crate::routes::server_err(e),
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
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_lowercase(k.as_bytes()).unwrap(),
                axum::http::HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn 只有回环免鉴权() {
        assert!(!requires_token(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!requires_token(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(requires_token(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5))));
        // 127.0.0.0/8 整段都算回环，不只是 127.0.0.1
        assert!(!requires_token(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 42))));
    }

    #[test]
    fn 免鉴权路径只含登录入口与静态资源() {
        assert!(exempt("/api/auth"));
        assert!(exempt("/"));
        assert!(exempt("/assets/index-abc.js"));
        assert!(!exempt("/api/auth/rotate"));
        assert!(!exempt("/api/settings"));
        assert!(!exempt("/api/sessions"));
        assert!(!exempt("/api/runs/1/events"));
    }

    #[test]
    fn 口令取自header或cookie() {
        let t = "a".repeat(32);
        assert_eq!(
            presented(&headers_with(&[("authorization", &format!("Bearer {t}"))])),
            Some(t.as_str())
        );
        assert_eq!(
            presented(&headers_with(&[(
                "cookie",
                &format!("theme=dark; {COOKIE_NAME}={t}; x=1")
            )])),
            Some(t.as_str())
        );
        // 空 Bearer / 空 cookie 值都视为未出示
        assert_eq!(
            presented(&headers_with(&[("authorization", "Bearer ")])),
            None
        );
        assert_eq!(
            presented(&headers_with(&[("cookie", &format!("{COOKIE_NAME}="))])),
            None
        );
        assert_eq!(presented(&headers_with(&[])), None);
    }

    #[test]
    fn 比较要求等长且逐位相同() {
        assert!(token_eq("abc123", "abc123"));
        assert!(!token_eq("abc123", "abc124"));
        assert!(!token_eq("abc123", "abc12"));
        assert!(!token_eq("", "x"));
        assert!(token_eq("", ""));
    }

    #[test]
    fn 生成的口令是可比较的十六进制() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_eq!(a.len(), 32, "32 位 hex = 128 bit: {a}");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!token_eq(&a, &b), "两次生成不得相同");
    }

    #[tokio::test]
    async fn 口令落库后重复读取保持同一个() {
        let (db, dir) = crate::test_support::db("auth-token");
        let first = ensure_token(&db).unwrap();
        assert_eq!(ensure_token(&db).unwrap(), first, "不得每次读取都换口令");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 中间件端到端：对**真实接线**（main.rs::http_app）发请求 ----

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::net::SocketAddr;
    use tower::ServiceExt as _;

    fn peer(ip: &str) -> SocketAddr {
        (ip.parse::<IpAddr>().unwrap(), 54321).into()
    }

    /// 走一遍完整的 app（含 gate 层），返回状态码。
    async fn hit(
        app: &axum::Router,
        method: &str,
        uri: &str,
        from: SocketAddr,
        headers: &[(&str, &str)],
        body: &str,
    ) -> StatusCode {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .extension(ConnectInfo(from));
        if !body.is_empty() {
            b = b.header("content-type", "application/json");
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let req = b.body(Body::from(body.to_string())).expect("构造请求");
        app.clone().oneshot(req).await.unwrap().status()
    }

    /// 局域网来源（非回环）不带凭据 ⇒ 全部 API 一律 401。
    ///
    /// 回归护栏：修复前 `lan_enabled=1` 时服务绑定 0.0.0.0 且**完全没有鉴权**，
    /// 同网段任何设备 `GET /api/sessions` 直接 200、`POST /api/chat` 可驱动
    /// `run_command` 以服务器进程身份执行任意命令（本机为管理员）。
    #[tokio::test]
    async fn 局域网来源无凭据被拒() {
        let (state, dir) = crate::test_support::state("gate-401");
        let token = ensure_token(&state.db).unwrap();
        let app = crate::http_app(state.clone());
        let lan = peer("192.168.1.9");

        for uri in [
            "/api/sessions",
            "/api/settings",
            "/api/health",
            "/api/tools",
        ] {
            assert_eq!(
                hit(&app, "GET", uri, lan, &[], "").await,
                StatusCode::UNAUTHORIZED,
                "局域网未鉴权请求必须被拒: {uri}"
            );
        }
        // 写入口同样拒（这条才是「拿到 shell」的那一步）
        assert_eq!(
            hit(
                &app,
                "POST",
                "/api/chat",
                lan,
                &[],
                &serde_json::json!({"session_id":"x","content":"删库"}).to_string()
            )
            .await,
            StatusCode::UNAUTHORIZED,
            "未鉴权不得创建任务"
        );
        // 错口令也拒（且不能与「无凭据」在状态码上混淆成 500 之类的意外值）
        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/sessions",
                lan,
                &[("authorization", "Bearer 不对的口令")],
                ""
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        // 正确口令：header 与 cookie 两条通道都放行
        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/health",
                lan,
                &[("authorization", &format!("Bearer {token}"))],
                ""
            )
            .await,
            StatusCode::OK,
            "带正确 Bearer 口令应放行"
        );
        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/health",
                lan,
                &[("cookie", &format!("theme=dark; {COOKIE_NAME}={token}"))],
                ""
            )
            .await,
            StatusCode::OK,
            "带正确会话 Cookie 应放行"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 本机（回环）永远不需要口令：不能被自己的设置页/桌面壳锁在门外。
    #[tokio::test]
    async fn 本机回环始终放行() {
        let (state, dir) = crate::test_support::state("gate-loopback");
        ensure_token(&state.db).unwrap();
        let app = crate::http_app(state.clone());

        for from in [peer("127.0.0.1"), peer("::1")] {
            assert_eq!(
                hit(&app, "GET", "/api/sessions", from, &[], "").await,
                StatusCode::OK,
                "回环来源 {from} 不应被鉴权拦住"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 登录：口令正确 ⇒ 200 并下发会话 Cookie；错误 ⇒ 401 且不下发 Cookie。
    /// `/api/auth` 本身必须未鉴权可达，否则局域网设备永远进不来。
    #[tokio::test]
    async fn 登录换取会话cookie() {
        let (state, dir) = crate::test_support::state("gate-login");
        let token = ensure_token(&state.db).unwrap();
        let app = crate::http_app(state.clone());
        let lan = peer("192.168.1.9");
        let body = |t: &str| serde_json::json!({ "token": t }).to_string();

        let req = Request::builder()
            .method("POST")
            .uri("/api/auth")
            .extension(ConnectInfo(lan))
            .header("content-type", "application/json")
            .body(Body::from(body("错的")))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "错口令不得放行");
        assert!(
            resp.headers().get(header::SET_COOKIE).is_none(),
            "失败响应不应下发 Cookie"
        );

        let req = Request::builder()
            .method("POST")
            .uri("/api/auth")
            .extension(ConnectInfo(lan))
            .header("content-type", "application/json")
            .body(Body::from(body(&token)))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "正确口令应放行登录");
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            cookie.starts_with(&format!("{COOKIE_NAME}={token}")),
            "Cookie 内容: {cookie}"
        );
        assert!(cookie.contains("HttpOnly"), "会话 Cookie 必须 HttpOnly");
        assert!(cookie.contains("SameSite=Lax"), "必须限制跨站携带");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 轮换：旧口令立即失效，新口令可用（泄露后必须有出路）。
    #[tokio::test]
    async fn 轮换后旧口令失效() {
        let (state, dir) = crate::test_support::state("gate-rotate");
        let old = ensure_token(&state.db).unwrap();
        let app = crate::http_app(state.clone());
        let lan = peer("192.168.1.9");

        let st = StatusCode::from_u16(200).unwrap();
        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/health",
                lan,
                &[("authorization", &format!("Bearer {old}"))],
                ""
            )
            .await,
            st
        );
        // 用旧口令调用轮换（已鉴权）→ 拿到新口令
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/rotate")
            .extension(ConnectInfo(lan))
            .header("authorization", format!("Bearer {old}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), st, "已鉴权的轮换请求应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let got: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let new = got["token"].as_str().unwrap().to_string();
        assert!(!new.is_empty() && new != old, "必须换出一个不同的口令");

        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/health",
                lan,
                &[("authorization", &format!("Bearer {old}"))],
                ""
            )
            .await,
            StatusCode::UNAUTHORIZED,
            "旧口令轮换后立即失效"
        );
        assert_eq!(
            hit(
                &app,
                "GET",
                "/api/health",
                lan,
                &[("authorization", &format!("Bearer {new}"))],
                ""
            )
            .await,
            st,
            "新口令可用"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 发一个请求并取回（状态码, content-type, 响应体文本）。比 `hit` 多两个读数：
    /// 本条要断言的正是「413 的**响应体形态**」，只看状态码无法区分 JSON 与 text/plain。
    async fn hit_full(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: String,
    ) -> (StatusCode, String, String) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .extension(ConnectInfo::<SocketAddr>(
                (IpAddr::from(Ipv4Addr::LOCALHOST), 54321).into(),
            ))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("构造请求");
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
            .await
            .unwrap_or_default();
        (status, ct, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// **业务层的 5 MiB 粘贴上限必须真的到达业务层。**
    ///
    /// 回归护栏（2026-10-21 实测缺陷）：axum 抽取器自带 `DEFAULT_LIMIT` = 2 MiB，且它在
    /// **业务校验之前**生效。于是 `files::MAX_PASTE_BYTES`(5 MiB) 与
    /// `routes::MAX_CHAT_IMAGE_BYTES`(8 MiB) 这两个上限**永远到不了**——实测 2.1 MB 的
    /// 请求拿到的是抽取器抛的 413，业务层根本没被调用。
    ///
    /// 判据选 3 MiB 这个**夹在两者之间**的 body：它 > axum 默认 2 MiB（旧实现必被拦）、
    /// < 业务上限 5 MiB（修好后应放行到业务层的其它拒绝理由，例如本条用的
    /// 「会话不存在」404）。因此这条同时钉住「上限被抬高」与「业务上限仍在生效」。
    #[tokio::test]
    async fn 业务上限必须真的到达业务层而不是被传输层拦死() {
        let (state, dir) = crate::test_support::state("body-limit-paste");
        let app = crate::http_app(state.clone());
        // 3 MiB 正文：> axum 默认 2 MiB，< MAX_PASTE_BYTES 5 MiB
        let big = format!(
            r#"{{"session_id":"no-such-session","content":"{}"}}"#,
            "x".repeat(3 * 1024 * 1024)
        );
        let (status, _ct, body) = hit_full(&app, "POST", "/api/paste", big).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "3 MiB 应到达业务层（会话不存在 → 404）；拿到 {status} 说明仍被传输层上限拦着: {body}"
        );
        assert!(
            !body.is_empty(),
            "业务层的 404 必须带 JSON 错误体，实际为空"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **超过传输层上限时必须回 JSON，不得回 `text/plain`。**
    ///
    /// 前端 `api.js` 对非 2xx 的响应体做 `res.json()`，失败就退化成裸状态码字符串
    /// ——用户看到的是「413」两个字，没有任何解释（实测行为）。
    /// 因此 `http_app` 最外层挂了 `jsonify_extractor_errors` 把抽取器/传输层产出的 413 统一改写。
    #[tokio::test]
    async fn 请求体超限的413必须是json() {
        let (state, dir) = crate::test_support::state("body-limit-413");
        let app = crate::http_app(state.clone());
        // 超过 MAX_REQUEST_BODY_BYTES(12 MiB)
        let huge = format!(
            r#"{{"session_id":"no-such-session","content":"{}"}}"#,
            "x".repeat(13 * 1024 * 1024)
        );
        let (status, ct, body) = hit_full(&app, "POST", "/api/paste", huge).await;
        assert_eq!(
            status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "超上限应 413，实际 {status}: {body}"
        );
        assert!(
            ct.contains("application/json"),
            "413 的 content-type 必须是 JSON（前端只认 JSON），实际: {ct}"
        );
        let v: serde_json::Value = serde_json::from_str(&body)
            .unwrap_or_else(|e| panic!("413 响应体不是 JSON: {e}: {body}"));
        assert!(
            v["error"].as_str().is_some_and(|s| s.contains("过大")),
            "413 必须带可读的 error 文案: {v}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **JSON 反序列化失败（422）同样必须回 JSON，不得回 `text/plain`。**
    ///
    /// 2026-10-21 实测缺陷：3 MiB 的 `/api/paste` 请求（已到达业务层，说明传输层上限
    /// 抬高生效）缺 `session_id`，axum 抽取器回的是
    /// `422 text/plain` + `Failed to deserialize the JSON body into the target type:
    /// missing field \`session_id\` …`。前端 `api.js` 的 `res.json()` 解析失败后
    /// `msg` 退回裸状态码，用户只看到「422」。
    ///
    /// 反向对照：把 `jsonify_extractor_errors` 里的 `is_extractor_error` 只留 413
    /// 那半边 → 本用例红（拿到 `text/plain`）。
    #[tokio::test]
    async fn 反序列化失败的422必须是json() {
        let (state, dir) = crate::test_support::state("body-422");
        let app = crate::http_app(state.clone());
        // 缺 session_id：一定反序列化失败，且体积远小于传输层上限，
        // 因此命中的是抽取器的 422 而不是 413。
        let bad = r#"{"content":"x"}"#;
        let (status, ct, body) = hit_full(&app, "POST", "/api/paste", bad.to_string()).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "缺字段应 422，实际 {status}: {body}"
        );
        assert!(
            ct.contains("application/json"),
            "422 的 content-type 必须是 JSON（前端只认 JSON），实际: {ct}: {body}"
        );
        let v: serde_json::Value = serde_json::from_str(&body)
            .unwrap_or_else(|e| panic!("422 响应体不是 JSON: {e}: {body}"));
        assert!(
            v["error"].as_str().is_some(),
            "422 必须带 error 字段，实际: {v}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
