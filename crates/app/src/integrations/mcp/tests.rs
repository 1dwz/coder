//! `mcp` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
use rmcp::model::CallToolResult;
use std::path::Path;

#[test]
fn full_tool_name_带mcp命名空间前缀() {
    // MCP 全名以 `mcp__` 开头，与插件的 `ex__` 命名空间互不重叠（撞名回归护栏）
    assert_eq!(
        full_tool_name("github", "search_code"),
        "mcp__github__search_code"
    );
    assert!(
        !full_tool_name("github", "search_code").starts_with("ex__"),
        "MCP 全名不得与插件 ex__ 命名空间重叠"
    );
}

#[test]
fn split_full_name_parses_namespace_prefix() {
    assert_eq!(
        split_full_name("mcp__github__get_me"),
        Some(("github".into(), "get_me".into()))
    );
    // 工具名自身可含下划线：剥离前缀后只按首个分隔符切
    assert_eq!(
        split_full_name("mcp__ahk__ahk_check_syntax"),
        Some(("ahk".into(), "ahk_check_syntax".into()))
    );
    // 无 mcp__ 前缀（插件 ex__ / 内置名 / 幻觉名）→ None，回落内置分发
    assert_eq!(split_full_name("github__get_me"), None);
    assert_eq!(split_full_name("ex__github__get_me"), None);
    assert_eq!(split_full_name("no_separator"), None);
    assert_eq!(split_full_name("mcp__server__"), None);
    assert_eq!(split_full_name("mcp____tool"), None);
}

#[test]
fn 剥离私有参数_cwd与_vision不转发给外部server() {
    // 模拟 agent 注入后的工具参数：
    let args = serde_json::json!({
        "prompt": "分析页面",
        "cwd": "D:/work",
        "_vision": true,
    });
    let map = strip_private_args(&args);
    // 真实入参保留，私有键全部剥离（否则会被 server 的 .strict() schema 拒收）
    assert!(map.contains_key("prompt"));
    assert!(!map.contains_key("cwd"), "cwd 不应转发给外部 server");
    assert!(
        !map.contains_key("_vision"),
        "_vision 不应转发给外部 server"
    );
    assert_eq!(map.len(), 1);
    // 非对象（理论不会发生）→ 空 map，不 panic
    assert!(strip_private_args(&serde_json::json!("x")).is_empty());
}

#[test]
fn cmd_shim_detection() {
    assert!(is_cmd_shim("npx.cmd"));
    assert!(is_cmd_shim("C:\\Tools\\run.BAT"));
    assert!(!is_cmd_shim("node"));
    assert!(!is_cmd_shim("python.exe"));
    assert!(!is_cmd_shim("D:\\srv\\index.js"));
}

#[test]
fn result_to_json_concats_text_blocks() {
    let r: CallToolResult = serde_json::from_value(serde_json::json!({
        "content": [
            { "type": "text", "text": "第一行" },
            { "type": "text", "text": "第二行" }
        ]
    }))
    .expect("构造 CallToolResult");
    let v = result_to_json("srv", "tool", r);
    assert_eq!(v["ok"], serde_json::json!(true));
    assert_eq!(v["output"], serde_json::json!("第一行\n第二行"));
    assert_eq!(v["mcp"]["server"], serde_json::json!("srv"));
    assert_eq!(v["mcp"]["tool"], serde_json::json!("tool"));
}

/// MCP 返回的**图片必须进 `images` 字段**（多模态透传），不能只留一句占位文字。
///
/// 守的真缺陷：此前这里写成 `"[图片 {}，base64 {} 字节]"`，模型拿不到像素——视觉类
/// MCP server（截图 / 看图 / 浏览器自动化）因此完全不可用：工具成功返回，模型却只能
/// 猜图里有什么，然后据此写代码。透传路径是现成的：agent 的 `persist_tool_results`
/// 会把结果 JSON 的 `images` 摘出来，在整批 tool 结果之后补一条 user 消息作为
/// 多模态输入（`read_file` 读图走同一条路）。
///
/// 同时守住**两件不能退化的事**：
/// - base64 不得出现在 `output` 里（会随 `messages.tool_result` 再存一遍，单张全屏
///   截图实测约 4.98 MB）；
/// - 无图结果不得凭空多出 `images` 键（JSON 形状保持逐字节不变）。
///
/// 反向对照：把 `ContentBlock::Image` 分支改回只 push 文本、不填 `images`，第一条断言即红。
#[test]
fn result_to_json_passes_images_through() {
    let r: CallToolResult = serde_json::from_value(serde_json::json!({
        "content": [
            { "type": "text", "text": "截图完成" },
            { "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" }
        ]
    }))
    .expect("构造 CallToolResult");
    let v = result_to_json("srv", "screenshot", r);
    let imgs = v["images"].as_array().expect("图片必须进 images 字段");
    assert_eq!(imgs.len(), 1, "一张图应产生一个 ImagePart: {v}");
    assert_eq!(imgs[0]["mime"], serde_json::json!("image/png"));
    assert_eq!(imgs[0]["data"], serde_json::json!("iVBORw0KGgo="));
    let out = v["output"].as_str().unwrap_or_default();
    assert!(
        !out.contains("iVBORw0KGgo="),
        "base64 不得进 output（否则随 tool_result 再存一遍，单张可达数 MB）: {out}"
    );
    // 模型仍需知道这张图是哪个工具给的
    assert!(out.contains("截图完成"), "文本块应保留: {out}");
}

/// 无图结果不得多出 `images` 键：形状变化会让所有 MCP 调用的结果文本都变一遍。
#[test]
fn result_to_json_无图时不加images键() {
    let r: CallToolResult = serde_json::from_value(serde_json::json!({
        "content": [{ "type": "text", "text": "纯文本结果" }]
    }))
    .expect("构造 CallToolResult");
    let v = result_to_json("srv", "tool", r);
    assert!(v.get("images").is_none(), "无图路径不应出现 images 键: {v}");
}

/// 错误结果不携带图片：与 `read_file` 同口径（报错时不塞视觉输入，
/// 否则模型会把一张无关图当成「工具的输出」去解读）。
#[test]
fn result_to_json_错误结果不带图片() {
    let r: CallToolResult = serde_json::from_value(serde_json::json!({
        "content": [
            { "type": "text", "text": "截图失败：窗口不可见" },
            { "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" }
        ],
        "isError": true
    }))
    .expect("构造 CallToolResult");
    let v = result_to_json("srv", "screenshot", r);
    assert_eq!(v["ok"], serde_json::json!(false));
    assert!(v.get("images").is_none(), "isError 时不得透传图片: {v}");
}

#[test]
fn result_to_json_marks_error_and_prefers_structured() {
    let r: CallToolResult = serde_json::from_value(serde_json::json!({
        "content": [{ "type": "text", "text": "fallback" }],
        "structuredContent": { "a": 1 },
        "isError": true
    }))
    .expect("构造 CallToolResult");
    let v = result_to_json("srv", "tool", r);
    assert_eq!(v["ok"], serde_json::json!(false));
    // 有文本块时 output 用文本（结构化内容原样保留在 structured_content）
    assert_eq!(v["output"], serde_json::json!("fallback"));
    assert_eq!(v["structured_content"], serde_json::json!({ "a": 1 }));
    assert_eq!(v["mcp"]["is_error"], serde_json::json!(true));
}

#[test]
fn config_parses_pi_mcp_json_shape() {
    // 兼容 pi / Claude Desktop 的 mcp.json：camelCase 字段 + 可选扩展字段
    let text = r#"{
        "mcpServers": {
            "ahk": {
                "command": "node",
                "args": ["server.js"],
                "env": { "K": "V" },
                "lifecycle": "lazy",
                "requestTimeoutMs": 300000,
                "idleTimeout": 0
            },
            "github": {
                "url": "https://api.githubcopilot.com/mcp/",
                "headers": { "Authorization": "Bearer x" },
                "enabled": false
            }
        }
    }"#;
    let cfg: McpConfigFile = serde_json::from_str(text).expect("解析 pi mcp.json 兼容格式");
    let ahk = &cfg.mcp_servers["ahk"];
    assert_eq!(ahk.command.as_deref(), Some("node"));
    assert_eq!(ahk.args, vec!["server.js"]);
    assert_eq!(ahk.env.get("K").map(String::as_str), Some("V"));
    assert_eq!(ahk.lifecycle.as_deref(), Some("lazy"));
    assert_eq!(ahk.request_timeout_ms, Some(300_000));
    assert!(ahk.enabled);
    let gh = &cfg.mcp_servers["github"];
    assert!(!gh.enabled);
    assert_eq!(
        gh.url.as_deref(),
        Some("https://api.githubcopilot.com/mcp/")
    );
    assert_eq!(
        gh.headers.get("Authorization").map(String::as_str),
        Some("Bearer x")
    );
}

