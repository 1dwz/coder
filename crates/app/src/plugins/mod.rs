//! 工具插件系统（HTTP 插件，仅客户端方向）：coder 通过 HTTP 连接外部**插件服务器**，
//! 把插件暴露的工具注入 agent 循环（工具全名 `ex__<plugin>__<tool>`，即前缀 `ex__`
//! + 插件名 + `__` + tool 名），调用转发到对应插件。
//!
//! 与 MCP 的关系：**独立子系统**。MCP 走 JSON-RPC 双工（rmcp），插件走**纯 REST 三端点**——
//! 任何语言只要能写 HTTP 即可实现插件，无需 JSON-RPC/SSE 协议栈。
//!
//! 配置：`<CODER_DATA_DIR>/plugins.json`（默认 `data/plugins.json`）：
//! ```json
//! { "plugins": [ { "name": "github", "url": "http://127.0.0.1:1234",
//!                  "vars": { "token": "ghp_xxx" } } ] }
//! ```
//! 每个插件字段：`name`（工具名前缀，必填）、`url`（插件根地址，必填）、
//! `vars`（可选；变量键值，如认证 token。**随每次请求经 body 信封 `_coder.vars` 主动注入**）、
//! `enabled`（默认 true）。
//!
//! 协议（插件必须实现）：
//! - `GET  <url>/manifest` → 插件身份 + 系统指令片段 + 工具清单 + **变量声明**（`vars` 数组，每项
//!   `{ name, label?, secret?, required?, default? }`——声明插件支持的变量，供设置页渲染表单）：
//!   `{ "name": "..." , "version": "..." , "instructions": "..." ,
//!      "vars": [ { "name": "token" , "label": "GitHub Token" , "secret": true } ],
//!      "tools": [ { "name": "..." , "description": "..." , "parameters": {JSON Schema} } ] }`
//!   `{ "name": "...", "version": "...", "instructions": "...",
//!      "tools": [ { "name": "...", "description": "...", "parameters": {JSON Schema} } ] }`
//! - `POST <url>/tools/<tool>/invoke` → body 即工具参数对象（**含 coder 主动注入的
//!   `_coder` 信封**，见下）；`200` + 响应体（纯文本，或 `{"content":"..."}`）为工具结果；
//!   非 2xx 时响应体作为错误消息回给模型。
//!
//! **coder 主动发送的上下文**（每次请求都带；模型不构造这些字段，由 coder 在发送前注入）：
//! - body 信封：`{ "_coder": { "session_id": "...", "cwd": "...", "vars": {...} },
//!   ...业务参数 }`——`vars` 为配置中的全部变量（如 `token`）。**同时向后兼容地
//!   继续发送请求头** `X-Coder-Session-Id` / `X-Coder-Cwd`（旧插件仍可读取会话上下文，
//!   变量请求头已移除）。注意 `_coder` 与 `vars` 二者均**不进 args**：`vars` 会被合并进
//!   业务参数顶层（模型可见并可直接使用，如 `token` 参数），`_coder` 仅作为机器可读信封。
//!
//! 容错：任一插件连接失败只把该插件标记为 Failed（记录原因），不阻塞 coder 启动，
//! 也不影响其它插件与内置工具；每次任务开始（`ensure_all_connected`）会对未连接的插件重试。

use crate::text::truncate_chars;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// 工具全名分隔符（plugin 与 tool 之间）。
pub const TOOL_SEPARATOR: &str = "__";

/// 插件工具全名命名空间前缀：`ex__<plugin>__<tool>`（`ex` = external）。
///
/// 与 MCP（[`crate::mcp`]）的 `mcp__` 前缀互不重叠——否则同名插件与 MCP server
/// （例如都叫 `github`）会产出完全相同的工具名，上游以 400
/// `the tool name is invalid or duplicated` 拒收。
pub const TOOL_PREFIX: &str = "ex__";

/// 连接超时（秒）：`GET /manifest` 卡死时兜底退出，避免拖垮启动/任务。
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 工具调用超时（秒）：对齐内置 run_command 的默认上限。
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 工具结果字符上限：插件返回超大响应时不撑爆上下文（超出截断并声明）。
const MAX_RESULT_CHARS: usize = 100_000;

/// 会话上下文请求头名（每次请求都发；由 coder 主动注入，模型不构造）。
const HEADER_SESSION_ID: &str = "X-Coder-Session-Id";
const HEADER_CWD: &str = "X-Coder-Cwd";

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginConfigFile {
    #[serde(default)]
    plugins: Vec<PluginConfig>,
}

