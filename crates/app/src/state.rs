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
}

pub type SharedState = Arc<AppState>;
