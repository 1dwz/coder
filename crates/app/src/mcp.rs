//! MCP 客户端集成（仅客户端方向）：coder 作为 MCP client 连接外部 MCP server
//! （stdio 子进程 / streamable HTTP），把服务器暴露的工具注入 agent 循环
//! （工具全名 `<server>__<tool>`），工具调用转发到对应服务器。
//!
//! 配置：`<CODER_DATA_DIR>/mcp.json`（默认 `data/mcp.json`），格式与 pi / Claude Desktop 的
//! mcp.json 兼容：
//! ```json
//! { "mcpServers": {
//!   "ahk":    { "command": "node", "args": ["server.js"], "env": { "K": "V" }, "lifecycle": "lazy" },
//!   "github": { "url": "https://...", "headers": { "Authorization": "Bearer ..." } }
//! } }
//! ```
//! 每个 server 可选字段：`enabled`（默认 true）；`lifecycle`：`eager`（默认，启动时连接）/
//! `lazy`（首次任务执行前连接）；`requestTimeoutMs`（连接与工具调用超时，默认 30s/60s）。
//!
//! 容错：任一 server 连接失败只把该 server 标记为 Failed（记录原因），不阻塞 coder 启动；
//! 每次任务开始（`ensure_all_connected`）会对未连接的 server 重试连接。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientInfo, ContentBlock, ProtocolVersion};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// 工具全名分隔符：`<server>__<tool>`（双下划线，模型一眼可辨来源）。
pub const TOOL_SEPARATOR: &str = "__";

/// 连接超时（秒）：serve 握手/发现卡死时兜底退出，避免拖垮启动/任务。
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 工具调用超时（秒）：对齐内置 run_command 的默认上限。
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct McpConfigFile {
    #[serde(default)]
    mcp_servers: HashMap<String, McpServerConfig>,
}

/// 单个 MCP server 的配置（兼容 pi / Claude Desktop 的 mcp.json 字段）。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    /// stdio 子进程的可执行文件（与 `url` 二选一）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// stdio 子进程参数
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio 子进程环境变量（追加）
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// streamable HTTP 端点（与 `command` 二选一）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// HTTP 请求头（如 Authorization），随每个请求发送
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// 是否启用（默认 true；false 的 server 不连接也不暴露工具）
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// eager（启动连接，默认）| lazy（首次任务前连接）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    /// 连接与工具调用超时（毫秒；缺省回落 30s/60s）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_timeout_ms: Option<u64>,
    /// 兼容字段（当前未使用，仅解析容忍，避免 pi 配置里的 idleTimeout 被丢弃）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub idle_timeout: Option<u64>,
}

fn default_enabled() -> bool {
    true
}

impl McpServerConfig {
    /// 连接与工具调用超时
    fn timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms.unwrap_or(0).max(1_000))
    }

    fn connect_timeout(&self) -> Duration {
        let t = self.timeout();
        if t > Duration::from_millis(500) { t } else { DEFAULT_CONNECT_TIMEOUT }
    }

    fn call_timeout(&self) -> Duration {
        let t = self.timeout();
        if t > Duration::from_millis(500) { t } else { DEFAULT_CALL_TIMEOUT }
    }
}

// ---------------------------------------------------------------------------
// 运行时状态
// ---------------------------------------------------------------------------

/// MCP 客户端管理器：进程生命周期内持有全部 server 连接的运行时状态。
/// 线程安全：状态读写走 RwLock，工具调用在锁外进行（克隆 Arc 句柄）。
pub struct McpManager {
    data_dir: PathBuf,
    servers: RwLock<Vec<McpServer>>,
}

pub struct McpServer {
    pub name: String,
    pub config: McpServerConfig,
    pub status: McpStatus,
}

pub enum McpStatus {
    /// 尚未尝试连接（lazy 且未触发 / disabled 之外的初始化态）
    Idle,
    /// 正在连接（并发启动时短暂出现）
    Connecting,
    /// 已连接：持有保活句柄（Drop 即断开）与工具定义
    Connected {
        running: Arc<RunningService<rmcp::RoleClient, ClientInfo>>,
        tools: Vec<common::ToolDef>,
    },
    /// 连接失败（记录原因；后续任务会重试）
    Failed { error: String },
}

