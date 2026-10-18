// 删会话 → 终止其后台任务的**端到端**契约（走真实 HTTP 路由 + 真实工具入口）。
//
// 为什么必须在路由层验证：`delete_session` 是一个由若干副作用组成的序列
// （先杀任务 → 再取消 run → 再删库），任何一步接错位置都不会报错，
// 只表现为「删完进程还在跑」或「误杀了别人的任务」。

use tower::ServiceExt as _;

/// 起一个长跑后台任务（走**真实工具入口** `run_background`）。
///
/// 为什么不经内部 `create`：那会绕过 `ToolContext.session_id` → `Task.session_id`
/// 这段接线，而「任务带不带归属」正是本特性赖以工作的前提——
/// 用内部 API 造数据会把这段静默跳过，用例再绿也证明不了线上行为。
///
/// 命令用 `ping -n 60`（Windows 下稳定挂住约 60 秒且不产生大量输出），
/// 由调用方在结束时 kill，避免留下孤儿进程。
async fn spawn_bg(state: &crate::state::SharedState, session: &str) -> String {
    let ctx = crate::tools::ToolContext::new(".", false).with_owner(session, "run-test");
    let r = state
        .tools
        .execute(
            "run_background",
            serde_json::json!({ "command": "ping -n 60 127.0.0.1", "timeout_secs": 600 }),
            &ctx,
        )
        .await;
    assert_eq!(r["ok"], true, "后台任务应能启动: {r}");
    let out = r["output"].as_str().unwrap_or_default();
    let id = out
        .lines()
        .find_map(|l| l.strip_prefix("任务 ID: "))
        .expect("应返回任务 ID")
        .trim()
        .to_string();
    assert_eq!(
        state
            .tools
            .tm_for_test()
            .get(&id)
            .unwrap()
            .session_id
            .as_deref(),
        Some(session),
        "任务的 session_id 必须来自 ToolContext（归属是后续一切的前提）"
    );
    id
}

fn status_of(state: &crate::state::SharedState, id: &str) -> String {
    state
        .tools
        .tm_for_test()
        .get(id)
        .unwrap()
        .inner
        .lock()
        .unwrap()
        .status
        .clone()
}

async fn delete(app: axum::Router, uri: &str) -> axum::http::StatusCode {
    let req = axum::http::Request::builder()
        .method("DELETE")
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    app.oneshot(req).await.unwrap().status()
}

/// 核心：删掉会话 A 时，A 的后台任务被终止；**B 的不受影响**。
///
/// 反向对照：去掉 `delete_session` 里的 `kill_background_tasks_of_session` 调用 → 本用例红；
/// 去掉 `kill_by_session` 里的会话过滤（杀全部）→ 第二条断言红。
#[tokio::test]
async fn 删会话终止其后台任务且不影响其它会话() {
    let (state, dir) = crate::test_support::state("del-sess-bgtasks");
    let s_a = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let s_b = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let t_a1 = spawn_bg(&state, &s_a.id).await;
    let t_a2 = spawn_bg(&state, &s_a.id).await;
    let t_b = spawn_bg(&state, &s_b.id).await;

    let app = super::super::router().with_state(state.clone());
    let status = delete(app, &format!("/api/sessions/{}", s_a.id)).await;
    assert!(status.is_success(), "删除会话应成功，实际 {status:?}");

    assert_ne!(
        status_of(&state, &t_a1),
        "running",
        "会话 A 的任务 1 应已被终止"
    );
    assert_ne!(
        status_of(&state, &t_a2),
        "running",
        "会话 A 的任务 2 应已被终止"
    );
    assert_eq!(
        status_of(&state, &t_b),
        "running",
        "会话 B 的任务**不得**被误杀"
    );

    // 清理：B 的任务还在跑，显式终止（不留孤儿进程）
    let _ = state.tools.kill_background_task(&t_b);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「已提交、轮边界未到」的后台任务回注，历史回读必须带上**真实 kind**。
///
/// 守的真缺陷（2026-10-19）：`pending_run_inputs_json` 把 kind 硬编码成 `input`，于是这段
/// 窗口里 F5 拿到的是「⏳ 已提交，等待生效」插入气泡，而它落成消息后又变成卡片——
/// 同一条内容两种身份，违反「流式期渲染必须与 F5 后一致」铁律。
///
/// 反向对照：把 `routes::pending_run_inputs_json` 的 kind 改回写死 `input` → 本用例红。
#[tokio::test]
async fn 待生效的后台任务回注带真实kind() {
    let (state, dir) = crate::test_support::state("pending-bgtask-kind");
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let run = state.db.create_run(&s.id, "任务", None, None).unwrap();
    // request_input 只接受活跃 run（无 entry 时返回 Ok(None) 且不入库），故先注册
    let _sink = state
        .runs
        .ensure_active(&run.id, &s.id)
        .expect("注册 entry");
    let text = "[后台任务结束] t1\n命令: echo hi\n状态: completed（退出码 0）\n";
    state
        .runs
        .request_input(&run.id, text, None, Some("background_task"))
        .unwrap()
        .expect("活跃 run 应接受输入");

    let app = super::super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri(format!(
            "/api/sessions/{}/messages?include_superseded=false",
            s.id
        ))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert!(resp.status().is_success(), "读历史应成功");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    let pending = body["pending_inputs"]
        .as_array()
        .unwrap_or_else(|| panic!("应有 pending_inputs 数组: {body}"));
    assert_eq!(pending.len(), 1, "应回读到那条尚未落成消息的输入");
    assert_eq!(
        pending[0]["kind"], "background_task",
        "kind 必须透出条目自带的那一份（写死 input 会让前端渲染成插入气泡）: {}",
        pending[0]
    );
    assert_eq!(
        pending[0]["pending"], true,
        "尚未落成消息 → 仍须标 pending（前端据此说「等待生效」）"
    );
    assert!(
        pending[0]["id"].as_i64().map(|v| v < 0).unwrap_or(false),
        "id 必须是负值（不与真实消息 id 相撞）: {}",
        pending[0]["id"]
    );

    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删一个没有后台任务的会话：行为与今天一致（无副作用、不报错）。
#[tokio::test]
async fn 删无后台任务的会话无副作用() {
    let (state, dir) = crate::test_support::state("del-sess-no-bgtask");
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let other = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let t = spawn_bg(&state, &other.id).await;

    let app = super::super::router().with_state(state.clone());
    let status = delete(app, &format!("/api/sessions/{}", s.id)).await;
    assert!(status.is_success(), "应成功，实际 {status:?}");
    assert_eq!(status_of(&state, &t), "running", "无关任务不受影响");

    let _ = state.tools.kill_background_task(&t);
    let _ = std::fs::remove_dir_all(&dir);
}
