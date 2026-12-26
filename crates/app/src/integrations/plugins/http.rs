//! HTTP 交互：端点、上下文头、请求体、连接与调用、结果折算
//!

use crate::integrations::plugins::{
    Manifest, PluginConfig, DEFAULT_CALL_TIMEOUT, DEFAULT_CONNECT_TIMEOUT, HEADER_CWD,
    HEADER_SESSION_ID, MAX_RESULT_CHARS, TOOL_PREFIX, TOOL_SEPARATOR,
};

use crate::platform::text::truncate_chars;
// ---------------------------------------------------------------------------
// HTTP 交互
// ---------------------------------------------------------------------------

/// 构造请求 URL：`<url>` + `<path>`（自动处理双方斜杠，避免 `//manifest`）。
pub(in crate::integrations::plugins) fn endpoint(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim().trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// 为请求附加会话上下文头。
///
/// 变量已迁移到 invoke JSON body 的 `_coder.vars`；这里保留 session/cwd 头，
/// 让旧插件继续获得会话上下文，同时不再把认证变量放进 header。
///
/// **头值必须是可见 ASCII**：工作目录含中文/控制字符时 `reqwest` 构造非法
/// `HeaderValue` 会让整个 `send()` 返回 builder error（中文路径下所有插件调用失败）。
/// 此时跳过该头并留痕；新插件从 body 的 `_coder.cwd` 取原值。
pub(in crate::integrations::plugins) fn apply_context_headers(
    req: reqwest::RequestBuilder,
    session_id: &str,
    cwd: &str,
) -> reqwest::RequestBuilder {
    let req = add_header(req, HEADER_SESSION_ID, session_id, "session_id");
    add_header(req, HEADER_CWD, cwd, "工作目录")
}

fn add_header(
    req: reqwest::RequestBuilder,
    name: &'static str,
    value: &str,
    label: &str,
) -> reqwest::RequestBuilder {
    if value.is_empty() {
        return req;
    }
    // 只发送可见 ASCII：`HeaderValue` 会接受 obs-text 字节，但非 ASCII 路径经 HTTP/1 头
    // 发给对端多半乱码或触发超时；新插件从 body 的 `_coder.cwd` 拿原值。
    if !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        tracing::warn!(
            header = name,
            "{} 含非可见 ASCII 字符，已跳过该头（新插件从 body._coder 读取原值）",
            label
        );
        return req;
    }
    match reqwest::header::HeaderValue::from_str(value) {
        Ok(v) => req.header(name, v),
        Err(_) => {
            tracing::warn!(
                header = name,
                "{} 含不可入 HTTP 头的字符，已跳过该头（新插件从 body._coder 读取原值）",
                label
            );
            req
        }
    }
}

/// 构造插件 invoke 的 JSON body。
///
/// `_coder` 是保留信封，插件可从中读取会话、工作目录与完整变量；同时将变量
/// 合并到业务参数顶层，兼容简单插件（例如直接读取 `token`）。业务参数同名时
/// 以配置变量为准，避免模型覆盖认证配置；`_coder` 始终由 coder 生成。
fn build_invoke_body(
    args: &serde_json::Value,
    cfg: &PluginConfig,
    session_id: &str,
    cwd: &str,
) -> serde_json::Value {
    let mut body = match args {
        serde_json::Value::Object(map) => map.clone(),
        other => {
            let mut map = serde_json::Map::new();
            map.insert("value".to_string(), other.clone());
            map
        }
    };
    let vars = serde_json::Map::from_iter(
        cfg.vars
            .iter()
            .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone()))),
    );
    for (key, value) in &cfg.vars {
        // 变量覆盖模型传入的同名业务参数时必须告警：这是有意为之的「配置优先」语义，
        // 但静默覆盖会让排障者无从发现「模型的参数为什么没生效」。
        if body.contains_key(key) {
            tracing::warn!(plugin = %cfg.name, var = %key, "插件变量覆盖了模型传入的同名业务参数（配置优先）");
        }
        body.insert(key.clone(), serde_json::Value::String(value.clone()));
    }
    body.insert(
        "_coder".to_string(),
        serde_json::json!({
            "session_id": session_id,
            "cwd": cwd,
            "vars": vars,
        }),
    );
    serde_json::Value::Object(body)
}