impl McpServer {
    fn is_connected(&self) -> bool {
        matches!(self.status, McpStatus::Connected { .. })
    }
}

impl McpManager {
    /// 加载 `data_dir/mcp.json`。配置缺失 → 空管理器；配置损坏 → 记录错误，空管理器（不阻塞服务启动）。
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("mcp.json");
        let mut servers = Vec::new();
        if path.is_file() {
            match std::fs::read_to_string(&path) {
                Ok(text) => match serde_json::from_str::<McpConfigFile>(&text) {
                    Ok(cfg) => {
                        for (name, config) in cfg.mcp_servers {
                            // 保留全部 server（含 disabled，供设置页启用开关找回），连接阶段过滤 enabled
                            tracing::info!(
                                server = %name,
                                lifecycle = config.lifecycle.as_deref().unwrap_or("eager"),
                                enabled = config.enabled,
                                "加载 MCP server 配置"
                            );
                            servers.push(McpServer {
                                name,
                                config,
                                status: McpStatus::Idle,
                            });
                        }
                    }
                    Err(e) => tracing::error!(path = %path.display(), "解析 mcp.json 失败: {e}"),
                },
                Err(e) => tracing::error!(path = %path.display(), "读取 mcp.json 失败: {e}"),
            }
        } else {
            tracing::info!(path = %path.display(), "未找到 mcp.json，MCP 工具集为空");
        }
        Self {
            data_dir: data_dir.to_path_buf(),
            servers: RwLock::new(servers),
        }
    }

    /// 启动时连接全部 eager server（并发），lazy 留待 ensure_all_connected。
    pub async fn connect_eager(&self) {
        let names: Vec<String> = self
            .servers
            .read()
            .await
            .iter()
            .filter(|s| s.config.enabled && s.config.lifecycle.as_deref() != Some("lazy"))
            .map(|s| s.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 尝试连接全部未连接的 server（任务开始时调用；lazy 首次触发 + eager 失败重试）。
    pub async fn ensure_all_connected(&self) {
        let names: Vec<String> = self
            .servers
            .read()
            .await
            .iter()
            .filter(|s| s.config.enabled && !s.is_connected())
            .map(|s| s.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 并发连接指定 server 列表（每个失败独立记录，互不影响）。
    async fn connect_many(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        // 逐个标记 Connecting（并发写锁内只改状态，不 await 网络）
        {
            let mut guard = self.servers.write().await;
            for s in guard.iter_mut() {
                if names.contains(&s.name) {
                    if !s.is_connected() {
                        s.status = McpStatus::Connecting;
                    }
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        for name in names {
            let name = name.clone();
            let cfg = {
                let guard = self.servers.read().await;
                guard
                    .iter()
                    .find(|s| s.name == *name)
                    .map(|s| s.config.clone())
            };
            let Some(cfg) = cfg else { continue };
            set.spawn(async move { (name.clone(), connect_server(&name, &cfg).await) });
        }
        while let Some(res) = set.join_next().await {
            match res {
                Ok((name, Ok((running, tools)))) => {
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
                        tracing::info!(server = %name, tools = tools.len(), "MCP server 已连接");
                        s.status = McpStatus::Connected {
                            running: Arc::new(running),
                            tools,
                        };
                    }
                }
                Ok((name, Err(error))) => {
                    tracing::error!(server = %name, "MCP server 连接失败: {error}");
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
                        s.status = McpStatus::Failed { error };
                    }
                }
                Err(e) => tracing::error!("MCP 连接任务 panic: {e}"),
            }
        }
    }

    /// 全部已连接 server 的工具定义（注入 agent 循环 schemas / 系统提示词）。
    pub async fn tool_defs(&self) -> Vec<common::ToolDef> {
        let guard = self.servers.read().await;
        guard
            .iter()
            .flat_map(|s| match &s.status {
                McpStatus::Connected { tools, .. } => tools.iter().cloned().collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// 已连接 server 的工具名列表（mock 模式 / 系统提示词工具清单用）。
    pub async fn tool_names(&self) -> Vec<String> {
        self.tool_defs().await.into_iter().map(|t| t.name).collect()
    }

    /// 按工具全名（`<server>__<tool>`）调用外部 MCP 工具。
    /// 返回 None 表示该名字不属于任何已连接 MCP server（调用方应回落内置工具）。
    pub async fn call_by_full_name(&self, full_name: &str, args: &serde_json::Value) -> Option<serde_json::Value> {
        let (server_name, tool) = split_full_name(full_name)?;
        let running = {
            let guard = self.servers.read().await;
            guard
                .iter()
                .find(|s| s.name == server_name)
                .and_then(|s| match &s.status {
                    McpStatus::Connected { running, .. } => Some(running.clone()),
                    _ => None,
                })
        };
        let Some(running) = running else {
            return Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP server `{server_name}` 未连接或已断开"),
                "mcp": { "server": server_name, "tool": tool },
            }));
        };
        let cfg_timeout = {
            let guard = self.servers.read().await;
            guard
                .iter()
                .find(|s| s.name == server_name)
                .map(|s| s.config.call_timeout())
                .unwrap_or(DEFAULT_CALL_TIMEOUT)
        };
        // args 中的 cwd 是 coder 自己的执行隔离注入，不转发给外部 server
        let mut map = args.as_object().cloned().unwrap_or_default();
        map.remove("cwd");
        let params = CallToolRequestParams::new(tool.to_string()).with_arguments(map);
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(cfg_timeout, running.call_tool(params)).await;
        match result {
            Ok(Ok(res)) => {
                let mut v = result_to_json(&server_name, &tool, res);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "duration_ms".into(),
                        serde_json::json!(started.elapsed().as_millis() as u64),
                    );
                }
                Some(v)
            }
            Ok(Err(e)) => Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP 工具调用失败: {e}"),
                "mcp": { "server": server_name, "tool": tool },
            })),
            Err(_) => Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP 工具调用超时（>{}s）", cfg_timeout.as_secs()),
                "mcp": { "server": server_name, "tool": tool },
            })),
        }
    }

    /// server 状态（/api/mcp/servers 与前端展示）。
    pub async fn status(&self) -> Vec<serde_json::Value> {
        let guard = self.servers.read().await;
        guard
            .iter()
            .map(|s| {
                let (status, error, tools) = match &s.status {
                    McpStatus::Idle => ("idle", None, Vec::new()),
                    McpStatus::Connecting => ("connecting", None, Vec::new()),
                    McpStatus::Connected { tools, .. } => {
                        ("connected", None, tools.iter().map(|t| t.name.clone()).collect())
                    }
                    McpStatus::Failed { error } => ("failed", Some(error.clone()), Vec::new()),
                };
                serde_json::json!({
                    "name": s.name,
                    "transport": if s.config.url.is_some() { "http" } else { "stdio" },
                    "lifecycle": s.config.lifecycle.as_deref().unwrap_or("eager"),
                    "enabled": s.config.enabled,
                    "status": status,
                    "error": error,
                    "tools": tools,
                })
            })
            .collect()
    }

    /// 断开指定 server（Connected → Idle；drop running 句柄即关闭子进程 / HTTP 连接）。
    /// 返回是否找到该 server。
    pub async fn disconnect(&self, name: &str) -> bool {
        let mut guard = self.servers.write().await;
        if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
            s.status = McpStatus::Idle;
            tracing::info!(server = %name, "MCP server 已断开");
            true
        } else {
            false
        }
    }

    /// 断开并立即重连指定 server（设置页「重连」按钮）。
    pub async fn reconnect(&self, name: &str) {
        self.disconnect(name).await;
        self.connect_many(&[name.to_string()]).await;
    }

    /// 重连单个 server 并返回**可展示的结构化结果**（供 `mcp_reconnect` 工具返回）。
    /// 成功：`{ok: true, name, status: "connected", tools: [...], tools_count}`；
    /// 失败：`{ok: false, name, error}`（status 仍为 idle/failed）。
    pub async fn reconnect_status(&self, name: &str) -> serde_json::Value {
        self.reconnect(name).await;
        let guard = self.servers.read().await;
        let Some(s) = guard.iter().find(|s| s.name == name) else {
            return serde_json::json!({ "ok": false, "name": name, "error": format!("未找到 MCP server `{name}`") });
        };
        match &s.status {
            McpStatus::Connected { tools, .. } => {
                let names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
                serde_json::json!({
                    "ok": true, "name": name, "status": "connected",
                    "tools": names, "tools_count": names.len(),
                })
            }
            McpStatus::Failed { error } => {
                serde_json::json!({ "ok": false, "name": name, "status": "failed", "error": error })
            }
            _ => serde_json::json!({ "ok": false, "name": name, "status": "idle", "error": "连接未建立（lazy 未触发或已断开）" }),
        }
    }

    /// 启用/禁用 server：更新内存配置 → 写回 mcp.json → 禁用则断开、启用则立即连接。
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        {
            let mut guard = self.servers.write().await;
            let Some(s) = guard.iter_mut().find(|s| s.name == name) else {
                return Err(format!("未找到 MCP server `{name}`"));
            };
            s.config.enabled = enabled;
            if !enabled {
                s.status = McpStatus::Idle;
            }
        }
        self.persist_config().await.map_err(|e| format!("写回 mcp.json 失败: {e}"))?;
        if enabled {
            tracing::info!(server = %name, "MCP server 已启用，立即连接");
            self.connect_many(&[name.to_string()]).await;
        } else {
            tracing::info!(server = %name, "MCP server 已禁用");
        }
        Ok(())
    }

    /// 把当前内存配置写回 `mcp.json`（保持与 pi / Claude Desktop 兼容的 camelCase 格式）。
    async fn persist_config(&self) -> anyhow::Result<()> {
        let guard = self.servers.read().await;
        let cfg = McpConfigFile {
            mcp_servers: guard
                .iter()
                .map(|s| (s.name.clone(), s.config.clone()))
                .collect(),
        };
        let json = serde_json::to_string_pretty(&cfg)?;
        let path = self.data_dir.join("mcp.json");
        std::fs::write(&path, json)?;
        Ok(())
    }

    /// 配置文件路径（供日志/调试）。
    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("mcp.json")
    }
}

