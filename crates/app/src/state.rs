//! 进程级共享状态（`AppState`）与它的线程安全句柄（`SharedState`）。
//!
//! 它是**装配层**：把 db / 工具集 / MCP / 插件 / 任务注册表 / schema 缓存 `Arc` 地挂在一起，
//! 供各路由与 agent 取用。本模块不含任何业务判定——判定属于各领域模块。

use std::path::PathBuf;
use std::sync::Arc;

use crate::db::Db;
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use crate::runs::RunManager;
use crate::tool_catalog::ToolSchemaCache;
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
    pub residents: Arc<crate::resident::ResidentRegistry>,
    /// models.dev 模型目录缓存（上游模型参数的事实源，供设置页自动填充）。
    ///
    /// 挂状态而不是进程级 `static`：测试会并发装配多个 `SharedState`，
    /// 进程级读数会互相覆盖（与 `Db` 完整性读数、`residents` 同一理由）。
    pub catalog: Arc<crate::model_catalog::ModelCatalog>,
    /// 数据目录（`%APPDATA%\coder`，测试里指向各自的临时目录）。
    ///
    /// 为什么放进状态而不是让各处现调 `paths::data_dir()`：那个函数读环境变量，
    /// 而环境变量是**进程级全局**——并行测试会互相把对方的目录改掉，真跑测试时
    /// 快照就可能写进线上数据目录。显式注入后，「写到哪」这件事在构造点就定死了。
    pub data_dir: PathBuf,
    /// 目标模块的进程内小状态（Qoder `ThreadSession` 的 `pendingGoalKickoff` / `writtenAt`）。
    /// 见 `goal::state`。测试各装配一个 `SharedState`，因此读数天然按实例隔离。
    pub goal: crate::session_slot::GoalSlot,
    /// turn-budget 的 `turnCount`（Qoder `Yfo` 的入参）：键 `(session_id, run_id)`，按 run 计数。
    ///
    /// 与 `goal` 分开：它不是目标系统的事实（不进库、不跨请求），只是 agent loop 在一个 run
    /// 内「已完成几次模型回答」的进程内读数；`run_exec` 进入时从 0 起算、run 结束即删。
    /// 挂状态而非 static：并行测试各装配一个 `SharedState`。
    pub turn_counts: std::sync::Mutex<std::collections::HashMap<(String, String), u64>>,
}

pub type SharedState = Arc<AppState>;
