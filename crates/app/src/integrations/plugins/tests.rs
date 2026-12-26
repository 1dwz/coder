//! `plugins` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
// P6 起 `plugins/mod.rs` 的 import 群按「自己还用不用」裁过，`HashMap` 已不在其中；
// 测试里建 `HashMap` 的用例得自己带（与 mcp 的 `tests.rs` 同一处理）。
use std::collections::HashMap;

/// 影子检测：插件工具名与内置工具同名时会被 `tool_catalog` 的去重遮蔽。
/// 这里验证 `builtin_tool_names()` 能正确识别出这些名字（插件侧据此打告警）。
#[test]
fn 内置工具名清单可用于影子检测() {
    let names = crate::tools::BuiltinTools::builtin_tool_names();
    for expect in [
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "run_command",
    ] {
        assert!(
            names.iter().any(|n| n == expect),
            "内置工具名清单应含 `{expect}`: {names:?}"
        );
    }
    // 不含需要实例才能产出的动态项，也不含命名空间前缀
    assert!(
        names
            .iter()
            .all(|n| !n.starts_with("ex__") && !n.starts_with("mcp__")),
        "内置清单不应含外部命名空间前缀: {names:?}"
    );
    assert!(!names.is_empty());
}

/// 端到端：插件注册了与内置同名的工具时**仍应连接成功**（影子只告警、不阻断），
/// 且其全名带 `ex__` 前缀因而与内置名不冲突。
#[tokio::test]
async fn 插件与内置同名_仍连接且全名带前缀() {
    let manifest = r#"{
        "name": "shadow",
        "tools": [ { "name": "read_file", "description": "插件版读取" } ]
    }"#;
    let (base, handle) = spawn_mock_plugin(manifest.to_string()).await;
    let dir = tmp_dir("shadow");
    std::fs::write(
        dir.join("plugins.json"),
        format!(r#"{{ "plugins": [ {{ "name": "shadow", "url": "{base}" }} ] }}"#),
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.connect_eager().await;
    let st = mgr.status().await;
    assert_eq!(
        st[0]["status"],
        serde_json::json!("connected"),
        "与内置同名不应阻断连接（仅告警）: {st:?}"
    );
    assert_eq!(
        st[0]["tools"],
        serde_json::json!(["ex__shadow__read_file"]),
        "全名必须带 ex__ 前缀，不得裸用内置名"
    );
    handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行一个极简 mock 插件服务器（真实 HTTP，不 mock 网络栈），返回其根地址。
/// 端点：`GET /manifest`（返回传入的 manifest 正文）、`POST /tools/<tool>/invoke`
/// （回显收到的会话上下文头与请求体，便于断言 coder 是否真发了这些值）。
async fn spawn_mock_plugin(manifest: String) -> (String, tokio::task::JoinHandle<()>) {
    use axum::extract::Path as AxumPath;
    use axum::http::HeaderMap;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::Router;

    async fn invoke_handler(
        AxumPath(tool): AxumPath<String>,
        headers: HeaderMap,
        axum::Json(args): axum::Json<serde_json::Value>,
    ) -> Response {
        let get = |k: &str| {
            headers
                .get(k)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        };
        let (session, cwd) = (get("x-coder-session-id"), get("x-coder-cwd"));
        axum::Json(serde_json::json!({
            "content": format!("tool={tool} session={session} cwd={cwd} args={args}")
        }))
        .into_response()
    }

    let manifest = std::sync::Arc::new(manifest);
    let app = Router::new()
        .route(
            "/manifest",
            get(move || {
                let m = manifest.clone();
                async move {
                    (
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        (*m).clone(),
                    )
                        .into_response()
                }
            }),
        )
        .route("/tools/:tool/invoke", post(invoke_handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

fn tmp_dir(tag: &str) -> PathBuf {
    crate::test_support::fresh_temp_dir(&format!("plugin-{tag}"))
}

/// 热重载：新增 / 变更 / 删除条目都按差量对账，且未变的条目**不重连**。
///
/// 这是「AI 自己写 plugins.json 指向自建插件服务器、无需重启即可调试」的核心保障。
#[tokio::test]
async fn 热重载_增删改按差量对账() {
    let dir = tmp_dir("hotreload");
    // 起始：一个 disabled 插件（避免触网）
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "a", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert_eq!(mgr.status().await.len(), 1);

    // ① 文件未变 → 不重载（返回 None）
    assert!(
        mgr.reload_if_changed().await.is_none(),
        "文件未变不应触发重载"
    );

    // ② 新增一个条目 → 重载并报告 added
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [
            { "name": "a", "url": "http://127.0.0.1:1", "enabled": false },
            { "name": "b", "url": "http://127.0.0.1:2", "enabled": false }
        ] }"#,
    )
    .unwrap();
    let out = mgr.reload_if_changed().await.expect("文件变化应触发重载");
    assert_eq!(out.added, vec!["b".to_string()], "{out:?}");
    assert!(out.changed.is_empty() && out.removed.is_empty());
    assert!(out.has_changes());
    assert_eq!(mgr.status().await.len(), 2);

    // ③ 改 b 的 url → 报告 changed，a 不受影响
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [
            { "name": "a", "url": "http://127.0.0.1:1", "enabled": false },
            { "name": "b", "url": "http://127.0.0.1:99", "enabled": false }
        ] }"#,
    )
    .unwrap();
    let out = mgr.reload_if_changed().await.expect("应触发重载");
    assert_eq!(out.changed, vec!["b".to_string()], "{out:?}");
    let st = mgr.status().await;
    let b = st.iter().find(|s| s["name"] == "b").unwrap();
    assert_eq!(b["url"], serde_json::json!("http://127.0.0.1:99"));

    // ④ 删掉 a → 报告 removed
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "b", "url": "http://127.0.0.1:99", "enabled": false } ] }"#,
    )
    .unwrap();
    let out = mgr.reload_if_changed().await.expect("应触发重载");
    assert_eq!(out.removed, vec!["a".to_string()], "{out:?}");
    assert_eq!(mgr.status().await.len(), 1);

    // ⑤ 删掉整个文件 → 全部移除（且不 panic）
    std::fs::remove_file(dir.join("plugins.json")).unwrap();
    let out = mgr.reload_if_changed().await.expect("文件删除应触发重载");
    assert_eq!(out.removed, vec!["b".to_string()], "{out:?}");
    assert!(mgr.status().await.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 文件损坏时热重载不得 panic，**也不得把已有条目当「文件里删了」清掉**。
///
/// 语义变更（2026-12 对抗审查第十四轮 P1）：旧语义是「解析失败 → 视作空列表 → 全部
/// removed」。那条语义与写回叠在一起就是数据丢失：内存清空后的下一次 `upsert` /
/// `remove` 会拿空快照整份覆盖盘上那份，所以这里改成「读不出来就什么都不动」。
/// 修好文件后必须**自动**恢复（证明是重读出来的，不是残留）。
///
/// 反向对照：把 `reload_with_fp` 的 `Err` 分支改成 `self.reconcile(Vec::new()).await` →
/// 第 2、3 条断言红。
#[tokio::test]
async fn 热重载_文件损坏不panic() {
    let dir = tmp_dir("hotreload-bad");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "ok", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert_eq!(mgr.status().await.len(), 1);
    // 写坏文件
    std::fs::write(dir.join("plugins.json"), "{ not json").unwrap();
    let out = mgr.reload_if_changed().await.expect("损坏文件也应变指纹");
    assert_eq!(
        out.removed,
        Vec::<String>::new(),
        "读不出来不等于「文件里删了」：条目必须原样留着（{out:?}）"
    );
    assert_eq!(mgr.status().await.len(), 1, "坏文件不得让已有插件消失");
    // 修好后能恢复
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "fixed", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
    )
    .unwrap();
    let out = mgr
        .reload_if_changed()
        .await
        .expect("修复后应重载（指纹未推进）");
    assert_eq!(out.added, vec!["fixed".to_string()], "{out:?}");
    assert_eq!(mgr.status().await.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 指纹在重载后必须刷新：否则同一份文件会被每轮重复重载。
#[tokio::test]
async fn 热重载_重载后指纹刷新不重复触发() {
    let dir = tmp_dir("hotreload-fp");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "x", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
    )
    .unwrap();
    assert!(mgr.reload_if_changed().await.is_some(), "首次应重载");
    // 文件未再变化 → 不得再触发（指纹已刷新）
    assert!(
        mgr.reload_if_changed().await.is_none(),
        "重载后指纹未刷新，会每轮重复重载"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 全名构造_带ex命名空间前缀() {
    // 插件全名以 `ex__` 开头，与 MCP 的 `mcp__` 命名空间互不重叠（撞名回归护栏）
    assert_eq!(
        full_tool_name("github", "search_code"),
        "ex__github__search_code"
    );
    assert!(
        !full_tool_name("github", "search_code").starts_with("mcp__"),
        "插件全名不得与 MCP mcp__ 命名空间重叠"
    );
}

#[test]
fn 拆全名_剥离ex前缀后按首个分隔符() {
    assert_eq!(
        split_full_name("ex__github__list_repos"),
        Some(("github".into(), "list_repos".into()))
    );
    assert_eq!(
        split_full_name("ex__gh__get_me_v2"),
        Some(("gh".into(), "get_me_v2".into()))
    );
    // 无 ex__ 前缀（MCP mcp__ / 内置名）→ None，回落内置分发
    assert_eq!(split_full_name("github__list_repos"), None);
    assert_eq!(split_full_name("mcp__github__list_repos"), None);
    assert_eq!(split_full_name("noseparator"), None);
    assert_eq!(split_full_name("ex__plugin__"), None);
    assert_eq!(split_full_name("ex____tool"), None);
}

#[test]
fn 端点拼接_不产生双斜杠() {
    assert_eq!(
        endpoint("http://127.0.0.1:1234", "manifest"),
        "http://127.0.0.1:1234/manifest"
    );
    assert_eq!(
        endpoint("http://127.0.0.1:1234/", "/manifest"),
        "http://127.0.0.1:1234/manifest"
    );
    assert_eq!(
        endpoint("http://h/p", "tools/x/invoke"),
        "http://h/p/tools/x/invoke"
    );
}

#[test]
fn 结果文本_支持content包装与纯文本() {
    assert_eq!(extract_result_text("hello"), "hello");
    assert_eq!(extract_result_text(""), "");
    assert_eq!(extract_result_text("  {\"content\":\"ok\"}  "), "ok");
    // 其它 JSON 原样返回（不做假设）
    assert_eq!(extract_result_text("{\"a\":1}"), "{\"a\":1}");
}

#[test]
fn 配置解析_vars与enabled默认() {
    let text = r#"{
        "plugins": [
            { "name": "github", "url": "http://127.0.0.1:1234", "vars": { "token": "ghp_x" } },
            { "name": "notes", "url": "http://127.0.0.1:5678", "enabled": false }
        ]
    }"#;
    let cfg: PluginConfigFile = serde_json::from_str(text).expect("解析 plugins.json");
    assert_eq!(cfg.plugins.len(), 2);
    assert_eq!(
        cfg.plugins[0].vars.get("token").map(String::as_str),
        Some("ghp_x")
    );
    assert!(cfg.plugins[0].enabled, "enabled 缺省为 true");
    assert!(!cfg.plugins[1].enabled);
    // 序列化不泄漏 vars 之外的字段，且空 vars 不写出
    let out = serde_json::to_string(&cfg.plugins[1]).unwrap();
    assert!(!out.contains("vars"));
}

/// BOM / UTF-16 编码的 `plugins.json` 必须能正常加载（回归护栏，同 mcp.json）。
///
/// 旧实现用 `std::fs::read_to_string`：UTF-16LE（记事本「Unicode」）直接 Err、
/// UTF-8+BOM 被 serde_json 拒绝——两条路径都让**整个插件配置被静默丢弃**。
#[test]
fn bom与utf16编码的插件配置可加载() {
    let body = r#"{ "plugins": [ { "name": "demo", "url": "http://127.0.0.1:1" } ] }"#;
    let http = reqwest::Client::new();

    // ① UTF-8 BOM
    let dir = tmp_dir("bom8");
    let mut bom8 = vec![0xEF, 0xBB, 0xBF];
    bom8.extend_from_slice(body.as_bytes());
    std::fs::write(dir.join("plugins.json"), &bom8).unwrap();
    let mgr = PluginManager::load(&dir, http.clone());
    assert_eq!(
        mgr.plugins.blocking_read().len(),
        1,
        "UTF-8 BOM 的 plugins.json 应被加载（旧实现→0 个插件）"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // ② UTF-16LE（含 BOM）
    let dir16 = tmp_dir("bom16");
    let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
    for u in body.encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(dir16.join("plugins.json"), &utf16).unwrap();
    let mgr16 = PluginManager::load(&dir16, http);
    assert_eq!(
        mgr16.plugins.blocking_read().len(),
        1,
        "UTF-16LE 的 plugins.json 应被加载"
    );
    let _ = std::fs::remove_dir_all(&dir16);
}

#[tokio::test]
async fn 非法插件名被跳过_重复名只留首个() {
    let dir = tmp_dir("namecheck");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [
            { "name": "", "url": "http://127.0.0.1:1" },
            { "name": "a__b", "url": "http://127.0.0.1:1" },
            { "name": "dup", "url": "http://127.0.0.1:1" },
            { "name": "dup", "url": "http://127.0.0.1:2" }
        ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    let status = mgr.status().await;
    assert_eq!(status.len(), 1, "仅保留首个合法且不重复的插件: {status:?}");
    assert_eq!(status[0]["name"], serde_json::json!("dup"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未配置插件名 → None（回落内置）；已配置但未连接 → 结构化错误；无分隔符 → None。
#[tokio::test]
async fn 未配置返回None_未连接返回错误() {
    let dir = tmp_dir("fallback");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "down", "url": "http://127.0.0.1:1" } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert!(mgr
        .call_by_full_name("ex__ghost__do", &serde_json::json!({}), "s", "D:/w")
        .await
        .is_none());
    assert!(mgr
        .call_by_full_name("read_file", &serde_json::json!({}), "s", "D:/w")
        .await
        .is_none());
    let r = mgr
        .call_by_full_name("ex__down__x", &serde_json::json!({}), "s", "D:/w")
        .await
        .expect("已配置但未连接应返回结构化错误");
    assert_eq!(r["ok"], serde_json::json!(false));
    assert!(r["error"].as_str().unwrap().contains("未连接"));
    assert_eq!(r["plugin"]["name"], serde_json::json!("down"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `health_stats` 的计数口径：`total` 为**配置条目总数**（含 disabled）；
/// `connected`/`idle`/`failed` 只统计**启用**条目——禁用条目不得混入 `idle`
/// （否则「插件全被禁用」会被误读为「插件全部未连接」，且 `idle` 不再是
/// 「已启用但未连上」的信号）。
///
/// 逐条断言各自开一个管理器（每个只做一次状态变更后立即断言），避免 `set_enabled`
/// 的「启用即重连」副作用污染后续期望。
#[tokio::test]
async fn 健康计数_禁用计入total不计入idle() {
    let http = || reqwest::Client::new();
    // 三个条目：两个启用、一个禁用；都指向不可达地址（不会真连，除非被显式启用）
    let config = r#"{ "plugins": [
        { "name": "a", "url": "http://127.0.0.1:1" },
        { "name": "b", "url": "http://127.0.0.1:1" },
        { "name": "off", "url": "http://127.0.0.1:1", "enabled": false }
    ] }"#;

    // ① 未连接：total=3（含禁用），两个启用条目 idle，禁用条目只计 total
    let dir = tmp_dir("health-init");
    std::fs::write(dir.join("plugins.json"), config).unwrap();
    let mgr = PluginManager::load(&dir, http());
    assert_eq!(
        mgr.health_stats().await,
        (3, 0, 2, 0),
        "未连接前：启用条目均为 idle，禁用条目只计 total"
    );

    // ② 禁用使该条目从 idle 归零，但仍留在 total（核心口径）
    mgr.set_enabled("a", false).await.unwrap();
    assert_eq!(
        mgr.health_stats().await,
        (3, 0, 1, 0),
        "禁用 a 后它既不计入 idle 也不计入 failed，仍在 total 中"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // ③ 全部禁用 → total 仍为 3，而 connected/idle/failed 全为 0
    let dir2 = tmp_dir("health-all-off");
    std::fs::write(dir2.join("plugins.json"), config).unwrap();
    let mgr2 = PluginManager::load(&dir2, http());
    mgr2.set_enabled("a", false).await.unwrap();
    mgr2.set_enabled("b", false).await.unwrap();
    assert_eq!(
        mgr2.health_stats().await,
        (3, 0, 0, 0),
        "全部禁用时 total 仍为 3，其余计数为 0"
    );
    let _ = std::fs::remove_dir_all(&dir2);
}

/// 非 ASCII 工作目录不得让插件请求在构造头时失败（旧实现 `req.header(HEADER_CWD, cwd)`
/// 直接产生非法 HeaderValue，中文路径下 `send()` 一律 builder error）。
///
/// 反向对照：删掉 `apply_context_headers` 里的 HeaderValue 校验、改回直接 `.header(HEADER_CWD, cwd)` →
/// `build()` 返回 Err，本用例红。
#[test]
fn 非ascii工作目录不阻断插件请求() {
    let req = super::http::apply_context_headers(
        reqwest::Client::new().post("http://127.0.0.1:1/"),
        "s1",
        "D:/项目/中文 目录",
    );
    let built = req.build().expect("非 ASCII cwd 不得让请求构造失败");
    assert_eq!(
        built.headers().get(super::config::HEADER_CWD),
        None,
        "非法头值必须跳过而不是放进请求"
    );
    assert_eq!(
        built
            .headers()
            .get(super::HEADER_SESSION_ID)
            .and_then(|v| v.to_str().ok()),
        Some("s1"),
        "ASCII 会话头仍应保留"
    );

    let ascii = super::http::apply_context_headers(
        reqwest::Client::new().post("http://127.0.0.1:1/"),
        "s1",
        "D:/proj",
    );
    let built = ascii.build().expect("ASCII 路径应正常构建");
    assert_eq!(
        built
            .headers()
            .get(super::config::HEADER_CWD)
            .and_then(|v| v.to_str().ok()),
        Some("D:/proj"),
        "ASCII 路径仍发送旧插件兼容头"
    );
}

/// 禁用插件被显式「重连」时必须跳过连接（旧实现只判 `!is_connected()`）。
///
/// 反向对照：去掉 `connect_many` 里的 `p.config.enabled` → 状态变 `failed`，本用例红。
#[tokio::test]
async fn 禁用插件重连不建立连接() {
    let dir = tmp_dir("disabled-reconnect");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [
            { "name": "off", "url": "http://127.0.0.1:1", "enabled": false }
        ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert!(
        mgr.reconnect("off").await,
        "条目存在时 reconnect 应返回 true"
    );
    let rows = mgr.status().await;
    let off = rows
        .iter()
        .find(|r| r["name"] == "off")
        .expect("应列出禁用插件");
    assert_eq!(off["status"], "idle", "禁用插件重连必须跳过连接: {off}");
    assert!(mgr.tool_defs().await.is_empty(), "禁用插件工具不得下发");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 连接失败不残留 connecting（状态机收敛），且不影响其它插件。
#[tokio::test]
async fn 连接失败收敛为failed() {
    let dir = tmp_dir("converge");
    // 端口 1 必然连不上
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "bad", "url": "http://127.0.0.1:1" } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.connect_eager().await;
    let st = mgr.status().await;
    assert_eq!(st[0]["status"], serde_json::json!("failed"));
    assert!(st[0]["error"].as_str().is_some_and(|e| !e.is_empty()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端：真实 HTTP mock 插件 → 连接拉取工具 → 按全名调用 →
/// 验证 coder **主动发送**了会话/工作目录请求头，以及 `_coder` JSON body 信封
/// （模型不构造这些参数）。
#[tokio::test]
async fn 端到端_连接manifest与调用并主动发送上下文头() {
    let manifest = r#"{
        "name": "mock",
        "version": "1.0.0",
        "instructions": "调用 mock 工具前先确认参数完整。",
        "tools": [
            { "name": "echo", "description": "回显", "parameters": { "type": "object", "properties": { "x": {"type":"string"} } } }
        ]
    }"#;
    let (base, handle) = spawn_mock_plugin(manifest.to_string()).await;
    let dir = tmp_dir("e2e");
    std::fs::write(
        dir.join("plugins.json"),
        format!(
            r#"{{ "plugins": [ {{ "name": "mock", "url": "{base}", "vars": {{ "token": "secret-tok" }} }} ] }}"#
        ),
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.connect_eager().await;

    let st = mgr.status().await;
    assert_eq!(
        st[0]["status"],
        serde_json::json!("connected"),
        "应连接成功: {st:?}"
    );
    assert_eq!(st[0]["tools"], serde_json::json!(["ex__mock__echo"]));
    // 状态不泄漏 vars 值（只有键名）
    let dumped = serde_json::to_string(&st).unwrap();
    assert!(
        !dumped.contains("secret-tok"),
        "状态不得泄漏变量值: {dumped}"
    );
    assert_eq!(st[0]["vars_keys"], serde_json::json!(["token"]));

    // 调用：args 只含业务参数；session/cwd/token 走请求头
    let r = mgr
        .call_by_full_name(
            "ex__mock__echo",
            &serde_json::json!({ "x": "hi" }),
            "sess-123",
            "D:/MyFiles/workspace/rust/coder",
        )
        .await
        .expect("已连接插件应返回结果");
    assert_eq!(r["ok"], serde_json::json!(true), "{r}");
    let out = r["output"].as_str().unwrap();
    assert!(
        out.contains("session=sess-123"),
        "coder 必须主动发会话 id: {out}"
    );
    assert!(
        out.contains("cwd=D:/MyFiles/workspace/rust/coder"),
        "coder 必须主动发工作目录: {out}"
    );
    assert!(
        out.contains("\"_coder\":{\"cwd\":\"D:/MyFiles/workspace/rust/coder\",\"session_id\":\"sess-123\",\"vars\":{\"token\":\"secret-tok\"}}"),
        "变量与上下文必须进入 JSON body 的 _coder 信封: {out}"
    );
    assert!(
        out.contains("\"token\":\"secret-tok\""),
        "变量应同时合并到 body 业务参数顶层: {out}"
    );
    assert!(out.contains("\"x\":\"hi\""), "body 应保留业务参数: {out}");

    handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非 2xx 响应 → 工具结果 ok=false，且带插件返回的错误正文。
#[tokio::test]
async fn 非2xx返回错误结果() {
    use axum::routing::post;
    use axum::Router;
    async fn bad() -> axum::response::Response {
        use axum::response::IntoResponse;
        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()
    }
    let app = Router::new().route("/tools/:tool/invoke", post(bad));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut cfg = PluginConfig {
        name: "err".into(),
        url: format!("http://{addr}"),
        vars: HashMap::new(),
        enabled: true,
    };
    cfg.enabled = true;
    let e = invoke_tool(
        &reqwest::Client::new(),
        &cfg,
        "t",
        &serde_json::json!({}),
        "s",
        "c",
    )
    .await
    .expect_err("非 2xx 应返回 Err");
    assert!(e.contains("500"), "错误应含状态码: {e}");
    assert!(e.contains("boom"), "错误应含响应正文: {e}");
    handle.abort();
}

fn cfg(name: &str, url: &str) -> PluginConfig {
    PluginConfig {
        name: name.into(),
        url: url.into(),
        vars: HashMap::new(),
        enabled: true,
    }
}

/// 新增插件（无 original_name）→ 写回 plugins.json；重读新管理器能看到该条目。
#[tokio::test]
async fn 新增插件并写回文件() {
    let dir = tmp_dir("upsert-add");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert!(mgr.status().await.is_empty());
    mgr.upsert_with_remove_vars(cfg("demo", "http://127.0.0.1:9"), None, &[])
        .await
        .unwrap();
    let st = mgr.status().await;
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["name"], serde_json::json!("demo"));
    // 写回文件 → 重读新管理器能恢复配置
    let text = std::fs::read_to_string(dir.join("plugins.json")).unwrap();
    assert!(text.contains("demo"));
    let mgr2 = PluginManager::load(&dir, reqwest::Client::new());
    assert_eq!(mgr2.status().await.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 重名新增 → 报错且不写文件（不静默覆盖）。
#[tokio::test]
async fn 重名新增被拒绝() {
    let dir = tmp_dir("upsert-dup");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.upsert_with_remove_vars(cfg("a", "http://127.0.0.1:9"), None, &[])
        .await
        .unwrap();
    let e = mgr
        .upsert_with_remove_vars(cfg("a", "http://127.0.0.1:10"), None, &[])
        .await
        .unwrap_err();
    assert!(e.contains("已存在"), "应报名重复: {e}");
    assert_eq!(mgr.status().await.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑：改 url 与 vars 生效并写回，启用态下会尝试连接（此处指向不可达端口 → failed，不 panic）。
#[tokio::test]
async fn 编辑插件改url与vars并写回() {
    let dir = tmp_dir("upsert-edit");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.upsert_with_remove_vars(cfg("gh", "http://127.0.0.1:1"), None, &[])
        .await
        .unwrap();
    let mut edited = cfg("gh", "http://127.0.0.1:2");
    edited.vars.insert("token".into(), "tok-1".into());
    edited.enabled = false; // 禁用避免触网，专注验证配置落盘
    mgr.upsert_with_remove_vars(edited, Some("gh"), &[])
        .await
        .unwrap();
    let st = mgr.status().await;
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["url"], serde_json::json!("http://127.0.0.1:2"));
    assert_eq!(st[0]["vars_keys"], serde_json::json!(["token"]));
    assert_eq!(st[0]["enabled"], serde_json::json!(false));
    // 文件已更新（含新 url，且未泄漏变量值）
    let text = std::fs::read_to_string(dir.join("plugins.json")).unwrap();
    assert!(text.contains("127.0.0.1:2"));
    assert!(
        text.contains("tok-1"),
        "vars 值应写入文件（仅状态 API 不回显）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑时改名：旧名消失、新名生效。
#[tokio::test]
async fn 编辑插件改名() {
    let dir = tmp_dir("upsert-rename");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    let mut c = cfg("old", "http://127.0.0.1:9");
    c.enabled = false;
    mgr.upsert_with_remove_vars(c, None, &[]).await.unwrap();
    let mut renamed = cfg("new", "http://127.0.0.1:9");
    renamed.enabled = false;
    mgr.upsert_with_remove_vars(renamed, Some("old"), &[])
        .await
        .unwrap();
    let st = mgr.status().await;
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["name"], serde_json::json!("new"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非法配置被拒：空名 / 含分隔符 / 空 url。
#[tokio::test]
async fn 非法配置被拒绝() {
    let dir = tmp_dir("upsert-invalid");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert!(mgr
        .upsert_with_remove_vars(cfg("  ", "http://h"), None, &[])
        .await
        .is_err());
    assert!(mgr
        .upsert_with_remove_vars(cfg("a__b", "http://h"), None, &[])
        .await
        .is_err());
    assert!(mgr
        .upsert_with_remove_vars(cfg("ok", "   "), None, &[])
        .await
        .is_err());
    assert!(mgr.status().await.is_empty(), "非法配置不得入库");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除插件 → 内存移除 + 写回文件；重复删返回 false。
#[tokio::test]
async fn 删除插件并写回文件() {
    let dir = tmp_dir("remove");
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    let mut c = cfg("gone", "http://127.0.0.1:9");
    c.enabled = false;
    mgr.upsert_with_remove_vars(c, None, &[]).await.unwrap();
    assert!(mgr.remove("gone").await.unwrap());
    assert!(mgr.status().await.is_empty());
    assert!(!mgr.remove("gone").await.unwrap(), "重复删除应返回 false");
    let text = std::fs::read_to_string(dir.join("plugins.json")).unwrap();
    assert!(!text.contains("gone"), "删除后文件不应再含该插件");
    let _ = std::fs::remove_dir_all(&dir);
}

/// enabled 持久化：set_enabled 后重读新管理器，开关状态保留。
#[tokio::test]
async fn 启停写回文件() {
    let dir = tmp_dir("enabled-persist");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "p", "url": "http://127.0.0.1:1" } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    mgr.set_enabled("p", false).await.unwrap();
    let mgr2 = PluginManager::load(&dir, reqwest::Client::new());
    let st = mgr2.status().await;
    assert_eq!(st[0]["enabled"], serde_json::json!(false), "禁用应持久化");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **断开与禁用都必须递增代次**（与 `mcp::disconnect` / `mcp::set_enabled` 对齐）。
///
/// 为什么（2026-11-24 实测到的两条并行状态机分叉）：连接是异步且慢的，
/// `accepts_connect_result` 靠「状态仍是 Connecting + 代次未变」决定要不要写回结果。
/// `disconnect` / `set_enabled(false)` 若只把状态置 Idle 而不递增代次，在飞的那次握手
/// 回来时会通过校验，把刚断开的插件拨回 `Connected`——用户看到的就是
/// 「点了断开，过一会它自己又连上了」；已禁用的插件同理会被静默恢复。
///
/// `Plugin::generation` 的文档本来就写着这条，但两处实现原先都没做。
///
/// 反向对照：把 `p.generation = p.generation.wrapping_add(1);` 从这两处删掉 → 本用例红。
#[tokio::test]
async fn 断开与禁用都递增代次() {
    let dir = tmp_dir("gen-bump");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [
            { "name": "a", "url": "http://127.0.0.1:1", "enabled": true },
            { "name": "b", "url": "http://127.0.0.1:2", "enabled": true }
        ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    async fn gen_of(mgr: &PluginManager, name: &str) -> u64 {
        mgr.plugins
            .read()
            .await
            .iter()
            .find(|p| p.config.name == name)
            .map(|p| p.generation)
            .expect("插件应存在")
    }

    // 断开：代次必须 +1
    let before = gen_of(&mgr, "a").await;
    assert!(mgr.disconnect("a").await, "断开应成功");
    let after = gen_of(&mgr, "a").await;
    assert!(
        after > before,
        "断开必须递增代次（否则在飞连接会把 Idle 拨回 Connected）：{before} -> {after}"
    );

    // 禁用：同样必须 +1
    let before_b = gen_of(&mgr, "b").await;
    mgr.set_enabled("b", false).await.expect("禁用应成功");
    let after_b = gen_of(&mgr, "b").await;
    assert!(
        after_b > before_b,
        "禁用必须递增代次（否则在飞连接会静默恢复已禁用项）：{before_b} -> {after_b}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **删除插件与「禁用态保存」也必须递增工具集合代次**。
///
/// 漏掉时当前 run 的 `CapabilitySnapshot` 不变：模型继续被递着 `ex__<name>__<tool>`，
/// 一调就报「未找到插件」，要等下一次 run 才自愈（用户看到的是「工具在列表里、一调就错」）。
/// `revision` 的文档写着「所有改变连接状态的地方都必须调用，漏一处不会报错」——这两处就是漏的。
///
/// 反向对照：删掉 `upsert_with_remove_vars` 里那次 → 第一条断言红；
/// 删掉 `remove` 里那次 → 第二条红。
#[tokio::test]
async fn 删除与禁用态保存都递增工具集合代次() {
    let dir = tmp_dir("revision-upsert-remove");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "a", "url": "http://127.0.0.1:1", "enabled": true } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());

    // 新增一条**禁用态**插件：它的工具不下发，但配置变了（设置页内部状态、插件清单都变了），
    // 代次仍须动——与 `set_enabled` 的禁用分支同一条纪律。
    let r0 = mgr.revision();
    mgr.upsert_with_remove_vars(
        PluginConfig {
            name: "b".into(),
            url: "http://127.0.0.1:2".into(),
            vars: std::collections::HashMap::new(),
            enabled: false,
        },
        None,
        &[],
    )
    .await
    .expect("新增禁用态插件应成功");
    let r1 = mgr.revision();
    assert!(r1 > r0, "禁用态保存也必须递增工具集合代次: {r0} -> {r1}");

    // 删掉的插件，其工具必须从下一个工具轮起消失
    assert!(mgr.remove("b").await.expect("删除应成功"));
    let r2 = mgr.revision();
    assert!(r2 > r1, "删除插件必须递增工具集合代次: {r1} -> {r2}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **工具集合代次**：所有改变连接状态的动作都要递增，否则 agent 循环察觉不到。
///
/// 为什么（2026-11-24 实测）：`CapabilitySnapshot` 此前只有 `mcp_revision` 维度，
/// 插件热重载 / 设置页启用 / 连接完成都不会触发那一轮重建 schemas——模型刚启用插件
/// 却说「没有那个工具」，要等下一次 run 才生效。
///
/// 反向对照：删掉任一处的 `bump_revision()` → 对应用例红。
#[tokio::test]
async fn 代次在断开禁用与对账时递增() {
    let dir = tmp_dir("revision");
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "a", "url": "http://127.0.0.1:1", "enabled": true } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    let r0 = mgr.revision();

    mgr.disconnect("a").await;
    let r1 = mgr.revision();
    assert!(r1 > r0, "断开必须递增工具集合代次: {r0} -> {r1}");

    mgr.set_enabled("a", false).await.expect("禁用应成功");
    let r2 = mgr.revision();
    assert!(r2 > r1, "禁用必须递增工具集合代次: {r1} -> {r2}");

    // 对账：配置变更（改 url）也算工具集合可能变化
    std::fs::write(
        dir.join("plugins.json"),
        r#"{ "plugins": [ { "name": "a", "url": "http://127.0.0.1:9", "enabled": false } ] }"#,
    )
    .unwrap();
    mgr.reload_if_changed().await;
    let r3 = mgr.revision();
    assert!(r3 > r2, "配置变更对账必须递增工具集合代次: {r2} -> {r3}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 两个维度的代次都要进 `CapabilitySnapshot`，否则那一维度变了也察觉不到。
///
/// 反向对照：从 struct 里删掉 `plugins_revision` 字段 → 本用例编译不过（那正是目的：
/// 让「漏一个维度」变成编译期错误而不是运行期静默）。
#[test]
fn 能力快照同时携带两个维度的代次() {
    use crate::engine::agent::CapabilitySnapshot;
    let a = CapabilitySnapshot::of(".", 1, 1);
    let mcp_changed = CapabilitySnapshot::of(".", 2, 1);
    let plugins_changed = CapabilitySnapshot::of(".", 1, 2);
    assert_ne!(a, mcp_changed, "MCP 代次变了，快照必须不同");
    assert_ne!(a, plugins_changed, "插件代次变了，快照必须不同");
    assert_eq!(
        a,
        CapabilitySnapshot::of(".", 1, 1),
        "两项都没变时快照必须相等"
    );
}

/// **写盘失败也必须递增代次**：内存此刻已经改完（界面报「保存失败」），
/// 但本次 run 必须立刻看到新集合——否则模型继续被递着已不存在的 `ex__<name>__<tool>`，
/// 一调就报「未找到插件」，要等下一个任务才自愈。
///
/// 反向对照：把 `remove` 里的 `bump_revision()` 挪到 `persist_config()?` 之后 → 本例红。
#[tokio::test]
async fn 写盘失败也要递增工具集合代次() {
    let dir = tmp_dir("revision-persist-fail");
    let path = dir.join("plugins.json");
    std::fs::write(
        &path,
        r#"{ "plugins": [ { "name": "a", "url": "http://127.0.0.1:1", "enabled": true } ] }"#,
    )
    .unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    // 造真实故障：目标只读 → 原子写的「替换」这一步失败（不是模拟，真写不进去）
    set_readonly(&path, true);

    let r0 = mgr.revision();
    assert!(
        mgr.remove("a").await.is_err(),
        "只读文件上写盘必须报错（否则本用例根本没造出故障）"
    );
    assert!(
        mgr.revision() > r0,
        "写盘失败时代次也必须递增：内存里那个插件已经删了"
    );

    set_readonly(&path, false);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 置/撤文件只读。
///
/// `Permissions::set_readonly` 在新版 Rust 被标记 deprecated（它只表达「写位」），
/// 但这里要的就是「让原子写的替换失败」这一件事，与权限位模型无关——用 allow 圈住，
/// 而不是为了避一个 lint 去搭一套跨平台权限分支。
#[allow(deprecated)]
fn set_readonly(path: &std::path::Path, ro: bool) {
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_readonly(ro);
    std::fs::set_permissions(path, perms).unwrap();
}

/// 配置读不出来时**任何写回都被拒绝**，盘上原文件一字不动。
///
/// 本轮那条 P1 的直接护栏（与 `mcp` 侧同名用例同因同法）。真实序列：
/// 1. 手改 `plugins.json` 把一个字段写成字符串 → 整份解析失败 → 内存里插件是空的；
/// 2. 用户在设置页加一个插件（`POST /api/plugins/servers`）；
/// 3. `persist_config` 拿这份空快照整份覆盖 → 原有插件全部消失，无副本、无回显。
///
/// 反向对照：删掉 `persist_config` 开头那段 `if read_failed { bail }` →
/// 本用例两条断言都红（返回 Ok，且文件被改写）。
#[tokio::test]
async fn 配置读不出来时写回一致拒绝而不是抹平整份配置() {
    let dir = tmp_dir("garbled-writeback");
    let path = dir.join("plugins.json");
    let garbled = r#"{ "plugins": [ { "name": "keepme", "url": 123 } ] }"#;
    std::fs::write(&path, garbled).unwrap();
    let mgr = PluginManager::load(&dir, reqwest::Client::new());
    assert!(
        mgr.status().await.is_empty(),
        "前置条件：坏配置不阻塞启动，内存里是空的"
    );

    let err = mgr
        .upsert_with_remove_vars(cfg("newone", "http://127.0.0.1:1"), None, &[])
        .await
        .expect_err("读不出来时写回必须被拒绝");
    assert!(
        err.contains("读不出来"),
        "拒绝理由必须点名原因（用户才知道去修文件而不是重试），实际: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        garbled,
        "拒绝写回时盘上原文件必须一字不动——写半份比不写更糟"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
