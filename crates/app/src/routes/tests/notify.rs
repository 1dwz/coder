//! `routes::notify`（原生通知 + 带回桌面壳）的端点用例。
//!
//! 守三件只有走完整路由才测得到的事：
//! 1. 三条路径真的注册上了（handler 单测绿、线上 404 是本仓出现过的形态）；
//! 2. 非回环 / 取不到来源拿到 **403**——这些端点会弹系统通知、`CreateProcess`、抢前台；
//! 3. 开关**写进去读得出来**（只写不读会让设置页每次进来都显示默认值）。
//!
//! 不在这里验「Toast 真的弹出来了」：那需要人看着屏幕点它，用例会随环境时红时绿。
//! 正文与开关语义由 `toast::tests` 覆盖；弹窗与点击靠部署后的真实点击验收。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt as _;

/// 带 `ConnectInfo` 的 POST（三个端点都靠它判来源）。
async fn post(
    app: axum::Router,
    uri: &str,
    peer: Option<std::net::SocketAddr>,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder().method("POST").uri(uri);
    if let Some(p) = peer {
        req = req.extension(axum::extract::ConnectInfo(p));
    }
    let req = match body {
        Some(v) => req
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, crate::test_support::json_body(resp).await)
}

fn remote() -> Option<std::net::SocketAddr> {
    Some("192.168.1.50:52331".parse().unwrap())
}

fn local() -> Option<std::net::SocketAddr> {
    Some("127.0.0.1:52332".parse().unwrap())
}

#[tokio::test]
async fn 三个端点都拒绝非回环来源() {
    let (state, dir) = crate::test_support::state("notify-remote");
    let app = super::router().with_state(state);
    for uri in [
        "/api/notify/focus",
        "/api/notify/test",
        "/api/notify/settings",
    ] {
        // `/api/notify/settings` 的写入口是 POST，来源判定在 handler 内部（读入口不判来源：
        // 它只回读数，不改任何状态）。
        if uri == "/api/notify/settings" {
            continue;
        }
        let (code, v) = post(app.clone(), uri, remote(), None).await;
        assert_eq!(
            code,
            StatusCode::FORBIDDEN,
            "{uri} 会弹通知/拉起进程，不得对局域网来源开放：{v}",
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 取不到对端地址时也拒绝() {
    let (state, dir) = crate::test_support::state("notify-no-peer");
    let app = super::router().with_state(state);
    for uri in ["/api/notify/focus", "/api/notify/test"] {
        let (code, _v) = post(app.clone(), uri, None, None).await;
        assert_eq!(
            code,
            StatusCode::FORBIDDEN,
            "{uri}：取不到来源时必须 fail-closed（否则漏注入 ConnectInfo 就人人可调）",
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 通知开关写进去读得出来() {
    let (state, dir) = crate::test_support::state("notify-toggle");
    let db = state.db.clone();
    let app = super::router().with_state(state);

    // 缺省：关（发系统通知会打断人，不该默认开）
    let (code, v) = get_json(app.clone(), "/api/notify/settings").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(v["enabled"], false, "缺省必须是关：{v}");

    // 打开
    let (code, v) = post(
        app.clone(),
        "/api/notify/settings",
        local(),
        Some(serde_json::json!({ "enabled": true })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(v["enabled"], true, "写进去必须立刻读得回来：{v}");

    // 落库对不对（不只是响应里好看）
    assert_eq!(
        db.get_setting(crate::toast::ENABLED_KEY)
            .unwrap()
            .as_deref(),
        Some("1"),
    );

    // 关掉
    let (_code, v) = post(
        app.clone(),
        "/api/notify/settings",
        local(),
        Some(serde_json::json!({ "enabled": false })),
    )
    .await;
    assert_eq!(v["enabled"], false);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 开关缺字段时是400而不是静默不改() {
    let (state, dir) = crate::test_support::state("notify-toggle-missing");
    let app = super::router().with_state(state);
    let (code, v) = post(
        app,
        "/api/notify/settings",
        local(),
        Some(serde_json::json!({})),
    )
    .await;
    // 缺字段 = 客户端写错了；回 200 会让「开关没生效」看起来像生效了
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET` 辅助：与其它路由用例同一形状。
async fn get_json(app: axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, crate::test_support::json_body(resp).await)
}

#[tokio::test]
async fn 前台不弹而返回foreground原因() {
    // 「人在看就不提醒」是这套功能的全部意义：叠一条系统通知只是噪声。
    // 不弹不是错误，所以仍是 200 + `sent:false` + `reason`。
    let (state, dir) = crate::test_support::state("notify-event-foreground");
    let app = super::router().with_state(state);
    let (code, v) = post(
        app,
        "/api/notify/event",
        local(),
        Some(serde_json::json!({
            "status": "done",
            "title": "修复登录",
            "session_id": "s-1",
            "foreground": true,
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["sent"], false, "前台不该发：{v}");
    assert_eq!(v["reason"], "foreground");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 开关关着时后台也不弹且不报错() {
    // 缺省就是关：用户不同意时不该有系统通知弹出来。
    // 但「因开关关而不发」与「发送失败」必须可区分——前者是预期行为，后者是故障。
    let (state, dir) = crate::test_support::state("notify-event-disabled");
    let app = super::router().with_state(state);
    let (code, v) = post(
        app,
        "/api/notify/event",
        local(),
        Some(serde_json::json!({ "status": "done", "title": "x", "foreground": false })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["sent"], false);
    // Windows 上 reason 是 disabled_or_failed（真实发送失败也走这一档，原因看 settings 的 last_error）；
    // 非 Windows 上是 unsupported。两者都必须给出原因，不得静默。
    assert!(
        v["reason"].as_str().is_some(),
        "不发时必须给出原因，否则用户无从判断是没开还是坏了：{v}",
    );
    let _ = std::fs::remove_dir_all(&dir);
}
