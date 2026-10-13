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
//! `lazy`（**按需**：不自动连接，工具也不预先下发，由 `mcp_reconnect` 显式请求触发）；
//! `requestTimeoutMs`（连接与工具调用超时，默认 30s/60s）。
//!
//! # 热重载（文件监测）
//!
//! 进程启动后 [`McpManager::reload_if_changed`] 由周期任务（`main.rs::spawn_mcp_watch`）
//! 调用：比较两个配置文件的指纹（存在性 + mtime + 大小），一旦变化即重读并**差量对账**
//! （新增 / 删除 / 改动 / 不变四类分别处理）。因此外部新增/编辑/恢复 `mcp.json` 后
//! 无需重启进程即可生效——文件丢失后重新写回也能被自动找回。
//!
//! 容错：任一 server 连接失败只把该 server 标记为 Failed（记录原因），不阻塞 coder 启动；
//! 每次任务开始（`ensure_eager_connected`）会对未连接的 **eager** server 重试连接。
//!
//! # 按需加载（lazy，2026-10-11 改）
//!
//! 连接到 server 才可能知道它有哪些工具（要握手 + `tools/list`），因此**没连上就不下发**。
//! `lazy` server 在任务开始时也不连接，其工具不进请求；模型从首轮上下文的「MCP 服务器」
//! 段得知可按需加载，调 `mcp_reconnect(server=…)` 后其工具从**下一个工具轮**起下发
//! （靠 [`McpManager::revision`] 让每轮的能力边界比较察觉，见 `agent::CapabilitySnapshot`）。
//! 原因：MCP 工具的 schema 是固定注入的上下文开销，实测一份全量 IDA/逆向工具链约 21 万
//! token/请求——与任务无关时纯属浪费，而「这个任务要不要用 IDA」只有看到任务的模型才知道。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// 两个配置文件的指纹快照。固定长度，不随运行时间增长。
///
/// 指纹口径（mtime + 大小）见 [`crate::hot_reload::FileFingerprint`]——MCP 与插件共用唯一实现。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Fingerprints {
    global: crate::hot_reload::FileFingerprint,
    project: crate::hot_reload::FileFingerprint,
}

/// 用（mtime, 大小）比较两个配置文件是否与上次读到的一致。
fn read_fingerprints(global: &Path, project: &Path) -> Fingerprints {
    Fingerprints {
        global: crate::hot_reload::fingerprint_of(global),
        project: crate::hot_reload::fingerprint_of(project),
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
    /// 何时该连接本 server 的一句话提示（如「需要反编译 / 交叉引用 / 固件分析时」）。
    ///
    /// **写给模型做选型**，只影响展示（首轮上下文段 / `GET /api/mcp/servers` / 设置页卡片），
    /// **不参与**连接、超时与生命周期决策。为什么需要它：`lazy` server 的工具不预先下发，
    /// 模型只看到名字（+ 传输）时无从判断「这个任务要不要它」，这句话就是唯一依据。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_use: Option<String>,
}

fn default_enabled() -> bool {
    true
}

/// `whenUse` 进提示词的**字符上限**（超出截断补 `…`）。
///
/// 与 `skills::MAX_SKILL_DESC_CHARS` 同值同因：这段文本随首轮上下文固定注入，一条提示本应
/// 是一句话；给个上界避免个别配置把整段撑大。上限是**提示词预算**口径，截断实现仍走唯一的
/// [`crate::text::truncate_chars`]。
pub const MAX_WHEN_USE_CHARS: usize = 200;

/// 按需套超时：`None` = **不限时**（直接 await，不套 `tokio::time::timeout`）。
///
/// 超时返回 `Err(那个预算)`，调用方据此拼自己的文案；`None` 分支永不超时。
///
/// 为什么要有这个包装：调用点有三处（握手 / `tools/list` / 工具调用），每处各写一遍
/// `match budget { Some(d) => timeout(d, fut)…, None => fut.await }` 迟早会漏一处——
/// 而漏掉的那一处就是「配了 `requestTimeoutMs: 0` 却照样被掐断」，且这种失效是静默的。
async fn run_with_timeout<F, T>(budget: Option<Duration>, fut: F) -> Result<T, Duration>
where
    F: std::future::Future<Output = T>,
{
    match budget {
        Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| d),
        None => Ok(fut.await),
    }
}