/// `requestTimeoutMs` 的**三分支**语义，尤其是 `0` = 不限时。
///
/// 为什么必须钉住：有真实耗时的 MCP 工具（浏览器抓取、IDA 批量分析、跑长测试），
/// 任何有限上限都会掐断正在正常干活的调用。此前没有「不限时」这档，唯一出路是
/// 配一个很大的数——那只是把问题推后，不表达意图。
///
/// 反向对照（两个方向都要做）：
/// - 把 `timeout_disabled` 改成恒 `false` → 「0 = 不限时」两条断言红；
/// - 把 `connect_timeout` / `call_timeout` 改回 `unwrap_or(默认)` → 同样红
///   （那样 `Some(0)` 会被当成 `Some(0ms)`，即 1 毫秒必失败——正是旧行为）。
/// - 把未配置分支改成 `None`（不限时）→ 「未配置回落默认值」两条断言红。
#[test]
fn 超时配置三分支_零表示不限时() {
    use std::time::Duration;

    // 从**真实配置路径**构造（`McpServerConfig` 没有 `Default`，且这样才顺便验证了
    // `requestTimeoutMs` 的 JSON 解析仍照旧走 camelCase）。
    let with = |ms: &str| -> McpServerConfig {
        let text = format!(r#"{{"mcpServers":{{"a":{{"command":"node"{ms}}}}}}}"#);
        let cfg: McpConfigFile = serde_json::from_str(&text).expect("配置应能解析");
        cfg.mcp_servers["a"].clone()
    };

    // ① 未配置 → 回落各自默认值（连接 30s / 调用 60s）
    let d = with("");
    assert_eq!(d.request_timeout_ms, None);
    assert_eq!(d.connect_timeout(), Some(DEFAULT_CONNECT_TIMEOUT));
    assert_eq!(d.call_timeout(), Some(DEFAULT_CALL_TIMEOUT));
    assert_eq!(DEFAULT_CONNECT_TIMEOUT, Duration::from_secs(30));
    assert_eq!(DEFAULT_CALL_TIMEOUT, Duration::from_secs(60));

    // ② 正数 → 原样用它（连接与调用同一个值，与文档一致）
    let d = with(r#","requestTimeoutMs":300000"#);
    assert_eq!(d.request_timeout_ms, Some(300_000));
    assert_eq!(d.connect_timeout(), Some(Duration::from_millis(300_000)));
    assert_eq!(d.call_timeout(), Some(Duration::from_millis(300_000)));
    assert_eq!(d.connect_timeout(), d.call_timeout());

    // ③ **0 = 不限时**（`None`），而不是 0 毫秒
    let d = with(r#","requestTimeoutMs":0"#);
    assert_eq!(d.request_timeout_ms, Some(0));
    assert_eq!(d.connect_timeout(), None, "0 必须表示不限时，不是 0 毫秒");
    assert_eq!(d.call_timeout(), None, "0 必须表示不限时，不是 0 毫秒");
    // 与「未配置」必须区分开：两者不得被解成同一个东西
    assert_ne!(
        with(r#","requestTimeoutMs":0"#).call_timeout(),
        with("").call_timeout(),
        "0（不限时）与未配置（回落默认）是两件事"
    );
}

/// 不限时不能真的套一层超时：`run_with_timeout(None, fut)` 必须把 future 等完。
///
/// 反向对照：把 `None` 分支改成 `timeout(Duration::ZERO, fut)`（或任何小值），
/// 本用例会因超时而红。
#[tokio::test]
async fn 不限时时不会提前返回() {
    use std::time::Duration;
    // 远长于下面任何可能的有限超时，但短到不影响测试时长
    let elapsed = std::time::Instant::now();
    let out = run_with_timeout(None, async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        "完成"
    })
    .await;
    assert_eq!(out, Ok("完成"), "不限时必须如实拿到结果");
    assert!(
        elapsed.elapsed() >= Duration::from_millis(150),
        "不限时必须真的等完：{:?}",
        elapsed.elapsed()
    );

    // 有预算时照旧会超时（豁免只作用于 `None`）
    let r = run_with_timeout(Some(Duration::from_millis(20)), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        "不该到"
    })
    .await;
    assert_eq!(r, Err(Duration::from_millis(20)), "有限预算必须真的生效");
}

/// BOM / UTF-16 编码的 `mcp.json` 必须能正常加载（回归护栏）。
///
/// 旧实现用 `std::fs::read_to_string`：UTF-16LE（Windows 记事本「Unicode」）直接 Err、
/// UTF-8+BOM 则把 BOM 留给 serde_json 导致解析失败——两条路径都会让**整个 MCP 配置
/// 被静默丢弃**（所有 server 凭空消失，只留一行 error 日志，用户无从察觉）。
#[test]
fn bom与utf16编码的mcp配置可加载() {
    let body = r#"{ "mcpServers": { "srv": { "command": "node", "args": ["a.js"] } } }"#;

    // ① UTF-8 BOM
    let dir = std::env::temp_dir().join(format!("coder-mcp-bom8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bom8 = vec![0xEF, 0xBB, 0xBF];
    bom8.extend_from_slice(body.as_bytes());
    std::fs::write(dir.join("mcp.json"), &bom8).unwrap();
    let (mgr, _root) = manager(&dir, &dir);
    let n = mgr.servers.blocking_read().len();
    assert_eq!(
        n, 1,
        "UTF-8 BOM 的 mcp.json 应被加载（旧实现解析失败→0 个 server）"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // ② UTF-16LE（含 BOM）——read_to_string 会直接 Err
    let dir16 = std::env::temp_dir().join(format!("coder-mcp-bom16-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir16);
    std::fs::create_dir_all(&dir16).unwrap();
    let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
    for u in body.encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(dir16.join("mcp.json"), &utf16).unwrap();
    let (mgr16, _root16) = manager(&dir16, &dir16);
    assert_eq!(
        mgr16.servers.blocking_read().len(),
        1,
        "UTF-16LE 的 mcp.json 应被加载"
    );
    let _ = std::fs::remove_dir_all(&dir16);
}

#[tokio::test]
async fn reconnect_status_unknown_server_returns_error() {
    // 未知 server：不触网，直接返回 ok:false + error，供 mcp_reconnect 工具如实回报
    let dir = std::env::temp_dir().join(format!("coder-mcp-reconn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("mcp.json"), r#"{ "mcpServers": {} }"#).unwrap();
    let (mgr, root) = manager(&dir, &dir);
    let r = mgr.reconnect_status(&root, "不存在").await;
    assert_eq!(r.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(r.get("name").and_then(|v| v.as_str()), Some("不存在"));
    assert!(r.get("error").and_then(|v| v.as_str()).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未配置的 server 名 → `None`（回落内置分发）；已配置但未连接 → 结构化错误。
///
/// 守护「未知工具名不得吞掉内置回落」：旧实现对任何含 `__` 的名字都返回
/// `Some({error:"MCP server X 未连接"})`，使 agent 循环不再尝试内置工具，
/// 模型收到误导性错误（真实原因多半是名字幻觉/不存在）。
#[tokio::test]
async fn 未配置server返回None_已配置未连接返回错误() {
    let dir = std::env::temp_dir().join(format!("coder-mcp-fallback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // only 一个「已配置但永不连接成功」的 server
    std::fs::write(
        dir.join("mcp.json"),
        r#"{ "mcpServers": { "known": { "command": "definitely-not-real-binary-xyz" } } }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&dir, &dir);
    mgr.ensure_eager_connected(&root).await; // known → failed（未连接）

    // ① 未配置的 server 前缀 → None（让调用方回落内置工具）
    assert!(
        mgr.call_by_full_name(&root, "mcp__ghost__do_thing", &serde_json::json!({}))
            .await
            .is_none(),
        "未配置 server 的全名必须返回 None，否则会吞掉内置回落"
    );
    // 无 mcp__ 前缀之名（插件 ex__ / 内置幻觉形态）一律不归 MCP 管 → None
    assert!(mgr
        .call_by_full_name(&root, "fs__read_file", &serde_json::json!({}))
        .await
        .is_none());
    assert!(mgr
        .call_by_full_name(&root, "ex__known__some_tool", &serde_json::json!({}))
        .await
        .is_none());

    // ② 已配置但未连接的 server → Some(结构化错误)，如实告知可重连
    let r = mgr
        .call_by_full_name(&root, "mcp__known__some_tool", &serde_json::json!({}))
        .await;
    let r = r.expect("已配置但未连接应返回结构化错误（而非 None）");
    assert_eq!(r["ok"], serde_json::json!(false));
    assert!(
        r["error"].as_str().unwrap().contains("未连接"),
        "错误应说明未连接: {r}"
    );
    assert_eq!(r["mcp"]["server"], serde_json::json!("known"));
    assert_eq!(r["mcp"]["tool"], serde_json::json!("some_tool"));

    // ③ 无分隔符的名字 → None（不是 MCP 全名）
    assert!(mgr
        .call_by_full_name(&root, "plainname", &serde_json::json!({}))
        .await
        .is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 状态机收敛：连接失败/异常后**不得**停留在 `connecting`。
///
/// 覆盖三条路径：
/// - 不存在的 command → `build_transport` 立即 Err → 该 server 置 `failed`；
/// - **lazy 不参与任务开始的自动连接**（2026-10-11 起 lazy = 按需）；
/// - `connect_many` 返回后，任何**目标** server 都必须是终态（connected / failed），
///   绝不能残留 `connecting`（旧实现在任务 panic/丢失时会永久卡住）。
///
/// 反向对照：把 `ensure_eager_connected` 的 `!s.is_lazy()` 过滤去掉，ghost2 会被连接
/// 并落到 failed（断言「lazy 应保持 idle」即红）。
#[tokio::test]
async fn connect_many_不残留_connecting() {
    let dir = std::env::temp_dir().join(format!("coder-mcp-converge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 三个 server：两个必然失败的 stdio（可执行文件不存在）+ 一个 URL 为空的 http；
    // 其中 ghost2 标 lazy —— 任务开始**不得**连它（按需加载的核心判据）。
    std::fs::write(
        dir.join("mcp.json"),
        r#"{
            "mcpServers": {
                "ghost1": { "command": "definitely-not-a-real-binary-xyz" },
                "ghost2": { "command": "also-not-real-binary-abc", "lifecycle": "lazy" },
                "badhttp": { "url": "   " }
            }
        }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&dir, &dir);
    // 任务开始：只重试 eager（ghost1 / badhttp），lazy 的 ghost2 保持 idle
    mgr.ensure_eager_connected(&root).await;

    let status = mgr.status(&root).await;
    assert_eq!(status.len(), 3);
    for s in &status {
        let name = s["name"].as_str().unwrap();
        let st = s["status"].as_str().unwrap();
        assert_ne!(
            st, "connecting",
            "server `{name}` 不应残留 connecting（状态机必须收敛）"
        );
        if name == "ghost2" {
            assert_eq!(
                st, "idle",
                "lazy server 不得被任务开始的自动连接拉起（按需加载）"
            );
            continue;
        }
        assert_eq!(st, "failed", "server `{name}` 应落到 failed，实际 {st}");
        assert!(
            s["error"].as_str().is_some_and(|e| !e.is_empty()),
            "failed 应带原因"
        );
    }
    // 失败后仍可再次尝试（ensure_eager_connected 会重试），且依旧收敛到终态
    mgr.ensure_eager_connected(&root).await;
    for s in mgr.status(&root).await {
        assert_ne!(s["status"].as_str().unwrap(), "connecting");
    }
    // 反向对照的另一半：**显式请求**能连上 lazy server（连不上是因为二进制不存在，
    // 但状态必须从 idle 变成 failed —— 证明它真的被尝试过）。
    mgr.reconnect(&root, "ghost2").await;
    let st = mgr
        .status(&root)
        .await
        .into_iter()
        .find(|s| s["name"] == "ghost2")
        .unwrap()["status"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        st, "failed",
        "显式重连必须真的尝试连接 lazy server（idle → failed 说明没被跳过）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 兜底收敛：把人为置于 `Connecting` 的 server（模拟连接任务 panic/丢失后的残留）
/// 强制收敛到 `failed`。这是「永不残留 connecting」不变量的直接守护。
#[tokio::test]
async fn 残留_connecting_被兜底收敛为_failed() {
    let dir = std::env::temp_dir().join(format!("coder-mcp-stuck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("mcp.json"),
        r#"{ "mcpServers": { "stuck": { "command": "node" }, "other": { "command": "node" } } }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&dir, &dir);
    // 人为制造「卡在 Connecting」的残留（等价于连接任务 panic 后无人收敛的状态）
    {
        let mut guard = mgr.servers.write().await;
        for s in guard.iter_mut() {
            if s.name == "stuck" {
                s.status = McpStatus::Connecting;
            }
        }
    }
    let want: Vec<(EntryKey, u64)> = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .filter(|s| s.name == "stuck")
            .map(|s| (EntryKey::of(s), s.generation))
            .collect()
    };
    assert_eq!(want.len(), 1, "前提：目标条目存在且代次可读");
    mgr.fail_stuck_connecting(&want).await;
    let status = mgr.status(&root).await;
    let stuck = status.iter().find(|s| s["name"] == "stuck").unwrap();
    assert_eq!(
        stuck["status"],
        serde_json::json!("failed"),
        "残留 connecting 必须被收敛"
    );
    assert!(stuck["error"].as_str().is_some_and(|e| !e.is_empty()));
    // 未在 names 中的 server 不受影响（保持 idle，不被误改）
    let other = status.iter().find(|s| s["name"] == "other").unwrap();
    assert_eq!(
        other["status"],
        serde_json::json!("idle"),
        "非目标 server 不应被改动"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 收尾兜底**必须校验代次**：另一轮已经在飞的连接不能被前一轮的收尾判成失败。
///
/// 现象：对一个 server 连点两次「重连」——第二次 `connect_many` 递增代次并重新置
/// `Connecting`；第一次的结果先回、因代次不匹配被丢弃；紧接着它的收尾兜底看到条目
/// 仍是 `Connecting`（那是**第二次**在飞）就标 `Failed`；等第二次真的连上时
/// `accepts_connect_result` 又因「状态已不是 Connecting」拒收——连接被 drop（stdio
/// 子进程随之被杀）。净效果：两次握手都成功，界面与健康读数却是 failed，工具要到
/// 下一个任务开始才下发（2026-12 审查 P2）。
///
/// 反向对照：把 `fail_stuck_connecting` 的条件改回「只看 `Connecting`」→ 本条红。
#[tokio::test]
async fn 收尾兜底不得动另一轮在飞的连接() {
    let dir = std::env::temp_dir().join(format!("coder-mcp-stuck-gen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("mcp.json"),
        r#"{ "mcpServers": { "racy": { "command": "node" } } }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&dir, &dir);
    let current = {
        let mut guard = mgr.servers.write().await;
        let s = guard.iter_mut().find(|s| s.name == "racy").unwrap();
        s.status = McpStatus::Connecting;
        (EntryKey::of(s), s.generation)
    };
    // 传一个**旧代次**的清单：那代表「上一轮」的收尾
    let stale = (current.0.clone(), current.1 + 1);
    mgr.fail_stuck_connecting(&[stale]).await;

    let status = mgr.status(&root).await;
    let s = status.iter().find(|s| s["name"] == "racy").unwrap();
    assert_eq!(
        s["status"],
        serde_json::json!("connecting"),
        "代次已变 = 那是另一轮在飞，前一轮的收尾不得把它判成失败"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **端到端（真实子进程 + 真实慢工具）**：`requestTimeoutMs: 0` 时，超过历史默认值的调用
/// 必须等完并拿到结果；而配一个较小正数时仍会被如实拄断。
///
/// 为什么必须真起子进程：`run_with_timeout` 的单元用例只能证明「`None` 不会提前返回」，
/// 而本特性的失效形态是**配置解析 → `call_timeout()` → `run_with_timeout` 这条链某一环
/// 把 `0` 吃掉了**（比如回落成默认值、或又被当成 0 毫秒）。只有从 `mcp.json` 读到
/// `call_by_full_name` 拿到结果，才能钉住整条链。
///
/// 依赖 `node`（与其它 MCP 用例同前提）；缺失时直接跳过，不让“环境缺 node”变成一条假红。
#[tokio::test]
async fn 不限时配置下慢工具能跑完() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("跳过：本机没有 node");
        return;
    }
    let dir = tmp_mcp_dir("slow-tool");
    // 一个真的会睡眠的 MCP server（stdio）
    let script = dir.join("slow-mcp.mjs");
    std::fs::write(
        &script,
        r#"
        let buf = "";
        const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
        process.stdin.on("data", (c) => {
          buf += c.toString("utf8");
          let i;
          while ((i = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
            if (!line) continue;
            const m = JSON.parse(line);
            if (m.method === "initialize") {
              send({ jsonrpc: "2.0", id: m.id, result: {
                protocolVersion: m.params.protocolVersion || "2024-11-05",
                capabilities: { tools: {} },
                serverInfo: { name: "slow", version: "0" } } });
            } else if (m.method === "tools/list") {
              send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "sleep_for",
                description: "sleep",
                inputSchema: { type: "object", properties: { ms: { type: "number" } }, required: ["ms"] } }] } });
            } else if (m.method === "tools/call") {
              const ms = Number(m.params.arguments.ms || 0);
              setTimeout(() => send({ jsonrpc: "2.0", id: m.id, result: {
                content: [{ type: "text", text: "slept " + ms + "ms marker=SLOW_OK" }] } }), ms);
            } else if (m.id !== undefined) {
              send({ jsonrpc: "2.0", id: m.id, result: {} });
            }
          }
        });
        "#,
    )
    .unwrap();
    // `extra` 是 **不带尾逗号** 的附加字段串：这里刻意用 `{extra}` 直接接在最后一个字段后，
    // 多一个逗号就是非法 JSON，而非法 JSON 会被静默丢弃（所有 server 凭空消失）——
    // 本用例第一版就因尾逗号写成无效配置而拿到 `None`。
    let cfg = |extra: &str| {
        let script_json = format!("{:?}", script.to_string_lossy());
        format!(
            r#"{{ "mcpServers": {{ "slow": {{ "command": "node", "args": [{script_json}]{extra} }} }} }}"#
        )
    };

    // —— ① `requestTimeoutMs: 0`（不限时）：睡 1.2s（远低于默认值，但足以证明没被 0 毫秒卡掉），
    //    必须拿到真实结果。这里刻意让睡眠时长 >> 一个 0 毫秒超时，从而覆盖「0 被当成 0 毫秒」那个旧缺陷。
    write_json(&dir.join("mcp.json"), &cfg(r#", "requestTimeoutMs": 0"#));
    let (mgr, root) = manager(&dir, &dir);
    mgr.ensure_eager_connected(&root).await;
    let r = mgr
        .call_by_full_name(
            &root,
            "mcp__slow__sleep_for",
            &serde_json::json!({"ms": 1200}),
        )
        .await
        .expect("已配置的 server 必须返回结果");
    assert_eq!(
        r["ok"],
        serde_json::json!(true),
        "不限时下慢工具应成功: {r}"
    );
    assert!(
        r["output"].as_str().unwrap_or("").contains("SLOW_OK"),
        "必须真的拿到工具输出: {r}"
    );
    assert!(
        r["duration_ms"].as_u64().unwrap_or(0) >= 1200,
        "耗时应覆盖真实睡眠时长（证明真的等完了）: {r}"
    );

    // —— ② 配一个较小正数（200ms）：同样的 1.2s 调用必须被如实拄断。
    //    这一半是反向对照：证明①不是「碰巧没超时」，而是 `0` 真的开关了超时。
    mgr.reload(&root).await;
    write_json(&dir.join("mcp.json"), &cfg(r#", "requestTimeoutMs": 200"#));
    mgr.reload(&root).await;
    mgr.ensure_eager_connected(&root).await;
    let r = mgr
        .call_by_full_name(
            &root,
            "mcp__slow__sleep_for",
            &serde_json::json!({"ms": 1200}),
        )
        .await
        .expect("已配置的 server 必须返回结果");
    assert_eq!(
        r["ok"],
        serde_json::json!(false),
        "200ms 预算下 1.2s 调用应被拄断"
    );
    assert!(
        r["error"].as_str().unwrap_or("").contains("超时"),
        "错误应说明是超时: {r}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 构造一个 manager，并返回它登记的那个项目根（按会话 cwd 解析的方法都要传它）。
///
/// 测试里所有 `mgr.xxx(&root, ...)` 的 `root` 就是「这个会话的工作目录」——
/// 它让「项目级配置按会话 cwd 解析」在用例里是可见的事实，而不是隐式全局。
fn manager(data: &Path, root: &Path) -> (McpManager, String) {
    (
        McpManager::load_with_project(data, root),
        root.to_string_lossy().to_string(),
    )
}

/// 构造一个条目地址（测试用）：`root = None` 代表全局条目。
fn addr(root: Option<&str>, name: &str) -> EntryKey {
    EntryKey {
        root: root.map(str::to_string),
        name: name.to_string(),
    }
}

/// 建一个独立的临时目录（同时充当数据目录与项目根）。
fn tmp_mcp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("coder-mcp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_json(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// 失败分类的**唯一判据**：重试还有没有意义。
///
/// 反向对照（改坏即红）：把 `classify_failure` 的 `ENOENT` 分支删掉，
/// `可执行文件不存在判为永久` 会从 Permanent 变成 Transient 而失败；
/// 把 `配置缺少 command 或 url` 那句删掉，`配置缺字段判为永久` 跟着红。
#[test]
fn 可执行文件不存在判为永久() {
    // node 在 Windows 上对不存在的 exe 报 ENOENT + 退出码 -4058（本机实测）；
    // 这条串是实测抓到的原形，不是编的。
    assert_eq!(
        classify_failure("ERROR: ENOENT spawn C:/definitely/not/exist/node.exe ENOENT"),
        McpFailureKind::Permanent
    );
    assert_eq!(
        classify_failure("启动子进程 xxx 失败: program not found"),
        McpFailureKind::Permanent
    );
    assert_eq!(
        classify_failure("spawn error: entity not found"),
        McpFailureKind::Permanent
    );
}

/// **中文 locale 下的同一个事实没有 `ENOENT` 字样**：完整路径不存在时，Rust 的报错是
/// `系统找不到指定的路径。 (os error 3)`（开头的串是 `transport.rs` 拼的 spawn 失败）。
/// 只认英文字面量会把它归成 `transient`，于是一个已经确认的配置错误被报成「再等等」。
///
/// 下面的串是**实测抓到的原形**（隔离实例 + `command` 指向不存在的路径，`/api/health`
/// 的 `failed_detail[0].error`）。
///
/// 反向对照：把 `启动子进程` + `(os error 2/3)` 那个分支删掉，本用例变红（实测）。
#[test]
fn 中文报错的路径不存在也判为永久() {
    assert_eq!(
        classify_failure(
            "启动子进程 D:/definitely/not/exist/nothing.exe 失败: 系统找不到指定的路径。 (os error 3)"
        ),
        McpFailureKind::Permanent,
        "完整路径不存在 = 配置错，重试一万次结果一样"
    );
    // 同目录下缺文件：Windows 是 `(os error 2)`
    assert_eq!(
        classify_failure("启动子进程 node 失败: 系统找不到指定的文件。 (os error 2)"),
        McpFailureKind::Permanent
    );

    // **不得扩成全局匹配 `os error N`**：同样的错误码出现在握手 / 工具列表阶段
    // （子进程起来了但通信坏了）不是配置错，判成永久会让人去乱改配置。
    assert_eq!(
        classify_failure("握手失败（Auto）: connection closed (os error 3)"),
        McpFailureKind::Transient,
        "没有 spawn 前缀就不能当成路径不存在"
    );
}

#[test]
fn 配置缺字段判为永久() {
    assert_eq!(
        classify_failure("配置缺少 command 或 url"),
        McpFailureKind::Permanent
    );
    assert_eq!(classify_failure("command 为空"), McpFailureKind::Permanent);
}

/// 瞬态：这些下一次重连**有**意义，绝不能标成永久——
/// 把一次真实超时标成永久会让用户以为配置坏了去乱改配置。
#[test]
fn 握手超时与子进程崩判为瞬态() {
    assert_eq!(
        classify_failure("握手失败（Auto: 握手失败: connection closed: discover response）"),
        McpFailureKind::Transient
    );
    assert_eq!(
        classify_failure("连接超时（>30s）"),
        McpFailureKind::Transient
    );
    assert_eq!(
        classify_failure("list_all_tools 失败: transport closed"),
        McpFailureKind::Transient
    );
}

/// 端到端：配置指向不存在的可执行文件 → 连接失败被标成**永久**，
/// 且健康读数把两种失败分开报（`failed_permanent` / `failed_transient`）。
///
/// 这条守的是「只给一个汇总数」时无法回答的问题：到底是该改配置，还是再等等。
/// （MCP 失败不再影响 `/api/health.status`：外部能力缺失不等于进程不可用。）
#[tokio::test]
async fn 不存在的可执行文件被标为永久失败() {
    let data = tmp_mcp_dir("perm-data");
    let proj = tmp_mcp_dir("perm-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "ghost": { "command": "definitely-not-real-binary-xyz" } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    mgr.ensure_eager_connected(&root).await;
    let details = mgr.failed_details().await;
    assert_eq!(details.len(), 1, "ghost 应当以失败告终");
    assert_eq!(details[0].0, "ghost");
    assert_eq!(
        details[0].2,
        McpFailureKind::Permanent,
        "不存在的可执行文件是永久失败，重连一万次结果一样"
    );
    assert_eq!(mgr.failure_kinds().await, (1, 0), "永久 1、瞬态 0");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// **隔离护栏**：一个 server 失效 / 连接报错，**不得**牵连其它 server。
///
/// 三件事一起守（任一条断了，用户看到的就是「一个 MCP 坏了，别的 MCP 也用不了」）：
/// 1. 只连 `bad-perm` 时，另两个条目仍是 `idle`（没被拖成 `connecting` / `failed`）；
/// 2. 三个都尝试过之后，各自记**自己的**错误与种类（不会「后写的盖掉前一个」）；
/// 3. 失败的条目不影响「可按需加载清单」与「已配置名字」——模型仍能看见并连接别的 server。
///
/// 反向对照：把 `connect_many` 的写回从「按 `EntryKey`（根 + 名字）定位」改成「遍历所有条目整体置失败」，
/// 第一条（`bad-http` 仍为 idle）即红；把错误/种类写回改成共享一个全局串，
/// 第二条（三个条目各自的 `kind`）即红。
#[tokio::test]
async fn 单个server失效不牵连其他server() {
    let data = tmp_mcp_dir("isolate-data");
    let proj = tmp_mcp_dir("isolate-proj");
    // 三种失败各一份：可执行文件不存在（永久）、HTTP 端口没人听（瞬态）、另一个路径不存在。
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": {
            "bad-perm": { "command": "definitely-not-real-binary-xyz" },
            "bad-http": { "url": "http://127.0.0.1:1" },
            "also-missing": { "command": "also-not-a-real-binary-abc" }
        } }"#,
    );
    let (mgr, root) = manager(&data, &proj);

    // ① 只连一个：其余两个必须原样停在 idle。
    mgr.connect_many(&[EntryKey {
        root: None,
        name: "bad-perm".into(),
    }])
    .await;
    let status = mgr.status(&root).await;
    let st = |n: &str| {
        status
            .iter()
            .find(|s| s["name"] == n)
            .unwrap_or_else(|| panic!("缺条目 {n}: {status:?}"))["status"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(st("bad-perm"), "failed");
    assert_eq!(
        st("bad-http"),
        "idle",
        "只连了 bad-perm，bad-http 不得被拖进连接/失败"
    );
    assert_eq!(st("also-missing"), "idle", "同理，不得牵连第三个条目");

    // ② 三个都尝试过：各自的失败原因与种类归各自的条目。
    mgr.ensure_eager_connected(&root).await;
    let details = mgr.failed_details().await;
    let names: Vec<&str> = details.iter().map(|d| d.0.as_str()).collect();
    assert_eq!(
        names,
        vec!["also-missing", "bad-http", "bad-perm"],
        "每个失败条目都要单独点名（按名稳定排序）"
    );
    let kind_of = |n: &str| details.iter().find(|d| d.0 == n).map(|d| d.2).unwrap();
    assert_eq!(kind_of("bad-perm"), McpFailureKind::Permanent);
    assert_eq!(
        kind_of("bad-http"),
        McpFailureKind::Transient,
        "端口没人听是瞬态（下一轮重连可能就好）"
    );
    assert_eq!(kind_of("also-missing"), McpFailureKind::Permanent);
    for d in &details {
        assert!(
            !d.1.is_empty(),
            "失败原因必须归属到具体条目，不能混成一句话: {d:?}"
        );
    }
    assert_eq!(mgr.failure_kinds().await, (2, 1), "永久 2、瞬态 1");
    assert_eq!(
        mgr.health_stats().await,
        (3, 0, 0, 3),
        "三个都失败：total 3 / connected 0 / idle 0 / failed 3"
    );

    // ③ 失败条目不得让别的 server 从「可按需加载」里消失。
    let loadable: Vec<String> = mgr
        .loadable_servers(&root)
        .await
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    assert_eq!(
        loadable,
        vec!["also-missing", "bad-http", "bad-perm"],
        "连不上不等于从清单里隐藏，否则模型连试都没法试"
    );
    assert_eq!(
        mgr.configured_names(&root).await,
        vec!["also-missing", "bad-http", "bad-perm"]
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 项目级 `mcp.json` 同名覆盖全局条目，未声明的仍取全局条目。
/// 这是「全局与项目两处配置」的核心语义。
#[test]
fn 项目级配置覆盖全局同名条目() {
    let data = tmp_mcp_dir("merge-data");
    let proj = tmp_mcp_dir("merge-proj");
    std::fs::write(
        data.join("mcp.json"),
        r#"{ "mcpServers": {
            "shared": { "command": "global-cmd" },
            "onlyGlobal": { "command": "g" }
        } }"#,
    )
    .unwrap();
    write_json(
        &proj.join(".coder").join("mcp.json"),
        r#"{ "mcpServers": {
            "shared": { "command": "project-cmd" },
            "onlyProject": { "command": "p" }
        } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let guard = mgr.servers.blocking_read();
    // **存储层两层并存**：`shared` 在全局层与项目层各一条（4 条），不合并。
    // 为何必须如此：合并后只剩下一条，改配置时不知道该写回哪个文件，
    // 删掉项目文件时也回不到全局那份（只能整条消失）。
    assert_eq!(
        guard.len(),
        4,
        "全局层与项目层必须并存（否则改配置时无法确定写回哪个文件）"
    );
    assert_eq!(
        guard.iter().filter(|s| s.name == "shared").count(),
        2,
        "同名条目应当两层各一条"
    );
    // 条目本身不能 Debug（里面抱着活的连接句柄），断言消息里只打名字。
    let names = |v: &[&McpServer]| -> Vec<String> { v.iter().map(|s| s.name.clone()).collect() };
    // **视图层项目胜出**：只看该 cwd 视角时是 3 条，且 `shared` 取项目那份。
    let view = McpManager::visible(&guard, &root);
    assert_eq!(view.len(), 3, "视图应去重为 3 条: {:?}", names(&view));
    let shared = view.iter().find(|s| s.name == "shared").unwrap();
    assert_eq!(shared.config.command.as_deref(), Some("project-cmd"));
    assert_eq!(shared.source, ConfigSource::Project);
    let g = view.iter().find(|s| s.name == "onlyGlobal").unwrap();
    assert_eq!(g.source, ConfigSource::Global);
    assert_eq!(g.config.command.as_deref(), Some("g"));
    let p = view.iter().find(|s| s.name == "onlyProject").unwrap();
    assert_eq!(p.source, ConfigSource::Project);
    // 没有工作区（空 cwd）时只能看到全局层：`onlyProject` 不得出现。
    let global_only = McpManager::visible(&guard, "");
    assert!(
        global_only.iter().all(|s| s.source == ConfigSource::Global),
        "没有工作区时不得看到任何项目条目: {:?}",
        names(&global_only)
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 指纹未变 → `reload_if_changed` 返回 `None`（不重载）；
/// 文件新增/删除/改动 → 返回 `Some`，且对账结果正确。
///
/// 这是「外部改/恢复 mcp.json 无需重启」的回归护栏。
#[tokio::test]
async fn reload_if_changed_监测两文件增删改() {
    let data = tmp_mcp_dir("watch-data");
    let proj = tmp_mcp_dir("watch-proj");
    // 开始时两文件都不存在：指纹为 None
    let (mgr, root) = manager(&data, &proj);
    assert!(mgr.status(&root).await.is_empty(), "初始无配置应无条目");
    // 未变化 → None（不读盘、不重载）
    assert!(
        mgr.reload_if_changed(std::slice::from_ref(&root))
            .await
            .is_none(),
        "文件未变不得触发重载"
    );

    // ① 新增全局配置文件（模拟“丢失后恢复”）→ 被监测到并加载
    std::fs::write(
        data.join("mcp.json"),
        r#"{ "mcpServers": { "alpha": { "command": "node", "lifecycle": "lazy" } } }"#,
    )
    .unwrap();
    let out = mgr
        .reload_if_changed(std::slice::from_ref(&root))
        .await
        .expect("文件新增应触发重载");
    assert_eq!(out.added, vec!["alpha".to_string()]);
    assert!(out.has_changes());
    let names: Vec<String> = mgr
        .status(&root)
        .await
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["alpha".to_string()]);
    // 指纹已刷新 → 再调为 None
    assert!(mgr
        .reload_if_changed(std::slice::from_ref(&root))
        .await
        .is_none());

    // ② 项目级新增同名 + 新条目 → changed=alpha, added=beta
    write_json(
        &proj.join(".coder").join("mcp.json"),
        r#"{ "mcpServers": {
            "alpha": { "command": "project-node", "lifecycle": "lazy" },
            "beta": { "command": "x", "lifecycle": "lazy" }
        } }"#,
    );
    let out = mgr
        .reload_if_changed(std::slice::from_ref(&root))
        .await
        .expect("项目文件新增应触发重载");
    assert!(out.added.contains(&"beta".to_string()));
    // 项目层的 `alpha` 是一条**新条目**（与全局那份并存），不是「把全局条目改成 project」——
    // 两层在存储上共存，同名覆盖发生在视图层。
    assert!(
        out.added.contains(&"alpha".to_string()),
        "项目层的 alpha 应作为新条目被加入: {out:?}"
    );
    assert!(
        out.changed.is_empty(),
        "全局那份 alpha 没有任何变化，不应报 changed: {out:?}"
    );
    let alpha = mgr
        .status(&root)
        .await
        .into_iter()
        .find(|s| s["name"] == "alpha")
        .unwrap();
    assert_eq!(alpha["source"], "project");

    // ③ 删除全局文件 → alpha/beta 仍由项目提供，不消失；
    //    但全局文件指纹变化（存在→不存在）应被监测到
    std::fs::remove_file(data.join("mcp.json")).unwrap();
    mgr.reload_if_changed(std::slice::from_ref(&root))
        .await
        .expect("全局文件删除应触发重载");
    // `removed` 只带名字（`ReloadOutcome` 与插件共用，不区分层）：全局那份 alpha 确实被移除，
    // 但**视图里**的 alpha 仍由项目层提供——因此判据只能看可见条目数，不能看名字。
    assert_eq!(mgr.status(&root).await.len(), 2);

    // ④ 删除项目文件 → 两条目均被移除（对账 removed）
    std::fs::remove_file(proj.join(".coder").join("mcp.json")).unwrap();
    let out = mgr
        .reload_if_changed(std::slice::from_ref(&root))
        .await
        .expect("项目文件删除应触发重载");
    assert_eq!(out.removed.len(), 2);
    assert!(mgr.status(&root).await.is_empty(), "两文件均无 → 条目清空");

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 配置未变的条目必须**保留现有连接状态**（不被重连波及）。
///
/// 用人为置入的 `Failed` 状态代表「已有状态」：若对账误判为 changed 就会重置为
/// Idle/Failed 并触发重连——本测试用「不重连」间接守护「未变不重连」。
#[tokio::test]
async fn 配置未变不重连() {
    let data = tmp_mcp_dir("stable-data");
    let proj = tmp_mcp_dir("stable-proj");
    std::fs::write(
        data.join("mcp.json"),
        r#"{ "mcpServers": { "s1": { "command": "definitely-not-real-binary-xyz" } } }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&data, &proj);
    // 无条件重载：首次进入稳定态（s1 连接失败 → failed）
    mgr.reload(&root).await;
    mgr.ensure_eager_connected(&root).await;
    let before = mgr.status(&root).await;
    assert_eq!(before[0]["status"], "failed");
    // 无条件重载但文件未变：不得把 s1 重置为 Idle，也不得触发重连
    let out = mgr.reload(&root).await;
    assert!(!out.has_changes(), "文件未变时不应报告变更: {out:?}");
    let after = mgr.status(&root).await;
    assert_eq!(after[0]["status"], "failed", "未变条目应保留原状态");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 健康指标：总数/已连接/未连接/失败四类计数正确。
#[tokio::test]
async fn health_stats_计数正确() {
    let data = tmp_mcp_dir("health-data");
    let proj = tmp_mcp_dir("health-proj");
    std::fs::write(
        data.join("mcp.json"),
        r#"{ "mcpServers": {
            "bad1": { "command": "definitely-not-real-binary-xyz" },
            "bad2": { "command": "also-not-real-abc" }
        } }"#,
    )
    .unwrap();
    let (mgr, root) = manager(&data, &proj);
    assert_eq!(mgr.health_stats().await, (2, 0, 2, 0), "未连接前均为 idle");
    mgr.ensure_eager_connected(&root).await;
    let (total, connected, idle, failed) = mgr.health_stats().await;
    assert_eq!((total, connected, idle), (2, 0, 0));
    assert_eq!(failed, 2, "两个必失败的 server 应计为 failed");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// **回归**：对账期间的配置变更不得被指纹盖掉（永久丢弃）。
///
/// 旧实现把指纹读在 `reconcile` **之后**。而 `reconcile` 会 await 连接（新增/变更条目的
/// eager 连接），于是这整段窗口里对文件的改动会被当成「已生效」记进指纹，
/// 永远不会被下一轮对账发现——配置删了/改了，内存里还留着旧条目。
///
/// **窗口何时真的打开**（插桩实测，三个错误版本都因此假绿）：
/// 窗口仅在条目被判定为 **新增或变更（CHANGED）** 时才存在——此时 `reconcile` 才会调
/// `connect_many` 去 await 网络。若文件内容与内存一致（UNCHANGED），对账在微秒内结束，
/// 窗口为零，两种写法行为一致。因此本用例必须**先让条目变更**（改 args 触发重连），
/// 再用「该连接真的停在 Connecting」作为窗口已开的证据——而不是 sleep 一个猜出来的时长。
///
/// 反向对照：把 `reload` 里的指纹读改回对账之后 → 本用例变红（已实测）。
#[tokio::test]
async fn 对账期间的配置变更不被指纹丢掉() {
    let data = tmp_mcp_dir("fp-window-data");
    let proj = tmp_mcp_dir("fp-window-proj");
    let path = data.join("mcp.json");
    // 版本 1：不存在的脚本 → 启动即退出（连接很快失败，窗口极短）
    write_json(&path, &mcp_json("node", &["missing-1.js"], 3000));
    let (mgr, root) = manager(&data, &proj);
    let mgr = std::sync::Arc::new(mgr);

    // 版本 2：内容**确实变了**（args 不同）→ reconcile 判定 CHANGED → 会 connect_many →
    // 而该命令指向一个会阻塞的 node 进程，使连接真的停在 Connecting。
    // 把版本 2 写好后**先不重载**，而是手动触发一次 reload，同时在窗口内改文件。
    write_json(
        &path,
        r#"{ "mcpServers": { "a": { "command": "node",
              "args": ["-e", "setTimeout(() => {}, 30000)"],
              "requestTimeoutMs": 3000, "enabled": true } } }"#,
    );

    // 后台跑 reload：它会看到「a 从 missing-1.js 变成阻塞命令」→ CHANGED → 连接 → await
    let m2 = mgr.clone();
    let root2 = root.clone();
    let reload_task = tokio::spawn(async move { m2.reload(&root2).await });

    // 轮询等待「窗口真的打开」：连接进入 Connecting（确定证据，不靠猜时长）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut opened = false;
    while std::time::Instant::now() < deadline {
        if mgr
            .servers
            .read()
            .await
            .iter()
            .any(|s| matches!(s.status, McpStatus::Connecting))
        {
            opened = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(
        opened,
        "前置条件失败：对账未进入 Connecting（窗口未开，用例会退化为假护栏）"
    );

    // ——窗口确实开着——把配置换成完全不同的 b（a 被删除）
    write_json(
        &path,
        r#"{ "mcpServers": { "b": { "command": "node",
              "args": ["b.js"], "requestTimeoutMs": 3000, "enabled": false } } }"#,
    );

    // 让 reload 完整跑完（**不 abort**：必须走到写指纹那一步才能区分两种实现）
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), reload_task).await;

    // 关键断言：窗口内写入的 b 必须能生效。
    //
    // 两种实现的区别恰好体现在**下一次 reload 的入参**上：
    // - 新写法（指纹取在窗口前）：指纹仍是 a 的，于是下一次对账读到的是 b → 生效；
    // - 旧写法（指纹取在窗口后）：指纹已是 b 的，于是新配置被当成「已生效」而跳过——
    //   内存永远停在 a（旧条目残留、新条目永不出现）。
    //
    // 因此先主动跑一轮 `reload_if_changed`（有变更则应用），再看内存。
    let first = mgr.reload_if_changed(std::slice::from_ref(&root)).await;
    if first.is_none() {
        // 旧写法：指纹已被窗口后的读取吃掉，新配置永远不会被对账 —— 直接失败。
        panic!(
            "窗口内写入的新配置未被 watch 发现（指纹取在了对账之后）——\
             内存停在中间态，新配置永不生效"
        );
    }
    let names: Vec<String> = mgr
        .status(&root)
        .await
        .iter()
        .filter_map(|s| s["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"b".to_string()) && !names.contains(&"a".to_string()),
        "经过一次 watch 对账后内存应为文件实况（b），实际 {names:?}"
    );

    // 稳态：内容未变时不得每轮重复重载
    assert!(
        mgr.reload_if_changed(std::slice::from_ref(&root))
            .await
            .is_none(),
        "内容未变时必须返回 None（否则每 5 秒白重载一次）"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 造一份单条目 mcp.json（条目名固定为 a），供上面的时序用例使用。
///
/// 注意：**换 server 名要另外写出 JSON**，不能复用本函数——它固定用 `"a"` 当键，
/// 重复调用只会得到「名为 a 的两份不同配置」。本用例第一版就因此踩了坑：
/// 它以为换出了 b，实际两次读到的都是 a，断言自然对不上。
fn mcp_json(command: &str, args: &[&str], timeout_ms: u64) -> String {
    let args_json: Vec<String> = args.iter().map(|a| format!("{a:?}")).collect();
    format!(
        r#"{{ "mcpServers": {{ "a": {{ "command": {command:?},
             "args": [{}], "requestTimeoutMs": {timeout_ms}, "enabled": true }} }} }}"#,
        args_json.join(", ")
    )
}

/// **回归**：在飞连接不得覆盖「断开/禁用」（旧的按名字写回会复活已停用的 server）。
///
/// 旧实现写回连接结果时只按名字定位、不校验代次。而连接是异步且慢的，期间按下的
/// 「断开」会被随后完成的一次连接拨回 `Connected`——界面上就是「点了停止，过一会它自己又连上了」
/// （且禁用态被静默恢复）。
///
/// 这里直接验证代次判据的三种失效情形（不依赖真实网络）：
#[tokio::test]
async fn 在飞连接不复活已断开或禁用的条目() {
    let data = tmp_mcp_dir("gen-check-data");
    let proj = tmp_mcp_dir("gen-check-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "s": { "command": "node", "args": ["x.js"], "enabled": true } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);

    // 取当前代次作为「本次连接尝试」的期望值
    let gen_now = {
        let g = mgr.servers.read().await;
        g.iter().find(|s| s.name == "s").unwrap().generation
    };
    let want = vec![(addr(None, "s"), gen_now)];

    // ① 断开后：状态已是 Idle，代次已递增 → 在飞结果必须被丢弃
    mgr.disconnect(&root, "s").await;
    {
        let g = mgr.servers.read().await;
        let s = g.iter().find(|s| s.name == "s").unwrap();
        assert!(
            !McpManager::accepts_connect_result(s, &want),
            "断开后不得接受在飞连接结果（否则会复活成 connected）"
        );
    }

    // ② 禁用后：同样必须丢弃
    let gen_after = {
        let g = mgr.servers.read().await;
        g.iter().find(|s| s.name == "s").unwrap().generation
    };
    let want2 = vec![(addr(None, "s"), gen_after)];
    mgr.set_enabled(&root, "s", false)
        .await
        .expect("禁用应成功");
    {
        let g = mgr.servers.read().await;
        let s = g.iter().find(|s| s.name == "s").unwrap();
        assert!(
            !McpManager::accepts_connect_result(s, &want2),
            "禁用后不得接受在飞连接结果（否则等于静默恢复已禁用项）"
        );
    }

    // ③ 对照：若状态确实是 Connecting 且代次相符，就应当接受（证明判据不是恒假）
    {
        let mut g = mgr.servers.write().await;
        let s = g.iter_mut().find(|s| s.name == "s").unwrap();
        s.status = McpStatus::Connecting;
        s.generation = 7;
    }
    {
        let g = mgr.servers.read().await;
        let s = g.iter().find(|s| s.name == "s").unwrap();
        assert!(
            McpManager::accepts_connect_result(s, &[(addr(None, "s"), 7)]),
            "状态与代次都相符时必须接受（否则判据恒假，等于永不写回）"
        );
        assert!(
            !McpManager::accepts_connect_result(s, &[(addr(None, "s"), 8)]),
            "代次不符时必须拒绝"
        );
    }

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// `set_enabled` 写回必须落到条目**来源文件**：全局条目写全局、项目条目写项目，
/// 不得把项目条目“拉平”到全局文件。
#[tokio::test]
async fn set_enabled_按来源写回() {
    let data = tmp_mcp_dir("persist-data");
    let proj = tmp_mcp_dir("persist-proj");
    write_json(
        &proj.join(".coder").join("mcp.json"),
        r#"{ "mcpServers": { "p": { "command": "node", "args": ["x.js"], "enabled": true, "whenUse": "需要逆向时" } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    // 禁用项目条目
    mgr.set_enabled(&root, "p", false)
        .await
        .expect("禁用应成功");
    // 项目文件被更新（enabled=false），全局文件**不应**被凭空创建
    let project_text = std::fs::read_to_string(proj.join(".coder").join("mcp.json")).unwrap();
    assert!(project_text.contains("\"enabled\": false"));
    // 写回不得丢掉展示字段（否则用户下次打开文件就发现提示没了）
    assert!(
        project_text.contains("\"whenUse\": \"需要逆向时\""),
        "写回必须原样保留 whenUse: {project_text}"
    );
    // 全局文件**不应**被凭空创建
    assert!(
        !data.join("mcp.json").exists(),
        "项目条目不得写回到全局文件"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 工具集合**代次**：连接状态一变就必须 +1，否则 agent 的每轮边界比较察觉不到
/// 「AI 刚加载的 server」，其工具要等到下一个 run 才出现（本轮模型看不到自己声明的工具）。
///
/// 反向对照：把 `bump_revision` 的调用删掉，本例即红。
#[tokio::test]
async fn 代次随连接状态变化() {
    let data = tmp_mcp_dir("rev-data");
    let proj = tmp_mcp_dir("rev-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "s": { "command": "definitely-not-real-binary-xyz" } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let r0 = mgr.revision();

    // 失败的连接尝试不改工具集合（本来就没有工具），代次不变也不算错；
    // 但**断开**与**禁用**必须让代次前进——它们是「工具从下发集合消失」的信号。
    mgr.ensure_eager_connected(&root).await;
    let r1 = mgr.revision();

    mgr.disconnect(&root, "s").await;
    let r2 = mgr.revision();
    assert!(
        r2 > r1,
        "断开必须推进代次（否则模型看不到工具被移除）: {r1} → {r2}"
    );

    mgr.set_enabled(&root, "s", false)
        .await
        .expect("禁用应成功");
    let r3 = mgr.revision();
    assert!(r3 > r2, "禁用必须推进代次（否则工具仍在下发）: {r2} → {r3}");

    assert!(r0 <= r1, "代次单调不减");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// MCP server 名含 `__` 会让 `mcp__<server>__<tool>` 解析歧义，加载时必须拒绝。
///
/// 反向对照：删掉 `read_scope` 的 `name.contains("__")` 校验 → `read_scope` 返回 Ok，本用例红。
#[test]
fn mcp_server名含双下划线被拒绝() {
    let dir = tmp_mcp_dir("bad-name");
    let path = dir.join("mcp.json");
    write_json(
        &path,
        r#"{ "mcpServers": { "a__b": { "command": "node" } } }"#,
    );
    let err = super::building::read_scope(&path, None)
        .err()
        .expect("含 __ 的 server 名必须被拒绝");
    assert!(err.contains("不合法"), "{err}");
    assert!(err.contains("a__b"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 已禁用的 MCP 条目即使被显式「重连」也不得建立连接（旧实现只判 `!is_connected()`）。
///
/// 反向对照：去掉 `connect_many` 里的 `s.config.enabled` → 条目进入连接尝试并转 `failed`，
/// 本用例第一条断言红。
#[tokio::test]
async fn 禁用条目重连不建立连接且工具不下发() {
    let data = tmp_mcp_dir("disabled-reconnect-data");
    let proj = tmp_mcp_dir("disabled-reconnect-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": {
            "off": { "command": "definitely-not-real-binary-xyz", "enabled": false }
        } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let outcome = mgr.reconnect_status(&root, "off").await;
    assert_eq!(
        outcome["status"], "idle",
        "禁用条目重连必须跳过连接，不能进入 connecting/failed: {outcome}"
    );
    assert!(
        mgr.tool_defs(&root).await.is_empty(),
        "禁用条目的工具不得下发"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 「可按需加载的 MCP server」清单（首轮上下文的入口）只列**已启用且当前未连接**的。
///
/// 为什么必须钉住：这份清单是 lazy 能力的唯一入口——少列一个，模型就永远不知道
/// 那个 server 存在（它的工具不下发，模型无从发现）；多列一个（已连接的），
/// 等于让模型去重复加载已经在手的工具。
#[tokio::test]
async fn 按需清单只列未连接的已启用server() {
    let data = tmp_mcp_dir("loadable-data");
    let proj = tmp_mcp_dir("loadable-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": {
            "lazy-one":  { "command": "node", "lifecycle": "lazy", "whenUse": "需要反编译时" },
            "lazy-two":  { "command": "node", "lifecycle": "lazy" },
            "off":       { "command": "node", "lifecycle": "lazy", "enabled": false, "whenUse": "禁用项的提示不得进清单" }
        } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let got = mgr.loadable_servers(&root).await;
    let names: Vec<&str> = got.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["lazy-one", "lazy-two"],
        "只列已启用且未连接的（禁用项不该骗模型去连；排序保证逐字节稳定）"
    );
    assert_eq!(got[0].1, "stdio", "传输类型如实给出");
    // 第三列是配置里的 `whenUse`：模型据此判断「当前任务要不要加载它」
    assert_eq!(got[0].2, "需要反编译时", "配置里的提示必须随条目送达");
    assert_eq!(got[1].2, "", "未配置 = 空串（渲染层据此决定不加尾巴）");
    // 已启用项被禁用后仍不出现在清单里，改回启用则出现（这里是稳定性对照）
    mgr.set_enabled(&root, "lazy-one", false).await.unwrap();
    let names: Vec<String> = mgr
        .loadable_servers(&root)
        .await
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    assert_eq!(names, vec!["lazy-two".to_string()]);
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// `whenUse` 的**唯一归一实现**（`McpServerConfig::when_use_text`）：
/// 去首尾空白 + 把内部连续空白（含换行 / 制表符）折叠为单个空格；未配置 / 空串 / 纯空白 = 空串。
///
/// 为何必须折叠：它既是一行列表项（提示词），又是单行文本（设置页卡片），
/// 原始值里的换行会把列表结构撑坏。
///
/// 反向对照：把 `when_use_text` 的 `split_whitespace().join(" ")` 换成恒等返回（只 trim），
/// 「折叠」两条断言即红。
#[test]
fn whenUse_归一与缺省() {
    let parse = |v: serde_json::Value| -> McpServerConfig {
        serde_json::from_value(v).expect("配置应可解析")
    };
    assert_eq!(
        parse(serde_json::json!({ "command": "node", "whenUse": "  需要\n\n逆向\t时  " }))
            .when_use_text(),
        "需要 逆向 时",
        "连续空白（含换行 / 制表符）折叠成单个空格，首尾去空"
    );
    assert_eq!(
        parse(serde_json::json!({ "command": "node" })).when_use_text(),
        "",
        "未配置 = 空串"
    );
    assert_eq!(
        parse(serde_json::json!({ "command": "node", "whenUse": "" })).when_use_text(),
        "",
        "空串 = 空串"
    );
    assert_eq!(
        parse(serde_json::json!({ "command": "node", "whenUse": "  \n " })).when_use_text(),
        "",
        "纯空白 = 空串（渲染层据此不加空尾巴）"
    );
}

/// `GET /api/mcp/servers` 的每项都要带 `whenUse`（未配置 = 空串，字段恒在场）：
/// 这是用户**确认自己没把字段名写错**的唯一反馈——多写的键被字段闭集静默忽略，没有别的地方会报错。
///
/// 反向对照：把 `status()` 里的 `"whenUse"` 行删掉，本例即红。
#[tokio::test]
async fn status每项带whenUse且未配置为空串() {
    let data = tmp_mcp_dir("status-whenuse-data");
    let proj = tmp_mcp_dir("status-whenuse-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": {
            "with-hint": { "command": "node", "whenUse": "需要\n逆向时" },
            "no-hint":   { "command": "node" }
        } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let st = mgr.status(&root).await;
    let find = |name: &str| {
        st.iter()
            .find(|s| s["name"].as_str() == Some(name))
            .cloned()
            .unwrap_or_else(|| panic!("status 里必须有 {name}"))
    };
    assert_eq!(
        find("with-hint")["whenUse"],
        "需要 逆向时",
        "API 与上下文段共用同一归一实现（这里连折叠一起验）"
    );
    assert_eq!(
        find("no-hint")["whenUse"],
        "",
        "未配置时字段恒在场且为空串（前端不必判 undefined）"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 只改 `whenUse`（不动连接相关字段）也必须经**既有热重载**生效：新会话的上下文段才拿得到新提示。
///
/// **但连接不能断**：`whenUse` 是纯展示字段，改一句提示就让 server 断连重试的代价是在跑的
/// 任务丢掉该 server 的工具，且设置页那次 `reload` 还挂在旧连接上。判据是 `generation` 不变
/// ——代次只在「配置变更 -> 丢弃连接」那条分支里 +1。
///
/// 反向对照：把 `reconcile` 里的 `connect_eq` 换回整份配置的 `config_eq` -> 末尾两条断言红；
/// 换成恒 `true`（一律走未变分支）-> 「拿到新提示」那两条红。
#[tokio::test]
async fn 只改whenUse经热重载即生效() {
    let data = tmp_mcp_dir("hot-whenuse-data");
    let proj = tmp_mcp_dir("hot-whenuse-proj");
    let path = data.join("mcp.json");
    write_json(
        &path,
        r#"{ "mcpServers": { "s": { "command": "node", "lifecycle": "lazy", "whenUse": "旧场景" } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let got = mgr.loadable_servers(&root).await;
    assert_eq!(got[0].2, "旧场景");
    let gen_before = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .find(|s| s.name == "s")
            .expect("条目应在")
            .generation
    };

    // 指纹 = 存在性 + mtime + 大小：这里刻意改成**长度不同**的文本，
    // 避免「同字节数 + 粗粒度 mtime」造成的假阴性。
    write_json(
        &path,
        r#"{ "mcpServers": { "s": { "command": "node", "lifecycle": "lazy", "whenUse": "换成了另一句更长的适用场景" } } }"#,
    );
    assert!(
        mgr.reload_if_changed(std::slice::from_ref(&root))
            .await
            .is_some(),
        "文件变了就必须重载"
    );
    assert_eq!(
        mgr.loadable_servers(&root).await[0].2,
        "换成了另一句更长的适用场景",
        "内存配置必须拿到新提示（下一个新会话的上下文段即用该值）"
    );
    let gen_after = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .find(|s| s.name == "s")
            .expect("条目应在")
            .generation
    };
    assert_eq!(
        gen_after, gen_before,
        "只改展示字段不得递增连接代次（+1 意味着断连重连，在跑的任务会丢掉这个 server 的工具）"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

// ---------------------------------------------------------------------------
// 多工作区（按会话 cwd 解析项目层）的回归护栏
//
// 这五条守的是同一件事：**项目级 `.coder/mcp.json` 属于某个工作区，而不是整个进程**。
// 旧实现把项目根在启动期定成单例（`paths::project_dir()`），于是换目录开会话时
// 读到的仍是启动目录那份配置——它连报错都不会有，只是“配置没生效”。
// ---------------------------------------------------------------------------

/// 项目层的写入助手：`<root>/.coder/mcp.json` 写一份「只有一个 lazy server」的配置。
///
/// 用 `lazy` 是为了让本组用例**不依赖 node**：这些用例断言的是「读到了哪一份配置」
/// 与「连接有没有被复制/串号」，而不是管道本身。
fn write_project_entry(root: &Path, name: &str, command: &str) {
    write_json(
        &root.join(".coder").join("mcp.json"),
        &format!(
            r#"{{ "mcpServers": {{ "{name}": {{ "command": "{command}", "lifecycle": "lazy" }} }} }}"#
        ),
    );
}

/// 在 `cwd` 视角下取名为 `name` 的条目 → `(command, 归属根)`。
///
/// 用 `async` 而不是 `blocking_read`：tokio 明令禁止在运行时线程上阻塞，
/// `#[tokio::test]` 里调 `blocking_read` 会直接 panic（那样用例红得与断言无关）。
async fn entry_of(mgr: &McpManager, cwd: &str, name: &str) -> Option<(String, Option<PathBuf>)> {
    let guard = mgr.servers.read().await;
    McpManager::visible(&guard, cwd)
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| {
            (
                s.config.command.clone().unwrap_or_default(),
                s.config_root.clone(),
            )
        })
}

/// 名为 `name` 的条目的连接代次（全表，不限视角）。
async fn generation_of(mgr: &McpManager, name: &str) -> Option<u64> {
    mgr.servers
        .read()
        .await
        .iter()
        .find(|s| s.name == name)
        .map(|s| s.generation)
}

/// 两个不同 cwd 的会话各读到**自己的**项目条目，互不干扰。
///
/// 反向对照：`visible()` 忽略 cwd（返回全部条目）时，`alpha` 会出现两条且
/// 下面按名取第一条的断言拿到另一份命令 —— 本例即红。
#[tokio::test]
async fn 两个不同cwd各读到自己的项目条目() {
    let data = tmp_mcp_dir("two-roots-data");
    let a = tmp_mcp_dir("two-roots-a");
    let b = tmp_mcp_dir("two-roots-b");
    write_project_entry(&a, "alpha", "cmd-from-a");
    write_project_entry(&b, "alpha", "cmd-from-b");
    let ra = a.to_string_lossy().to_string();
    let rb = b.to_string_lossy().to_string();

    let mgr = McpManager::load(&data);
    // 两个会话各自开跑（lazy 不会被自动连接，这里只登记根 + 读配置）
    mgr.ensure_eager_connected(&ra).await;
    mgr.ensure_eager_connected(&rb).await;

    let cmd_a = entry_of(&mgr, &ra, "alpha")
        .await
        .expect("A 必须看到 alpha")
        .0;
    assert_eq!(cmd_a, "cmd-from-a", "工作区 A 必须读到自己的项目配置");
    let cmd_b = entry_of(&mgr, &rb, "alpha")
        .await
        .expect("B 必须看到 alpha")
        .0;
    assert_eq!(
        cmd_b, "cmd-from-b",
        "工作区 B 必须读到自己那一份（旧实现两个 cwd 都拿到进程级那一个根）"
    );
    // 清单端点同判据：两个 cwd 各自只看到一个 alpha
    assert_eq!(mgr.configured_names(&ra).await, vec!["alpha".to_string()]);
    assert_eq!(mgr.configured_names(&rb).await, vec!["alpha".to_string()]);

    // 只改 A 的文件：热重载只能影响 A，B 一个字节不动（互不干扰的写侧）。
    write_project_entry(&a, "alpha", "cmd-from-a-v2");
    assert!(mgr
        .reload_if_changed(&[ra.clone(), rb.clone()])
        .await
        .is_some());
    assert_eq!(
        entry_of(&mgr, &ra, "alpha").await.expect("A 有 alpha").0,
        "cmd-from-a-v2"
    );
    assert_eq!(
        entry_of(&mgr, &rb, "alpha").await.expect("B 有 alpha").0,
        "cmd-from-b",
        "B 的项目配置不应被 A 的变更波及"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// 一个最小 MCP server（stdio）：`tools/call` 回 `MARKER=<argv[2]>`。
///
/// 为什么不复用「按配置断言」：只有**真的两条连接**返回不同标记，才能证明
/// 「同名 server 跨 root 各连各的」，而不是两条 root 共用了一根连接。
fn ident_marker_script(dir: &Path) -> Option<PathBuf> {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("跳过：本机没有 node");
        return None;
    }
    let script = dir.join("ident-mcp.mjs");
    std::fs::write(
        &script,
        r#"
        const marker = process.argv[2] || "none";
        let buf = "";
        const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
        process.stdin.on("data", (c) => {
          buf += c.toString("utf8");
          let i;
          while ((i = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
            if (!line) continue;
            const m = JSON.parse(line);
            if (m.method === "initialize") {
              send({ jsonrpc: "2.0", id: m.id, result: {
                protocolVersion: m.params.protocolVersion || "2024-11-05",
                capabilities: { tools: {} },
                serverInfo: { name: "ident", version: "0" } } });
            } else if (m.method === "tools/list") {
              send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "who",
                description: "who",
                inputSchema: { type: "object", properties: {} } }] } });
            } else if (m.method === "tools/call") {
              send({ jsonrpc: "2.0", id: m.id, result: {
                content: [{ type: "text", text: "MARKER=" + marker }] } });
            } else if (m.id !== undefined) {
              send({ jsonrpc: "2.0", id: m.id, result: {} });
            }
          }
        });
        "#,
    )
    .unwrap();
    Some(script)
}

/// 同名 server 跨 root 互不串：A 的调用走 A 的连接，B 在未连接时**不会**拿到 A 的结果。
///
/// 反向对照：把 `call_by_full_name` 的 `visible(cwd)` 换回「全表按名找」——
/// B 未连接时就会命中 A 那条已连接的条目并返回 `MARKER=A`，本例第二条断言即红。
#[tokio::test]
async fn 同名server跨root互不串() {
    let data = tmp_mcp_dir("cross-root-data");
    let a = tmp_mcp_dir("cross-root-a");
    let b = tmp_mcp_dir("cross-root-b");
    let Some(script) = ident_marker_script(&data) else {
        return;
    };
    let script_json = format!("{:?}", script.to_string_lossy());
    // A 用 eager（登记即连），B 用 lazy（**不自动连**）——这样能同时拿到
    // 「已连接的那一份」与「已配置但未连接的另一份」，同名的路由分歧才看得出来。
    write_json(
        &a.join(".coder").join("mcp.json"),
        &format!(
            r#"{{ "mcpServers": {{
                "alpha": {{ "command": "node", "args": [{script_json}, "A"] }}
            }} }}"#
        ),
    );
    write_json(
        &b.join(".coder").join("mcp.json"),
        &format!(
            r#"{{ "mcpServers": {{
                "alpha": {{ "command": "node", "args": [{script_json}, "B"], "lifecycle": "lazy" }}
            }} }}"#
        ),
    );
    let ra = a.to_string_lossy().to_string();
    let rb = b.to_string_lossy().to_string();
    let mgr = McpManager::load(&data);

    // 两个工作区都开跑：A 的 alpha 是 eager（登记即连），B 的是 lazy（保持未连接）。
    mgr.ensure_eager_connected(&ra).await;
    mgr.ensure_eager_connected(&rb).await;
    let out = mgr
        .call_by_full_name(&ra, "mcp__alpha__who", &serde_json::json!({}))
        .await
        .expect("A 视角下 alpha 已配置，必须返回结果");
    assert!(
        out["output"].as_str().unwrap_or("").contains("MARKER=A"),
        "A 的调用必须走 A 的连接: {out}"
    );

    // B 还没连：`mcp__alpha__who` 在 B 视角下是**已配置但未连接**，
    // 必须如实报未连接，而**不是**把 A 的结果交出来。
    let out_b = mgr
        .call_by_full_name(&rb, "mcp__alpha__who", &serde_json::json!({}))
        .await
        .expect("B 视角下 alpha 也已配置，应返回结构化错误而非 None");
    assert_eq!(out_b["ok"], serde_json::json!(false), "B 未连接: {out_b}");
    assert!(
        out_b["error"].as_str().unwrap_or("").contains("未连接"),
        "B 必须报未连接，而不是串到 A 的连接上: {out_b}"
    );

    // 连上 B（lazy 需要显式请求）：各自返回自己的标记，A 的那条连接不受影响。
    mgr.reconnect(&rb, "alpha").await;
    let out_b = mgr
        .call_by_full_name(&rb, "mcp__alpha__who", &serde_json::json!({}))
        .await
        .expect("B 已连接");
    assert!(
        out_b["output"].as_str().unwrap_or("").contains("MARKER=B"),
        "B 的调用必须走 B 的连接: {out_b}"
    );
    let out = mgr
        .call_by_full_name(&ra, "mcp__alpha__who", &serde_json::json!({}))
        .await
        .expect("A 仍已连接");
    assert!(
        out["output"].as_str().unwrap_or("").contains("MARKER=A"),
        "B 连接后 A 不得被改写: {out}"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// 全局条目跨会话**共享同一连接**：`servers` 里只有一条，且第二个会话不会重连一次。
///
/// 守的是「不得把 `McpManager` 改成每会话一个实例」：那样全局条目会被复制成 N 条连接
/// （MCP server 是重资源：stdio 子进程 / HTTP 会话）。
///
/// 反向对照：让 `ensure_root` 每次都重建条目（或 `connect_many` 不看 `is_connected`）——
/// `generation` 会被第二次「连接尝试」推大，本例即红。
#[tokio::test]
async fn 全局条目跨会话共享同一连接() {
    let data = tmp_mcp_dir("share-data");
    let a = tmp_mcp_dir("share-a");
    let b = tmp_mcp_dir("share-b");
    let Some(script) = ident_marker_script(&data) else {
        return;
    };
    let script_json = format!("{:?}", script.to_string_lossy());
    write_json(
        &data.join("mcp.json"),
        &format!(
            r#"{{ "mcpServers": {{ "shared": {{ "command": "node", "args": [{script_json}, "G"] }} }} }}"#
        ),
    );
    let ra = a.to_string_lossy().to_string();
    let rb = b.to_string_lossy().to_string();
    let mgr = McpManager::load(&data);
    mgr.connect_eager().await;

    let g_before = generation_of(&mgr, "shared")
        .await
        .expect("全局条目应在 servers 里");

    // 两个工作区先后开跑：都看得见这条全局条目，且**都不会再连一次**。
    for cwd in [&ra, &rb] {
        let st = mgr.status(cwd).await;
        let shared = st
            .iter()
            .find(|s| s["name"] == "shared")
            .expect("全局条目在每个 cwd 视角下都必须可见");
        assert_eq!(
            shared["status"], "connected",
            "全局条目应保持已连接: {shared}"
        );
        assert_eq!(
            shared["configRoot"],
            serde_json::Value::Null,
            "全局条目不得归属于任何工作区: {shared}"
        );
        mgr.ensure_eager_connected(cwd).await;
    }
    assert_eq!(
        generation_of(&mgr, "shared").await,
        Some(g_before),
        "第二个会话不得触发第二次连接尝试（代次只在 connect_many 标记 Connecting 时递增）"
    );
    let guard = mgr.servers.read().await;
    assert_eq!(
        guard.iter().filter(|s| s.name == "shared").count(),
        1,
        "全局条目只能有一条（否则就是每会话一份连接）"
    );
    drop(guard);

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// 无引用的 root 在 `reload_if_changed` 后被剔除：注册表与条目数都**不随工作区数增长**。
///
/// 走的是**上限**那条路径（不靠等 TTL）：登记超过 `MAX_PROJECT_ROOTS` 个根，
/// 再把活跃集合限定为 1 个，多出来的按 LRU 回收。
///
/// 反向对照：把 `prune_roots` 的调用删掉（或恒返回空）—— 注册表停在 12 个，本例即红。
#[tokio::test]
async fn 无引用的root在reconcile后被剔除() {
    let data = tmp_mcp_dir("prune-data");
    let mgr = McpManager::load(&data);
    // 建 MAX_PROJECT_ROOTS + 4 个工作区，各带一个 lazy 条目（lazy 不触发连接）。
    let mut roots: Vec<(PathBuf, String)> = Vec::new();
    for i in 0..(super::MAX_PROJECT_ROOTS + 4) {
        let dir = tmp_mcp_dir(&format!("prune-root-{i}"));
        write_project_entry(&dir, &format!("srv{i}"), "cmd");
        let cwd = dir.to_string_lossy().to_string();
        mgr.ensure_eager_connected(&cwd).await;
        roots.push((dir, cwd));
    }
    let registered = || mgr.roots.lock().unwrap_or_else(|e| e.into_inner()).len();
    assert_eq!(
        registered(),
        super::MAX_PROJECT_ROOTS + 4,
        "前置条件：这些根都应已登记（否则本用例退化成假护栏）"
    );

    // 只把**最先登记**的那个当活跃根；其余都在上限之外。
    let (keep_dir, keep_cwd) = roots[0].clone();
    let before_entries = mgr.servers.read().await.len();
    mgr.reload_if_changed(std::slice::from_ref(&keep_cwd)).await;

    assert!(
        registered() <= super::MAX_PROJECT_ROOTS,
        "根注册表必须收回到上限内，实际 {}",
        registered()
    );
    assert!(
        mgr.servers.read().await.len() < before_entries,
        "被回收的根必须连条目一起释放（drop 即断开），否则内存仍是无界"
    );
    assert!(
        mgr.configured_names(&keep_cwd).await == vec!["srv0".to_string()],
        "活跃根的条目必须还在"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&keep_dir);
    for (dir, _) in roots.into_iter().skip(1) {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 删掉项目文件后回落全局同名条目（而不是整条消失）。
///
/// 这是「两层在存储上并存」的直接收益：项目那份消失时，全局那份仍在，
/// 视图层自然回落——旧实现（存储层合并）在这里会把条目整条删掉。
///
/// 反向对照：把 `visible()` 的同名去重去掉（两层都返回）——`alpha` 会变成两条，
/// 下面按名取第一条会拿到全局那一条，第一次断言（项目胜出）即红。
#[tokio::test]
async fn 删掉项目文件后回落全局同名条目() {
    let data = tmp_mcp_dir("fallback-data");
    let proj = tmp_mcp_dir("fallback-proj");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "alpha": { "command": "global-cmd", "lifecycle": "lazy" } } }"#,
    );
    write_project_entry(&proj, "alpha", "project-cmd");
    let root = proj.to_string_lossy().to_string();
    let mgr = McpManager::load(&data);
    mgr.reload(&root).await;

    let (cmd, config_root) = entry_of(&mgr, &root, "alpha")
        .await
        .expect("alpha 必须可见");
    assert_eq!(cmd, "project-cmd", "项目层应当覆盖全局层");
    assert!(config_root.is_some(), "此时 alpha 归属该工作区");

    // 删掉项目文件 → 下一轮 reload_if_changed 后回落全局那份
    std::fs::remove_file(proj.join(".coder").join("mcp.json")).unwrap();
    mgr.reload_if_changed(std::slice::from_ref(&root)).await;
    let (cmd, config_root) = entry_of(&mgr, &root, "alpha")
        .await
        .expect("alpha 必须可见");
    assert_eq!(
        cmd, "global-cmd",
        "项目文件消失后必须回落到全局同名条目（而不是整条消失）"
    );
    assert!(config_root.is_none(), "回落后的条目是全局条目");

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

/// 展示字段清单里的键必须真的存在于配置 JSON 里。
///
/// 拼错不会报错，只会让 `connect_eq` 静默把那个字段当成连接参数——表现是用户改了提示
/// 照样断连重连，而判据已经失效、没人知道。注意清单里写的是 **serde 键名**
/// （`rename_all = "camelCase"`），不是 Rust 字段名，两者长得像但不同。
///
/// 反向对照：把 `DISPLAY_ONLY_FIELDS` 里的 `"whenUse"` 改成 `"when_use"` → 本例红。
#[test]
fn 展示字段清单里的键必须真的存在于配置里() {
    // `when_use` 必须给 `Some`：字段带 `skip_serializing_if = "Option::is_none"`，
    // 未配置时键根本不在 JSON 里，那样断言会与「拼错」无法区分。
    let cfg = McpServerConfig {
        command: Some("node".into()),
        args: Vec::new(),
        env: std::collections::HashMap::new(),
        url: None,
        headers: std::collections::HashMap::new(),
        enabled: true,
        lifecycle: None,
        request_timeout_ms: None,
        when_use: Some("提示".into()),
        include_tools: Vec::new(),
        exclude_tools: Vec::new(),
        extra: Default::default(),
    };
    let v = serde_json::to_value(&cfg).expect("配置可序列化");
    let obj = v.as_object().expect("序列化结果是对象");
    for f in crate::integrations::mcp::DISPLAY_ONLY_FIELDS {
        assert!(
            obj.contains_key(*f),
            "展示字段清单里的 `{f}` 不在配置 JSON 里（拼写漂移，判据会静默失效）"
        );
    }
}

/// 反过来：**连接参数**（这里用 `args`）变了必须重连，否则 `connect_eq` 就退化成「永不重连」。
///
/// 反向对照：把 `reconcile` 里的 `connect_eq` 换成恒 `true` → 本例红（代次不增）。
#[tokio::test]
async fn 连接参数变化必须重连() {
    let data = tmp_mcp_dir("connect-eq-args-data");
    let proj = tmp_mcp_dir("connect-eq-args-proj");
    let path = data.join("mcp.json");
    write_json(
        &path,
        r#"{ "mcpServers": { "s": { "command": "node", "lifecycle": "lazy" } } }"#,
    );
    let (mgr, root) = manager(&data, &proj);
    let _ = mgr.loadable_servers(&root).await;
    let gen_before = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .find(|s| s.name == "s")
            .expect("条目应在")
            .generation
    };
    write_json(
        &path,
        r#"{ "mcpServers": { "s": { "command": "node", "args": ["-e", "1"], "lifecycle": "lazy" } } }"#,
    );
    assert!(
        mgr.reload_if_changed(std::slice::from_ref(&root))
            .await
            .is_some(),
        "文件变了就必须重载"
    );
    let gen_after = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .find(|s| s.name == "s")
            .expect("条目仍在")
            .generation
    };
    assert!(
        gen_after > gen_before,
        "参数变了必须丢弃旧连接（代次递增），否则新配置永远不生效: {gen_before} -> {gen_after}"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}

// ---------------------------------------------------------------------------
// 配置读不出来 ≠ 配置是空的（2026-12 对抗审查第十四轮 P1）
//
// 旧实现把「文件不存在」「I/O 失败」「解析失败」压成同一个空表。三条后果依次加重：
//   a) 内存里该层条目被当「文件里删了」而对账掉（连接被 drop，用户看到服务器全消失）；
//   b) 指纹照记，于是**这一层永久失配**——用户修好文件也不重读，只能手动 reload；
//   c) 写回是「以内存快照整份覆盖盘上那份」，一次开关动作就把整份配置抹成 `{}`，
//      无备份、无回显、界面全绿。
// ---------------------------------------------------------------------------

/// 解析失败时**条目与指纹都不动**，且文件修好后自动恢复（无需手动 reload）。
///
/// 三条断言对应的失效模式：
/// 1. 把坏文件读成空表 → 有序条目被对账掉（本条抓这个）；
/// 2. 照记指纹 → 修好文件也不重读（第 3 条的恢复断言抓这个，且它断言的正是
///    「不推进指纹」这个修法本身）；
/// 3. 恢复后条目必须回来，且带上新内容（证明是重读出来的，不是残留）。
///
/// 反向对照：把 `reload_scope` 的 `Err` 分支改回 `Some(self.reconcile_scope(scope,
/// Vec::new(), true).await)` —— 第 1、3 条同时红（条目先被清空，且指纹推进后不再重读）。
#[tokio::test]
async fn 配置解析失败时条目与指纹都保持不动() {
    let data = tmp_mcp_dir("bad-global-data");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "gh": { "command": "cmd", "lifecycle": "lazy" } } }"#,
    );
    let mgr = McpManager::load(&data);
    assert_eq!(
        mgr.configured_names("").await,
        vec!["gh".to_string()],
        "前置条件：好的配置必须真的读进来了（否则本用例退化成假护栏）"
    );
    let fp_before = *mgr.global_fp.lock().unwrap_or_else(|e| e.into_inner());

    // 把一个字段写成字符串：整份文件解析失败（现实中很常见的一种手误）
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "gh": { "command": "cmd", "enabled": "false" } } }"#,
    );
    mgr.reload_if_changed(&[]).await;
    assert_eq!(
        mgr.configured_names("").await,
        vec!["gh".to_string()],
        "读不出来不等于「文件里删了」：条目必须原样留着（连接不能被 drop）"
    );
    assert_eq!(
        *mgr.global_fp.lock().unwrap_or_else(|e| e.into_inner()),
        fp_before,
        "读失败不得推进指纹——推进了下一轮就直接 continue，这一层永久失配"
    );

    // 修好文件：不手动 reload，周期任务自己就该捡回来
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "gh": { "command": "cmd", "lifecycle": "lazy", "whenUse": "查 issue" } } }"#,
    );
    mgr.reload_if_changed(&[]).await;
    assert!(
        mgr.read_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "恢复可读后必须清掉护栏标记，否则写回会一直被拒"
    );
    let when_use = {
        let guard = mgr.servers.read().await;
        guard
            .iter()
            .find(|s| s.name == "gh")
            .map(|s| s.config.when_use_text())
    };
    assert_eq!(
        when_use.as_deref(),
        Some("查 issue"),
        "恢复后必须是**重读**出来的新内容，不是残留的旧条目"
    );

    let _ = std::fs::remove_dir_all(&data);
}

/// 某一层读不出来时，**任何写回都被拒绝**，盘上原文件一字不动。
///
/// 这是本轮那条 P1 的直接护栏。真实序列（无需任何额外故障）：
/// 1. 手改全局 `mcp.json` 把一个字段写成字符串 → 整份解析失败 → 内存里全局层是空的；
/// 2. 用户在设置页对一个**项目级** server 点「禁用」→ `persist_config` 组装出的
///    全局层仍是空的 → 而 `write_config_if_needed` 的唯一豁免是「无条目**且文件不存在**」，
///    文件存在，于是写 `{"mcpServers": {}}`。用户整份全局配置一条不剩。
///
/// 反向对照：删掉 `persist_config` 里 `if scope_failed("") { bail }` 那段 →
/// 本用例两条断言都红（返回 Ok，且文件被改写）。
#[tokio::test]
async fn 某层读不出来时写回一致拒绝而不是抹平整份配置() {
    let data = tmp_mcp_dir("garbled-writeback-data");
    write_json(
        &data.join("mcp.json"),
        r#"{ "mcpServers": { "global-one": { "command": "cmd", "enabled": "false" } } }"#,
    );
    let root = tmp_mcp_dir("garbled-writeback-root");
    write_project_entry(&root, "proj-one", "cmd");
    let cwd = root.to_string_lossy().to_string();
    let mgr = McpManager::load_with_project(&data, &root);
    assert_eq!(
        mgr.configured_names(&cwd).await,
        vec!["proj-one".to_string()],
        "前置条件：项目层条目必须在（否则本条测不到写回路径）"
    );

    let before = std::fs::read_to_string(data.join("mcp.json")).unwrap();
    let err = mgr
        .set_enabled(&cwd, "proj-one", false)
        .await
        .expect_err("全局层读不出来时写回必须被拒绝");
    assert!(
        err.contains("读不出来"),
        "拒绝理由必须点名原因（用户才知道去修文件而不是重试），实际: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(data.join("mcp.json")).unwrap(),
        before,
        "拒绝写回时盘上原文件必须一字不动——写半份比不写更糟"
    );
    // 那条坏文件本身因为解析不了，一次开关动作就能被抹成 `{}`；
    // 断言它的**关键内容**还在，而不是只比长度。
    assert!(
        before.contains("global-one"),
        "前置条件：坏文件里确实有用户的条目"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&root);
}

/// 写回时**本仓不认识的键必须原样带回去**（2026-12 对抗审查第十四轮 P3）。
///
/// 守的失败模式（无需任何故障即可复现）：写回是「以内存快照整份覆盖盘上那份」，
/// 而快照只装本仓认识的字段。用户在 `mcp.json` 里手写的 `$schema`、别的 MCP 客户端的
/// 扩展键、拼错的键（保留比静默删掉好——用户能从文件里看到自己的笔误），在设置页
/// 点一次开关之后就消失了，且界面全绿。
///
/// 三条断言分别对应顶层未知键、条目内未知键、以及「只改一个条目不得冲掉别人的」。
///
/// 反向对照：删掉 `McpConfigFile` / `McpServerConfig` 的 `#[serde(flatten)] extra` →
/// 第 1、2 条断言红。
#[tokio::test]
async fn 写回保留本仓不认识的键() {
    let data = tmp_mcp_dir("preserve-extra-data");
    let root = tmp_mcp_dir("preserve-extra-root");
    write_project_entry(&root, "target", "cmd");
    write_project_entry(&root, "other", "cmd");
    let cwd = root.to_string_lossy().to_string();
    // 再给 other 加一个自定义键（模拟用户手写 / 别的客户端写的扩展字段）
    write_json(
        &root.join(".coder").join("mcp.json"),
        r#"{
  "mcpServers": {
    "target": { "command": "cmd", "lifecycle": "lazy", "x-owner": "我" },
    "other": { "command": "cmd", "lifecycle": "lazy", "x-owner": "别动我" }
  },
  "$schema": "https://example.com/mcp.schema.json"
}"#,
    );
    let mgr = McpManager::load_with_project(&data, &root);
    mgr.set_enabled(&cwd, "target", false)
        .await
        .expect("读得出来时写回必须成功");

    let text = std::fs::read_to_string(root.join(".coder").join("mcp.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["$schema"], "https://example.com/mcp.schema.json",
        "顶层未知键（$schema）必须原样留着，实际: {text}"
    );
    assert_eq!(
        v["mcpServers"]["target"]["x-owner"], "我",
        "被改的那条自己的未知键必须留着"
    );
    assert_eq!(
        v["mcpServers"]["other"]["x-owner"], "别动我",
        "只改一个条目时，别的条目的未知键不得被冲掉"
    );
    assert_eq!(
        v["mcpServers"]["target"]["enabled"], false,
        "前置条件：本次改动本身必须真的写进去了"
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&root);
}

/// per-server `includeTools` / `excludeTools`：配置解析（camelCase）、可见性判据（`tool_visible`）、
/// 以及「改过滤清单必须重连」（两列天然参与 `connect_eq` 比较，不进 `DISPLAY_ONLY_FIELDS`）。
///
/// 反向对照：
/// - 删掉 `tool_visible` 的黑名单分支 → 黑名单断言红；
/// - 把 `include_tools` / `exclude_tools` 加进 `DISPLAY_ONLY_FIELDS` → `connect_eq` 断言红
///   （编辑过滤清单变成「改了不重连」→ 旧工具集继续挂着）。
#[test]
fn include_exclude_tools_过滤可见工具且改清单要重连() {
    let parse = |v: serde_json::Value| -> McpServerConfig {
        serde_json::from_value(v).expect("配置应可解析")
    };
    // 缺省：两列都是空 → 全部可见
    let none = parse(serde_json::json!({ "command": "node" }));
    assert!(none.include_tools.is_empty() && none.exclude_tools.is_empty());
    assert!(none.tool_visible("mcp__browser__click"));
    // 白名单：只有列表里的裸名可见（全名先按 mcp__<server>__<tool> 剥到裸名）
    let inc = parse(serde_json::json!({
        "command": "node",
        "includeTools": ["click", "snapshot"]
    }));
    assert!(inc.tool_visible("mcp__browser__click"));
    assert!(
        !inc.tool_visible("mcp__browser__full_page"),
        "白名单外的工具必须不可见"
    );
    assert!(
        !inc.tool_visible("mcp__browser__click_all"),
        "精确匹配，不做前缀 / glob"
    );
    // 黑名单：列表里的不可见，其余照常
    let exc = parse(serde_json::json!({
        "command": "node",
        "excludeTools": ["browser_close"]
    }));
    assert!(!exc.tool_visible("mcp__browser__browser_close"));
    assert!(exc.tool_visible("mcp__browser__click"));
    // 两列同列：黑名单优先
    let both = parse(serde_json::json!({
        "command": "node",
        "includeTools": ["click"],
        "excludeTools": ["click"]
    }));
    assert!(
        !both.tool_visible("mcp__browser__click"),
        "exclude 与 include 同时命中 → 黑名单优先"
    );
    // 改过滤清单必须让 `connect_eq` 为 false（否则旧工具集继续挂着，编辑等于没生效）
    let base = parse(serde_json::json!({ "command": "node" }));
    assert!(base.connect_eq(&parse(serde_json::json!({ "command": "node" }))));
    assert!(
        !base.connect_eq(&inc),
        "加 includeTools 后连接参数变化 → 要重连"
    );
    assert!(
        !base.connect_eq(&exc),
        "加 excludeTools 后连接参数变化 → 要重连"
    );
    assert!(!inc.connect_eq(&both));
}

/// 端到端（真实 stdio 子进程）：被 `includeTools` / `excludeTools` 过滤掉的工具**既不下发**
/// （`tool_defs`）**也不可调用**（`call_by_full_name` 返回结构化拒绝），没被过滤的照常能调。
///
/// 依赖 `node`（与其它 MCP 用例同前提）；缺失时直接跳过，不让「环境缺 node」变成一条假红。
#[tokio::test]
async fn include_exclude_tools_端到端过滤真实server的工具() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("跳过：本机没有 node");
        return;
    }
    let dir = tmp_mcp_dir("include-exclude-tools");
    let script = dir.join("filtersrv-mcp.mjs");
    std::fs::write(
        &script,
        r#"
        let buf = "";
        const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
        const tools = [
          { name: "allowed", description: "a", inputSchema: { type: "object", properties: {} } },
          { name: "excluded", description: "b", inputSchema: { type: "object", properties: {} } },
          { name: "not_included", description: "c", inputSchema: { type: "object", properties: {} } },
        ];
        process.stdin.on("data", (c) => {
          buf += c.toString("utf8");
          let i;
          while ((i = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
            if (!line) continue;
            const m = JSON.parse(line);
            if (m.method === "initialize") {
              send({ jsonrpc: "2.0", id: m.id, result: {
                protocolVersion: m.params.protocolVersion || "2024-11-05",
                capabilities: { tools: {} },
                serverInfo: { name: "filtersrv", version: "0" } } });
            } else if (m.method === "tools/list") {
              send({ jsonrpc: "2.0", id: m.id, result: { tools } });
            } else if (m.method === "tools/call") {
              send({ jsonrpc: "2.0", id: m.id, result: {
                content: [{ type: "text", text: "called " + m.params.name }] } });
            } else if (m.id !== undefined) {
              send({ jsonrpc: "2.0", id: m.id, result: {} });
            }
          }
        });
        "#,
    )
    .unwrap();
    let script_json = format!("{:?}", script.to_string_lossy());
    write_json(
        &dir.join("mcp.json"),
        &format!(
            r#"{{ "mcpServers": {{ "filtersrv": {{ "command": "node", "args": [{script_json}],
                 "includeTools": ["allowed", "excluded"], "excludeTools": ["excluded"] }} }} }}"#
        ),
    );
    let (mgr, root) = manager(&dir, &dir);
    mgr.ensure_eager_connected(&root).await;

    let names: Vec<String> = mgr
        .tool_defs(&root)
        .await
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(
        names,
        vec!["mcp__filtersrv__allowed".to_string()],
        "只下发 include 内且不在 exclude 里的工具: {names:?}"
    );

    // 被过滤的工具不可调用（即使模型幻觉出全名）
    let r = mgr
        .call_by_full_name(&root, "mcp__filtersrv__excluded", &serde_json::json!({}))
        .await
        .expect("已配置 server 必须返回结构化结果");
    assert_eq!(r["ok"], serde_json::json!(false));
    assert!(
        r["error"].as_str().unwrap_or("").contains("过滤"),
        "拒绝理由要说清是被 include/exclude 过滤: {r}"
    );
    // 可见工具照常能调
    let ok = mgr
        .call_by_full_name(&root, "mcp__filtersrv__allowed", &serde_json::json!({}))
        .await
        .expect("已配置 server 必须返回结构化结果");
    assert_eq!(ok["ok"], serde_json::json!(true), "{ok}");
    assert!(
        ok["output"]
            .as_str()
            .unwrap_or("")
            .contains("called allowed"),
        "{ok}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
