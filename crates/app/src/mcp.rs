//! MCP 客户端集成（仅客户端方向）：coder 作为 MCP client 连接外部 MCP server
//! （stdio 子进程 / streamable HTTP），把服务器暴露的工具注入 agent 循环
//! （工具全名 `mcp__<server>__<tool>`，即前缀 `mcp__` + server 名 + `__` + tool 名），
//! 工具调用转发到对应服务器。
//!
//! # 配置来源（两处，项目级覆盖同名的全局条目）
//!
//! ```text
//! <数据目录>/mcp.json            全局配置（%APPDATA%\coder\mcp.json，兜底）
//! <项目根>/.coder/mcp.json       项目级配置（优先）
//! ```
//!
//! 项目根由 [`crate::paths::project_dir`] 解析（`CODER_PROJECT_DIR` 或进程工作目录）。
//! 两处格式相同（与 pi / Claude Desktop 的 mcp.json 兼容）：
//! ```json
//! { "mcpServers": {
//!   "ahk":    { "command": "node", "args": ["server.js"], "env": { "K": "V" }, "lifecycle": "lazy" },
//!   "github": { "url": "https://...", "headers": { "Authorization": "Bearer ..." } }
//! } }
//! ```
//! 每个 server 可选字段：`enabled`（默认 true）；`lifecycle`：`eager`（默认，启动时连接）/
//! `lazy`（首次任务执行前连接）；`requestTimeoutMs`（连接与工具调用超时，默认 30s/60s）。
//!
//! # 热重载（文件监测）
//!
//! 进程启动后 [`McpManager::reload_if_changed`] 由周期任务（`main.rs::spawn_mcp_watch`）
//! 调用：比较两个配置文件的指纹（存在性 + mtime + 大小），一旦变化即重读并**差量对账**
//! （新增 / 删除 / 改动 / 不变四类分别处理）。因此外部新增/编辑/恢复 `mcp.json` 后
//! 无需重启进程即可生效——文件丢失后重新写回也能被自动找回。
//!
//! 容错：任一 server 连接失败只把该 server 标记为 Failed（记录原因），不阻塞 coder 启动；
//! 每次任务开始（`ensure_all_connected`）会对未连接的 server 重试连接。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientInfo, ContentBlock, ProtocolVersion,
};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// 工具全名分隔符（server 与 tool 之间）。
pub const TOOL_SEPARATOR: &str = "__";

/// MCP 工具全名命名空间前缀：`mcp__<server>__<tool>`。
///
/// 与插件（[`crate::plugins`]）的 `ex__` 前缀互不重叠——否则同名 MCP server 与插件
/// （例如都叫 `github`）会产出完全相同的工具名，上游以 400
/// `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。
pub const TOOL_PREFIX: &str = "mcp__";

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

/// 配置条目的来源（决定该 server 的写回文件，与「项目覆盖全局」的展示口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigSource {
    /// `<数据目录>/mcp.json`
    Global,
    /// `<项目根>/.coder/mcp.json`
    Project,
}

impl ConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ConfigSource::Global => "global",
            ConfigSource::Project => "project",
        }
    }
}

/// 单个配置文件的指纹：`None` = 文件不存在（“从未有过”与“刚被删除”都可区分）。
///
/// 用（mtime, 大小）而非内容 hash：只需发现「变过」而不需知道「变了什么」，
/// 且每轮轮询都很廉价（一次 `metadata` 调用，不读盘）。Windows 下 `mtime` 分辨率为
/// 100ns，进程每 5 秒轮询一次，不会漏掉人手动保存的变更。
type FileFingerprint = Option<(std::time::SystemTime, u64)>;

/// 两个配置文件的指纹快照。固定长度，不随运行时间增长。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Fingerprints {
    global: FileFingerprint,
    project: FileFingerprint,
}