/// 建立到单个插件的连接：`GET /manifest` 拉取工具清单，转换为 `ex__<plugin>__<tool>` 定义。
///
/// 连接时 session/cwd 未知（启动阶段），manifest 不带调用 body；调用时通过 `_coder` body 信封发送变量与会话上下文。
pub(in crate::integrations::plugins) async fn connect_plugin(
    http: &reqwest::Client,
    cfg: &PluginConfig,
) -> Result<(Manifest, Vec<crate::contracts::ToolDef>), String> {
    if cfg.url.trim().is_empty() {
        return Err("url 为空".into());
    }
    let url = endpoint(&cfg.url, "manifest");
    let req = apply_context_headers(http.get(&url), "", "");
    let resp = tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, req.send())
        .await
        .map_err(|_| format!("连接超时（>{}s）", DEFAULT_CONNECT_TIMEOUT.as_secs()))?
        .map_err(|e| format!("请求 {url} 失败: {e}"))?;
    let status = resp.status();
    let body = tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, resp.text())
        .await
        .map_err(|_| "读取 manifest 超时".to_string())?
        .map_err(|e| format!("读取 manifest 失败: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "GET /manifest 返回 {status}: {}",
            truncate_chars(body.trim(), 300)
        ));
    }
    let manifest: Manifest = serde_json::from_str(&body).map_err(|e| {
        format!(
            "解析 manifest 失败: {e}（响应前 300 字符: {}）",
            truncate_chars(&body, 300)
        )
    })?;
    if manifest.tools.is_empty() {
        tracing::warn!(plugin = %cfg.name, "插件 manifest 工具清单为空");
    }
    let mut defs: Vec<crate::contracts::ToolDef> = Vec::with_capacity(manifest.tools.len());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for t in &manifest.tools {
        let tool_name = t.name.trim();
        if tool_name.is_empty() {
            tracing::warn!(plugin = %cfg.name, "忽略 manifest 中 name 为空的工具");
            continue;
        }
        if !seen.insert(tool_name.to_string()) {
            tracing::warn!(plugin = %cfg.name, tool = %tool_name, "忽略重复工具名");
            continue;
        }
        // 影子告警（不阻断）：内置工具名（`read_file` / `run_command` / …）不带命名空间，
        // 外部工具若与之同名，`tool_catalog` 的去重会丢弃后者——模型看到的是内置定义，
        // 却可能按插件文档去调它，行为与预期不符。此处显式告警，让运维能从日志发现。
        if let Some(builtin) = crate::tools::BuiltinTools::builtin_tool_names()
            .iter()
            .find(|n| n.as_str() == tool_name)
        {
            tracing::warn!(
                plugin = %cfg.name,
                tool = %tool_name,
                builtin = %builtin,
                "插件工具名与内置工具同名，将被内置定义遮蔽（建议改名，如加插件前缀）"
            );
        }
        let desc = if t.description.trim().is_empty() {
            format!("插件工具（来自插件 `{}`）", cfg.name)
        } else {
            format!("[插件 {}] {}", cfg.name, t.description.trim())
        };
        defs.push(crate::contracts::ToolDef {
            name: full_tool_name(&cfg.name, tool_name),
            description: desc,
            parameters: t.parameters.clone(),
        });
    }
    Ok((manifest, defs))
}

/// 调用插件的单个工具：`POST <url>/tools/<tool>/invoke`，body 即 args，带会话上下文头。
/// `200` + 响应体（纯文本或 `{"content":"..."}`）→ 工具结果；非 2xx → 错误消息。
pub(in crate::integrations::plugins) async fn invoke_tool(
    http: &reqwest::Client,
    cfg: &PluginConfig,
    tool: &str,
    args: &serde_json::Value,
    session_id: &str,
    cwd: &str,
) -> Result<String, String> {
    let url = endpoint(&cfg.url, &format!("tools/{tool}/invoke"));
    let body = build_invoke_body(args, cfg, session_id, cwd);
    let req = apply_context_headers(http.post(&url).json(&body), session_id, cwd);
    let resp = tokio::time::timeout(DEFAULT_CALL_TIMEOUT, req.send())
        .await
        .map_err(|_| format!("请求 {url} 超时"))?
        .map_err(|e| format!("请求 {url} 失败: {e}"))?;
    let status = resp.status();
    let text = tokio::time::timeout(DEFAULT_CALL_TIMEOUT, resp.text())
        .await
        .map_err(|_| "读取响应超时".to_string())?
        .map_err(|e| format!("读取响应失败: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "插件返回 {status}: {}",
            truncate_chars(text.trim(), MAX_RESULT_CHARS)
        ));
    }
    Ok(extract_result_text(&text))
}

/// 把插件 `200` 响应体转成工具结果文本：
/// - 响应体是 `{"content":"..."}` → 取 `content`（兼容结构化包装）；
/// - 其余（纯文本 / 其它 JSON）→ 原样返回；空体 → 空串。
pub(in crate::integrations::plugins) fn extract_result_text(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(c) = v.get("content").and_then(|c| c.as_str()) {
            return truncate_chars(c, MAX_RESULT_CHARS);
        }
    }
    truncate_chars(trimmed, MAX_RESULT_CHARS)
}

/// 构造插件工具全名 `ex__<plugin>__<tool>`。实现收敛到
/// [`crate::tools::catalog::external_full_name`]（唯一实现，两个来源共用）。
pub(crate) fn full_tool_name(plugin: &str, tool: &str) -> String {
    crate::tools::catalog::external_full_name(TOOL_PREFIX, plugin, TOOL_SEPARATOR, tool)
}

/// 拆开本命名空间的全名 → `(来源, 工具)`。实现收敛到
/// [`crate::tools::catalog::split_external_full_name`]（唯一实现，两个来源共用）。
pub(in crate::integrations::plugins) fn split_full_name(full: &str) -> Option<(String, String)> {
    crate::tools::catalog::split_external_full_name(full, TOOL_PREFIX, TOOL_SEPARATOR)
}
