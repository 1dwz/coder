use super::*;

#[test]
fn 默认标题判定() {
    assert!(is_default_title("demo", "D:/ws/demo"));
    assert!(is_default_title("demo", "D:\\ws\\demo\\"));
    assert!(!is_default_title("写个 README", "D:/ws/demo"));
}

#[test]
fn 清理_去引号与标点与多行() {
    assert_eq!(clean_title("\"修复登录 bug\""), "修复登录 bug");
    assert_eq!(clean_title("「实现置顶功能」"), "实现置顶功能");
    assert_eq!(clean_title("生成会话标题。"), "生成会话标题");
    assert_eq!(clean_title("  标题一  \n多余的第二行"), "标题一");
    assert_eq!(clean_title("# 加个功能"), "加个功能");
    assert_eq!(clean_title("Bug fix: 修复滚动"), "Bug fix: 修复滚动");
}

#[test]
fn 清理_按字符截断不切坏多字节() {
    let long = "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十";
    let t = clean_title(long);
    assert_eq!(t.chars().count(), TITLE_MAX_CHARS);
    assert!(long.starts_with(&t));
}

/// 回归护栏：只剥离**一个** Markdown 前缀，且必须「标记 + 空格」才算标记。
/// 旧实现用 `trim_start_matches(['#','*','-',' '])` 会把开头的 `-`/`#`/`*` 一路吃光，
/// 截坏合法标题（`-c 参数说明` → `c 参数说明`、`--help 用法` → `help 用法`）。
#[test]
fn 清理_只剥一个markdown前缀() {
    // 正常前缀：剥离
    assert_eq!(clean_title("# 加个功能"), "加个功能");
    assert_eq!(clean_title("## 二级标题"), "二级标题");
    assert_eq!(clean_title("- 列表项"), "列表项");
    assert_eq!(clean_title("* 星号项"), "星号项");
    assert_eq!(clean_title("+ 加号项"), "加号项");
    // 非标记：`-c`、`--help`、`-1` 是正文，必须保留（旧实现会吃掉前导 `-`）
    assert_eq!(clean_title("-c 参数说明"), "-c 参数说明");
    assert_eq!(clean_title("--help 用法"), "--help 用法");
    assert_eq!(clean_title("-1 到 1 的区间"), "-1 到 1 的区间");
    assert_eq!(clean_title("#tag 含义"), "#tag 含义", "无空格不算 MD 前缀");
    // 双重前缀只剥一层（保留剩余内容原样，不再继续吃）
    assert_eq!(clean_title("- - 双层"), "- 双层");
    // 裸标记 → 空标题（后续截断/trim 得空串）
    assert_eq!(clean_title("#"), "");
    assert_eq!(clean_title("-"), "");
    assert_eq!(clean_title("*"), "");
}

#[test]
fn 清理_空输入() {
    assert_eq!(clean_title(""), "");
    assert_eq!(clean_title("   \n  "), "");
    assert_eq!(clean_title("\"\"\"\""), "");
}

/// 默认标题必须与 `is_default_title` 用同一 basename 口径，否则带尾斜杠的 cwd
/// （盘根 `D:/`、`--cwd` 直传）会让判定恒为 false，自动标题静默失效。
///
/// 曾另有一条 `默认标题判定_与创建会话同口径` 用例跑同一函数、同一构造方式
/// （`cwd_basename(cwd)`），而输入集（`D:/proj/`、`D:\\proj`、`/tmp/x/`）是本条
/// 的严格子集 —— 已并入本条，不另设一份。
#[test]
fn 默认标题判定_带尾斜杠的cwd也算默认() {
    for cwd in [
        r"D:\MyFiles\workspace\rust\coder",
        "D:/MyFiles/workspace/rust/coder/",
        "D:/",
        "/home/user/proj/",
    ] {
        let base = crate::paths::cwd_basename(cwd);
        assert!(!base.is_empty());
        assert!(
            is_default_title(base, cwd),
            "cwd={cwd} base={base} 应被判为默认标题"
        );
    }
}

// ---------------------------------------------------------------------------
// 标题生成的请求体（此前完全没有覆盖：`generate_for_session` 一条用例都没有）
// ---------------------------------------------------------------------------

