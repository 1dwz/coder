use std::sync::Arc;

use crate::db::Db;
use crate::mcp::McpManager;
use crate::plugins::PluginManager;
use crate::runs::RunManager;
use crate::tool_catalog::ToolSchemaCache;
use crate::tool_policy::ToolPolicyRegistry;
use crate::tools::BuiltinTools;

pub struct AppState {
    pub db: Db,
    pub runs: Arc<RunManager>,
    pub tools: Arc<BuiltinTools>,
    pub mcp: Arc<McpManager>,
    pub plugins: Arc<PluginManager>,
    /// 项目级工具开关（`.coder/tools.json`）：决定哪些工具下发给模型、哪些允许执行。
    ///
    /// 按**会话 cwd** 解析（与 rules/memory/mcp 同口径）：每个工作区用自己目录下的
    /// 配置。调用方用 `state.tool_policy.policy_for(cwd)` 取策略，不要缓存结果跨 cwd 复用。
    pub tool_policy: Arc<ToolPolicyRegistry>,
    pub http: reqwest::Client,
    pub tool_schema_cache: ToolSchemaCache,
}

pub type SharedState = Arc<AppState>;
