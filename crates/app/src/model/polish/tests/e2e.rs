//! 真实调用链路与端点错误分档（桩网关）的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

/// **端到端：真的发出带 `tool_choice` 的请求，产物从工具参数回来。**
///
/// 这条守的是本功能的形态本身。反向对照（都实测过）：
/// ① 把 `finish` 里的 `Some(TOOL_NAME)` 改成 `None` → 请求体里没有 `tool_choice`，
///    桩网关回正文「没有收到强制工具」，`via_tool=false`，用例红；
/// ② 把 `extract_output` 改成只读 `content` → 正文是空串，用例红；
/// ③ 把 `off_thinking` 改回 `Plan::follow()` → 请求体里没有关闭思考字段，第 ③ 条断言红。
#[tokio::test]
async fn 端到端强制单个工具并取回结构化产物() {
    let (state, dir) = mk_state("polish-e2e-tool");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    // `deepseek` 进模型名 → `Format::Deepseek`，它有公认的关闭写法（`thinking.type = disabled`）。
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把超时改成常量").await.unwrap();
    assert_eq!(
        out.instruction, "把 crates/app/src/model/polish.rs 的超时预算写成常量",
        "产物必须来自工具参数"
    );
    assert!(out.via_tool, "走的必须是工具路径");

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 1, "一次调用只该发一个请求: {sent:?}");
    let req = &sent[0];
    // ① tools 里只有我们的产物工具
    let tools = req["tools"].as_array().expect("必须带 tools");
    assert_eq!(tools.len(), 1, "只该下发一个工具: {tools:?}");
    assert_eq!(tools[0]["function"]["name"], TOOL_NAME);
    // ② tool_choice 指向它（具名形态，不是 "required"）
    assert_eq!(req["tool_choice"]["type"], "function");
    assert_eq!(req["tool_choice"]["function"]["name"], TOOL_NAME);
    // ③ 思考被**显式关闭**（不是「什么都不发」——那在基线就思考的上游等于关不掉）
    assert_eq!(
        req["thinking"]["type"], "disabled",
        "Deepseek 格式必须发显式关闭值: {req}"
    );
    // ③′ **不给自己设 token 上限**：模型配置是 0（未设）→ 请求体里不得出现这个字段。
    //
    // 反向对照：把 `prepare` 的 `cfg.max_tokens` 改回 `POLISH_MAX_TOKENS` 回退 → 本断言红。
    // 为什么必须有：封顶 2048 时，基线就思考的模型会先把预算吃光，回来空正文——
    // 用户看到的是「模型没有返回任何内容」，而模型其实已经写完了（只是被截在思考里）。
    assert!(
        req.get("max_tokens").is_none(),
        "辅助调用不得自己设 token 上限（长度改由字符层封顶）: {:?}",
        req.get("max_tokens")
    );
    // ④ system 里有改写器身份与工作区上下文
    let sys = req["messages"][0]["content"].as_str().unwrap_or_default();
    assert!(sys.contains("指令改写器"), "system 必须是改写器: {sys}");
    assert!(sys.contains("工作区"), "必须拼进工作区上下文: {sys}");
    assert!(sys.contains("忠实原意"), "改写约束必须在 system 里: {sys}");
}

/// OpenAI 原生格式下**不得凭空发**一个非法的关闭值。
///
/// 这是 `crate::model::thinking` 已有的、有理由的取舍：`reasoning_effort` 没有 "off" 这类取值，
/// 凭空发一个只会把请求打挂。所以对那个格式「不发思考字段」就是正确形态——
/// 本条用例把这个边界固定下来，避免有人为了「Explicit 关闭」而在那里硬塞一个值。
#[tokio::test]
async fn openai原生格式不凭空发非法关闭值() {
    let (state, dir) = mk_state("polish-e2e-openai");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Text, 0).await;
    // 名字无上游特征 → 探测成 `Format::Openai`
    point_model_at(&state, &base, "some-local-model");

    optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    let sent = bodies.lock().unwrap();
    let req = &sent[0];
    assert!(
        req.get("reasoning_effort").is_none(),
        "OpenAI 格式下不得凭空发 reasoning_effort（多数上游认为是非法值）: {req}"
    );
    assert!(
        req.get("thinking").is_none(),
        "这不是 Deepseek/Zai 格式: {req}"
    );
}