/// 读取并解析 `<dir>/plugins.json` → 插件条目列表（全部 `Idle`）。
///
/// 缺失 / 损坏 / 编码异常都**不视为致命**：记录日志并返回空列表（不阻塞服务启动）。
/// 热重载与原启动路径共用本函数，保证两条路径的解析口径完全一致。
fn parse_plugins_file(path: &Path) -> Vec<Plugin> {
    if !path.is_file() {
        tracing::info!(path = %path.display(), "未找到 plugins.json，插件工具集为空");
        return Vec::new();
    }
    // 与 mcp.json / rules / identity / agents / skills 同一解码口径：plugins.json 可能
    // 被记事本以 UTF-16LE（“Unicode”）或 UTF-8+BOM 保存——`read_to_string` 对前者直接
    // Err、对后者把 BOM 留给 serde_json 解析失败，**整个插件配置被静默丢弃**（全部插件
    // 凭空消失，只留一行 error）。统一走 decode_file_bytes。
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::error!(path = %path.display(), "读取 plugins.json 失败: {e}");
            return Vec::new();
        }
    };
    let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
    let cfg: PluginConfigFile = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(path = %path.display(), "解析 plugins.json 失败: {e}");
            return Vec::new();
        }
    };
    let mut plugins: Vec<Plugin> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for config in cfg.plugins {
        // 名称校验：空 / 含分隔符 → 跳过（否则工具名无法正确切分）
        let name = config.name.trim().to_string();
        if name.is_empty() || name.contains(TOOL_SEPARATOR) {
            tracing::error!(
                name = %config.name,
                "插件名称非法（空或含 `{TOOL_SEPARATOR}`），已跳过"
            );
            continue;
        }
        if !seen.insert(name.clone()) {
            tracing::error!(name = %name, "插件名称重复，已跳过后者");
            continue;
        }
        // 日志只打 name/url，**绝不打印 vars**（可能含认证 token）
        tracing::info!(
            plugin = %name,
            url = %config.url,
            vars = config.vars.len(),
            enabled = config.enabled,
            "加载插件配置"
        );
        plugins.push(Plugin {
            config: PluginConfig { name, ..config },
            status: PluginStatus::Idle,
            generation: 0,
        });
    }
    plugins
}

/// 两个插件配置是否等价（用于热重载时判断「要不要重连」）。
///
/// 比较序列化后的 JSON：唯一实现见 [`crate::hot_reload::config_eq`]（与 MCP 共用）。
use crate::hot_reload::config_eq;

/// 热重载结果摘要（供日志与手动重载 API 返回）。
///
/// 唯一实现见 [`crate::hot_reload::ReloadOutcome`]（与 MCP 共用）。
pub use crate::hot_reload::ReloadOutcome;

/// 单个插件配置：只保留 `name` / `url` / `vars`（+ 启停开关）。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginConfig {
    /// 插件名（工具名中间段，全名 `ex__<name>__<tool>`；不得为空、不得含分隔符）
    pub name: String,
    /// 插件根地址（如 `http://127.0.0.1:1234`，不带头斜杠亦可）
    pub url: String,
    /// 变量（如认证 token）：随每次请求经 body 信封 `_coder.vars` 注入，**不进日志**。
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub vars: HashMap<String, String>,
    /// 是否启用（默认 true；false 的插件不连接也不暴露工具）
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

// ---------------------------------------------------------------------------
// manifest（插件返回的工具清单）
// ---------------------------------------------------------------------------

/// `GET /manifest` 的响应体。
///
/// `name` / `version` 当前无消费者（工具名前缀以配置的 `name` 为准，不取插件自述名）；
/// 保留是因为它们是 manifest 契约的一部分，且注入 system prompt 的指令段可能需要版本信息。
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct Manifest {
    /// 插件自述名称（仅展示用，不影响工具名——工具名前缀以配置的 `name` 为准）
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// **插件级系统指令片段**（描述「该怎么做」，注入 system prompt 的「工具插件」段）。
    /// 与每个工具的 `description`（描述「做什么」）分开。
    #[serde(default)]
    pub instructions: String,
    /// **插件声明的变量列表**（供设置页渲染变量表单；缺省 = 旧插件，回退自由键值行）。
    #[serde(default)]
    pub vars: Vec<ManifestVar>,
    #[serde(default)]
    pub tools: Vec<ManifestTool>,
}

/// manifest 中的单个工具定义。
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema 参数定义（OpenAI function-calling 格式）
    #[serde(default = "default_parameters")]
    pub parameters: serde_json::Value,
}

