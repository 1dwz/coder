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
    /// 数据目录（`%APPDATA%\coder`，测试里指向各自的临时目录）。
    ///
    /// 为什么放进状态而不是让各处现调 `paths::data_dir()`：那个函数读环境变量，
    /// 而环境变量是**进程级全局**——并行测试会互相把对方的目录改掉，真跑测试时
    /// 快照就可能写进线上数据目录。显式注入后，「写到哪」这件事在构造点就定死了。
    pub data_dir: PathBuf,
}

pub type SharedState = Arc<AppState>;