/// 上游忽略 `tool_choice`（回正文）时功能仍可用，且 `via_tool=false` 让降级可见。
/// 反向对照：`extract_output` 去掉正文回落 → 这里直接报「模型没有返回任何内容」。
#[tokio::test]
async fn 端到端上游回正文时降级但仍可用() {
    let (state, dir) = mk_state("polish-e2e-text");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, _bodies) = stub_gateway(StubMode::Text, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B", "围栏必须被剥掉");
    assert!(!out.via_tool, "降级必须如实报 false");
}

/// **弱模型：首版交不出产物时，一次追问把它救回来。**
///
/// 守的是用户报的那个症状：「输出有时候提取失败，弱模型失败几率很高」。
/// 反向对照（都实测过）：
/// ① 把 `finish` 里的 `while issue.needs_repair()` 那段删掉 → 这里直接报「模型交回的
///   改写结果为空」，而且 `bodies.len()` 是 1——用例红；
/// ② 把 `instruction_from_arguments` 的宽容分支删掉 → 追问回来的那份也会被当成无产物。
#[tokio::test]
async fn 首版无产物时追问一次把它救回来() {
    let (state, dir) = mk_state("polish-e2e-weak-truncated");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakTruncated, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B，并把超时写成常量");
    assert!(out.repaired, "必须如实报「追问过一次」");
    assert_eq!(out.requests, 2, "一次首版 + 一次追问");
    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 2, "追问必须是第二个请求: {sent:?}");
    // 追问那一轮必须把上一版状态说清（否则模型无从纠正）
    let last = sent[1]["messages"].as_array().cloned().unwrap_or_default();
    let tail = last
        .last()
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default();
    assert!(tail.contains("上一版"), "追问必须点名上一版: {tail}");
    assert!(
        tail.contains("submit_optimized_instruction"),
        "追问必须重申产物走哪个工具: {tail}"
    );
}

/// **弱模型：产物里带着「要不要…？」时，追问一次换成已决策版本。**
#[tokio::test]
async fn 产物里有提问时追问成已决策版本() {
    let (state, dir) = mk_state("polish-e2e-weak-question");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakQuestion, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B，并补一条回归测试。");
    assert!(out.repaired);
    assert_eq!(out.removed_pending, 0, "追问已经修好，不该再删东西");
    let sent = bodies.lock().unwrap();
    let tail = sent[1]["messages"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        tail.contains("不得出现问号"),
        "追问必须明说不要问句: {tail}"
    );
}

/// 追问也救不回来时的兑底：把提问句删掉、只交可执行部分，**并如实报删了几处**。
///
/// 反向对照：把 `finish` 里的 `decide` 调用改成 `(out, 0)` → 结果里仍带「要不要…」，用例红。
#[tokio::test]
async fn 追问无效时删掉提问句并报出条数() {
    let (state, dir) = mk_state("polish-e2e-weak-hopeless");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakHopeless, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(
        out.instruction, "把 A 改成 B。",
        "只留可执行的那句（句号是原句的一部分，不得动）"
    );
    assert_eq!(out.removed_pending, 1, "删了几处必须如实报");
    assert!(bodies.lock().unwrap().len() >= 2, "应当先试过追问");
}

/// **优化模型绑定真的被端点用上**：绑了它就走它，而不是主对话的模型。
///
/// 反向对照：把 `prepare` 里的 `Purpose::Polish` 改回 `active_model_for_session` →
/// 请求里用的是默认模型的 Base URL，桩网关收不到任何请求（bodies 为空），用例红。
#[tokio::test]
async fn 优化走自己绑定的模型而不是主对话的() {
    let (state, dir) = mk_state("polish-e2e-purpose");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    // 两个模型：默认指向一个**不可达**的地址，优化绑到桩网关。
    let dead = crate::config::settings::ModelCfg {
        name: "主对话".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        ..crate::config::settings::ModelCfg::default()
    };
    let live = crate::config::settings::ModelCfg {
        name: "优化".into(),
        base_url: base.clone(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[dead, live], "主对话").unwrap();
    state
        .db
        .set_setting(crate::config::settings::POLISH_MODEL_KEY, "优化")
        .unwrap();

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(
        out.instruction,
        "把 crates/app/src/model/polish.rs 的超时预算写成常量"
    );
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "请求必须发到绑定的那个模型"
    );
}