// ---------------------------------------------------------------------------
// 连接与工具
// ---------------------------------------------------------------------------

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
        let transport = TokioChildProcess::new(cmd)
            .map_err(|e| format!("启动子进程 {command} 失败: {e}"))?;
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
) -> Result<RunningService<rmcp::RoleClient, ClientInfo>, String> {
    let connect = async {
        match transport {
            Transport::Child(t) => {
                ClientInfo::default().serve_with_lifecycle(t, lifecycle).await
            }
            Transport::Http(t) => {
                ClientInfo::default().serve_with_lifecycle(t, lifecycle).await
            }
        }
    };
    tokio::time::timeout(cfg.connect_timeout(), connect)
        .await
        .map_err(|_| format!("连接超时（>{}s）", cfg.connect_timeout().as_secs()))?
        .map_err(|e| format!("握手失败: {e}"))
}

/// 建立到单个 server 的连接并拉取工具列表。
/// 返回 (running service, 工具定义)；失败返回可展示的错误字符串。
async fn connect_server(
    name: &str,
    cfg: &McpServerConfig,
) -> Result<(RunningService<rmcp::RoleClient, ClientInfo>, Vec<common::ToolDef>), String> {
    // 1. 握手。双重策略（兼容全部 server）
    //    - 首选 Auto：现代 server 走 server/discover；legacy server（discover 返回 JSON-RPC 错误）自动回落 initialize；
    //    - 个别老 server 在 discover 阶段直接断连（rmcp Auto 不回落这类 transport 错误）→ 二级回退纯 Initialize（标准握手，兼容一切）。
    let auto = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::LATEST, ProtocolVersion::V_2025_11_25],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    };
    let running = match serve_with_timeout(cfg, build_transport(cfg)?, auto).await {
        Ok(r) => r,
        Err(auto_err) => {
            tracing::debug!(server = %name, "Auto 握手失败，回退 Initialize: {auto_err}");
            match serve_with_timeout(cfg, build_transport(cfg)?, ClientLifecycleMode::Initialize).await {
                Ok(r) => r,
                Err(init_err) => {
                    return Err(format!(
                        "握手失败（Auto: {auto_err}；Initialize 回退: {init_err}）"
                    ))
                }
            }
        }
    };

    // 2. 拉取工具列表（翻页）
    let tools = running
        .list_all_tools()
        .await
        .map_err(|e| format!("list_all_tools 失败: {e}"))?;

    let defs: Vec<common::ToolDef> = tools
        .into_iter()
        .map(|t| {
            let tool_name = t.name.to_string();
            let full = format!("{name}{TOOL_SEPARATOR}{tool_name}");
            let desc = t.description.clone().unwrap_or_default().to_string();
            let desc_owned = if desc.is_empty() {
                format!("MCP 工具（来自 server `{name}`）")
            } else {
                format!("[MCP {name}] {desc}")
            };
            common::ToolDef {
                name: full,
                description: desc_owned,
                parameters: t.schema_as_json_value(),
            }
        })
        .collect();
    Ok((running, defs))
}