fn fingerprint_of(path: &Path) -> FileFingerprint {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

/// 用（mtime, 大小）比较两个配置文件是否与上次读到的一致。
fn read_fingerprints(global: &Path, project: &Path) -> Fingerprints {
    Fingerprints {
        global: fingerprint_of(global),
        project: fingerprint_of(project),
    }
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
    /// 连接与工具调用超时。未配置时返回 `None`（由调用方分别取连接/调用默认值）。
    ///
    /// 旧实现把缺省值兜成 `max(1_000ms)`，于是下游 `if t > 500ms` 恒为真，
    /// [`DEFAULT_CONNECT_TIMEOUT`] / [`DEFAULT_CALL_TIMEOUT`] 永远不生效，
    /// 未配置的 server 实际只有 1s 超时预算——连接稍慢即被判定失败。
    fn timeout(&self) -> Option<Duration> {
        self.request_timeout_ms
            .map(|ms| Duration::from_millis(ms.max(1)))
    }

    fn connect_timeout(&self) -> Duration {
        self.timeout().unwrap_or(DEFAULT_CONNECT_TIMEOUT)
    }

    fn call_timeout(&self) -> Duration {
        self.timeout().unwrap_or(DEFAULT_CALL_TIMEOUT)
    }
}

// ---------------------------------------------------------------------------
// 运行时状态
// ---------------------------------------------------------------------------

/// MCP 客户端管理器：进程生命周期内持有全部 server 连接的运行时状态。
/// 线程安全：状态读写走 RwLock，工具调用在锁外进行（克隆 Arc 句柄）。
pub struct McpManager {
    /// 全局配置目录（`<数据目录>/mcp.json` 所在处）。
    data_dir: PathBuf,
    /// 项目根目录（`<项目根>/.coder/mcp.json` 所在处）。
    project_dir: PathBuf,
    servers: RwLock<Vec<McpServer>>,
    /// 上次读到的两文件指纹（热重载判据）；固定两个槽位，不随运行时间增长。
    fingerprints: Mutex<Fingerprints>,
}

pub struct McpServer {
    pub name: String,
    pub config: McpServerConfig,
    /// 该条目来自哪个配置文件（决定写回目标与展示来源）。
    pub source: ConfigSource,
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
    /// 加载全局配置（`data_dir/mcp.json`）与项目级配置（`<项目根>/.coder/mcp.json`），
    /// 后者同名覆盖前者。配置缺失 → 空条目；配置损坏 → 记录错误并忽略该文件（不阻塞服务启动）。
    pub fn load(data_dir: &Path) -> Self {
        Self::load_with_project(data_dir, &crate::paths::project_dir())
    }

    /// 同 [`McpManager::load`]，但显式指定项目根目录（测试/多实例用）。
    pub fn load_with_project(data_dir: &Path, project_dir: &Path) -> Self {
        let global = data_dir.join("mcp.json");
        let project = project_dir
            .join(crate::paths::PROJECT_CONFIG_DIR)
            .join("mcp.json");
        let servers = build_servers(&global, &project);
        let fingerprints = read_fingerprints(&global, &project);
        Self {
            data_dir: data_dir.to_path_buf(),
            project_dir: project_dir.to_path_buf(),
            servers: RwLock::new(servers),
            fingerprints: Mutex::new(fingerprints),
        }
    }

    /// 全局配置文件路径（`<数据目录>/mcp.json`）。
    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("mcp.json")
    }

    /// 项目级配置文件路径（`<项目根>/.coder/mcp.json`）。
    pub fn project_config_path(&self) -> PathBuf {
        self.project_dir
            .join(crate::paths::PROJECT_CONFIG_DIR)
            .join("mcp.json")
    }

    /// 两个配置文件路径（全局、项目），供前端展示与日志。
    pub fn config_paths(&self) -> (PathBuf, PathBuf) {
        (self.config_path(), self.project_config_path())
    }

    /// 文件监测：比较两个配置文件的指纹，变化则重读并**差量对账**。
    ///
    /// 返回 `Some(ReloadOutcome)` 表示确实发生了重载（即使条目无变化，如仅格式变动），
    /// `None` 表示文件未变化（绝大多数轮次走此路径，仅两次 `metadata` 调用）。
    ///
    /// 对账规则（以重读后的文件为准，内存为差量）：
    /// - 新增的 server → 加入并（enabled 时）连接；
    /// - 删除的 server → 移除（drop 连接句柄即断开子进程 / HTTP）；
    /// - 配置变更（比较序列化后的条目）→ 保留名称，更新配置并重连；
    /// - 配置未变 → 保留现有连接状态，不做任何多余重连。
    ///
    /// 这是「外部改/恢复 `mcp.json` 无需重启」的实现基础，也是 7x24 不重启下
    /// 配置漂移的自愈路径。
    pub async fn reload_if_changed(&self) -> Option<ReloadOutcome> {
        let (global, project) = self.config_paths();
        let current = read_fingerprints(&global, &project);
        {
            let known = self.fingerprints.lock().unwrap_or_else(|e| e.into_inner());
            if *known == current {
                return None;
            }
        }
        Some(self.reload().await)
    }

    /// 无条件重读两配置文件并对账（不受指纹限制）。供手动重载 API 使用。
    pub async fn reload(&self) -> ReloadOutcome {
        let (global, project) = self.config_paths();
        let desired = build_servers(&global, &project);
        let outcome = self.reconcile(desired).await;
        // 无论对账结果如何都要刷新指纹：否则文件一致不变时会每轮重复重载。
        let fresh = read_fingerprints(&global, &project);
        *self.fingerprints.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
        outcome
    }

    /// 把当前内存条目对账到 `desired`（重读后的文件视图）。返回变更摘要。
    ///
    /// 需要连接的 server 名在锁外统一 `connect_many`，避免持锁等待网络。
    async fn reconcile(&self, desired: Vec<McpServer>) -> ReloadOutcome {
        let mut added: Vec<String> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        let mut to_connect: Vec<String> = Vec::new();
        {
            let mut guard = self.servers.write().await;
            let mut next: Vec<McpServer> = Vec::with_capacity(desired.len());
            for want in desired {
                // 新增/变更后是否立即连接：仅 eager（默认）且 enabled 才连；lazy 留给
                // `ensure_all_connected` 在首个任务前触发——与启动路径同口径，
                // 否则一个 lazy server 会被重载提前拉起，偏离配置意图。
                let eager = want.config.enabled && want.config.lifecycle.as_deref() != Some("lazy");
                match guard.iter().position(|s| s.name == want.name) {
                    None => {
                        // 新增：直接进入 Idle，稍后按 eager 连接
                        let name = want.name.clone();
                        next.push(want);
                        added.push(name.clone());
                        if eager {
                            to_connect.push(name);
                        }
                    }
                    Some(idx) => {
                        let existing = guard.remove(idx);
                        // 比较配置是否变化（序列化口径；失败时保守视为变化以重连）
                        let same = config_eq(&existing.config, &want.config);
                        let name = want.name.clone();
                        if same && existing.source == want.source {
                            // 未变：保留活动连接（不断开、不重连）
                            next.push(existing);
                        } else {
                            // 变更：丢掉旧连接（drop 即断开），置 Idle 等待重连
                            next.push(McpServer {
                                name: name.clone(),
                                config: want.config,
                                source: want.source,
                                status: McpStatus::Idle,
                            });
                            changed.push(name.clone());
                            if eager {
                                to_connect.push(name);
                            }
                        }
                    }
                }
            }
            // 剩下的都是被文件删除的 server：drop 连接句柄即断开
            for s in guard.drain(..) {
                removed.push(s.name);
            }
            *guard = next;
        }
        if !to_connect.is_empty() {
            self.connect_many(&to_connect).await;
        }
        if !(added.is_empty() && changed.is_empty() && removed.is_empty()) {
            tracing::info!(
                added = added.len(),
                changed = changed.len(),
                removed = removed.len(),
                "MCP 配置热重载完成"
            );
        }
        ReloadOutcome {
            added,
            changed,
            removed,
        }
    }

    /// 启动时连接全部 eager server（并发），lazy 留待 ensure_all_connected.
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
                if names.contains(&s.name) && !s.is_connected() {
                    s.status = McpStatus::Connecting;
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        // 记录每个并发任务负责的 server 名：任务 panic/取消（join_next 返回 Err）时
        // 无法从 JoinError 取回名字，用 spawn 顺序下标反查，避免该 server 永久卡在 Connecting。
        let mut pending: Vec<String> = Vec::with_capacity(names.len());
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
            pending.push(name.clone());
            set.spawn(async move { (name.clone(), connect_server(&name, &cfg).await) });
        }
        // spawn 顺序 == pending 顺序，但 join_next 完成顺序任意；用 JoinSet 的
        // 任务返回值定位成功/失败，用「未被任何返回值认领的名字」定位 panic 的任务。
        let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok((name, Ok((running, tools)))) => {
                    claimed.insert(name.clone());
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
                    claimed.insert(name.clone());
                    tracing::error!(server = %name, "MCP server 连接失败: {error}");
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
                        s.status = McpStatus::Failed { error };
                    }
                }
                Err(e) => {
                    // 任务 panic/取消：从 pending 中挑一个尚未被认领的名字，标记为 Failed，
                    // 否则该 server 会永远停留在 Connecting（前端误导 + 无终态可重试）。
                    let orphan = pending.iter().find(|n| !claimed.contains(*n)).cloned();
                    match orphan {
                        Some(name) => {
                            claimed.insert(name.clone());
                            tracing::error!(server = %name, "MCP 连接任务 panic 或被取消: {e}");
                            let mut guard = self.servers.write().await;
                            if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
                                s.status = McpStatus::Failed {
                                    error: format!("连接任务异常终止: {e}"),
                                };
                            }
                        }
                        None => tracing::error!("MCP 连接任务 panic，但无法定位对应 server: {e}"),
                    }
                }
            }
        }
        // 收尾兜底：任何仍处于 Connecting 的目标 server（如任务 panic / spawn 后从未被 join 到）
        // 置为 Failed，保证状态机收敛到终态，杜绝「永久 connecting」。
        self.fail_stuck_connecting(names).await;
    }

    /// 收尾兜底：把 `names` 中仍停留在 `Connecting` 的 server 标记为 `Failed`。
    ///
    /// 独立成方法以便直接单测：无论并发连接任务以何种方式终结（Err 返回 / panic / 被取消），
    /// 只要状态机没收敛，这里都会兜住——这是「永不残留 connecting」不变量的最后保证。
    async fn fail_stuck_connecting(&self, names: &[String]) {
        let mut guard = self.servers.write().await;
        for s in guard.iter_mut() {
            if names.contains(&s.name) && matches!(s.status, McpStatus::Connecting) {
                tracing::error!(server = %s.name, "MCP 连接未返回结果，标记为失败");
                s.status = McpStatus::Failed {
                    error: "连接未返回结果（任务异常终止）".to_string(),
                };
            }
        }
    }

    /// 全部已连接 server 的工具定义（注入 agent 循环 schemas / 系统提示词）。
    pub async fn tool_defs(&self) -> Vec<common::ToolDef> {
        let guard = self.servers.read().await;
        guard
            .iter()
            .flat_map(|s| match &s.status {
                McpStatus::Connected { tools, .. } => tools.to_vec(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// 按工具全名（`mcp__<server>__<tool>`）调用外部 MCP 工具。
    ///
    /// 返回 `None` 表示**这个全名不归任何已配置的 MCP server 管**，调用方应回落内置工具分发。
    /// 关键区分：
    /// - server 名不在配置里 → `None`（否则会吞掉内置回落，让模型收到误导性的「服务器未连接」，
    ///   而真实原因往往是「工具名幻觉/不存在」）；
    /// - server 已配置但当前未连接 → `Some({ok:false, error:"未连接"})`，如实告知可重连；
    /// - server 已连接 → 转发调用，超时/失败都返回结构化结果。
    pub async fn call_by_full_name(
        &self,
        full_name: &str,
        args: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        let (server_name, tool) = split_full_name(full_name)?;
        // 先确认该 server 确实在配置中；不在则视为「不是 MCP 工具」→ None（回落内置）
        let (configured, running) = {
            let guard = self.servers.read().await;
            match guard.iter().find(|s| s.name == server_name) {
                None => (false, None),
                Some(s) => (
                    true,
                    match &s.status {
                        McpStatus::Connected { running, .. } => Some(running.clone()),
                        _ => None,
                    },
                ),
            }
        };
        if !configured {
            tracing::debug!(
                tool = %full_name,
                server = %server_name,
                "工具全名不属于任何已配置 MCP server，回落内置工具分发"
            );
            return None;
        }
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
        // args 原样来自模型（agent 循环**不再**注入任何 coder 私有键——见 tools::ToolContext：
        // cwd/vision 走带外上下文，只给内置工具，从不进 args）。`strip_private_args` 是**纵深防御**：
        // 万一将来有人又在别处往 args 里塞私有键，也不会被转发给外部 server
        // （server 的 zod `.strict()` schema 会拒绝未知键，历史事故即 `unrecognized_keys: ["_vision"]`）。
        let map = strip_private_args(args);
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
                    McpStatus::Connected { tools, .. } => (
                        "connected",
                        None,
                        tools.iter().map(|t| t.name.clone()).collect(),
                    ),
                    McpStatus::Failed { error } => ("failed", Some(error.clone()), Vec::new()),
                };
                serde_json::json!({
                    "name": s.name,
                    "transport": if s.config.url.is_some() { "http" } else { "stdio" },
                    "lifecycle": s.config.lifecycle.as_deref().unwrap_or("eager"),
                    "enabled": s.config.enabled,
                    "source": s.source.as_str(),
                    "status": status,
                    "error": error,
                    "tools": tools,
                })
            })
            .collect()
    }

    /// 健康自省用的 MCP 指标：(总数, 已连接, 未连接, 失败)。
    ///
    /// 供 `/api/health` 反映「MCP 活着但全不可用」这类半死状态——恒 `ok` 的裸状态
    /// 无法区分健康与僵死（见 7x24 服务器标准）。
    pub async fn health_stats(&self) -> (usize, usize, usize, usize) {
        let guard = self.servers.read().await;
        let total = guard.len();
        let connected = guard.iter().filter(|s| s.is_connected()).count();
        let failed = guard
            .iter()
            .filter(|s| matches!(s.status, McpStatus::Failed { .. }))
            .count();
        let idle = total - connected - failed;
        (total, connected, idle, failed)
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
            _ => {
                serde_json::json!({ "ok": false, "name": name, "status": "idle", "error": "连接未建立（lazy 未触发或已断开）" })
            }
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
        self.persist_config()
            .await
            .map_err(|e| format!("写回 mcp.json 失败: {e}"))?;
        if enabled {
            tracing::info!(server = %name, "MCP server 已启用，立即连接");
            self.connect_many(&[name.to_string()]).await;
        } else {
            tracing::info!(server = %name, "MCP server 已禁用");
        }
        Ok(())
    }

    /// 把当前内存配置写回其来源文件（保持与 pi / Claude Desktop 兼容的 camelCase 格式）。
    async fn persist_config(&self) -> anyhow::Result<()> {
        // 按来源分组：全局条目写回全局文件，项目条目写回项目文件。
        // 这样项目级配置不会被全局设置页的开关“拉平”到全局文件。
        let (global_cfg, project_cfg, project_path) = {
            let guard = self.servers.read().await;
            let mut g: HashMap<String, McpServerConfig> = HashMap::new();
            let mut p: HashMap<String, McpServerConfig> = HashMap::new();
            for s in guard.iter() {
                match s.source {
                    ConfigSource::Global => {
                        g.insert(s.name.clone(), s.config.clone());
                    }
                    ConfigSource::Project => {
                        p.insert(s.name.clone(), s.config.clone());
                    }
                }
            }
            (
                McpConfigFile { mcp_servers: g },
                McpConfigFile { mcp_servers: p },
                self.project_config_path(),
            )
        };
        // 仅当该来源有条目、或该文件原本就存在时才写回：避免凭空创建空的全局/项目 mcp.json
        // （例：只在项目级配置了 server 时，不能凭空在数据目录里造出一个空全局文件）。
        let global_path = self.config_path();
        if !global_cfg.mcp_servers.is_empty() || global_path.exists() {
            let global_json = serde_json::to_string_pretty(&global_cfg)?;
            crate::text::write_atomic(&global_path, &global_json)?;
        }
        if !project_cfg.mcp_servers.is_empty() || project_path.exists() {
            let project_json = serde_json::to_string_pretty(&project_cfg)?;
            crate::text::write_atomic(&project_path, &project_json)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 配置加载（全局 + 项目级）
// ---------------------------------------------------------------------------

/// 一次重载的变更摘要（供日志与 `/api/mcp/reload` 返回）。
#[derive(Debug, Default, Serialize)]
pub struct ReloadOutcome {
    /// 新增的 server 名
    pub added: Vec<String>,
    /// 配置变更并重连的 server 名
    pub changed: Vec<String>,
    /// 因文件删除而移除的 server 名
    pub removed: Vec<String>,
}

impl ReloadOutcome {
    /// 是否发生了实质变更（三组均空 = 仅文件指纹变化，条目无差异）。
    pub fn has_changes(&self) -> bool {
        !(self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty())
    }
}

/// 读取单个 mcp.json 并解析；不存在/为空/损坏均返回空表（仅 warn/error，不阻塞）。
///
/// 与 rules / identity / agents / skills 同一解码口径：mcp.json 可能被 Windows 记事本
/// 以 UTF-16LE（“Unicode”）或 UTF-8+BOM 保存——`read_to_string` 对前者直接 Err、
/// 对后者把 BOM 留给 serde_json 导致解析失败，**整个 MCP 配置被静默丢弃**。
fn read_config_file(path: &Path) -> HashMap<String, McpServerConfig> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(e) => {
            tracing::error!(path = %path.display(), "读取 mcp.json 失败: {e}");
            return HashMap::new();
        }
    };
    let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
    match serde_json::from_str::<McpConfigFile>(&text) {
        Ok(cfg) => cfg.mcp_servers,
        Err(e) => {
            tracing::error!(path = %path.display(), "解析 mcp.json 失败: {e}");
            HashMap::new()
        }
    }
}

/// 读取全局与项目级两份配置，合成为最终条目列表（项目级同名覆盖全局）。
///
/// 全局在前、项目在后：同名时项目条目**替换**全局条目（连同其 `source`），
/// 保证未在项目级声明的 server 仍取全局条目，与「项目优先、全局兜底」一致。
fn build_servers(global_path: &Path, project_path: &Path) -> Vec<McpServer> {
    let mut merged: HashMap<String, (McpServerConfig, ConfigSource)> = HashMap::new();
    for (name, config) in read_config_file(global_path) {
        merged.insert(name, (config, ConfigSource::Global));
    }
    for (name, config) in read_config_file(project_path) {
        merged.insert(name, (config, ConfigSource::Project));
    }
    let mut servers: Vec<McpServer> = merged
        .into_iter()
        .map(|(name, (config, source))| {
            tracing::info!(
                server = %name,
                source = source.as_str(),
                lifecycle = config.lifecycle.as_deref().unwrap_or("eager"),
                enabled = config.enabled,
                "加载 MCP server 配置"
            );
            McpServer {
                name,
                config,
                source,
                status: McpStatus::Idle,
            }
        })
        .collect();
    // 排序：确定性顺序，便于日志/展示稳定（HashMap 迭代顺序随机）
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    servers
}

/// 比较两份 server 配置是否等价（序列化口径）。
///
/// 用序列化而非 `PartialEq`：`McpServerConfig` 字段多且含 HashMap，序列化后比较
/// 一次即可覆盖全部字段，未来新增字段也不会遗漏；序列化失败时保守视为不等（触发重连）。
fn config_eq(a: &McpServerConfig, b: &McpServerConfig) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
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
) -> Result<RunningService<rmcp::RoleClient, ClientInfo>, String> {
    let connect = async {
        match transport {
            Transport::Child(t) => {
                ClientInfo::default()
                    .serve_with_lifecycle(t, lifecycle)
                    .await
            }
            Transport::Http(t) => {
                ClientInfo::default()
                    .serve_with_lifecycle(t, lifecycle)
                    .await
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
) -> Result<
    (
        RunningService<rmcp::RoleClient, ClientInfo>,
        Vec<common::ToolDef>,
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
    // 挂起时，无超时会让 connect_many 永久阻塞，进而卡住每轮任务开始的 ensure_all_connected。
    let tools = tokio::time::timeout(cfg.connect_timeout(), running.list_all_tools())
        .await
        .map_err(|_| format!("list_all_tools 超时（>{}s）", cfg.connect_timeout().as_secs()))?
        .map_err(|e| format!("list_all_tools 失败: {e}"))?;

    let defs: Vec<common::ToolDef> = tools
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
            common::ToolDef {
                name: full,
                description: desc_owned,
                parameters: t.schema_as_json_value(),
            }
        })
        .collect();
    Ok((running, defs))
}

/// 构造 MCP 工具全名 `mcp__<server>__<tool>`。
pub(crate) fn full_tool_name(server: &str, tool: &str) -> String {
    format!("{TOOL_PREFIX}{server}{TOOL_SEPARATOR}{tool}")
}

/// 拆分工具全名 `mcp__<server>__<tool>`。
///
/// 先剥离命名空间前缀 `mcp__`：不带该前缀的名字（插件 `ex__…` / 内置工具名 / 幻觉名）
/// 一律返回 None，交由调用方回落内置分发；再按**首个**分隔符切分，因此 server 名自身
/// 不可含 `__`（含则会被切短而找不到该 server），而 tool 名可以含 `__`。
fn split_full_name(full: &str) -> Option<(String, String)> {
    let rest = full.strip_prefix(TOOL_PREFIX)?;
    let idx = rest.find(TOOL_SEPARATOR)?;
    let server = rest[..idx].to_string();
    let tool = rest[idx + TOOL_SEPARATOR.len()..].to_string();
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

/// 剥离 coder 注入的私有参数（不属于 MCP 工具真实入参），返回可直接转发的参数 map。
///
/// **纵深防御**：正常路径下 args 已不含任何私有键——agent 循环只构造 `tools::ToolContext`
/// （cwd/vision 走带外通道给内置工具），从不写入 args（见 `crates/app/src/tools/mod.rs`）。
/// 此函数作为最后一道保险：任何 coder 私有键都不应转发给外部 server（否则被其 `.strict()` schema 拒收）。
fn strip_private_args(args: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    let mut map = args.as_object().cloned().unwrap_or_default();
    map.remove("cwd");
    map.remove("_vision");
    map
}

/// Windows shim（*.cmd / *.bat）需经 cmd /c 包装才能正常 spawn。
fn is_cmd_shim(command: &str) -> bool {
    let lower = command.to_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

#[cfg(test)]
mod tests {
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
}