impl McpServerConfig {
    /// `whenUse` 的**展示文本**：去首尾空白 + 把内部连续空白（含换行）折叠为单个空格；
    /// 未配置 / 空串 / 纯空白一律得到空串。
    ///
    /// 为什么在这里折叠：这段话会作为**一行**列表项进提示词、也会作为单行文本进设置页卡片，
    /// 原始值里的换行会把列表结构撑坏（`- 名称（传输）：第一行␊第二行`）。
    /// 两个展示面（上下文段 / API）共用本方法，不各写一份空白处理。
    pub fn when_use_text(&self) -> String {
        self.when_use
            .as_deref()
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    /// 本 server 超时是否被**显式关掉**（`requestTimeoutMs: 0`）。
    ///
    /// 为什么要这一档：有真实耗时的 MCP 工具（浏览器抓取、IDA 批量分析、跑长测试），
    /// 任何有限上限都会掐断正在正常干活的调用；而「配一个很大的数」只是把问题推后，
    /// 不表达意图，也会随任务变长再次踩线。写 `0` 明确说「这一项不限时」。
    fn timeout_disabled(&self) -> bool {
        self.request_timeout_ms == Some(0)
    }

    /// 连接超时；`None` = 不限时。
    ///
    /// 三分支：配了正数用它；**配了 `0` 即不限时**；未配置才回落
    /// [`DEFAULT_CONNECT_TIMEOUT`]。
    fn connect_timeout(&self) -> Option<Duration> {
        if self.timeout_disabled() {
            return None;
        }
        Some(
            self.request_timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(DEFAULT_CONNECT_TIMEOUT),
        )
    }

    /// 工具调用超时；`None` = 不限时（判据同 [`Self::connect_timeout`]）。
    fn call_timeout(&self) -> Option<Duration> {
        if self.timeout_disabled() {
            return None;
        }
        Some(
            self.request_timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(DEFAULT_CALL_TIMEOUT),
        )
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
    /// 工具集合代次：任何可能改变「已连接 server 的工具集合」的动作都使其 +1。
    ///
    /// 消费者是 `agent::CapabilitySnapshot`——它决定**每个工具轮**是否重建下发集合。
    /// 没有它，AI 在本轮调用 `mcp_reconnect` 连接一个 server 后，其工具要等到**下一个
    /// run** 才会出现在 `tools` 里（本轮模型看不到自己刚加载的工具，只能干等）。
    ///
    /// 递增点必须是「工具集合真的可能变了」的操作：连接成功、断开、启用/禁用、重载对账。
    /// 宁可多递增一次（多重建一次 schema，代价是一次克隆），也不漏——漏掉的那种失效
    /// 表现为「工具连上了但模型看不到」，静默且难归因。
    revision: AtomicU64,
}

pub struct McpServer {
    pub name: String,
    pub config: McpServerConfig,
    /// 该条目来自哪个配置文件（决定写回目标与展示来源）。
    pub source: ConfigSource,
    pub status: McpStatus,
    /// 「连接尝试」代次：每次 `connect_many` 标记 Connecting 时递增。
    ///
    /// 存在的理由：连接是异步且慢的，而期间用户可能断开/禁用/改配置。写回结果时
    /// 只凭名字定位就会把刚置下的 `Idle` 又拨回 `Connected`（「点了停止它自己又连上」）。
    /// 代次 + 「状态仍是 Connecting」两条一起才能确认这次结果仍属于当前期望。
    pub generation: u64,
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

    /// 是否按需连接（`lifecycle: "lazy"`）：不随任务开始自动连接，工具也不预先下发。
    /// 缺省（未写 / 其它值）一律 eager，与 `reconcile` 的既有判据同口径。
    fn is_lazy(&self) -> bool {
        self.config.lifecycle.as_deref() == Some("lazy")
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
            revision: AtomicU64::new(0),
        }
    }

    /// 当前工具集合代次（见字段文档）。读取代次是廉价的无锁读。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// 工具集合可能已变化：代次 +1。所有改变连接状态的地方都要调用。
    fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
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
    ///
    /// **指纹必须在读配置的同一时刻取下**（见下方注释），否则对账窗口内的变更会被永久丢弃。
    pub async fn reload(&self) -> ReloadOutcome {
        let (global, project) = self.config_paths();
        // 指纹与配置内容必须来自**同一个瞬间**：`reconcile` 内部会 await 连接（本机实测
        // requestTimeoutMs 可达分钟级），若像旧实现那样在对账**之后**才读指纹，这整段窗口里
        // 对文件的改动会被当成「已生效」记进指纹而永远不会被对账——配置删了/改了，
        // 内存里还留着旧连接与旧工具（违反 7xx24 标准的「状态可自愈」）。
        // 取在这里的语义：指纹代表「我这次读到的内容」，窗口内的新变更会让下一轮轮的
        // 指纹比对不相等，于是自动再重载一次——最多多一次对账，绝不会漏。
        let read = read_fingerprints(&global, &project);
        let desired = build_servers(&global, &project);
        let outcome = self.reconcile(desired).await;
        // 仍要在末尾再记一次吗：不要。末尾再记会把窗口内的新变更盖掉（回到旧缺陷）；
        // 而「读配置时」的指纹若已过期，下一轮轮的 reload_if_changed 会自己发现并重载。
        // 唯一的例外是**读配置的同时**文件又被改——那次改动由下一轮轮负责，语义正确。
        *self.fingerprints.lock().unwrap_or_else(|e| e.into_inner()) = read;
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
                // 新增/变更后是否立即连接：仅 eager（默认）且 enabled 才连。
                // lazy 是**按需**：不自动连接（既不在这里，也不在任务开始），
                // 只由显式请求触发（AI 调 `mcp_reconnect` / 设置页重连或启用）。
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
                                // 代次继续递增（不从 0 重计）：让配置变更前发出的
                                // 在飞连接也失效——否则旧配置的连接结果会写到新条目上。
                                generation: existing.generation.wrapping_add(1),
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
        // 增删改都可能改变工具集合（改配置也许换了 command、删掉的 server 工具要消失）：
        // 有变更就递增代次。`connect_many` 里的成功写回还会再递增一次，重复无害。
        if !added.is_empty() || !changed.is_empty() || !removed.is_empty() {
            self.bump_revision();
        }
        let outcome = ReloadOutcome {
            added,
            changed,
            removed,
        };
        outcome.log_if_changed("MCP");
        outcome
    }

    /// 启动时连接全部 eager server（并发）；lazy 是**按需**的，不在此列，也不在任务开始连接
    /// （只由显式请求触发，见 [`McpManager::ensure_eager_connected`]）。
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

    /// 任务开始时重试连接 **eager** server（`eager` 启动时可能失败，这里给第二次机会）。
    ///
    /// **`lazy` 不在此列**（2026-10-11 改）：它现在是**按需**——不自动连接、工具不下发，
    /// 只由显式请求触发（AI 调 `mcp_reconnect`，或设置页「重连」/「启用」）。
    ///
    /// 改前语义是「lazy = 首个任务前连接」，但**任务开始前**这个时机没有任何用处：
    /// 模型在自己的第一轮就看到了全部 lazy server 的工具，与 eager 的差别只剩「晚连几秒」。
    /// 代价却是实打实的——实测 5 个 server 394 个工具 ≈ 21 万 token 固定注入每个请求，
    /// 而其中绝大多数（IDA 分析、逆向工具链、浏览器自动化）与当前任务毫无关系。
    ///
    /// 为什么用「显式请求」而不是「自动判断相关性」：宿主判不了相关性。工具 schema 是模型
    /// 据以决策的**输入**，在它看到 schema 之前，宿主没有任何依据知道它这次要不要用 IDA。
    /// 把判断权交给模型（它知道任务），把连接权交给一次显式工具调用（它可验证结果）。
    pub async fn ensure_eager_connected(&self) {
        let names: Vec<String> = self
            .servers
            .read()
            .await
            .iter()
            .filter(|s| s.config.enabled && !s.is_lazy() && !s.is_connected())
            .map(|s| s.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 已配置但**当前未连接**的 server 清单 `(名称, 传输, whenUse 提示)`，供首轮上下文告知模型
    /// 「哪些外部能力可按需加载、各自适合什么场景」。
    ///
    /// 只列 `enabled` 的：禁用项模型调了也连不上，列出来只会骗它去试一个必然失败的调用。
    /// 已连接的也不列（其工具已经在 `tools` 里，再列一遍等于让模型重复加载）。
    /// 排序输出，保证同一配置产出的上下文逐字节稳定（上游 KV cache 前缀）。
    pub async fn loadable_servers(&self) -> Vec<(String, String, String)> {
        let mut out: Vec<(String, String, String)> = self
            .servers
            .read()
            .await
            .iter()
            .filter(|s| s.config.enabled && !s.is_connected())
            .map(|s| {
                (
                    s.name.clone(),
                    if s.config.url.is_some() {
                        "http"
                    } else {
                        "stdio"
                    }
                    .to_string(),
                    s.config.when_use_text(),
                )
            })
            .collect();
        out.sort();
        out
    }

    /// 并发连接指定 server 列表（每个失败独立记录，互不影响）。
    ///
    /// **写回连接结果时必须校验「期望代次」**（见 `Connecting` 里的 `generation`）：连接是
    /// 异步且慢的（实测 http server 握手可长达分钟级），而期间用户可能按了「断开」或
    /// 「禁用」——若写回只看名字，一个在飞的连接会把刚置下的 `Idle` 又拨回 `Connected`，
    /// 界面上表现为「点了停止，过一会儿它自己又连上了」（且禁用态被静默恢复）。
    async fn connect_many(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        // 逐个标记 Connecting（并发写锁内只改状态，不 await 网络），并取回各自的期望代次。
        // 代次在这里递增（而不是在写回时比较名字）：它代表「本次连接尝试」，
        // 任何使它失效的改动（disconnect / set_enabled(false) / reconcile 重建）
        // 都会把状态换掉，因此写回时只认「状态仍是 Connecting 且代次相同」。
        let mut want_generation: Vec<(String, u64)> = Vec::with_capacity(names.len());
        {
            let mut guard = self.servers.write().await;
            for s in guard.iter_mut() {
                if names.contains(&s.name) && !s.is_connected() {
                    s.generation = s.generation.wrapping_add(1);
                    let gen = s.generation;
                    s.status = McpStatus::Connecting;
                    want_generation.push((s.name.clone(), gen));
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
                        // 代次/状态校验：期间被断开、禁用或重建过的 server 不认这次结果，
                        // 直接丢弃连接（`running` 随本次迭代结束而 drop，子进程一并回收）。
                        if !Self::accepts_connect_result(s, &want_generation) {
                            tracing::info!(
                                server = %name,
                                "连接完成时该 server 已被断开/禁用/重建，丢弃本次连接结果（不复活）"
                            );
                            continue;
                        }
                        tracing::info!(server = %name, tools = tools.len(), "MCP server 已连接");
                        s.status = McpStatus::Connected {
                            running: Arc::new(running),
                            tools,
                        };
                        // 工具集合变了：让每个工具轮的能力边界比较察觉（AI 中途
                        // `mcp_reconnect` 加载的 server，其工具从**下一轮**起下发）。
                        self.bump_revision();
                    }
                }
                Ok((name, Err(error))) => {
                    claimed.insert(name.clone());
                    tracing::error!(server = %name, "MCP server 连接失败: {error}");
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.name == name) {
                        // 同样要校验：被断开/禁用的 server 不应该因为一个失败的
                        // 在飞连接而被标成 Failed（那会让它出现在健康降级里，
                        // 而它实际上是用户主动关掉的）。
                        if Self::accepts_connect_result(s, &want_generation) {
                            s.status = McpStatus::Failed { error };
                        }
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
                                if Self::accepts_connect_result(s, &want_generation) {
                                    s.status = McpStatus::Failed {
                                        error: format!("连接任务异常终止: {e}"),
                                    };
                                }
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

    /// 本次连接结果是否该被写回：该 server 仍处于「本次尝试标记的 Connecting」且代次未变。
    ///
    /// 三种使它失效的情形各对应一类用户/编排动作，都必须丢弃结果：
    /// - `disconnect`（→ Idle）或 `set_enabled(false)`（→ Idle）；
    /// - `reconcile` 重建条目（配置变了 → 新 Idle + 新代次）；
    /// - 另一轮 `connect_many` 抢先（代次已递增）。
    fn accepts_connect_result(s: &McpServer, want: &[(String, u64)]) -> bool {
        matches!(s.status, McpStatus::Connecting)
            && want.iter().any(|(n, g)| *n == s.name && *g == s.generation)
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
            // 该 server 不在表里（理论上不会发生）时用默认值；`None` 不可用
            // 是要让「不在表里」与「显式不限时」区分开。
            guard
                .iter()
                .find(|s| s.name == server_name)
                .map(|s| s.config.call_timeout())
                .unwrap_or(Some(DEFAULT_CALL_TIMEOUT))
        };
        // args 原样来自模型（agent 循环**不再**注入任何 coder 私有键——见 tools::ToolContext：
        // cwd/vision 走带外上下文，只给内置工具，从不进 args）。`strip_private_args` 是**纵深防御**：
        // 万一将来有人又在别处往 args 里塞私有键，也不会被转发给外部 server
        // （server 的 zod `.strict()` schema 会拒绝未知键，历史事故即 `unrecognized_keys: ["_vision"]`）。
        let map = strip_private_args(args);
        let params = CallToolRequestParams::new(tool.to_string()).with_arguments(map);
        let started = std::time::Instant::now();
        let result = run_with_timeout(cfg_timeout, running.call_tool(params)).await;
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
            Err(d) => Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP 工具调用超时（>{}s）", d.as_secs()),
                "mcp": { "server": server_name, "tool": tool },
            })),
        }
    }

    /// 全部**已配置**的 server 名（含未连接与已禁用），排序输出。
    ///
    /// 供「名字打错」的自救：模型调用一个不存在的 server 时，错误信息要列出真实可选的名字，
    /// 否则它只能盲猜（首轮清单只列未连接的，连上之后模型就可能忘掉完整的名字集合）。
    pub async fn configured_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .servers
            .read()
            .await
            .iter()
            .map(|s| s.name.clone())
            .collect();
        names.sort();
        names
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
                    // 展示字段（未配置 / 纯空白 = 空串，字段恒在场）：与首轮上下文段
                    // 共用 `when_use_text()`，界面上看到的与模型看到的必然是同一份。
                    "whenUse": s.config.when_use_text(),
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

    /// 失败条目的 `(名称, 原因)`，供 `/api/health` **点名**。
    ///
    /// 为什么不只给计数：`failed: 1` 只说明「配置了但连不上」，而 5 个 server 里到底是
    /// 哪一个才是人要的答案 —— 没有名字就得去翻启动日志。
    /// 计数口径与 [`health_stats`] 保持一致（都覆盖全部条目，含 disabled），
    /// 否则名字数与 `failed` 对不上会让人以为读数坏了。
    pub async fn failed_summaries(&self) -> Vec<(String, String)> {
        let guard = self.servers.read().await;
        let mut out: Vec<(String, String)> = guard
            .iter()
            .filter_map(|s| match &s.status {
                McpStatus::Failed { error } => Some((s.name.clone(), error.clone())),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }

    /// 断开指定 server（Connected → Idle；drop running 句柄即关闭子进程 / HTTP 连接）。
    /// 返回是否找到该 server。
    ///
    /// 递增 `generation`：让任何有在飞连接的 `connect_many` 在写回时判定失效，
    /// 丢弃那一次连接结果（否则它是「点了停止但它自己又连上」的成因）。
    pub async fn disconnect(&self, name: &str) -> bool {
        let found = {
            let mut guard = self.servers.write().await;
            match guard.iter_mut().find(|s| s.name == name) {
                Some(s) => {
                    s.generation = s.generation.wrapping_add(1);
                    s.status = McpStatus::Idle;
                    tracing::info!(server = %name, "MCP server 已断开");
                    true
                }
                None => false,
            }
        };
        if found {
            // 断开使该 server 的工具从下发集合消失：通知每个工具轮重建。
            self.bump_revision();
        }
        found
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
                // 递增 generation：禁用是有意要让该 server 停下来，
                // 在飞的连接不得把状态拨回 Connected（那等于静默恢复已禁用项）。
                s.generation = s.generation.wrapping_add(1);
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
            // 禁用即断开：其工具必须从下一个工具轮起从下发集合消失。连接路径自己会
            // 在写回 Connected 时递增代次，禁用这条路径（直接置 Idle）得自己来。
            self.bump_revision();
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
///
/// 唯一实现见 [`crate::hot_reload::ReloadOutcome`]（与插件共用）。
pub use crate::hot_reload::ReloadOutcome;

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
                generation: 0,
            }
        })
        .collect();
    // 排序：确定性顺序，便于日志/展示稳定（HashMap 迭代顺序随机）
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    servers
}

/// 比较两份 server 配置是否等价（序列化口径）。
///
/// 比较序列化后的 JSON：唯一实现见 [`crate::hot_reload::config_eq`]。
/// `McpServerConfig` 字段多且含 HashMap，序列化比较一次即可覆盖全部字段。
use crate::hot_reload::config_eq;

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
    run_with_timeout(cfg.connect_timeout(), connect)
        .await
        .map_err(|d| format!("连接超时（>{}s）", d.as_secs()))?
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
    // 挂起时，无超时会让 connect_many 永久阻塞，进而卡住每轮任务开始的 ensure_eager_connected。
    let tools = run_with_timeout(cfg.connect_timeout(), running.list_all_tools())
        .await
        .map_err(|d| format!("list_all_tools 超时（>{}s）", d.as_secs()))?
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
mod tests;
