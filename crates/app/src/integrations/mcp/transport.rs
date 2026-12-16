//! 传输与协议细节：建传输、连接握手、结果折算
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{run_with_timeout, McpServerConfig, TOOL_PREFIX, TOOL_SEPARATOR};

use http::{HeaderName, HeaderValue};
use rmcp::model::{CallToolResult, ClientConfig, ContentBlock, ProtocolVersion};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use std::collections::HashMap;
/// 按配置构建 transport（stdio 子进程 / streamable HTTP）。
enum Transport {
    Child(TokioChildProcess),
    Http(StreamableHttpClientTransport<reqwest::Client>),
}

fn build_transport(cfg: &McpServerConfig) -> Result<Transport, String> {
    if let Some(url) = cfg.url.as_deref() {
        if url.trim().is_empty() {
            return Err("url 为空".into());
        }
        let mut headers: HashMap<HeaderName, HeaderValue> = HashMap::new();
        for (k, v) in &cfg.headers {
            match (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                (Ok(k), Ok(v)) => {
                    headers.insert(k, v);
                }
                _ => {
                    tracing::warn!(header = %k, "忽略无效的 header（名称或值不合法）");
                }
            }
        }
        let transport = StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).custom_headers(headers),
        );
        Ok(Transport::Http(transport))
    } else if let Some(command) = cfg.command.as_deref() {
        if command.trim().is_empty() {
            return Err("command 为空".into());
        }
        // Windows shim（npx.cmd / *.bat）：经 cmd /c 包装才可 spawn
        let mut cmd = if is_cmd_shim(command) {
            let mut c = tokio::process::Command::new("cmd");
            c.arg("/c").arg(command);
            c
        } else {
            tokio::process::Command::new(command)
        };
        cmd.args(&cfg.args);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        let transport =
            TokioChildProcess::new(cmd).map_err(|e| format!("启动子进程 {command} 失败: {e}"))?;
        Ok(Transport::Child(transport))
    } else {
        Err("配置缺少 command 或 url".into())
    }
}

/// 以指定生命周期模式握手（带连接超时）。
async fn serve_with_timeout(
    cfg: &McpServerConfig,
    transport: Transport,
    lifecycle: ClientLifecycleMode,
) -> Result<RunningService<rmcp::RoleClient, ClientConfig>, String> {
    let connect = async {
        match transport {
            Transport::Child(t) => {
                ClientConfig::default()
                    .serve_with_lifecycle(t, lifecycle)
                    .await
            }
            Transport::Http(t) => {
                ClientConfig::default()
                    .serve_with_lifecycle(t, lifecycle)
                    .await
            }
        }
    };
    run_with_timeout(cfg.connect_timeout(), connect)
        .await
        .map_err(|d| format!("连接超时（>{}s）", d.as_secs()))?
        .map_err(|e| format!("握手失败: {e}"))
}

/// 建立到单个 server 的连接并拉取工具列表。
/// 返回 (running service, 工具定义)；失败返回可展示的错误字符串。
pub(in crate::integrations::mcp) async fn connect_server(
    name: &str,
    cfg: &McpServerConfig,
) -> Result<
    (
        RunningService<rmcp::RoleClient, ClientConfig>,
        Vec<crate::contracts::ToolDef>,
    ),
    String,
> {
    // 1. 握手。双重策略（兼容全部 server）。rmcp 的 Auto 模式会先用比 server 更新的协议版本
    //    （如 2025-11-25）探测，旧版 SDK 会因此直接断连——本机 web server（Python `mcp` 包）
    //    实测即打印 “31 validation errors for ClientRequest / input_value='server/discover'” 后关闭连接。
    //    - 首选 Auto：现代 server 走 server/discover；legacy server（discover 返回 JSON-RPC 错误）自动回落 initialize；
    //    - 该断连是 transport 层错误，Auto 不会回落 → 二级回退纯 Initialize（标准握手，兼容一切）。
    let auto = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::LATEST, ProtocolVersion::V_2025_11_25],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    };
    let running = match serve_with_timeout(cfg, build_transport(cfg)?, auto).await {
        Ok(r) => r,
        Err(auto_err) => {
            tracing::debug!(server = %name, "Auto 握手失败，回退 Initialize: {auto_err}");
            match serve_with_timeout(cfg, build_transport(cfg)?, ClientLifecycleMode::Initialize)
                .await
            {
                Ok(r) => r,
                Err(init_err) => {
                    return Err(format!(
                        "握手失败（Auto: {auto_err}；Initialize 回退: {init_err}）"
                    ))
                }
            }
        }
    };

    // 2. 拉取工具列表（翻页）。必须与握手同口径加超时：server 响应握手但 tools/list
    // 挂起时，无超时会让 connect_many 永久阻塞，进而卡住每轮任务开始的 ensure_eager_connected。
    let tools = run_with_timeout(cfg.connect_timeout(), running.list_all_tools())
        .await
        .map_err(|d| format!("list_all_tools 超时（>{}s）", d.as_secs()))?
        .map_err(|e| format!("list_all_tools 失败: {e}"))?;

    let defs: Vec<crate::contracts::ToolDef> = tools
        .into_iter()
        .map(|t| {
            let tool_name = t.name.to_string();
            let full = full_tool_name(name, &tool_name);
            let desc = t.description.clone().unwrap_or_default().to_string();
            let desc_owned = if desc.is_empty() {
                format!("MCP 工具（来自 server `{name}`）")
            } else {
                format!("[MCP {name}] {desc}")
            };
            crate::contracts::ToolDef {
                name: full,
                description: desc_owned,
                parameters: t.schema_as_json_value(),
            }
        })
        .collect();
    Ok((running, defs))
}

