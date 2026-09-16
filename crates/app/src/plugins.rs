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
        });
    }
    plugins
}

/// 两个插件配置是否等价（用于热重载时判断「要不要重连」）。
///
/// 比较序列化后的 JSON 而非逐字段：字段增删时无需同步改本函数，且 `HashMap` 的
/// 迭代顺序问题由 `serde_json` 的确定性输出规避（都是 `BTreeMap` 风格的有序输出）。
/// 序列化失败时保守返回 `false`（视为变化 → 重连），不会漏掉配置变更。
fn config_eq(a: &PluginConfig, b: &PluginConfig) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// 热重载结果摘要（供日志与手动重载 API 返回）。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReloadOutcome {
    /// 新增的插件名
    pub added: Vec<String>,
    /// 配置变更并重连的插件名
    pub changed: Vec<String>,
    /// 被文件删除的插件名
    pub removed: Vec<String>,
}

impl ReloadOutcome {
    /// 是否有实际变更（仅格式变动时三者皆空）。
    pub fn has_changes(&self) -> bool {
        !(self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty())
    }
}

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
    fingerprint: std::sync::Mutex<FileFingerprint>,
}

/// 单个配置文件的指纹：`None` = 文件不存在（「从未有过」与「刚被删除」都可区分）。
///
/// 用（mtime, 大小）而非内容 hash：只需发现「变过」而不需知道「变了什么」，
/// 且每轮轮询都很廉价（一次 `metadata` 调用，不读盘）。与 `mcp.rs` 同口径。
type FileFingerprint = Option<(std::time::SystemTime, u64)>;

fn fingerprint_of(path: &Path) -> FileFingerprint {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

pub struct Plugin {
    pub config: PluginConfig,
    pub status: PluginStatus,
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
            fingerprint: std::sync::Mutex::new(fingerprint_of(&path)),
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
        let current = fingerprint_of(&path);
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
        *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner()) = fingerprint_of(&path);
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
                        let name = want.config.name.clone();
                        if config_eq(&existing.config, &want.config) {
                            // 未变：保留现有连接状态（不断开、不重连）
                            next.push(existing);
                        } else {
                            // 变更：置 Idle（丢弃旧工具集），稍后按 eager 重连拉新 manifest
                            next.push(Plugin {
                                config: want.config,
                                status: PluginStatus::Idle,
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
        if !(added.is_empty() && changed.is_empty() && removed.is_empty()) {
            tracing::info!(
                added = added.len(),
                changed = changed.len(),
                removed = removed.len(),
                "插件配置热重载完成"
            );
        }
        ReloadOutcome {
            added,
            changed,
            removed,
        }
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
    async fn connect_many(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        {
            let mut guard = self.plugins.write().await;
            for p in guard.iter_mut() {
                if names.contains(&p.config.name) && !p.is_connected() {
                    p.status = PluginStatus::Connecting;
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
                        tracing::info!(plugin = %name, tools = tools.len(), "插件已连接");
                        p.status = PluginStatus::Connected { manifest, tools };
                    }
                }
                Ok((name, Err(error))) => {
                    claimed.insert(name.clone());
                    tracing::error!(plugin = %name, "插件连接失败: {error}");
                    let mut guard = self.plugins.write().await;
                    if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                        p.status = PluginStatus::Failed { error };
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
                                p.status = PluginStatus::Failed {
                                    error: format!("连接任务异常终止: {e}"),
                                };
                            }
                        }
                        None => tracing::error!("插件连接任务 panic，但无法定位对应插件: {e}"),
                    }
                }
            }
        }
        self.fail_stuck_connecting(names).await;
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
mod tests {
    use super::*;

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
        let dir = std::env::temp_dir().join(format!("coder-plugin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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

    /// 文件损坏时热重载不得清空已有条目之外的运行时状态，也不得 panic。
    /// （解析失败 → 视作空列表 → 全部 removed；这是既有的「配置损坏不阻塞」语义。）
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
        assert_eq!(out.removed, vec!["ok".to_string()], "{out:?}");
        // 修好后能恢复
        std::fs::write(
            dir.join("plugins.json"),
            r#"{ "plugins": [ { "name": "fixed", "url": "http://127.0.0.1:1", "enabled": false } ] }"#,
        )
        .unwrap();
        let out = mgr.reload_if_changed().await.expect("修复后应重载");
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

        // 指令片段可用于 system prompt
        let snippets = mgr.instruction_snippets().await;
        assert_eq!(snippets.len(), 1);
        assert_eq!(snippets[0].0, "mock");
        assert!(snippets[0].1.contains("先确认参数完整"));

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
}
