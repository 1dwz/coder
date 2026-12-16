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

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::RwLock;

/// 工具全名分隔符（plugin 与 tool 之间）。
pub const TOOL_SEPARATOR: &str = "__";

// 子模块：本模块只留类型声明、`impl Plugin` 与装配。
// `#[allow(unused_imports)]` 逐条加：glob 重导出是给兄弟子模块用的，
// mod.rs 自己不引用；而 `pub(in crate::integrations::plugins)` 的作用域不足以让 rustc
// 认定「可能被外部使用」。`#[allow]` 只作用于紧随的那一个 item。
mod calling;
mod config;
mod connect;
mod http;
mod loading;
mod manifest;
mod mutate;

#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::calling::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::config::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::connect::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::http::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::loading::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::manifest::*;
#[allow(unused_imports)]
pub(in crate::integrations::plugins) use self::mutate::*;

// 原本对外可见的条目单独提回原级别（`agent` / `routes` 等在用）。
pub use self::config::PluginConfig;
// `full_tool_name` 原为 `pub(crate)`（`tool_catalog` 的测试与 `agent` 都用）：
// `pub(in crate::integrations::plugins) use self::http::*` 会把它降级，必须单独提回。
#[allow(unused_imports)]
pub(crate) use self::http::full_tool_name;

/// 插件工具全名命名空间前缀：`ex__<plugin>__<tool>`（`ex` = external）。
///
/// 与 MCP（[`crate::integrations::mcp`]）的 `mcp__` 前缀互不重叠——否则同名插件与 MCP server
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
    fingerprint: std::sync::Mutex<crate::platform::hot_reload::FileFingerprint>,
    /// `plugins.json` 上一次读盘是否失败（`true` = 读不出来）。
    ///
    /// 两道用处：① 读失败时**不按空配置对账**，保留上一次成功读到的那份；
    /// ② 写回是「以内存快照整份覆盖盘上那份」（[`PluginManager::persist_config`]），
    /// 若启动就读不出来，内存是**空的**——此时任何一次开关动作都会把盘上那份覆盖成
    /// `{"plugins": []}`，修一个引号就能找回的配置变成一条不剩。所以写回前必须确认
    /// 上一次读盘是成功的。固定长度，不随运行时间增长。
    read_failed: std::sync::atomic::AtomicBool,
    /// **工具集合代次**：任何可能改变「已连接插件及其工具清单」的动作都 +1。
    ///
    /// 与 `mcp::McpManager::revision` 同因同法。agent 循环每轮用它判断「能力边界变了没」
    /// ——`CapabilitySnapshot` 之前只有 MCP 维度、没有插件维度，于是插件热重载 / 设置页
    /// 启用插件 / 连接成功，**都不会**让那一轮重建 schemas：模型继续看到旧的工具清单，
    /// 直到下一次 run 或能力边界的别的维度变化。症状是「刚启用插件，模型说没有那个工具」。
    revision: std::sync::atomic::AtomicU64,
}

// 指纹口径（mtime + 大小）见 [`crate::platform::hot_reload::FileFingerprint`]——与 mcp.rs 共用唯一实现。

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
        tools: Vec<crate::contracts::ToolDef>,
    },
    /// 连接失败（记录原因；后续任务会重试）
    Failed { error: String },
}

impl Plugin {
    fn is_connected(&self) -> bool {
        matches!(self.status, PluginStatus::Connected { .. })
    }
}

#[cfg(test)]
mod tests;