/// 起一个记录请求体的桩网关，回一个固定标题。
async fn stub_title_gateway(
    title: &'static str,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St {
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        title: &'static str,
    }

    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        st.bodies.lock().unwrap().push(body);
        axum::Json(serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": st.title},
                "finish_reason": "stop"
            }]
        }))
    }

    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            bodies: bodies.clone(),
            title,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), bodies)
}

fn point_title_model_at(state: &SharedState, base_url: &str, max_tokens: u64) {
    let cfg = crate::settings::ModelCfg {
        name: "stub".into(),
        base_url: base_url.into(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        max_tokens,
        ..crate::settings::ModelCfg::default()
    };
    crate::settings::save_models(&state.db, &[cfg], "stub").unwrap();
}

/// **模型未设置 `max_tokens`（= 0，缺省状态）时，标题调用仍必须有输出上限。**
///
/// 反向对照：把 `cfg.max_tokens.min(TITLE_MAX_TOKENS)` 改回原样（0.min(64) == 0），
/// 请求体里就没有 `max_tokens` 字段，本用例红。
///
/// 为什么：`build_request_with` 在 `max_tokens == 0` 时**不写这个字段**（走上游默认值，
/// 见 `llm/http.rs`），而不是发 `max_tokens: 0`。所以 `cfg.max_tokens.min(64)` 在
/// 「用户没设上限」这个**最常见的缺省状态**下等于「标题调用没有任何输出上限」——与
/// `TITLE_MAX_TOKENS` 的注释（「标题很短，给足余量但避免异常长输出」）正好相反。
/// 一个跑偏的标题调用可以吐满上游的默认长度，而这条路径在后台 spawn、没有人在看。
///
/// 同类对照：`polish` 的 `prepare` 对同一个「未设置 = 0」是**显式回退到常量**
/// （`if cfg.max_tokens == 0 { POLISH_MAX_TOKENS }`），两处的口径本该一致。
#[tokio::test]
async fn 未设置max_tokens时标题调用仍有输出上限() {
    let (state, dir) = crate::test_support::state("title-maxtokens");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_title_gateway("修好登录流程").await;
    point_title_model_at(&state, &base, 0); // 0 = 用户没设

    let got = generate_for_session(&state, &sid, "帮我修一下登录页面的跳转问题").await;
    assert_eq!(got.as_deref(), Some("修好登录流程"));

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 1, "一次生成只发一个请求");
    let mt = sent[0].get("max_tokens");
    assert!(
        mt.is_some(),
        "必须显式给出输出上限（0 = 不写该字段 = 走上游默认值 = 没有上限）: {}",
        serde_json::to_string_pretty(&sent[0]).unwrap_or_default()
    );
    assert_eq!(
        mt.and_then(|v| v.as_u64()),
        Some(TITLE_MAX_TOKENS),
        "没设上限时应回退到 TITLE_MAX_TOKENS（与 polish 对同一个 0 的处理一致）"
    );
}

/// 用户**设了**更大的上限时，标题调用仍按 `TITLE_MAX_TOKENS` 封顶（它不该跟着主对话走）。
#[tokio::test]
async fn 用户设的上限更大时标题调用仍按自己的上限封顶() {
    let (state, dir) = crate::test_support::state("title-maxtokens-cap");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_title_gateway("修好登录流程").await;
    point_title_model_at(&state, &base, 8192);

    generate_for_session(&state, &sid, "帮我修一下登录页面的跳转问题").await;
    let sent = bodies.lock().unwrap();
    assert_eq!(
        sent[0]["max_tokens"].as_u64(),
        Some(TITLE_MAX_TOKENS),
        "标题调用必须按自己的小上限封顶，不跟主对话的 8192"
    );
}

/// 用户设了**更小**的上限时，取更小的那个（尊重用户的省钱设置）。
#[tokio::test]
async fn 用户设的上限更小时取更小的() {
    let (state, dir) = crate::test_support::state("title-maxtokens-small");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_title_gateway("修好登录流程").await;
    point_title_model_at(&state, &base, 16);

    generate_for_session(&state, &sid, "帮我修一下登录页面的跳转问题").await;
    let sent = bodies.lock().unwrap();
    assert_eq!(
        sent[0]["max_tokens"].as_u64(),
        Some(16),
        "用户设了更小的上限时应尊重它"
    );
}

