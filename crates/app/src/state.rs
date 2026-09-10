use std::sync::Arc;

use crate::db::Db;
use crate::mcp::McpManager;
use crate::runs::RunManager;
use crate::tools::BuiltinTools;

pub struct AppState {
    pub db: Db,
    pub runs: Arc<RunManager>,
    pub tools: Arc<BuiltinTools>,
    pub mcp: Arc<McpManager>,
    pub http: reqwest::Client,
}

pub type SharedState = Arc<AppState>;