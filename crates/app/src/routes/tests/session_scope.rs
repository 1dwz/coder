//! 「同一个事实只有一个答案」：会话存在性在各端点上的口径必须一致。
//!
//! # 为什么单独一份
//!
//! `routes/tests.rs` 里那条「未知会话必须 404」的注释点名过 `todos` / `git` /
//! `subagents` / `compact` 全 404，但 `/queue` 与 `/active-run` 当时漏在同一句话之外：
//! 它们对不存在的会话回 `200` + 空队列 / `run:null`，与同族端点相反。
//!
//! 危害不是「多了个 200」，而是**调用方无法区分「真的空」与「会话已经没了」**——
//! 而这类端点会被照着抄，下一次新端点会再长出一份判据。
//!
//! # 反向对照
//!
//! 删掉 `list_queue` / `session_active_run` 开头的 `assert_session_exists` 调用 →
//! 对应断言从 404 变 200，本文件两条用例都红。

use tower::ServiceExt as _;

/// 注意：走 `router()` 而**不是** `http_app` —— 本文件测的是「会话存在性的口径」，
/// 而 `http_app` 额外挂着局域网鉴权门（它按 `ConnectInfo` 判来源，`oneshot` 没有那个
/// 扩展会一律 500，把被测行为淹没掉）。层本身的行为由 `app::tests` 与部署后的实机
/// 探针负责。
async fn get_status(state: &crate::state::SharedState, uri: &str) -> axum::http::StatusCode {
    let app = super::super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    app.oneshot(req).await.unwrap().status()
}

/// 未知会话的队列端点必须 404（不是 200 空队列）。
///
/// 反向对照：删掉 `list_queue` 里的 `assert_session_exists` → 本用例红（变 200）。
#[tokio::test]
async fn 未知会话的队列端点回404() {
    let (state, dir) = crate::test_support::state("queue-unknown-session");
    assert_eq!(
        get_status(&state, "/api/sessions/__nope__/queue").await,
        axum::http::StatusCode::NOT_FOUND,
        "队列端点必须与 /messages /todos /git 同口径"
    );
    // 真实会话仍然 200（收紧不得误杀）。
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();
    assert_eq!(
        get_status(&state, &format!("/api/sessions/{}/queue", s.id)).await,
        axum::http::StatusCode::OK,
        "存在的会话必须照常回队列"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知会话的 active-run 端点必须 404（不是 200 `{run:null}`）。
///
/// `run:null` 的真含义是「这个会话还没跑过任务」；对不存在的会话回同一个形状，
/// 调用方就分不出「没跑过」与「会话没了」。
///
/// 反向对照：删掉 `session_active_run` 里的 `assert_session_exists` → 本用例红。
#[tokio::test]
async fn 未知会话的active_run端点回404() {
    let (state, dir) = crate::test_support::state("active-run-unknown-session");
    assert_eq!(
        get_status(&state, "/api/sessions/__nope__/active-run").await,
        axum::http::StatusCode::NOT_FOUND,
        "active-run 必须与同族端点同口径"
    );
    // 存在但从未跑过任务的会话：200 + run:null 才是正确语义。
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();
    assert_eq!(
        get_status(&state, &format!("/api/sessions/{}/active-run", s.id)).await,
        axum::http::StatusCode::OK,
        "存在的会话必须照常回 run:null"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区不可访问时，文件列表必须**报错**，不能回 200 空列表。
///
/// 守的失败模式（2026-12 审查 P3）：`collect_files` 开头是
/// `let Ok(rd) = std::fs::read_dir(dir) else { return; }`——读目录失败整层静默返回，
/// `list_files` 只把 `JoinError`（阻塞任务 panic/取消）当失败。于是会话的 cwd 被删 /
/// 改名 / 是已断开的 UNC 路径时，前端显示「这个工作区没有文件」，而同一会话的
/// `GET /api/file` 对同一个 cwd 回 400「工作区不可访问」——**同一条事实两个答案，
/// 错的那一边还是静默的**。
///
/// 反向对照：删掉 `list_files` 里 `if files.is_empty() { return server_err(...) }`
/// 那一段 → 本用例从 500 变 200，红。
#[tokio::test]
async fn 工作区不可访问时文件列表不得回空列表() {
    let (state, dir) = crate::test_support::state("files-unreadable-cwd");
    // 造一个「存在过、后来没了」的工作区：不能直接删 `dir`（它是本状态的数据目录）。
    let gone = dir.join("gone-workspace");
    std::fs::create_dir_all(&gone).expect("建临时工作区");
    let s = state
        .db
        .create_session(&gone.to_string_lossy())
        .expect("建会话");
    std::fs::remove_dir_all(&gone).expect("删掉工作区（模拟被删 / 改名 / UNC 断开）");

    let status = get_status(&state, &format!("/api/files?session_id={}&q=", s.id)).await;
    assert_ne!(
        status,
        axum::http::StatusCode::OK,
        "读不出来不得回 200 空列表（前端会显示「这个工作区没有文件」）"
    );
    assert_eq!(
        status,
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "这是服务端读盘失败，不是客户端请求不合法"
    );

    // 能读的工作区仍要正常返回（收紧不得误杀）。
    let s2 = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建会话");
    std::fs::write(dir.join("hello.txt"), "x").expect("写文件");
    assert_eq!(
        get_status(&state, &format!("/api/files?session_id={}&q=", s2.id)).await,
        axum::http::StatusCode::OK,
        "能读的工作区必须照常回列表"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
