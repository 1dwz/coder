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
async fn get_status(
    state: &crate::platform::state::SharedState,
    uri: &str,
) -> axum::http::StatusCode {
    let app = super::super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    app.oneshot(req).await.unwrap().status()
}

/// 同 [`get_status`]，但把响应体也带回来。
///
/// 本文件有两条判据要看**文案**而不只是状态码：同一条事实被两个端点报成两句话
/// （「工作区不可访问」 vs 「服务端内部错误」）恰好是要区分的那个东西，
/// 只看状态码时这种退化仍然「绿」得起来。
async fn get_json(
    state: &crate::platform::state::SharedState,
    uri: &str,
) -> (axum::http::StatusCode, serde_json::Value) {
    let app = super::super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, crate::test_support::json_body(resp).await)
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

/// 工作区不可访问时，**两个端点必须给出同一个答案**：不可预览 / 列不出来都是「工作区没了」，
/// 不是服务端缺陷。
///
/// 守的失败模式（2026-12 审查）：`collect_files` 开头曾经是
/// `let Ok(rd) = std::fs::read_dir(dir) else { return; }`——读目录失败整层静默返回，
/// `list_files` 只把 `JoinError`（阻塞任务 panic/取消）当失败。于是会话的 cwd 被删 /
/// 改名 / 是已断开的 UNC 路径时：
/// - `/api/files` 回 **200 空列表**——前端显示「这个工作区没有文件」，而那份文件清单
///   是 @ 引用唯一的来源，用户以为真的没有文件；
/// 修掉「静默」之后又留下第二个毛病：同一个事实两个答案——`/api/file` 回
/// **400「工作区不可访问」**，`/api/files` 回 **500「服务端内部错误（错误编号 …）」**。
/// 500 在本仓的含义是「重启我」，而重启治不好一个被用户删掉的目录；代价还是双向的：
/// 用户被引导去查服务端，服务端日志被一行不是故障的 ERROR 刷满（实浏：一份 8MB 的
/// `coder.log` 里 5 条 ERROR 有 4 条是它）。
///
/// 反向对照①：把 `list_files` 里 `if files.is_empty() { return workspace_unreachable(..) }`
/// 整段删掉 → 状态码从 400 变 200，本用例红。
/// 反向对照②：把它改回 `server_err(..)`（即回到「同一事实两个答案」）→ 状态码变 500、
/// 文案变「服务端内部错误」，本用例两条断言同时红。
#[tokio::test]
async fn 工作区不可访问时两个端点给出同一个答案() {
    let (state, dir) = crate::test_support::state("files-unreadable-cwd");
    // 造一个「存在过、后来没了」的工作区：不能直接删 `dir`（它是本状态的数据目录）。
    let gone = dir.join("gone-workspace");
    std::fs::create_dir_all(&gone).expect("建临时工作区");
    let s = state
        .db
        .create_session(&gone.to_string_lossy())
        .expect("建会话");
    std::fs::remove_dir_all(&gone).expect("删掉工作区（模拟被删 / 改名 / UNC 断开）");

    let (status, body) = get_json(&state, &format!("/api/files?session_id={}&q=", s.id)).await;
    assert_ne!(
        status,
        axum::http::StatusCode::OK,
        "读不出来不得回 200 空列表（前端会显示「这个工作区没有文件」）"
    );
    assert_eq!(
        status,
        axum::http::StatusCode::BAD_REQUEST,
        "与 /api/file 同口径：工作区没了是环境条件，不是服务端故障（500 = 「重启我」）"
    );
    let msg = body["error"].as_str().unwrap_or_default().to_string();
    assert!(
        msg.contains("工作区不可访问"),
        "文案必须点名真实原因，实际: {msg}"
    );
    assert!(
        msg.contains("gone-workspace"),
        "文案必须带上出事的路径（用户手上常有多个工作区），实际: {msg}"
    );
    assert!(
        !msg.contains("服务端"),
        "不得把环境条件说成服务端缺陷，实际: {msg}"
    );

    // 同一个 cwd 的另一条路径（预览）必须给出**同一句话**。
    let (pstatus, pbody) =
        get_json(&state, &format!("/api/file?session_id={}&path=x.txt", s.id)).await;
    assert_eq!(pstatus, status, "两个端点对同一个事实必须同状态码");
    assert!(
        pbody["error"]
            .as_str()
            .unwrap_or_default()
            .contains("工作区不可访问"),
        "/api/file 的文案必须与 /api/files 同口径"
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

/// **预览一个目录时，文案必须说「这是目录」**，不能把 Windows 的 `os error 5`
/// （拒绝访问）当成原因报出去。
///
/// 守的失败模式（2026-12 实测）：`GET /api/file?…&path=src`（`src` 是目录）回的是
/// 「读不了 src: 拒绝访问。 (os error 5)」——用户会去查 ACL，而真正的原因是「这是个
/// 目录」。目录与无权限是两件完全不同的事，修法也不同（换个路径 vs 改权限）。
///
/// 反向对照：删掉 `preview_file` 里的 `path.is_dir()` 分支 → 文案变「读不了 … 拒绝访问」，
/// 本用例红。
#[tokio::test]
async fn 预览目录要说这是目录而不是权限拒绝() {
    let (state, dir) = crate::test_support::state("preview-dir");
    let ws = dir.join("ws-with-dir");
    std::fs::create_dir_all(ws.join("sub")).expect("建工作区与子目录");
    std::fs::write(ws.join("sub").join("keep.txt"), "x").expect("写子文件");
    let s = state
        .db
        .create_session(&ws.to_string_lossy())
        .expect("建会话");

    let (status, body) = get_json(&state, &format!("/api/file?session_id={}&path=sub", s.id)).await;
    let msg = body["error"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        status,
        axum::http::StatusCode::BAD_REQUEST,
        "目录不是文件，必须拒绝: {body}"
    );
    assert!(
        msg.contains("目录"),
        "文案必须点明「这是目录」，实际: {msg}"
    );
    assert!(
        !msg.contains("拒绝访问"),
        "不得把目录说成权限问题（用户会去查 ACL，要改的却不是权限），实际: {msg}"
    );

    // 目录里的文件本身必须照常可预览（放宽不得误杀）。
    let (fstatus, fbody) = get_json(
        &state,
        &format!("/api/file?session_id={}&path=sub/keep.txt", s.id),
    )
    .await;
    assert_eq!(
        fstatus,
        axum::http::StatusCode::OK,
        "文件必须照常预览: {fbody}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **行号超出文件末尾时必须说清**，不能回 `ok:true` + 空 `lines`。
///
/// 守的是静默空（2026-12 实测）：对一份 91 行的文件请求 `line=99999`，回的是
/// `200 {ok:true, lines:[], total_lines:91}`——前端只看到一片空白，既不知道文件有多少行，
/// 也看不出是自己点错了。带 `line` 的入口全是 `path:line` 跳转，行号过时（文件被截短）
/// 恰恰是最常见的情形。
///
/// 反向对照：删掉 `preview_file` 里判 `read.total_lines` 的那一段 → 回 200 + `lines:[]`，
/// 本用例红。`line=0` 不在此列：它被 `max(1)` 归一成 1，是合法的「看文件头」。
#[tokio::test]
async fn 行号超出文件末尾必须明说() {
    let (state, dir) = crate::test_support::state("preview-line-oob");
    let ws = dir.join("ws-line-oob");
    std::fs::create_dir_all(&ws).expect("建工作区");
    std::fs::write(ws.join("short.txt"), "a\nb\nc\n").expect("写小文件");
    let s = state
        .db
        .create_session(&ws.to_string_lossy())
        .expect("建会话");

    let (status, body) = get_json(
        &state,
        &format!("/api/file?session_id={}&path=short.txt&line=99999", s.id),
    )
    .await;
    let msg = body["error"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        status,
        axum::http::StatusCode::BAD_REQUEST,
        "行号过界必须如实拒绝，不得回 ok:true + 空行: {body}"
    );
    assert!(
        msg.contains("99999") && msg.contains("共 3 行"),
        "文案必须同时给出请求的行号与文件实际行数，实际: {msg}"
    );

    // 合法行号仍照常返回（收紧不得误杀）。
    let (ok_status, ok_body) = get_json(
        &state,
        &format!("/api/file?session_id={}&path=short.txt&line=2", s.id),
    )
    .await;
    assert_eq!(
        ok_status,
        axum::http::StatusCode::OK,
        "合法行号必须照常: {ok_body}"
    );
    assert!(
        ok_body["lines"].as_array().is_some_and(|a| !a.is_empty()),
        "合法行号必须返回内容: {ok_body}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **未知会话的 tokens 端点必须 404**（不是 200 + 一排 0）。
///
/// 守的失败模式（2026-12 实测）：同族的 `messages` / `todos` / `goal` / `queue` /
/// `active-run` / `subagents` 对不存在的会话都回 404，只有 `/tokens` 回 200 + 全零读数。
/// 而全零恰好是「这个会话真的还没用过 token」的**合法**读数——调用方分不出两者，底栏
/// 于是显示一个看起来正常的「0 / 400k」，用户以为上下文是空的。
///
/// 反向对照：删掉 `session_tokens` 开头的 `assert_session_exists` → 状态码从 404 变
/// 200，本用例红。
#[tokio::test]
async fn 未知会话的tokens端点回404() {
    let (state, dir) = crate::test_support::state("tokens-unknown-session");
    assert_eq!(
        get_status(&state, "/api/sessions/__nope__/tokens").await,
        axum::http::StatusCode::NOT_FOUND,
        "tokens 必须与 messages/todos/goal/queue/active-run/subagents 同口径"
    );
    // 真实会话仍 200（收紧不得误杀）。
    let s = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建会话");
    assert_eq!(
        get_status(&state, &format!("/api/sessions/{}/tokens", s.id)).await,
        axum::http::StatusCode::OK,
        "存在的会话必须照常回读数"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