/// 拆分工具全名 `<server>__<tool>`。server 名不含分隔符时按首个分隔符切分。
fn split_full_name(full: &str) -> Option<(String, String)> {
    let idx = full.find(TOOL_SEPARATOR)?;
    let server = full[..idx].to_string();
    let tool = full[idx + TOOL_SEPARATOR.len()..].to_string();
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

/// 把 MCP 工具结果转成 coder 统一的 {ok, output, ...} JSON：
/// - 文本块按顺序拼接为 output；图片/音频给占位说明（不把 base64 大块灌给 LLM）；
/// - structured_content（2026-07-28 结构化结果）原样附上，output 为空时兜底展示。
fn result_to_json(server: &str, tool: &str, r: CallToolResult) -> serde_json::Value {
    let is_error = r.is_error.unwrap_or(false);
    let mut texts = Vec::new();
    for block in &r.content {
        match block {
            ContentBlock::Text(t) => texts.push(t.text.clone()),
            ContentBlock::Image(img) => texts.push(format!(
                "[图片 {}，base64 {} 字节]",
                img.mime_type,
                img.data.len()
            )),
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
    if let Some(sc) = &r.structured_content {
        if output.is_empty() {
            output = sc.to_string();
            v["output"] = serde_json::Value::String(output);
        }
        v["structured_content"] = sc.clone();
    }
    v
}

/// Windows shim（*.cmd / *.bat）需经 cmd /c 包装才能正常 spawn。
fn is_cmd_shim(command: &str) -> bool {
    let lower = command.to_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{CallToolResult, ContentBlock, TextContent};

    #[test]
    fn split_full_name_parses_separator() {
        assert_eq!(
            split_full_name("github__get_me"),
            Some(("github".into(), "get_me".into()))
        );
        assert_eq!(split_full_name("no_separator"), None);
        assert_eq!(split_full_name("__empty_server"), None);
        assert_eq!(split_full_name("server__"), None);
        // 工具名自身可含下划线：只按首个分隔符切
        assert_eq!(
            split_full_name("ahk__ahk_check_syntax"),
            Some(("ahk".into(), "ahk_check_syntax".into()))
        );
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
        assert_eq!(gh.url.as_deref(), Some("https://api.githubcopilot.com/mcp/"));
        assert_eq!(gh.headers.get("Authorization").map(String::as_str), Some("Bearer x"));
    }

    #[tokio::test]
    async fn reconnect_status_unknown_server_returns_error() {
        // 未知 server：不触网，直接返回 ok:false + error，供 mcp_reconnect 工具如实回报
        let dir = std::env::temp_dir().join(format!("coder-mcp-reconn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mcp.json"), r#"{ "mcpServers": {} }"#).unwrap();
        let mgr = McpManager::load(&dir);
        let r = mgr.reconnect_status("不存在").await;
        assert_eq!(r.get("ok").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(r.get("name").and_then(|v| v.as_str()), Some("不存在"));
        assert!(r.get("error").and_then(|v| v.as_str()).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}