/// 构造 MCP 工具全名 `mcp__<server>__<tool>`。实现收敛到
/// [`crate::tools::catalog::external_full_name`]（唯一实现，两个来源共用）。
pub(crate) fn full_tool_name(server: &str, tool: &str) -> String {
    crate::tools::catalog::external_full_name(TOOL_PREFIX, server, TOOL_SEPARATOR, tool)
}

/// 拆开本命名空间的全名 → `(来源, 工具)`。实现收敛到
/// [`crate::tools::catalog::split_external_full_name`]（唯一实现，两个来源共用）。
pub(in crate::integrations::mcp) fn split_full_name(full: &str) -> Option<(String, String)> {
    crate::tools::catalog::split_external_full_name(full, TOOL_PREFIX, TOOL_SEPARATOR)
}

/// 把 MCP 工具结果转成 coder 统一的 {ok, output, ...} JSON：
/// - 文本块按顺序拼接为 output；
/// - **图片块进 `images` 字段**（`[{mime, data}]`，data 为 base64），由 agent 循环转成
///   真正的多模态输入投喂模型；
/// - 音频块给占位说明（不做透传：上游多模态输入没有音频这一路）；
/// - structured_content（2026-07-28 结构化结果）原样附上，output 为空时兜底展示。
///
/// # 为什么图片必须透传而不是留在文本里
///
/// 此前这里写的是 `"[图片 {}，base64 {} 字节]"` —— 模型收到的只有一句「有这么一张图」，
/// **拿不到像素**。视觉类 MCP server（截图、看图、浏览器自动化）因此完全不可用：
/// 工具成功返回，模型却只能凭空猜测图里有什么，然后据此写代码。
///
/// 透传路径已经现成：agent 的 `persist_tool_results` 会把结果 JSON 里的 `images` 摘出来，
/// 在整批 tool 结果之后补一条 user 消息作为多模态输入（`read_file` 读图走的就是这条路）。
/// 这里只要按同一个键名填进去即可，不需要在 MCP 层另造一套。
///
/// base64 **不进** `output`：那会让同一份图片数据在 `messages.tool_result` 里再存一遍
/// （单张全屏截图 base64 实测约 4.98 MB），库体积与请求体积都会爆炸。
pub(in crate::integrations::mcp) fn result_to_json(
    server: &str,
    tool: &str,
    r: CallToolResult,
) -> serde_json::Value {
    let is_error = r.is_error.unwrap_or(false);
    let mut texts = Vec::new();
    let mut images: Vec<crate::contracts::ImagePart> = Vec::new();
    for block in &r.content {
        match block {
            ContentBlock::Text(t) => texts.push(t.text.clone()),
            ContentBlock::Image(img) => {
                // 错误结果不携带图片：与 `read_file` 同口径（报错时不塞视觉输入，
                // 否则模型会把一张无关图当成「工具的输出」去解读）。
                if !is_error {
                    images.push(crate::contracts::ImagePart {
                        mime: img.mime_type.clone(),
                        data: img.data.clone(),
                    });
                }
                // 文本里仍留一句说明：模型靠它知道「这张图是哪个工具给的」，
                // 且图片被回收后历史里还剩可读的上下文。
                texts.push(format!(
                    "[图片 {}，已作为多模态输入附在随后的消息中]",
                    img.mime_type
                ));
            }
            ContentBlock::Audio(a) => texts.push(format!(
                "[音频 {}，base64 {} 字节]",
                a.mime_type,
                a.data.len()
            )),
            ContentBlock::Resource(res) => texts.push(res.get_text()),
            ContentBlock::ResourceLink(link) => {
                texts.push(format!("[资源链接] {}", link.uri));
            }
            // ContentBlock 为 non-exhaustive：保留通配分支以兼容未来新增内容块类型
            _ => {}
        }
    }
    let mut output = texts.join("\n");
    let mut v = serde_json::json!({
        "ok": !is_error,
        "output": output,
        "mcp": { "server": server, "tool": tool, "is_error": is_error },
    });
    // 空数组不写：`images` 是「有图」的唯一信号，无图路径的 JSON 形状保持逐字节不变
    // （否则所有 MCP 调用的结果文本都会多一个 `"images": []`，改动面远大于收益）。
    if !images.is_empty() {
        v["images"] = serde_json::to_value(&images).unwrap_or(serde_json::Value::Null);
    }
    if let Some(sc) = &r.structured_content {
        if output.is_empty() {
            output = sc.to_string();
            v["output"] = serde_json::Value::String(output);
        }
        v["structured_content"] = sc.clone();
    }
    v
}

/// 剥离 coder 注入的私有参数（不属于 MCP 工具真实入参），返回可直接转发的参数 map。
///
/// **纵深防御**：正常路径下 args 已不含任何私有键——agent 循环只构造 `tools::ToolContext`
/// （cwd/vision 走带外通道给内置工具），从不写入 args（见 `crates/app/src/tools/mod.rs`）。
/// 此函数作为最后一道保险：任何 coder 私有键都不应转发给外部 server（否则被其 `.strict()` schema 拒收）。
pub(in crate::integrations::mcp) fn strip_private_args(
    args: &serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = args.as_object().cloned().unwrap_or_default();
    map.remove("cwd");
    map.remove("_vision");
    map
}

/// Windows shim（*.cmd / *.bat）需经 cmd /c 包装才能正常 spawn。
pub(in crate::integrations::mcp) fn is_cmd_shim(command: &str) -> bool {
    let lower = command.to_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}