/// **生成期间用户手动改了标题 → 不得覆盖。**
///
/// 反向对照：把 `rename_session_if_default` 换回无条件 `rename_session`，本用例红。
///
/// 为什么：`generate_for_session` 的第一步是「确认仍是默认标题」，但那之后要发一次
/// 上游调用（实测 3 秒量级）。用户完全可能在这几秒里点侧栏改名——而写入是无条件的
/// `UPDATE sessions SET title=?`。结果是用户刚打的标题被后台悄悄换掉，且没有任何提示。
/// `is_default_title` 的文档写的就是「用户已改过的标题不会被覆盖」，竞态下它做不到。
///
/// 修法：把判据**挪到写入点所在的同一条 UPDATE 里**（`WHERE title = 默认值`），
/// 与 `insert_inbox_message_checked` / `create_run_if_idle` 的做法同源
/// ——「检查与写入之间隔着取锁区间」这类竞态只有同一条语句能挡住。
#[tokio::test]
async fn 生成期间用户改了标题则不覆盖() {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    let (state, dir) = crate::test_support::state("title-race");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let default_title = state.db.get_session(&sid).unwrap().unwrap().title;

    // 桩网关在**回标题之前**先把会话改名，精确模拟「用户在上游调用期间点了重命名」。
    #[derive(Clone)]
    struct St {
        db: crate::db::Db,
        sid: String,
    }
    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(_body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        st.db.rename_session(&st.sid, "用户手改的标题").unwrap();
        axum::Json(serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": "自动生成的标题"},
                "finish_reason": "stop"
            }]
        }))
    }
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            db: state.db.clone(),
            sid: sid.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    point_title_model_at(&state, &format!("http://{addr}/v1"), 0);

    let got = generate_for_session(&state, &sid, "帮我修一下登录页面的跳转问题").await;
    assert!(
        got.is_none(),
        "标题已被用户改过，这次生成不该报告成功: {got:?}"
    );
    assert_eq!(
        state.db.get_session(&sid).unwrap().unwrap().title,
        "用户手改的标题",
        "用户手打的标题不得被后台生成的覆盖（默认标题是 {default_title:?}）"
    );
}

/// **正文为空时 `generate_for_session` 自身不发请求**（不只是调用方拦）。
///
/// 为什么要在这一层测：这个判据原先只写在调用方（`agent/mod.rs` 的 `first_round_has_text`），
/// 函数本身对空正文照发。将来若有第二个调用点（例如「重新生成标题」按钮）忘了判，
/// 就会重新引入那个实测缺陷——纯图片会话被模型命名为「会话标题生成器」，而「只生成一次」
/// 让那个名字永久留在侧栏。判据下沉到函数内部后，任何调用点都自动受保护。
///
/// 反向对照：删掉 `generate_for_session` 开头的 `if user_content.trim().is_empty()` → 本用例红
/// （桩网关会收到一次请求，标题也被改写）。
#[tokio::test]
async fn 正文为空时函数自身不发标题请求() {
    let (state, dir) = crate::test_support::state("title-empty-content");
    let cwd = dir.to_string_lossy().to_string();
    let session = state.db.create_session(&cwd).unwrap();
    let sid = session.id.clone();
    let (base, bodies) = stub_title_gateway("会话标题生成器").await;
    point_title_model_at(&state, &base, 0);

    for input in ["", "   ", "\n\t"] {
        assert_eq!(
            generate_for_session(&state, &sid, input).await,
            None,
            "空正文（{input:?}）必须返回 None"
        );
    }
    assert_eq!(
        bodies.lock().unwrap().len(),
        0,
        "空正文一次请求都不该发出去（发了就会拿到模型自己编的名字）"
    );
    let after = state.db.get_session(&sid).unwrap().unwrap();
    assert_eq!(after.title, session.title, "标题必须原样不动");
}
