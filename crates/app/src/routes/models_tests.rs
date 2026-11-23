//! 角色切换的**端点级**判据：会话锁定后 409、未锁定可切、只影响本会话。
//!
//! # 为什么必须走真 `router()` + oneshot
//!
//! 初版这类用例直接调 `crate::models::select`——于是把 `select_model` 里的锁定检查整段
//! 删掉，它**照样全绿**（断言的是底层函数，不是端点）。这里改成真路由，
//! 「锁定后拒绝」这条语义才变得可测。
//!
//! 反向对照（已实测）：把 `select_model` 里的 `Ok(true) => …CONFLICT` 分支删掉，
//! 本文件的 `已开始的会话拒绝切换` 即红；把 `models::select` 后面的
//! `session_presets::set` 删掉，`切换只影响本会话` 即红。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use crate::test_support::{fresh_temp_dir, state};

/// 在临时数据目录下写一个可用预设 `Models/<id>/system.md`。
fn write_preset(id: &str) {
    let dir = crate::models::preset_dir(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(crate::models::SYSTEM_FILE),
        format!("# {id}\n\n正文\n"),
    )
    .unwrap();
}

/// 发一次 `POST /api/models/select`。
async fn select_req(
    state: &crate::state::SharedState,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let app = crate::routes::router().with_state(state.clone());
    let req = Request::builder()
        .method("POST")
        .uri("/api/models/select")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let value = crate::test_support::json_body(resp).await;
    (status, value)
}

/// **没有任何 user 消息的会话可以切角色**，且切的值真的落到该会话绑定上。
#[tokio::test]
async fn 未开始的会话可以切换角色() {
    let data = fresh_temp_dir("route-models-open");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    write_preset("甲");
    let (st, _dir) = state("route-models-open-db");
    let s = st.db.create_session("D:/tmp/ws").unwrap();

    let (status, body) =
        select_req(&st, serde_json::json!({ "id": "甲", "session_id": s.id })).await;

    assert_eq!(status, StatusCode::OK, "未锁定应 200: {body}");
    assert_eq!(body["selected"], "甲");
    assert_eq!(
        crate::session_presets::effective(&st.db, &s.id).as_deref(),
        Some("甲"),
        "切换必须落到本会话的绑定上"
    );
}

/// **已有 user 消息的会话拒绝切换**：409，且绑定与全局都不变。
///
/// 409 而不是 400：请求本身合法，只是当前状态不允许——这个区别决定前端能不能
/// 把它渲染成「换个角色请新建会话」而不是「你的请求格式错了」。
#[tokio::test]
async fn 已开始的会话拒绝切换() {
    let data = fresh_temp_dir("route-models-locked");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    write_preset("甲");
    write_preset("乙");
    let (st, _dir) = state("route-models-locked-db");
    let s = st.db.create_session("D:/tmp/ws").unwrap();
    crate::models::select(&st.db, "甲").unwrap();
    crate::session_presets::bind_on_first_message(&st.db, &s.id);
    st.db
        .insert_message(&s.id, crate::db::NewMessage::user("开始吧"))
        .unwrap();

    let (status, body) =
        select_req(&st, serde_json::json!({ "id": "乙", "session_id": s.id })).await;

    assert_eq!(status, StatusCode::CONFLICT, "已开始应 409: {body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("新建会话"),
        "错误文案必须指向「新建会话」: {body}"
    );
    assert_eq!(
        crate::session_presets::effective(&st.db, &s.id).as_deref(),
        Some("甲"),
        "被拒后绑定不得改变"
    );
    assert_eq!(
        crate::models::stored(&st.db).as_deref(),
        Some("甲"),
        "被拒后全局默认也不得改变"
    );
}

/// 切换**只影响本会话**：A 会话切走，B 会话仍跟全局。
#[tokio::test]
async fn 切换只影响本会话() {
    let data = fresh_temp_dir("route-models-scope");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    write_preset("甲");
    write_preset("乙");
    let (st, _dir) = state("route-models-scope-db");
    let a = st.db.create_session("D:/tmp/ws").unwrap();
    let b = st.db.create_session("D:/tmp/ws").unwrap();

    let (status, _) = select_req(&st, serde_json::json!({ "id": "甲", "session_id": a.id })).await;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(
        crate::session_presets::effective(&st.db, &a.id).as_deref(),
        Some("甲")
    );
    // 全局被这次切换改成了「甲」，所以 b 也读到甲——但它是**跟随全局**，不是被绑定。
    assert!(
        !crate::session_presets::is_bound(&st.db, &b.id),
        "b 不应被绑定"
    );
    assert_eq!(
        crate::session_presets::effective(&st.db, &b.id).as_deref(),
        Some("甲")
    );

    // 全局再变：b 跟着变，a 不动。
    crate::models::select(&st.db, "乙").unwrap();
    assert_eq!(
        crate::session_presets::effective(&st.db, &a.id).as_deref(),
        Some("甲"),
        "a 已绑定，不跟全局变"
    );
    assert_eq!(
        crate::session_presets::effective(&st.db, &b.id).as_deref(),
        Some("乙"),
        "b 未绑定，跟全局变"
    );
}

/// 不存在的预设仍走 **400**，不塌成 409/500。
#[tokio::test]
async fn 不存在的预设是400而不是409() {
    let data = fresh_temp_dir("route-models-missing");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let (st, _dir) = state("route-models-missing-db");
    let s = st.db.create_session("D:/tmp/ws").unwrap();

    let (status, _) = select_req(
        &st,
        serde_json::json!({ "id": "不存在的", "session_id": s.id }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// 会话不存在是 **404**（与本模块其它会话端点同一分工）。
#[tokio::test]
async fn 会话不存在是404() {
    let data = fresh_temp_dir("route-models-nosession");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    write_preset("甲");
    let (st, _dir) = state("route-models-nosession-db");

    let (status, _) = select_req(
        &st,
        serde_json::json!({ "id": "甲", "session_id": "根本没有这个会话" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// `GET /api/models?session_id=` 下发 `locked`，让界面能提前置灰。
#[tokio::test]
async fn 列表带会话时下发锁定状态() {
    let data = fresh_temp_dir("route-models-locked-field");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    write_preset("甲");
    let (st, _dir) = state("route-models-locked-field-db");
    let s = st.db.create_session("D:/tmp/ws").unwrap();

    let fetch = |sid: String| {
        let st = st.clone();
        async move {
            let app = crate::routes::router().with_state(st);
            let req = Request::builder()
                .method("GET")
                .uri(format!("/api/models?session_id={sid}"))
                .body(Body::empty())
                .unwrap();
            crate::test_support::json_body(app.oneshot(req).await.unwrap()).await
        }
    };

    let before = fetch(s.id.clone()).await;
    assert_eq!(before["locked"], false, "未开始 = 可切");

    st.db
        .insert_message(&s.id, crate::db::NewMessage::user("开始吧"))
        .unwrap();
    let after = fetch(s.id.clone()).await;
    assert_eq!(after["locked"], true, "已开始 = 锁定");

    // 不带 session_id：不编造 locked（设置页没有会话这一维）。
    let app = crate::routes::router().with_state(st.clone());
    let req = Request::builder()
        .method("GET")
        .uri("/api/models")
        .body(Body::empty())
        .unwrap();
    let plain = crate::test_support::json_body(app.oneshot(req).await.unwrap()).await;
    assert!(
        plain.get("locked").is_none(),
        "无会话时不该出现 locked: {plain}"
    );
}