/// manifest 声明的**变量定义**（供设置页渲染「插件变量」表单）。
///
/// 对应配置 `vars` 中的键；`secret` 提示 UI 用掩码输入（值仍以明文持久化于 plugins.json）。
/// 兼容旧插件：该字段缺失时设置页回退为自由键值行。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestVar {
    /// 变量名（= 配置 `vars` 的键，也是 body 信封 `_coder.vars` 与业务参数顶层的键）
    pub name: String,
    /// 展示名（缺省回退为 `name` 本身）
    #[serde(default)]
    pub label: String,
    /// 是否敏感（如 token）：UI 用密码框；缺省 false
    #[serde(default)]
    pub secret: bool,
    /// 是否必填：保存时缺失则提醒；缺省 false
    #[serde(default)]
    pub required: bool,
    /// 默认值（首次表单预填）；缺省空串
    #[serde(default)]
    pub default: String,
}

fn default_parameters() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

// ---------------------------------------------------------------------------
// 运行时状态
// ---------------------------------------------------------------------------

/// 插件管理器：进程生命周期内持有全部插件的运行时状态。
/// 线程安全：状态读写走 RwLock；工具调用在锁外进行（克隆 Arc<Client> 与必要元数据）。
pub struct PluginManager {
    data_dir: PathBuf,
    plugins: RwLock<Vec<Plugin>>,
    /// 共享 HTTP 客户端（连接与调用复用，避免每次调用重建连接池）
    http: reqwest::Client,
    /// `plugins.json` 的上次读取指纹（存在性 + mtime + 大小），供热重载判定「变没变」。
    /// 固定长度，不随运行时间增长（7x24 标准）。
    fingerprint: std::sync::Mutex<crate::hot_reload::FileFingerprint>,
}

// 指纹口径（mtime + 大小）见 [`crate::hot_reload::FileFingerprint`]——与 mcp.rs 共用唯一实现。

pub struct Plugin {
    pub config: PluginConfig,
    pub status: PluginStatus,
    /// 「连接尝试」代次：每次 `connect_many` 标记 Connecting 时递增。
    ///
    /// 与 MCP 侧同因同法（见 `mcp::McpServer::generation`）：连接慢且异步，写回时不校验
    /// 代次会让在飞结果把刚置下的 `Idle` 又拨回 `Connected`（「点了断开但过一会自己又连上」），
    /// 也会让已禁用的插件被静默恢复。
    pub generation: u64,
}

pub enum PluginStatus {
    /// 尚未尝试连接（disabled / 初始化态）
    Idle,
    /// 正在连接（并发启动时短暂出现）
    Connecting,
    /// 已连接：持有 manifest 与工具定义
    Connected {
        manifest: Manifest,
        tools: Vec<common::ToolDef>,
    },
    /// 连接失败（记录原因；后续任务会重试）
    Failed { error: String },
}

impl Plugin {
    fn is_connected(&self) -> bool {
        matches!(self.status, PluginStatus::Connected { .. })
    }
}

impl PluginManager {
    /// 加载 `data_dir/plugins.json`。配置缺失 → 空管理器；配置损坏 → 记录错误，空管理器
    /// （不阻塞服务启动）。`http` 为共享客户端（见 `llm::build_client`）。
    ///
    /// 记录文件指纹，供 [`PluginManager::reload_if_changed`] 判定后续变更。
    pub fn load(data_dir: &Path, http: reqwest::Client) -> Self {
        let path = data_dir.join("plugins.json");
        let plugins = parse_plugins_file(&path);
        Self {
            data_dir: data_dir.to_path_buf(),
            plugins: RwLock::new(plugins),
            http,
            fingerprint: std::sync::Mutex::new(crate::hot_reload::fingerprint_of(&path)),
        }
    }

    /// 文件监测：比较 `plugins.json` 指纹，变化则重读并**差量对账**。
    ///
    /// 返回 `Some(ReloadOutcome)` 表示确实发生了重载（即使条目无变化，如仅格式变动），
    /// `None` 表示文件未变化（绝大多数轮次走此路径，仅一次 `metadata` 调用）。
    ///
    /// 这是「AI 自己写/改 `plugins.json` 指向自建插件服务器，无需重启即可调试」的实现基础，
    /// 也是 7x24 不重启下配置漂移的自愈路径（对齐 `mcp.rs` 的同名机制）。
    ///
    /// 对账规则（以重读后的文件为准，内存为差量）：
    /// - 新增的插件 → 加入并（enabled 时）连接；
    /// - 删除的插件 → 移除；
    /// - 配置变更（url / vars / enabled）→ 保留名称，更新配置并重连以拉取新 manifest；
    /// - 配置未变 → 保留现有连接状态，不做任何多余重连。
    pub async fn reload_if_changed(&self) -> Option<ReloadOutcome> {
        let path = self.config_path();
        let current = crate::hot_reload::fingerprint_of(&path);
        {
            let known = self.fingerprint.lock().unwrap_or_else(|e| e.into_inner());
            if *known == current {
                return None;
            }
        }
        Some(self.reload().await)
    }

