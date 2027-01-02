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

// ---- 中间件端到端：对**真实接线**（app.rs::http_app）发请求 ----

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
    let app = crate::boot::http_app(state.clone());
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

/// 显式关闭鉴权开关（settings `lan_auth_enabled=0`）后，局域网来源免口令；
/// 缺省（未写）与写回 `"1"` 仍要求口令。
///
/// 反向对照：删掉 `auth::gate` 里 `Ok(false) => next.run(req)` 那一分支 → 本用例红
/// （关闭开关后 `/api/health` 仍 401）。
#[tokio::test]
async fn 显式关闭鉴权开关后局域网免口令_缺省仍要求口令() {
    let (state, dir) = crate::test_support::state("gate-lan-auth-off");
    ensure_token(&state.db).unwrap();
    let app = crate::boot::http_app(state.clone());
    let lan = peer("192.168.1.9");

    // 缺省：未写开关 = 仍要求口令
    assert_eq!(
        hit(&app, "GET", "/api/health", lan, &[], "").await,
        StatusCode::UNAUTHORIZED,
        "未显式关闭鉴权前，局域网来源必须仍被拒"
    );

    state
        .db
        .set_setting(AUTH_ENABLED_KEY, "0")
        .expect("写入鉴权开关");
    for uri in ["/api/health", "/api/sessions", "/api/settings"] {
        assert_eq!(
            hit(&app, "GET", uri, lan, &[], "").await,
            StatusCode::OK,
            "显式关闭鉴权后局域网请求应免口令可达: {uri}"
        );
    }

    // 写回 "1"：恢复要求口令（开关可逆、即时生效）
    state.db.set_setting(AUTH_ENABLED_KEY, "1").unwrap();
    assert_eq!(
        hit(&app, "GET", "/api/health", lan, &[], "").await,
        StatusCode::UNAUTHORIZED,
        "重新开启鉴权后必须恢复拒绝"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 本机（回环）永远不需要口令：不能被自己的设置页/桌面壳锁在门外。
#[tokio::test]
async fn 本机回环始终放行() {
    let (state, dir) = crate::test_support::state("gate-loopback");
    ensure_token(&state.db).unwrap();
    let app = crate::boot::http_app(state.clone());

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
    let app = crate::boot::http_app(state.clone());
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
    let app = crate::boot::http_app(state.clone());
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
    hit_typed(app, method, uri, "application/json", body).await
}

/// 同 `hit_full`，但显式指定 `Content-Type`（`None` = 不带该头）。
///
/// 415 那条用例必须能发出**非 JSON** 的 content-type，否则抽取器根本不会拒绝它。
async fn hit_typed(
    app: &axum::Router,
    method: &str,
    uri: &str,
    content_type: &str,
    body: String,
) -> (StatusCode, String, String) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .extension(ConnectInfo::<SocketAddr>(
            (IpAddr::from(Ipv4Addr::LOCALHOST), 54321).into(),
        ));
    if !content_type.is_empty() {
        b = b.header("content-type", content_type);
    }
    let req = b.body(Body::from(body)).expect("构造请求");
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
    let app = crate::boot::http_app(state.clone());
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
    let app = crate::boot::http_app(state.clone());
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
    let v: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("413 响应体不是 JSON: {e}: {body}"));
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
    let app = crate::boot::http_app(state.clone());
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
    let v: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("422 响应体不是 JSON: {e}: {body}"));
    assert!(
        v["error"].as_str().is_some(),
        "422 必须带 error 字段，实际: {v}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **JSON 语法错误（400）与 content-type 不对（415）同样是抽取器错误，必须回 JSON。**
///
/// 抽取器能在**进入 handler 之前**产生四种状态码，实测（axum 0.7.9 与 0.8.9 逐条对照，
/// 两版完全一致）：
/// - 400 语法错误 / Query 与 Path 反序列化失败
/// - 413 `DefaultBodyLimit` 超限
/// - 415 `Content-Type` 不是 JSON
/// - 422 字段缺失或类型不对
///
/// 修前 `jsonify_extractor_errors` 只认 413 与 422，另两个漏成 `text/plain`：
/// 前端 `api.js` 的 `res.json()` 解析失败后 `msg` 退回裸状态码，用户只看到「400」/「415」。
///
/// 反向对照：把 `is_extractor_error` 的 `matches!` 去掉 `BAD_REQUEST` 与
/// `UNSUPPORTED_MEDIA_TYPE` 两支 → 本用例红（拿到 `text/plain`）。
#[tokio::test]
async fn 语法错误的400与content_type不对的415必须是json() {
    let (state, dir) = crate::test_support::state("extractor-400-415");
    let app = crate::boot::http_app(state.clone());

    // ① JSON 语法错误 → 400（body 本身合法到达抽取器，只是写坏了）
    let (status, ct, body) =
        hit_full(&app, "POST", "/api/paste", r#"{"session_id":"#.to_string()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "语法错误应 400，实际 {status}: {body}"
    );
    assert!(
        ct.contains("application/json"),
        "400 的 content-type 必须是 JSON（前端只认 JSON），实际: {ct}: {body}"
    );
    let v: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("400 响应体不是 JSON: {e}: {body}"));
    assert!(
        v["error"].as_str().is_some_and(|s| !s.is_empty()),
        "400 必须带可读的 error 文案，实际: {v}"
    );

    // ② content-type 不是 JSON → 415
    let (status, ct, body) = hit_typed(
        &app,
        "POST",
        "/api/paste",
        "text/plain",
        r#"{"session_id":"x","content":"y"}"#.to_string(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "非 JSON 的 content-type 应 415，实际 {status}: {body}"
    );
    assert!(
        ct.contains("application/json"),
        "415 的 content-type 必须是 JSON，实际: {ct}: {body}"
    );
    let v: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("415 响应体不是 JSON: {e}: {body}"));
    assert!(
        v["error"].as_str().is_some_and(|s| !s.is_empty()),
        "415 必须带可读的 error 文案，实际: {v}"
    );

    // ③ Query 反序列化失败 → 400（这条走的是 `FromRequestParts` 路径，
    //    与 JSON 体的那条不是同一处代码）
    let (status, ct, body) =
        hit_full(&app, "GET", "/api/runs/x/events?since=abc", String::new()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "query 参数类型不对应 400，实际 {status}: {body}"
    );
    assert!(
        ct.contains("application/json"),
        "查询参数失败的 400 同样必须是 JSON，实际: {ct}: {body}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **抽取器错误必须带抽取器原文（`detail`）**，不能只有一句「请求格式不合法」。
///
/// 守的是一条实打实的误导（2026-12 实测）：`GET /api/file?path=…` 漏了必填的
/// `session_id` 时回的是 400「请求格式不合法（JSON 语法错误，或查询参数/路径参数
/// 缺失/类型不对）」——排查方向直接指错：真正的原因是「少了哪个字段」，不是类型。
/// 现在 `detail` 带上抽取器原文，缺字段时能直接读到 `missing field \`session_id\``。
///
/// 前端只读 `error`，行为不变；`detail` 是给模型与排查的。
///
/// 反向对照：把 `jsonify_extractor_errors` 里取 `detail` 的那一段删掉 → 本用例红
/// （JSON 里没有 `detail`）。
#[tokio::test]
async fn 抽取器错误要带原文细节() {
    let (state, dir) = crate::test_support::state("extractor-detail");
    let app = crate::boot::http_app(state.clone());

    // `/api/file` 的 `session_id` 是必填，这里刻意漏掉。
    let (status, _ct, body) = hit_full(&app, "GET", "/api/file?path=x", String::new()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "实际: {status}: {body}");
    let v: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|e| panic!("400 响应体不是 JSON: {e}: {body}"));
    let detail = v["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("session_id"),
        "detail 必须点名缺的那个字段（原文形如 `missing field `session_id``），实际: {v}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **业务层自己的 JSON 400 不得被二次包装。**
///
/// `jsonify_extractor_errors` 放宽到 400 之后，最大的风险是把它应该放过的东西也改了。
/// 判据是「响应体已是 `application/json` 就原样返回」，这条用例把那个分支钉住：
/// 业务层的 400 文案必须逐字到达调用方。
#[tokio::test]
async fn 业务层的json400不得被二次包装() {
    let (state, dir) = crate::test_support::state("biz-400-passthrough");
    let app = crate::boot::http_app(state.clone());

    // `/api/session` 的空 cwd 是业务层自己判的 400（见 `routes::sessions::create_session`）。
    let (status, ct, body) = hit_full(
        &app,
        "POST",
        "/api/session",
        serde_json::json!({ "cwd": "" }).to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "实际 {status}: {body}");
    assert!(
        ct.contains("application/json"),
        "业务层 400 本就是 JSON，实际: {ct}: {body}"
    );
    let v: serde_json::Value = serde_json::from_str(&body).expect("业务层 400 必须是 JSON");
    assert_eq!(
        v["error"].as_str().unwrap_or_default(),
        "cwd 不能为空",
        "业务层文案必须逐字到达，不能被抽取器层的通用文案覆盖"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
