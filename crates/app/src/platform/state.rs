//! 进程级共享状态（`AppState`）与它的线程安全句柄（`SharedState`）。
//!
//! 它是**装配层**：把 db / 工具集 / MCP / 插件 / 任务注册表 / schema 缓存 `Arc` 地挂在一起，
//! 供各路由与 agent 取用。本模块不含任何业务判定——判定属于各领域模块。

use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::runs::RunManager;
use crate::integrations::mcp::McpManager;
use crate::integrations::plugins::PluginManager;
use crate::platform::db::Db;
use crate::tools::catalog::ToolSchemaCache;
use crate::tools::BuiltinTools;

pub struct AppState {
    pub db: Db,
    pub runs: Arc<RunManager>,
    pub tools: Arc<BuiltinTools>,
    pub mcp: Arc<McpManager>,
    pub plugins: Arc<PluginManager>,
    pub http: reqwest::Client,
    pub tool_schema_cache: ToolSchemaCache,
    /// 常驻后台任务的存活读数（周期维护 / 配置热重载 / 监听切换）。
    ///
    /// 为什么放在状态上而不是进程级 static：每个服务实例各说各话。
    /// 测试会并发装配多个 `SharedState`，进程级读数会被后开的那个覆盖
    /// （`Db` 的完整性读数踩过同一个坑）。
    pub residents: Arc<crate::platform::resident::ResidentRegistry>,
    /// 数据目录（`%APPDATA%\coder`，测试里指向各自的临时目录）。
    ///
    /// 为什么放进状态而不是让各处现调 `paths::data_dir()`：那个函数读环境变量，
    /// 而环境变量是**进程级全局**——并行测试会互相把对方的目录改掉，真跑测试时
    /// 快照就可能写进线上数据目录。显式注入后，「写到哪」这件事在构造点就定死了。
    pub data_dir: PathBuf,
    /// 目标运行时的进程内服务句柄（不透明槽：真实类型 `GoalService` 由
    /// `engine::goal::service` 惰性创建并解释）。见 `platform::session_slot` 的模块文档。
    pub goal: crate::platform::session_slot::GoalSlot,
    /// 活跃待办提醒的进程内状态（不透明槽：真实类型 `engine::todo::ActiveTodoStore`
    /// 由 `engine::todo::active_todo_store` 惰性创建并解释）。每会话一条，随会话键；
    /// 同样经 `platform::session_slot` 避免 `state ↔ engine` 成环。
    pub active_todos: crate::platform::session_slot::TodoSlot,
    /// 会话级「上下文压缩进行中」闸门（进程内，有界）。
    ///
    /// 作者是手动压缩那一笔请求（`CompactionGuard` 随它进出），读者是
    /// `/api/chat`（等到压完再建 run）与 `promote_queued_run`（压缩期间不出队）。
    /// 细节与理由见 `platform::compaction_gate` 的模块文档。
    pub compacting: Arc<crate::platform::compaction_gate::CompactionGate>,
}

pub type SharedState = Arc<AppState>;