/// **超时必须在上限内回来，且文案说清「不是连不上后端」。**
///
/// `deadline` 走参数正是为了这条：用例传 400ms，不必让门禁等 90s。
/// 反向对照：把 `finish` 里的 `tokio::time::timeout` 去掉 → 本用例挂到桩网关的
/// 5s 才回来（超过断言给的窗口），并且拿不到「本次优化超时」这句文案。
#[tokio::test]
async fn 超时在预算内返回并说清与连接无关() {
    let (state, dir) = mk_state("polish-e2e-slow");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, _bodies) = stub_gateway(StubMode::Slow, 30).await;
    point_model_at(&state, &base, "deepseek-v4");

    let prepared = prepare(&state, &sid, "把 A 改成 B", &[]).unwrap();
    let started = std::time::Instant::now();
    let err = finish(&state, prepared, std::time::Duration::from_millis(400))
        .await
        .expect_err("桩网关要 30s，400ms 预算内必须失败");
    let spent = started.elapsed();
    assert!(
        spent < std::time::Duration::from_secs(5),
        "必须在预算附近返回，实际等了 {spent:?}"
    );
    let msg = format!("{err:#}");
    assert!(msg.contains("本次优化超时"), "文案要能被路由层分档: {msg}");
    assert!(
        msg.contains("连不上后端"),
        "必须点明这与「连不上后端」是两回事（旧实现把两者混为一谈，用户去重启服务）: {msg}"
    );
}

/// 空的 `instruction` 必须是 400 而不是 500：用户清空输入框再点按钮，是很正常的一次点击。
#[tokio::test]
async fn 端点对空指令回400() {
    let (state, dir) = mk_state("polish-route-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": "   " }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("指令为空"),
        "要说清是空指令: {v}"
    );
}

#[tokio::test]
async fn 端点对不存在的会话回404() {
    let (state, _dir) = mk_state("polish-route-404");
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        "/api/sessions/nope/polish".to_string(),
        serde_json::json!({ "instruction": "改点什么" }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{v}");
}

/// 未配置模型 → 400 且文案指向「模型」：这是用户唯一能自己处理的那种失败。
#[tokio::test]
async fn 端点未配置模型时回400并指明是模型问题() {
    let (state, dir) = mk_state("polish-route-nomodel");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": "改点什么" }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("模型"),
        "文案必须指向模型配置，否则用户只看到一个陌生词: {v}"
    );
}

/// 超长指令 → 400（不是 413）：这是**业务**上限，判据在 `polish::MAX_INSTRUCTION_CHARS`，
/// 与传输层的 `MAX_REQUEST_BODY_BYTES` 不是同一层。
#[tokio::test]
async fn 端点对超长指令回400() {
    let (state, dir) = mk_state("polish-route-long");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let long = "字".repeat(MAX_INSTRUCTION_CHARS + 10);
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": long }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("过长"),
        "{v}"
    );
}

/// **polish 请求带工作区派生的稳定 `X-Session-Id` 头**（不是会话 id、也不是空）。
///
/// 反向对照：删掉 `prepare` 里的 `llm_cfg.session_id = cache_session_id(...)` 那行 →
/// 空 session 不发头，mock 收到空串，断言红；把它改成会话 id → 值不等于派生值，断言红。
#[tokio::test]
async fn polish请求带工作区派生的会话头() {
    use axum::extract::State as AxumState;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Seen(Arc<Mutex<Vec<String>>>);

    async fn handler(
        AxumState(seen): AxumState<Seen>,
        headers: HeaderMap,
        axum::Json(_body): axum::Json<serde_json::Value>,
    ) -> axum::response::Response {
        seen.0.lock().unwrap().push(
            headers
                .get("x-session-id")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string(),
        );
        tool_reply("把 A 改成 B")
    }

    let (state, dir) = mk_state("polish-e2e-session-header");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let seen = Seen(Arc::new(Mutex::new(Vec::new())));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    point_model_at(&state, &format!("http://{addr}/v1"), "deepseek-v4");

    optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    let got = seen.0.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "应只发一次请求: {got:?}");
    assert_eq!(
        got[0],
        cache_session_id(&cwd),
        "头值必须是工作区派生的稳定 id"
    );
    assert!(
        got[0].starts_with("polish-"),
        "头必须是 polish- 前缀: {}",
        got[0]
    );
    assert_ne!(got[0], sid, "不得复用 DB 会话 id");
}

// ---------------------------------------------------------------- 上游身份泄漏