    /// 无条件重读配置并对账（不受指纹限制）。供手动重载 API 使用。
    pub async fn reload(&self) -> ReloadOutcome {
        let path = self.config_path();
        let desired = parse_plugins_file(&path);
        let outcome = self.reconcile(desired).await;
        // 无论对账结果如何都要刷新指纹：否则文件一致不变时会每轮重复重载。
        *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner()) =
            crate::hot_reload::fingerprint_of(&path);
        outcome
    }

    /// 把当前内存条目对账到 `desired`（重读后的文件视图）。返回变更摘要。
    ///
    /// 解析前的临时状态：新读入的条目一律 `Idle`，需要连接的名字在锁外统一
    /// `connect_many`，避免持锁等待网络。
    async fn reconcile(&self, desired: Vec<Plugin>) -> ReloadOutcome {
        let mut added: Vec<String> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        let mut to_connect: Vec<String> = Vec::new();
        {
            let mut guard = self.plugins.write().await;
            let mut next: Vec<Plugin> = Vec::with_capacity(desired.len());
            for want in desired {
                let eager = want.config.enabled;
                match guard.iter().position(|p| p.config.name == want.config.name) {
                    None => {
                        let name = want.config.name.clone();
                        next.push(want);
                        added.push(name.clone());
                        if eager {
                            to_connect.push(name);
                        }
                    }
                    Some(idx) => {
                        let existing = guard.remove(idx);
                        let existing_generation = existing.generation;
                        let name = want.config.name.clone();
                        if config_eq(&existing.config, &want.config) {
                            // 未变：保留现有连接状态（不断开、不重连）
                            next.push(existing);
                        } else {
                            // 变更：置 Idle（丢弃旧工具集），稍后按 eager 重连拉新 manifest。
                            // 代次继续递增（不从 0 重计）：让变更前发出的在飞连接也失效，
                            // 否则旧配置的连接结果会写到新条目上。
                            next.push(Plugin {
                                config: want.config,
                                status: PluginStatus::Idle,
                                generation: existing_generation.wrapping_add(1),
                            });
                            changed.push(name.clone());
                            if eager {
                                to_connect.push(name);
                            }
                        }
                    }
                }
            }
            // 剩下的都是被文件删除的插件
            for p in guard.drain(..) {
                removed.push(p.config.name);
            }
            *guard = next;
        }
        if !to_connect.is_empty() {
            self.connect_many(&to_connect).await;
        }
        let outcome = ReloadOutcome {
            added,
            changed,
            removed,
        };
        outcome.log_if_changed("插件");
        outcome
    }

    /// 连接全部 enabled 插件（并发），失败仅标记。
    pub async fn connect_eager(&self) {
        let names: Vec<String> = self
            .plugins
            .read()
            .await
            .iter()
            .filter(|p| p.config.enabled)
            .map(|p| p.config.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 尝试连接全部未连接的 enabled 插件（任务开始时调用；连接失败重试）。
    pub async fn ensure_all_connected(&self) {
        let names: Vec<String> = self
            .plugins
            .read()
            .await
            .iter()
            .filter(|p| p.config.enabled && !p.is_connected())
            .map(|p| p.config.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 并发连接指定插件（每个失败独立记录，互不影响）。
    /// 并发连接指定插件（每个失败独立记录）。
    ///
    /// **写回连接结果时必须校验「期望代次」**（见 `Plugin::generation`）：连接是异步且慢的，
    /// 而期间用户可能按「断开」或「禁用」——若写回只看名字，在飞连接会把刚置下的 `Idle`
    /// 又拨回 `Connected`（界面上表现为「点了断开，过一会它自己又连上了」）。
    async fn connect_many(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        // 标记 Connecting 并取回各自的期望代次；代次在此递增而非写回时比名字。
        let mut want_generation: Vec<(String, u64)> = Vec::with_capacity(names.len());
        {
            let mut guard = self.plugins.write().await;
            for p in guard.iter_mut() {
                if names.contains(&p.config.name) && !p.is_connected() {
                    p.generation = p.generation.wrapping_add(1);
                    let gen = p.generation;
                    p.status = PluginStatus::Connecting;
                    want_generation.push((p.config.name.clone(), gen));
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        let mut pending: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let name = name.clone();
            let cfg = {
                let guard = self.plugins.read().await;
                guard
                    .iter()
                    .find(|p| p.config.name == name)
                    .map(|p| p.config.clone())
            };
            let Some(cfg) = cfg else { continue };
            pending.push(name.clone());
            let http = self.http.clone();
            set.spawn(async move {
                let r = connect_plugin(&http, &cfg).await;
                (name.clone(), r)
            });
        }
        let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok((name, Ok((manifest, tools)))) => {
                    claimed.insert(name.clone());
                    let mut guard = self.plugins.write().await;
                    if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                        // 代次/状态校验：期间被断开、禁用或重建过的插件不认这次结果，
                        // 直接丢弃（否则是「点了断开它自己又连上」的成因）。
                        if !Self::accepts_connect_result(p, &want_generation) {
                            tracing::info!(
                                plugin = %name,
                                "连接完成时该插件已被断开/禁用/重建，丢弃本次连接结果（不复活）"
                            );
                            continue;
                        }
                        tracing::info!(plugin = %name, tools = tools.len(), "插件已连接");
                        p.status = PluginStatus::Connected { manifest, tools };
                    }
                }
                Ok((name, Err(error))) => {
                    claimed.insert(name.clone());
                    tracing::error!(plugin = %name, "插件连接失败: {error}");
                    let mut guard = self.plugins.write().await;
                    if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                        // 同样要校验：被断开/禁用的插件不应因一个失败的在飞连接而被标成 Failed。
                        if Self::accepts_connect_result(p, &want_generation) {
                            p.status = PluginStatus::Failed { error };
                        }
                    }
                }
                Err(e) => {
                    // 任务 panic/取消：从 pending 中挑一个尚未被认领的名字标记 Failed，
                    // 否则该插件永久停留在 Connecting（状态机必须收敛到终态）。
                    let orphan = pending.iter().find(|n| !claimed.contains(*n)).cloned();
                    match orphan {
                        Some(name) => {
                            claimed.insert(name.clone());
                            tracing::error!(plugin = %name, "插件连接任务 panic 或被取消: {e}");
                            let mut guard = self.plugins.write().await;
                            if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                                if Self::accepts_connect_result(p, &want_generation) {
                                    p.status = PluginStatus::Failed {
                                        error: format!("连接任务异常终止: {e}"),
                                    };
                                }
                            }
                        }
                        None => tracing::error!("插件连接任务 panic，但无法定位对应插件: {e}"),
                    }
                }
            }
        }
        self.fail_stuck_connecting(names).await;
    }

    /// 本次连接结果是否该被写回：该插件仍处于「本次尝试标记的 Connecting」且代次未变。
    ///
    /// 三种使它失效的情形：`disconnect`（→ Idle）、`set_enabled(false)`（→ Idle）、
    /// `reconcile` 重建条目（配置变了），以及另一轮 `connect_many` 抢先（代次已递增）。
    fn accepts_connect_result(p: &Plugin, want: &[(String, u64)]) -> bool {
        matches!(p.status, PluginStatus::Connecting)
            && want
                .iter()
                .any(|(n, g)| *n == p.config.name && *g == p.generation)
    }

    /// 收尾兜底：把 `names` 中仍停留在 `Connecting` 的插件标记为 `Failed`。
    async fn fail_stuck_connecting(&self, names: &[String]) {
        let mut guard = self.plugins.write().await;
        for p in guard.iter_mut() {
            if names.contains(&p.config.name) && matches!(p.status, PluginStatus::Connecting) {
                tracing::error!(plugin = %p.config.name, "插件连接未返回结果，标记为失败");
                p.status = PluginStatus::Failed {
                    error: "连接未返回结果（任务异常终止）".to_string(),
                };
            }
        }
    }

    /// 全部已连接插件的工具定义（注入 agent 循环 schemas）。
    pub async fn tool_defs(&self) -> Vec<common::ToolDef> {
        let guard = self.plugins.read().await;
        guard
            .iter()
            .flat_map(|p| match &p.status {
                PluginStatus::Connected { tools, .. } => tools.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// 全部已连接插件的 **manifest 指令片段**（`(插件名, 指令)`；指令为空者跳过）。
    /// 供 system prompt 的「工具插件」段使用。
    pub async fn instruction_snippets(&self) -> Vec<(String, String)> {
        let guard = self.plugins.read().await;
        guard
            .iter()
            .filter_map(|p| match &p.status {
                PluginStatus::Connected { manifest, .. } => {
                    let text = manifest.instructions.trim();
                    if text.is_empty() {
                        None
                    } else {
                        Some((p.config.name.clone(), text.to_string()))
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// 判断已连接插件是否声明了指定的完整工具名。
    pub async fn owns_tool(&self, full_name: &str) -> bool {
        let guard = self.plugins.read().await;
        guard.iter().any(|p| {
            matches!(&p.status, PluginStatus::Connected { tools, .. } if tools.iter().any(|t| t.name == full_name))
        })
    }

    /// 按工具全名（`ex__<plugin>__<tool>`）调用插件工具。
    ///
    /// 返回 `None` 表示**这个全名不归任何已配置的插件管**，调用方应回落内置工具分发。
    /// - 插件名不在配置里 → `None`（不吞掉内置回落）；
    /// - 插件已配置但当前未连接 → `Some({ok:false, error:"未连接"})`；
    /// - 插件已连接 → 转发调用（带会话上下文头），超时/失败返回结构化结果。
    ///
    /// `session_id` / `cwd` 由 coder 主动经请求头与 `_coder` body 信封发送，**不进 args**（模型不构造这两个参数）。
    pub async fn call_by_full_name(
        &self,
        full_name: &str,
        args: &serde_json::Value,
        session_id: &str,
        cwd: &str,
    ) -> Option<serde_json::Value> {
        let (plugin_name, tool) = split_full_name(full_name)?;
        let (configured, config) = {
            let guard = self.plugins.read().await;
            match guard.iter().find(|p| p.config.name == plugin_name) {
                None => (false, None),
                Some(p) => (true, Some(p.config.clone())),
            }
        };
        if !configured {
            tracing::debug!(
                tool = %full_name,
                plugin = %plugin_name,
                "工具全名不属于任何已配置插件，回落内置工具分发"
            );
            return None;
        }
        let config = config.expect("configured 为真时必有 config");
        {
            let guard = self.plugins.read().await;
            let connected = guard
                .iter()
                .find(|p| p.config.name == plugin_name)
                .is_some_and(|p| p.is_connected());
            if !connected {
                return Some(serde_json::json!({
                    "ok": false,
                    "error": format!("插件 `{plugin_name}` 未连接或已断开"),
                    "plugin": { "name": plugin_name, "tool": tool },
                }));
            }
        }
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            DEFAULT_CALL_TIMEOUT,
            invoke_tool(&self.http, &config, &tool, args, session_id, cwd),
        )
        .await;
        match result {
            Ok(Ok(output)) => Some(serde_json::json!({
                "ok": true,
                "output": output,
                "plugin": { "name": plugin_name, "tool": tool },
                "duration_ms": started.elapsed().as_millis() as u64,
            })),
            Ok(Err(e)) => Some(serde_json::json!({
                "ok": false,
                "error": format!("插件工具调用失败: {e}"),
                "plugin": { "name": plugin_name, "tool": tool },
            })),
            Err(_) => Some(serde_json::json!({
                "ok": false,
                "error": format!("插件工具调用超时（>{}s）", DEFAULT_CALL_TIMEOUT.as_secs()),
                "plugin": { "name": plugin_name, "tool": tool },
            })),
        }
    }

    /// 插件状态（/api/plugins/servers 与前端展示）。**不返回 vars**（防 token 泄漏）。
    pub async fn status(&self) -> Vec<serde_json::Value> {
        let guard = self.plugins.read().await;
        guard
            .iter()
            .map(|p| {
                let (status, error, tools, instructions, vars) = match &p.status {
                    PluginStatus::Idle => ("idle", None, Vec::new(), false, Vec::new()),
                    PluginStatus::Connecting => ("connecting", None, Vec::new(), false, Vec::new()),
                    PluginStatus::Connected { manifest, tools } => (
                        "connected",
                        None,
                        tools.iter().map(|t| t.name.clone()).collect(),
                        !manifest.instructions.trim().is_empty(),
                        manifest.vars.clone(),
                    ),
                    PluginStatus::Failed { error } => {
                        ("failed", Some(error.clone()), Vec::new(), false, Vec::new())
                    }
                };
                serde_json::json!({
                    "name": p.config.name,
                    "url": p.config.url,
                    "vars_keys": p.config.vars.keys().collect::<Vec<_>>(),
                    "vars": vars,
                    "enabled": p.config.enabled,
                    "status": status,
                    "error": error,
                    "tools": tools,
                    "has_instructions": instructions,
                })
            })
            .collect()
    }

    /// 插件健康计数 `(total, connected, idle, failed)`（供 `/api/health` 的 `plugins` 指标）。
    ///
    /// `total` 为**配置条目总数**（含 `enabled = false` 的条目）；`connected` / `idle` / `failed`
    /// 只统计启用中的条目，因此三者之和等于「启用条目数」而非 `total`——禁用条目计入 `total`
    /// 但**不**计入 `idle`（它与「已启用但尚未连接」是两种不同语义，混在一起会让「插件全被禁用」
    /// 看起来像「插件全部未连接」）。`Connecting` 归入 `idle`（尚未连接完成）。
    pub async fn health_stats(&self) -> (usize, usize, usize, usize) {
        let guard = self.plugins.read().await;
        let total = guard.len();
        let enabled = guard.iter().filter(|p| p.config.enabled);
        let mut connected = 0usize;
        let mut failed = 0usize;
        let mut idle = 0usize;
        for p in enabled {
            match &p.status {
                PluginStatus::Connected { .. } => connected += 1,
                PluginStatus::Failed { .. } => failed += 1,
                PluginStatus::Idle | PluginStatus::Connecting => idle += 1,
            }
        }
        (total, connected, idle, failed)
    }

    /// 失败条目的 `(名称, 原因)`，供 `/api/health` **点名**（与 [`health_stats`] 同口径：
    /// 只统计启用条目，否则名字数与 `failed` 计数对不上）。
    pub async fn failed_summaries(&self) -> Vec<(String, String)> {
        let guard = self.plugins.read().await;
        let mut out: Vec<(String, String)> = guard
            .iter()
            .filter(|p| p.config.enabled)
            .filter_map(|p| match &p.status {
                PluginStatus::Failed { error } => Some((p.config.name.clone(), error.clone())),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }

    /// 断开指定插件（Connected → Idle）。
    pub async fn disconnect(&self, name: &str) -> bool {
        let mut guard = self.plugins.write().await;
        if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
            p.status = PluginStatus::Idle;
            tracing::info!(plugin = %name, "插件已断开");
            true
        } else {
            false
        }
    }

    /// 断开并立即重连指定插件。
    pub async fn reconnect(&self, name: &str) {
        self.disconnect(name).await;
        self.connect_many(&[name.to_string()]).await;
    }

    /// 启用/禁用插件：更新内存配置 → 写回 plugins.json → 禁用则断开、启用则立即连接。
    /// 禁用即断开（Idle）；启用立即连接（连接失败仅标记 Failed，不报错）。
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        {
            let mut guard = self.plugins.write().await;
            let Some(p) = guard.iter_mut().find(|p| p.config.name == name) else {
                return Err(format!("未找到插件 `{name}`"));
            };
            p.config.enabled = enabled;
            if !enabled {
                p.status = PluginStatus::Idle;
            }
        }
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        if enabled {
            tracing::info!(plugin = %name, "插件已启用，立即连接");
            self.connect_many(&[name.to_string()]).await;
        } else {
            tracing::info!(plugin = %name, "插件已禁用");
        }
        Ok(())
    }

    /// 新增或编辑插件配置并写回 `plugins.json`。
    ///
    /// `original_name` 为 `Some(旧名)` 表示**编辑**该插件（允许改名，改名后按新名连接）；
    /// `None` 表示**新增**（名字已存在则报错，避免静默覆盖）。
    /// 校验：`name` 非空且不含分隔符 `__`；`url` 非空（trim 后）。
    /// 写入后：新增/改名 → 断开旧名（若有）并以新配置连接；仅改 url/vars → 重连以拉取新 manifest。
    pub async fn upsert_with_remove_vars(
        &self,
        config: PluginConfig,
        original_name: Option<&str>,
        remove_vars: &[String],
    ) -> Result<(), String> {
        let name = config.name.trim().to_string();
        if name.is_empty() {
            return Err("插件名不能为空".to_string());
        }
        if name.contains(TOOL_SEPARATOR) {
            return Err(format!("插件名不能包含 `{TOOL_SEPARATOR}`"));
        }
        if config.url.trim().is_empty() {
            return Err("插件 url 不能为空".to_string());
        }
        let mut new_config = config;
        new_config.name = name.clone();
        for key in remove_vars {
            new_config.vars.remove(key);
        }

        let old_name = {
            let mut guard = self.plugins.write().await;
            match original_name {
                Some(orig) => {
                    // 编辑：先做名字占用校验（先于可变借用），再定位条目
                    if orig != name && guard.iter().any(|p| p.config.name == name) {
                        return Err(format!("插件名 `{name}` 已存在"));
                    }
                    let Some(p) = guard.iter_mut().find(|p| p.config.name == orig) else {
                        return Err(format!("未找到插件 `{orig}`"));
                    };
                    // UI 不回显 secret 值：编辑时只用提交的非空值覆盖，保留未填写的已有变量。
                    let mut merged = p.config.vars.clone();
                    merged.extend(new_config.vars.clone());
                    for key in remove_vars {
                        merged.remove(key);
                    }
                    new_config.vars = merged;
                    p.config = new_config.clone();
                    p.status = PluginStatus::Idle; // 配置已变，置 Idle 待重连
                    orig.to_string()
                }
                None => {
                    if guard.iter().any(|p| p.config.name == name) {
                        return Err(format!("插件名 `{name}` 已存在"));
                    }
                    guard.push(Plugin {
                        config: new_config.clone(),
                        status: PluginStatus::Idle,
                        generation: 0,
                    });
                    name.clone()
                }
            }
        };
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        tracing::info!(plugin = %name, original = %old_name, "插件配置已保存");
        // 启用态才连接（禁用态保持 Idle）
        if new_config.enabled {
            self.connect_many(std::slice::from_ref(&name)).await;
        }
        Ok(())
    }

    /// 删除插件（内存 + 写回 `plugins.json`）。返回是否找到该插件。
    pub async fn remove(&self, name: &str) -> Result<bool, String> {
        let removed = {
            let mut guard = self.plugins.write().await;
            let before = guard.len();
            guard.retain(|p| p.config.name != name);
            before != guard.len()
        };
        if !removed {
            return Ok(false);
        }
        self.persist_config()
            .await
            .map_err(|e| format!("写回 plugins.json 失败: {e}"))?;
        tracing::info!(plugin = %name, "插件已删除");
        Ok(true)
    }

    /// 把当前内存配置写回 `plugins.json`（保持声明顺序）。
    async fn persist_config(&self) -> anyhow::Result<()> {
        let guard = self.plugins.read().await;
        let cfg = PluginConfigFile {
            plugins: guard.iter().map(|p| p.config.clone()).collect(),
        };
        let json = serde_json::to_string_pretty(&cfg)?;
        let path = self.data_dir.join("plugins.json");
        // 原子写：半截 JSON 会让下次 load 静默回退为空配置（全部插件消失）
        crate::text::write_atomic(&path, &json)?;
        Ok(())
    }

    /// 配置文件路径（供日志/调试）。
    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("plugins.json")
    }
}

// ---------------------------------------------------------------------------
// HTTP 交互
// ---------------------------------------------------------------------------

/// 构造请求 URL：`<url>` + `<path>`（自动处理双方斜杠，避免 `//manifest`）。
fn endpoint(base: &str, path: &str) -> String {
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
fn apply_context_headers(
    mut req: reqwest::RequestBuilder,
    session_id: &str,
    cwd: &str,
) -> reqwest::RequestBuilder {
    if !session_id.is_empty() {
        req = req.header(HEADER_SESSION_ID, session_id);
    }
    if !cwd.is_empty() {
        req = req.header(HEADER_CWD, cwd);
    }
    req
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
async fn connect_plugin(
    http: &reqwest::Client,
    cfg: &PluginConfig,
) -> Result<(Manifest, Vec<common::ToolDef>), String> {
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
    let mut defs: Vec<common::ToolDef> = Vec::with_capacity(manifest.tools.len());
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
        defs.push(common::ToolDef {
            name: full_tool_name(&cfg.name, tool_name),
            description: desc,
            parameters: t.parameters.clone(),
        });
    }
    Ok((manifest, defs))
}

/// 调用插件的单个工具：`POST <url>/tools/<tool>/invoke`，body 即 args，带会话上下文头。
/// `200` + 响应体（纯文本或 `{"content":"..."}`）→ 工具结果；非 2xx → 错误消息。
async fn invoke_tool(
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
fn extract_result_text(body: &str) -> String {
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

/// 构造插件工具全名 `ex__<plugin>__<tool>`。
pub(crate) fn full_tool_name(plugin: &str, tool: &str) -> String {
    format!("{TOOL_PREFIX}{plugin}{TOOL_SEPARATOR}{tool}")
}

/// 拆分工具全名 `ex__<plugin>__<tool>`。
///
/// 先剥离命名空间前缀 `ex__`：不带该前缀的名字（MCP `mcp__…` / 内置工具名）返回 None；
/// 再按首个分隔符切分 plugin 与 tool。
fn split_full_name(full: &str) -> Option<(String, String)> {
    let rest = full.strip_prefix(TOOL_PREFIX)?;
    let idx = rest.find(TOOL_SEPARATOR)?;
    let plugin = rest[..idx].to_string();
    let tool = rest[idx + TOOL_SEPARATOR.len()..].to_string();
    if plugin.is_empty() || tool.is_empty() {
        return None;
    }
    Some((plugin, tool))
}

#[cfg(test)]
mod tests;
