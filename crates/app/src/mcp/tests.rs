//! `mcp` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;
use rmcp::model::CallToolResult;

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
    let mgr = McpManager::load_with_project(&dir, &dir);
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
    let mgr16 = McpManager::load_with_project(&dir16, &dir16);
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
    let mgr = McpManager::load_with_project(&dir, &dir);
    let r = mgr.reconnect_status("不存在").await;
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
    let mgr = McpManager::load_with_project(&dir, &dir);
    mgr.ensure_all_connected().await; // known → failed（未连接）

    // ① 未配置的 server 前缀 → None（让调用方回落内置工具）
    assert!(
        mgr.call_by_full_name("mcp__ghost__do_thing", &serde_json::json!({}))
            .await
            .is_none(),
        "未配置 server 的全名必须返回 None，否则会吞掉内置回落"
    );
    // 无 mcp__ 前缀之名（插件 ex__ / 内置幻觉形态）一律不归 MCP 管 → None
    assert!(mgr
        .call_by_full_name("fs__read_file", &serde_json::json!({}))
        .await
        .is_none());
    assert!(mgr
        .call_by_full_name("ex__known__some_tool", &serde_json::json!({}))
        .await
        .is_none());

    // ② 已配置但未连接的 server → Some(结构化错误)，如实告知可重连
    let r = mgr
        .call_by_full_name("mcp__known__some_tool", &serde_json::json!({}))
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
        .call_by_full_name("plainname", &serde_json::json!({}))
        .await
        .is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 状态机收敛：连接失败/异常后**不得**停留在 `connecting`。
///
/// 覆盖两条路径：
/// - 不存在的 command → `build_transport` 立即 Err → 该 server 置 `failed`；
/// - `connect_many` 返回后，任何目标 server 都必须是终态（connected / failed），
///   绝不能残留 `connecting`（旧实现在任务 panic/丢失时会永久卡住）。
#[tokio::test]
async fn connect_many_不残留_connecting() {
    let dir = std::env::temp_dir().join(format!("coder-mcp-converge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 三个 server：两个必然失败的 stdio（可执行文件不存在）+ 一个 URL 为空的 http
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
    let mgr = McpManager::load_with_project(&dir, &dir);
    // 连接全部（lazy 由 ensure_all_connected 触发）
    mgr.ensure_all_connected().await;

    let status = mgr.status().await;
    assert_eq!(status.len(), 3);
    for s in &status {
        let name = s["name"].as_str().unwrap();
        let st = s["status"].as_str().unwrap();
        assert_ne!(
            st, "connecting",
            "server `{name}` 不应残留 connecting（状态机必须收敛）"
        );
        assert_eq!(st, "failed", "server `{name}` 应落到 failed，实际 {st}");
        assert!(
            s["error"].as_str().is_some_and(|e| !e.is_empty()),
            "failed 应带原因"
        );
    }
    // 失败后仍可再次尝试（ensure_all_connected 会重试），且依旧收敛到终态
    mgr.ensure_all_connected().await;
    for s in mgr.status().await {
        assert_ne!(s["status"].as_str().unwrap(), "connecting");
    }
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
    let mgr = McpManager::load_with_project(&dir, &dir);
    // 人为制造「卡在 Connecting」的残留（等价于连接任务 panic 后无人收敛的状态）
    {
        let mut guard = mgr.servers.write().await;
        for s in guard.iter_mut() {
            if s.name == "stuck" {
                s.status = McpStatus::Connecting;
            }
        }
    }
    mgr.fail_stuck_connecting(&["stuck".to_string()]).await;
    let status = mgr.status().await;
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
    let mgr = McpManager::load_with_project(&data, &proj);
    let guard = mgr.servers.blocking_read();
    // 三个条目：shared（项目覆盖）+ onlyGlobal + onlyProject（确定性排序）
    assert_eq!(guard.len(), 3);
    let shared = guard.iter().find(|s| s.name == "shared").unwrap();
    assert_eq!(shared.config.command.as_deref(), Some("project-cmd"));
    assert_eq!(shared.source, ConfigSource::Project);
    let g = guard.iter().find(|s| s.name == "onlyGlobal").unwrap();
    assert_eq!(g.source, ConfigSource::Global);
    assert_eq!(g.config.command.as_deref(), Some("g"));
    let p = guard.iter().find(|s| s.name == "onlyProject").unwrap();
    assert_eq!(p.source, ConfigSource::Project);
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
    let mgr = McpManager::load_with_project(&data, &proj);
    assert!(mgr.status().await.is_empty(), "初始无配置应无条目");
    // 未变化 → None（不读盘、不重载）
    assert!(
        mgr.reload_if_changed().await.is_none(),
        "文件未变不得触发重载"
    );

    // ① 新增全局配置文件（模拟“丢失后恢复”）→ 被监测到并加载
    std::fs::write(
        data.join("mcp.json"),
        r#"{ "mcpServers": { "alpha": { "command": "node", "lifecycle": "lazy" } } }"#,
    )
    .unwrap();
    let out = mgr.reload_if_changed().await.expect("文件新增应触发重载");
    assert_eq!(out.added, vec!["alpha".to_string()]);
    assert!(out.has_changes());
    let names: Vec<String> = mgr
        .status()
        .await
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["alpha".to_string()]);
    // 指纹已刷新 → 再调为 None
    assert!(mgr.reload_if_changed().await.is_none());

    // ② 项目级新增同名 + 新条目 → changed=alpha, added=beta
    write_json(
        &proj.join(".coder").join("mcp.json"),
        r#"{ "mcpServers": {
            "alpha": { "command": "project-node", "lifecycle": "lazy" },
            "beta": { "command": "x", "lifecycle": "lazy" }
        } }"#,
    );
    let out = mgr
        .reload_if_changed()
        .await
        .expect("项目文件新增应触发重载");
    assert!(out.added.contains(&"beta".to_string()));
    assert!(out.changed.contains(&"alpha".to_string()));
    let alpha = mgr
        .status()
        .await
        .into_iter()
        .find(|s| s["name"] == "alpha")
        .unwrap();
    assert_eq!(alpha["source"], "project");

    // ③ 删除全局文件 → alpha/beta 仍由项目提供，不消失；
    //    但全局文件指纹变化（存在→不存在）应被监测到
    std::fs::remove_file(data.join("mcp.json")).unwrap();
    let out = mgr
        .reload_if_changed()
        .await
        .expect("全局文件删除应触发重载");
    assert!(!out.removed.contains(&"alpha".to_string()));
    assert_eq!(mgr.status().await.len(), 2);

    // ④ 删除项目文件 → 两条目均被移除（对账 removed）
    std::fs::remove_file(proj.join(".coder").join("mcp.json")).unwrap();
    let out = mgr
        .reload_if_changed()
        .await
        .expect("项目文件删除应触发重载");
    assert_eq!(out.removed.len(), 2);
    assert!(mgr.status().await.is_empty(), "两文件均无 → 条目清空");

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
    let mgr = McpManager::load_with_project(&data, &proj);
    // 无条件重载：首次进入稳定态（s1 连接失败 → failed）
    mgr.reload().await;
    mgr.ensure_all_connected().await;
    let before = mgr.status().await;
    assert_eq!(before[0]["status"], "failed");
    // 无条件重载但文件未变：不得把 s1 重置为 Idle，也不得触发重连
    let out = mgr.reload().await;
    assert!(!out.has_changes(), "文件未变时不应报告变更: {out:?}");
    let after = mgr.status().await;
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
    let mgr = McpManager::load_with_project(&data, &proj);
    assert_eq!(mgr.health_stats().await, (2, 0, 2, 0), "未连接前均为 idle");
    mgr.ensure_all_connected().await;
    let (total, connected, idle, failed) = mgr.health_stats().await;
    assert_eq!((total, connected, idle), (2, 0, 0));
    assert_eq!(failed, 2, "两个必失败的 server 应计为 failed");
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
        r#"{ "mcpServers": { "p": { "command": "node", "args": ["x.js"], "enabled": true } } }"#,
    );
    let mgr = McpManager::load_with_project(&data, &proj);
    // 禁用项目条目
    mgr.set_enabled("p", false).await.expect("禁用应成功");
    // 项目文件被更新（enabled=false），全局文件**不应**被凭空创建
    let project_text = std::fs::read_to_string(proj.join(".coder").join("mcp.json")).unwrap();
    assert!(project_text.contains("\"enabled\": false"));
    assert!(
        !data.join("mcp.json").exists(),
        "项目条目不得写回到全局文件"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&proj);
}
